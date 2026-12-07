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

/// Résultat d'une exécution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    /// Raison de l'arrêt.
    pub end: RunEnd,
    /// Sortie capturée.
    pub output: String,
    /// Pour chaque texte envoyé, dans l'ordre : longueur de la sortie déjà
    /// reçue au moment de l'envoi. Un texte jamais envoyé n'y figure pas.
    pub sent_at: Vec<usize>,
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

/// Texte écrit une fois sur l'entrée standard du processus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Input {
    /// Doit apparaître dans la sortie reçue après l'envoi du texte précédent
    /// (depuis le début pour le premier) ; vide : aussitôt.
    pub trigger: &'static str,
    /// Attente entre l'apparition du déclencheur et l'envoi.
    pub wait: Duration,
    /// Texte envoyé.
    pub text: &'static str,
}

impl Input {
    /// `text`, envoyé dès que `trigger` apparaît.
    pub const fn on(trigger: &'static str, text: &'static str) -> Self {
        Self {
            trigger,
            wait: Duration::ZERO,
            text,
        }
    }

    /// Même envoi, `wait` après l'apparition du déclencheur.
    pub const fn after_waiting(self, wait: Duration) -> Self {
        Self { wait, ..self }
    }
}

/// Lance `cmd` (erreur héritée, sortie capturée ligne à ligne). `done` reçoit
/// la sortie cumulée après chaque ligne ; renvoyer vrai arrête et tue le
/// processus. Les textes de `input` sont écrits dans l'ordre sur l'entrée
/// standard, chacun une fois, `wait` après l'apparition de son déclencheur
/// dans la sortie reçue depuis l'envoi du précédent ; sans `input`, l'entrée
/// standard est nulle. Si une écriture échoue, le processus est tué et
/// l'erreur contient la sortie recueillie. Renvoie la raison de l'arrêt, la
/// sortie capturée et la place de chaque envoi dans cette sortie.
pub fn run_with_timeout(
    mut cmd: Command,
    timeout: Duration,
    input: &[Input],
    done: &mut dyn FnMut(&str) -> bool,
) -> io::Result<Run> {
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
    // Début de la sortie où chercher le déclencheur du texte suivant.
    let mut search_from = 0;
    // Instant où ce déclencheur est apparu.
    let mut triggered_at: Option<Instant> = None;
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
    let mut sent_at = Vec::new();
    let finish = |end, output, sent_at| {
        Ok(Run {
            end,
            output,
            sent_at,
        })
    };
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            kill_and_drain(&mut child, &rx, &mut output)?;
            return finish(RunEnd::TimedOut, output, sent_at);
        }
        let received = rx.recv_timeout(remaining.min(POLL));
        if let Ok(line) = &received {
            output.push_str(&String::from_utf8_lossy(line));
        }
        // Après chaque ligne comme à chaque attente vide : un envoi différé
        // part même si le processus n'écrit plus rien.
        if let Some(next) = pending_input.clone().next() {
            if triggered_at.is_none() && output[search_from..].contains(next.trigger) {
                triggered_at = Some(Instant::now());
            }
            if triggered_at.is_some_and(|at| at.elapsed() >= next.wait) {
                pending_input.next();
                search_from = output.len();
                sent_at.push(output.len());
                triggered_at = None;
                let written = child_stdin.as_mut().map_or(Ok(()), |pipe| {
                    pipe.write_all(next.text.as_bytes())?;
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
        }
        match received {
            Ok(_) => {
                if done(&output) {
                    kill_and_wait(&mut child)?;
                    return finish(RunEnd::Matched, output, sent_at);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                // Sortie fermée : toutes les lignes sont reçues, on attend la fin.
                if let Some(status) = child.try_wait()? {
                    return finish(RunEnd::Exited(status.code().unwrap_or(-1)), output, sent_at);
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
        let Run { end, .. } =
            run_with_timeout(sleep, Duration::from_millis(200), &[], &mut |_| false).unwrap();
        assert!(matches!(end, RunEnd::TimedOut));
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn run_with_timeout_stops_when_done_returns_true() {
        let Run {
            end, output: out, ..
        } = run_with_timeout(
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
        let Run { end, .. } =
            run_with_timeout(sh("exit 33"), Duration::from_secs(30), &[], &mut |_| false).unwrap();
        assert!(matches!(end, RunEnd::Exited(33)));
    }

    #[test]
    fn run_with_timeout_sends_input_after_trigger() {
        let Run {
            end, output: out, ..
        } = run_with_timeout(
            sh("echo ready; read x; echo got $x"),
            Duration::from_secs(30),
            &[Input::on("ready", "2\n")],
            &mut |_| false,
        )
        .unwrap();
        assert!(matches!(end, RunEnd::Exited(0)));
        assert!(out.contains("got 2"), "{out}");
    }

    #[test]
    fn run_with_timeout_sends_each_input_in_order_after_its_trigger() {
        let Run {
            end, output: out, ..
        } = run_with_timeout(
            sh("echo ready; read a; echo first $a; read b; echo second $b"),
            Duration::from_secs(30),
            &[Input::on("ready", "1\n"), Input::on("first", "2\n")],
            &mut |_| false,
        )
        .unwrap();
        assert!(matches!(end, RunEnd::Exited(0)));
        assert!(out.contains("first 1") && out.contains("second 2"), "{out}");
    }

    #[test]
    fn an_input_waits_its_delay_after_the_trigger_even_without_new_output() {
        let start = Instant::now();
        let Run {
            end, output: out, ..
        } = run_with_timeout(
            sh("echo ready; read a; echo got $a"),
            Duration::from_secs(30),
            &[Input::on("ready", "1\n").after_waiting(Duration::from_millis(600))],
            &mut |_| false,
        )
        .unwrap();
        assert!(matches!(end, RunEnd::Exited(0)));
        assert!(out.contains("got 1"), "{out}");
        assert!(start.elapsed() >= Duration::from_millis(600));
    }

    #[test]
    fn an_empty_trigger_is_met_as_soon_as_the_previous_input_is_sent() {
        let Run {
            end, output: out, ..
        } = run_with_timeout(
            sh("echo ready; read a; read b; echo got $a $b"),
            Duration::from_secs(30),
            &[
                Input::on("ready", "1\n"),
                Input::on("", "2\n").after_waiting(Duration::from_millis(100)),
            ],
            &mut |_| false,
        )
        .unwrap();
        assert!(matches!(end, RunEnd::Exited(0)));
        assert!(out.contains("got 1 2"), "{out}");
    }

    #[test]
    fn a_trigger_seen_before_the_previous_input_does_not_count() {
        // « alpha » n'apparaît qu'avant le premier envoi : le second texte
        // n'est jamais envoyé, `read b` attend jusqu'au délai.
        let Run {
            end, output: out, ..
        } = run_with_timeout(
            sh("echo alpha; echo ready; read a; echo first $a; read b; echo second $b"),
            Duration::from_secs(2),
            &[Input::on("ready", "1\n"), Input::on("alpha", "2\n")],
            &mut |_| false,
        )
        .unwrap();
        assert!(matches!(end, RunEnd::TimedOut));
        assert!(out.contains("first 1") && !out.contains("second"), "{out}");
    }

    #[test]
    fn each_send_records_how_much_output_preceded_it() {
        let run = run_with_timeout(
            sh("echo ready; read a; echo got $a; echo more; read b; echo got $b"),
            Duration::from_secs(30),
            &[Input::on("ready", "1\n"), Input::on("more", "2\n")],
            &mut |_| false,
        )
        .unwrap();
        assert_eq!(run.end, RunEnd::Exited(0));
        assert_eq!(run.output, "ready\ngot 1\nmore\ngot 2\n");
        assert_eq!(run.sent_at, [6, 17]);
    }

    #[test]
    fn an_input_never_sent_has_no_offset() {
        let run = run_with_timeout(
            sh("echo ready; read a; echo got $a"),
            Duration::from_secs(30),
            &[Input::on("ready", "1\n"), Input::on("absent", "2\n")],
            &mut |_| false,
        )
        .unwrap();
        assert_eq!(run.sent_at, [6]);
    }

    #[test]
    fn run_with_timeout_stops_the_child_when_the_input_cannot_be_written() {
        let start = Instant::now();
        let err = run_with_timeout(
            sh("exec 0<&-; echo ready; exec sleep 60"),
            Duration::from_secs(30),
            &[Input::on("ready", "2")],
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
        let Run {
            end, output: out, ..
        } = run_with_timeout(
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
        let Run {
            end, output: out, ..
        } = run_with_timeout(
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
