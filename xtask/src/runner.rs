//! Exécution d'un processus avec délai et lecture de sa sortie en continu.

use std::io::{self, BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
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

/// Délai laissé au fil de lecture pour remettre la fin de la sortie d'un
/// processus tué (les octets restés dans le tube).
const DRAIN: Duration = Duration::from_millis(500);

/// Tue le processus, attend sa fin, puis ajoute à `output` ce qui restait à
/// lire : les dernières lignes ne sont pas perdues.
fn kill_and_drain(
    child: &mut Child,
    rx: &Receiver<Vec<u8>>,
    output: &mut String,
) -> io::Result<()> {
    kill_and_wait(child)?;
    while let Ok(line) = rx.recv_timeout(DRAIN) {
        output.push_str(&String::from_utf8_lossy(&line));
    }
    Ok(())
}

/// Lance `cmd` (erreur héritée, sortie capturée ligne à ligne). `done` reçoit
/// la sortie cumulée après chaque ligne ; renvoyer vrai arrête et tue le
/// processus. `input` est une liste ordonnée de paires (déclencheur, texte) :
/// chaque texte est écrit une fois sur l'entrée standard, dès que son
/// déclencheur apparaît dans la sortie reçue après l'envoi du texte
/// précédent (depuis le début pour la première paire) ; sans `input`,
/// l'entrée standard est nulle. Si une écriture échoue, le processus est tué
/// et l'erreur contient la sortie recueillie. Renvoie la raison de l'arrêt et
/// la sortie capturée.
pub fn run_with_timeout(
    mut cmd: Command,
    timeout: Duration,
    input: &[(&str, &str)],
    done: &mut dyn FnMut(&str) -> bool,
) -> io::Result<(RunEnd, String)> {
    let stdin = if !input.is_empty() {
        Stdio::piped()
    } else {
        Stdio::null()
    };
    let mut child = cmd
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    let stdout = child.stdout.take().expect("sortie standard capturée");
    // Gardée ouverte jusqu'à la fin : une fin de fichier pourrait arrêter
    // la lecture de la console série de QEMU.
    let mut child_stdin = child.stdin.take();
    let mut pending_input = input.iter();
    // Début de la sortie où chercher le déclencheur de la paire suivante.
    let mut search_from = 0;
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
            kill_and_drain(&mut child, &rx, &mut output)?;
            return Ok((RunEnd::TimedOut, output));
        }
        match rx.recv_timeout(remaining.min(POLL)) {
            Ok(line) => {
                output.push_str(&String::from_utf8_lossy(&line));
                if let Some((trigger, text)) = pending_input.clone().next()
                    && output[search_from..].contains(trigger)
                {
                    pending_input.next();
                    search_from = output.len();
                    let written = child_stdin.as_mut().map_or(Ok(()), |pipe| {
                        pipe.write_all(text.as_bytes())?;
                        pipe.flush()
                    });
                    if let Err(err) = written {
                        kill_and_drain(&mut child, &rx, &mut output)?;
                        return Err(io::Error::new(
                            err.kind(),
                            format!(
                                "écriture sur l'entrée standard impossible ({err})\n\
                                 --- sortie ---\n{output}--- fin ---"
                            ),
                        ));
                    }
                }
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
        let (end, _) =
            run_with_timeout(sleep, Duration::from_millis(200), &[], &mut |_| false).unwrap();
        assert!(matches!(end, RunEnd::TimedOut));
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn run_with_timeout_stops_when_done_returns_true() {
        let (end, out) = run_with_timeout(
            sh("echo hi; exec sleep 60"),
            Duration::from_secs(30),
            &[],
            &mut |o| o.contains("hi"),
        )
        .unwrap();
        assert!(matches!(end, RunEnd::Matched));
        assert_eq!(out.trim(), "hi");
    }

    #[test]
    fn run_with_timeout_reports_exit_code() {
        let (end, _) =
            run_with_timeout(sh("exit 33"), Duration::from_secs(30), &[], &mut |_| false).unwrap();
        assert!(matches!(end, RunEnd::Exited(33)));
    }

    #[test]
    fn run_with_timeout_sends_input_after_trigger() {
        let (end, out) = run_with_timeout(
            sh("echo ready; read x; echo got $x"),
            Duration::from_secs(30),
            &[("ready", "2\n")],
            &mut |_| false,
        )
        .unwrap();
        assert!(matches!(end, RunEnd::Exited(0)));
        assert!(out.contains("got 2"), "{out}");
    }

    #[test]
    fn run_with_timeout_sends_each_input_in_order_after_its_trigger() {
        let (end, out) = run_with_timeout(
            sh("echo ready; read a; echo first $a; read b; echo second $b"),
            Duration::from_secs(30),
            &[("ready", "1\n"), ("first", "2\n")],
            &mut |_| false,
        )
        .unwrap();
        assert!(matches!(end, RunEnd::Exited(0)));
        assert!(out.contains("first 1") && out.contains("second 2"), "{out}");
    }

    #[test]
    fn a_trigger_seen_before_the_previous_input_does_not_count() {
        // « alpha » n'apparaît qu'avant le premier envoi : le second texte
        // n'est jamais envoyé, `read b` attend jusqu'au délai.
        let (end, out) = run_with_timeout(
            sh("echo alpha; echo ready; read a; echo first $a; read b; echo second $b"),
            Duration::from_secs(2),
            &[("ready", "1\n"), ("alpha", "2\n")],
            &mut |_| false,
        )
        .unwrap();
        assert!(matches!(end, RunEnd::TimedOut));
        assert!(out.contains("first 1") && !out.contains("second"), "{out}");
    }

    #[test]
    fn run_with_timeout_stops_the_child_when_the_input_cannot_be_written() {
        let start = Instant::now();
        let err = run_with_timeout(
            sh("exec 0<&-; echo ready; exec sleep 60"),
            Duration::from_secs(30),
            &[("ready", "2")],
            &mut |_| false,
        )
        .unwrap_err();
        let message = err.to_string();
        assert!(message.contains("entrée"), "{message}");
        assert!(message.contains("ready"), "{message}");
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn run_with_timeout_keeps_the_last_output_on_timeout() {
        // Ligne inachevée : elle n'est remise qu'à la fermeture du tube.
        let (end, out) = run_with_timeout(
            sh("printf last; exec sleep 60"),
            Duration::from_millis(500),
            &[],
            &mut |_| false,
        )
        .unwrap();
        assert!(matches!(end, RunEnd::TimedOut));
        assert_eq!(out, "last");
    }

    #[test]
    fn run_with_timeout_captures_all_output_on_exit() {
        let (end, out) = run_with_timeout(
            sh("echo a; echo b; exit 0"),
            Duration::from_secs(30),
            &[],
            &mut |_| false,
        )
        .unwrap();
        assert!(matches!(end, RunEnd::Exited(0)));
        assert_eq!(out, "a\nb\n");
    }
}
