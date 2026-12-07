//! Exécution d'un processus avec délai et lecture de sa sortie en continu.

use std::io::{self, BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

/// Raison de l'arrêt d'une exécution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunEnd {
    /// Le processus s'est terminé de lui-même (−1 s'il a été tué par un signal).
    Exited(i32),
    /// `done` a renvoyé vrai ; le processus a été tué.
    Matched,
    /// Le délai est écoulé ; le processus a été tué.
    TimedOut,
}

/// Intervalle de scrutation de la fin du processus.
const POLL: Duration = Duration::from_millis(20);

/// Tue le processus et attend sa fin (ni zombie ni orphelin).
fn kill_and_wait(child: &mut Child) -> io::Result<()> {
    // Une erreur de `kill` signifie que le processus est déjà terminé.
    let _ = child.kill();
    child.wait().map(|_| ())
}

/// Lance `cmd` (entrée nulle, erreur héritée, sortie capturée ligne à ligne).
/// `done` reçoit la sortie cumulée après chaque ligne ; renvoyer vrai arrête
/// et tue le processus. Renvoie la raison de l'arrêt et la sortie capturée.
pub fn run_with_timeout(
    mut cmd: Command,
    timeout: Duration,
    done: &mut dyn FnMut(&str) -> bool,
) -> io::Result<(RunEnd, String)> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    let stdout = child.stdout.take().expect("sortie standard capturée");
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    // Fil détaché : il s'arrête à la fermeture du tube (mort du processus).
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        loop {
            let mut line = Vec::new();
            match reader.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            }
        }
    });

    let deadline = Instant::now() + timeout;
    let mut output = String::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            kill_and_wait(&mut child)?;
            return Ok((RunEnd::TimedOut, output));
        }
        match rx.recv_timeout(remaining.min(POLL)) {
            Ok(line) => {
                output.push_str(&String::from_utf8_lossy(&line));
                if done(&output) {
                    kill_and_wait(&mut child)?;
                    return Ok((RunEnd::Matched, output));
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                // Sortie fermée : toutes les lignes sont reçues, on attend la fin.
                if let Some(status) = child.try_wait()? {
                    return Ok((RunEnd::Exited(status.code().unwrap_or(-1)), output));
                }
                thread::sleep(POLL);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn sh(script: &str) -> Command {
        let mut c = Command::new("sh");
        c.args(["-c", script]);
        c
    }

    #[test]
    fn run_with_timeout_kills_a_hung_process() {
        let start = Instant::now();
        let mut sleep = Command::new("sleep");
        sleep.arg("60");
        let (end, _) = run_with_timeout(sleep, Duration::from_millis(200), &mut |_| false).unwrap();
        assert!(matches!(end, RunEnd::TimedOut));
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn run_with_timeout_stops_when_done_returns_true() {
        let (end, out) = run_with_timeout(
            sh("echo hi; exec sleep 60"),
            Duration::from_secs(30),
            &mut |o| o.contains("hi"),
        )
        .unwrap();
        assert!(matches!(end, RunEnd::Matched));
        assert_eq!(out.trim(), "hi");
    }

    #[test]
    fn run_with_timeout_reports_exit_code() {
        let (end, _) =
            run_with_timeout(sh("exit 33"), Duration::from_secs(30), &mut |_| false).unwrap();
        assert!(matches!(end, RunEnd::Exited(33)));
    }

    #[test]
    fn run_with_timeout_captures_all_output_on_exit() {
        let (end, out) = run_with_timeout(
            sh("echo a; echo b; exit 0"),
            Duration::from_secs(30),
            &mut |_| false,
        )
        .unwrap();
        assert!(matches!(end, RunEnd::Exited(0)));
        assert_eq!(out, "a\nb\n");
    }
}
