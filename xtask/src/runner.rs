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
    /// L'observateur a demandé l'arrêt après un délai de grâce
    /// ([`Watch::StopAfter`]), écoulé ; le processus a été tué.
    Matched,
    /// L'observateur a demandé l'arrêt immédiat ([`Watch::Stop`]) ; le
    /// processus a été tué.
    Stopped,
    /// Le délai est écoulé ; le processus a été tué.
    TimedOut,
}

/// Décision de l'observateur après chaque ligne reçue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Watch {
    /// Continuer à lire.
    Continue,
    /// Tuer le processus tout de suite.
    Stop,
    /// Continuer à lire pendant ce délai de grâce, puis tuer le processus ;
    /// seule la première demande compte, et un [`Watch::Stop`] reçu entre
    /// temps l'emporte.
    StopAfter(Duration),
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
    /// Pour chaque ligne reçue, dans l'ordre : sa place dans la sortie et
    /// l'instant où le fil de lecture l'a lue (au plus près de son
    /// écriture, sans attendre la boucle principale).
    pub stamps: Vec<(usize, Instant)>,
}

/// Intervalle de scrutation de la fin du processus.
const POLL: Duration = Duration::from_millis(20);

/// Tue le processus et attend sa fin (ni zombie ni orphelin).
fn kill_and_wait(child: &mut Child) -> io::Result<()> {
    // Une erreur de `kill` signifie que le processus est déjà terminé.
    let _ = child.kill();
    child.wait().map(|_| ())
}

/// Délai total laissé au fil de lecture pour remettre la fin de la sortie
/// d'un processus tué (les octets restés dans le tube).
const DRAIN: Duration = Duration::from_millis(500);

/// Tue le processus, attend sa fin, puis ajoute à `output` ce qui restait à
/// lire, pendant `DRAIN` au plus en tout : les dernières lignes ne sont pas
/// perdues, et un descendant qui garderait la sortie ouverte en écrivant
/// sans cesse n'allonge pas l'attente.
fn kill_and_drain(
    child: &mut Child,
    rx: &Receiver<(Instant, Vec<u8>)>,
    output: &mut String,
    stamps: &mut Vec<(usize, Instant)>,
) -> io::Result<()> {
    kill_and_wait(child)?;
    let deadline = Instant::now() + DRAIN;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(());
        }
        match rx.recv_timeout(remaining) {
            Ok((read_at, line)) => {
                stamps.push((output.len(), read_at));
                output.push_str(&String::from_utf8_lossy(&line));
            }
            Err(_) => return Ok(()),
        }
    }
}

/// Texte écrit une fois sur l'entrée standard du processus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Input {
    /// Doit apparaître dans une ligne reçue après l'envoi du texte précédent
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

/// Délai laissé à un processus dont l'entrée standard est fermée pour
/// finir ([`run_with_timeout`]).
const EXIT_GRACE: Duration = Duration::from_secs(1);

/// Le processus `child` finit-il dans `grace` ? Il n'est pas récolté
/// (`try_wait` garde son statut pour l'appel suivant).
fn exits_within(child: &mut std::process::Child, grace: Duration) -> io::Result<bool> {
    let end = Instant::now() + grace;
    loop {
        if child.try_wait()?.is_some() {
            return Ok(true);
        }
        if Instant::now() >= end {
            return Ok(false);
        }
        thread::sleep(POLL);
    }
}

/// Lance `cmd` (erreur héritée, sortie capturée ligne à ligne). `watch`
/// reçoit chaque ligne une seule fois, dans l'ordre (la sortie cumulée n'est
/// jamais relue) et décide de la suite ([`Watch`]). Les textes de `input`
/// sont écrits dans l'ordre sur l'entrée standard, chacun une fois, `wait`
/// après l'apparition de son déclencheur dans une ligne reçue depuis l'envoi
/// du précédent ; sans `input`, l'entrée standard est nulle. Si une écriture
/// échoue alors que le processus finit (dans [`EXIT_GRACE`]), les envois
/// restants sont abandonnés et sa fin rendue ; sinon il est tué et
/// l'erreur contient la sortie recueillie.
/// Renvoie la raison de l'arrêt, la sortie capturée et la place de chaque
/// envoi dans cette sortie.
pub fn run_with_timeout(
    mut cmd: Command,
    timeout: Duration,
    input: &[Input],
    watch: &mut dyn FnMut(&str) -> Watch,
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
    let mut pending_input = input.iter().peekable();
    // Instant où le déclencheur du texte suivant est apparu.
    let mut triggered_at: Option<Instant> = None;
    let (tx, rx) = mpsc::channel::<(Instant, Vec<u8>)>();
    // Fil détaché : il s'arrête à la fermeture du tube (mort du processus)
    // ou dès que plus personne ne lit.
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        loop {
            let mut line = Vec::new();
            match reader.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if tx.send((Instant::now(), line)).is_err() {
                        break;
                    }
                }
            }
        }
    });

    let deadline = Instant::now() + timeout;
    // Fin du délai de grâce demandé par `watch`, s'il y en a un.
    let mut stop_at: Option<Instant> = None;
    let mut output = String::new();
    let mut sent_at = Vec::new();
    let mut stamps = Vec::new();
    let finish = |end, output, sent_at, stamps| {
        Ok(Run {
            end,
            output,
            sent_at,
            stamps,
        })
    };
    loop {
        let now = Instant::now();
        if now >= deadline {
            kill_and_drain(&mut child, &rx, &mut output, &mut stamps)?;
            return finish(RunEnd::TimedOut, output, sent_at, stamps);
        }
        if stop_at.is_some_and(|at| now >= at) {
            kill_and_drain(&mut child, &rx, &mut output, &mut stamps)?;
            return finish(RunEnd::Matched, output, sent_at, stamps);
        }
        let until = stop_at.map_or(deadline, |at| at.min(deadline));
        match rx.recv_timeout(until.saturating_duration_since(now).min(POLL)) {
            Ok((read_at, bytes)) => {
                let line = String::from_utf8_lossy(&bytes);
                stamps.push((output.len(), read_at));
                output.push_str(&line);
                if triggered_at.is_none()
                    && pending_input
                        .peek()
                        .is_some_and(|next| line.contains(next.trigger))
                {
                    triggered_at = Some(Instant::now());
                }
                match watch(&line) {
                    Watch::Continue => {}
                    Watch::Stop => {
                        kill_and_drain(&mut child, &rx, &mut output, &mut stamps)?;
                        return finish(RunEnd::Stopped, output, sent_at, stamps);
                    }
                    Watch::StopAfter(grace) => {
                        stop_at.get_or_insert(Instant::now() + grace);
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                // Sortie fermée : toutes les lignes sont reçues, on attend la fin.
                if let Some(status) = child.try_wait()? {
                    return finish(
                        RunEnd::Exited(status.code().unwrap_or(-1)),
                        output,
                        sent_at,
                        stamps,
                    );
                }
                thread::sleep(POLL);
            }
        }
        // Après chaque ligne comme à chaque attente vide : un déclencheur
        // vide est atteint aussitôt, et un envoi différé part même si le
        // processus n'écrit plus rien.
        let Some(next) = pending_input.peek().copied() else {
            continue;
        };
        if triggered_at.is_none() && next.trigger.is_empty() {
            triggered_at = Some(Instant::now());
        }
        if triggered_at.is_some_and(|at| at.elapsed() >= next.wait) {
            pending_input.next();
            sent_at.push(output.len());
            triggered_at = None;
            let written = child_stdin.as_mut().map_or(Ok(()), |pipe| {
                pipe.write_all(next.text.as_bytes())?;
                pipe.flush()
            });
            if let Err(err) = written {
                // Processus fini entre-temps (QEMU arrêté par le système
                // pendant qu'un envoi différé attendait) : plus rien à
                // envoyer, sa fin est lue comme toute autre.
                if exits_within(&mut child, EXIT_GRACE)? {
                    pending_input.by_ref().for_each(drop);
                    continue;
                }
                kill_and_drain(&mut child, &rx, &mut output, &mut stamps)?;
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
        let Run { end, .. } = run_with_timeout(sleep, Duration::from_millis(200), &[], &mut |_| {
            Watch::Continue
        })
        .unwrap();
        assert!(matches!(end, RunEnd::TimedOut));
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn run_with_timeout_stops_when_the_watcher_asks_for_it() {
        let Run {
            end, output: out, ..
        } = run_with_timeout(
            sh("echo hi; exec sleep 60"),
            Duration::from_secs(30),
            &[],
            &mut |line| {
                if line.contains("hi") {
                    Watch::StopAfter(Duration::ZERO)
                } else {
                    Watch::Continue
                }
            },
        )
        .unwrap();
        assert!(matches!(end, RunEnd::Matched));
        assert_eq!(out.trim(), "hi");
    }

    #[test]
    fn run_with_timeout_reports_exit_code() {
        let Run { end, .. } =
            run_with_timeout(sh("exit 33"), Duration::from_secs(30), &[], &mut |_| {
                Watch::Continue
            })
            .unwrap();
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
            &mut |_| Watch::Continue,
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
            &mut |_| Watch::Continue,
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
            &mut |_| Watch::Continue,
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
            &mut |_| Watch::Continue,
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
            &mut |_| Watch::Continue,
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
            &mut |_| Watch::Continue,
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
            &mut |_| Watch::Continue,
        )
        .unwrap();
        assert_eq!(run.sent_at, [6]);
    }

    #[test]
    fn run_with_timeout_stops_the_child_when_the_input_cannot_be_written() {
        // Un autre test qui lance un processus au même moment peut garder
        // brièvement une copie de l'extrémité de lecture du tube (entre
        // son `fork` et son `exec`) : un texte court s'écrirait alors sans
        // erreur dans le tampon du tube. Un texte plus grand que tout
        // tampon de tube (4 Mio) bloque l'écriture jusqu'à la fermeture de
        // la dernière copie, puis échoue toujours.
        let text = String::leak("2".repeat(4 << 20));
        let start = Instant::now();
        let err = run_with_timeout(
            sh("exec 0<&-; echo ready; exec sleep 60"),
            Duration::from_secs(30),
            &[Input::on("ready", text)],
            &mut |_| Watch::Continue,
        )
        .unwrap_err();
        let message = err.to_string();
        assert!(message.contains("entrée"), "{message}");
        assert!(message.contains("ready"), "{message}");
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    /// Un envoi différé qui trouve le processus fini (QEMU arrêté par le
    /// système après la NMI réussie de `nmi-user`) n'est pas une erreur :
    /// la fin du processus est rendue.
    #[test]
    fn an_input_due_after_the_child_exited_is_dropped() {
        let Run { end, output, .. } = run_with_timeout(
            sh("exec 0<&-; echo ready; sleep 0.5; exit 3"),
            Duration::from_secs(30),
            &[
                Input::on("ready", "a").after_waiting(Duration::from_millis(300)),
                Input::on("", "b"),
            ],
            &mut |_| Watch::Continue,
        )
        .unwrap();
        assert_eq!(end, RunEnd::Exited(3));
        assert_eq!(output, "ready\n");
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
            &mut |_| Watch::Continue,
        )
        .unwrap();
        assert!(matches!(end, RunEnd::TimedOut));
        assert_eq!(out, "last");
    }

    /// Observateur : arrêt immédiat sur une ligne contenant `stop`, délai
    /// de grâce `grace` à partir d'une ligne contenant `matched`.
    fn watcher(
        stop: &'static str,
        matched: &'static str,
        grace: Duration,
    ) -> impl FnMut(&str) -> Watch {
        move |line| {
            if line.contains(stop) {
                Watch::Stop
            } else if line.contains(matched) {
                Watch::StopAfter(grace)
            } else {
                Watch::Continue
            }
        }
    }

    #[test]
    fn a_stop_kills_the_process_at_once() {
        let start = Instant::now();
        let run = run_with_timeout(
            sh("echo ok; echo forbidden; exec sleep 60"),
            Duration::from_secs(30),
            &[],
            &mut watcher("forbidden", "never", Duration::ZERO),
        )
        .unwrap();
        assert_eq!(run.end, RunEnd::Stopped);
        assert_eq!(run.output, "ok\nforbidden\n");
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn output_keeps_being_read_during_the_grace_period() {
        let start = Instant::now();
        let run = run_with_timeout(
            sh("echo ready; sleep 0.2; echo late; exec sleep 60"),
            Duration::from_secs(30),
            &[],
            &mut watcher("forbidden", "ready", Duration::from_millis(800)),
        )
        .unwrap();
        assert_eq!(run.end, RunEnd::Matched);
        assert_eq!(run.output, "ready\nlate\n");
        assert!(start.elapsed() >= Duration::from_millis(800));
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_stop_during_the_grace_period_wins() {
        let run = run_with_timeout(
            sh("echo ready; sleep 0.2; echo forbidden; exec sleep 60"),
            Duration::from_secs(30),
            &[],
            &mut watcher("forbidden", "ready", Duration::from_secs(10)),
        )
        .unwrap();
        assert_eq!(run.end, RunEnd::Stopped);
        assert!(run.output.ends_with("forbidden\n"), "{}", run.output);
    }

    #[test]
    fn only_the_first_grace_request_counts() {
        // Chaque ligne redemande une grâce de 600 ms : la fin reste fixée
        // par la première, la sortie continuant toutes les 100 ms.
        let start = Instant::now();
        let run = run_with_timeout(
            sh("while :; do echo tick; sleep 0.1; done"),
            Duration::from_secs(30),
            &[],
            &mut |_| Watch::StopAfter(Duration::from_millis(600)),
        )
        .unwrap();
        assert_eq!(run.end, RunEnd::Matched);
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn a_process_ending_during_the_grace_period_is_an_exit() {
        let run = run_with_timeout(
            sh("echo ready; exit 7"),
            Duration::from_secs(30),
            &[],
            &mut watcher("forbidden", "ready", Duration::from_secs(10)),
        )
        .unwrap();
        assert_eq!(run.end, RunEnd::Exited(7));
    }

    #[test]
    fn the_watcher_sees_each_line_once_in_order() {
        let mut seen = Vec::new();
        let run = run_with_timeout(
            sh("echo a; echo b; printf c"),
            Duration::from_secs(30),
            &[],
            &mut |line| {
                seen.push(line.to_string());
                Watch::Continue
            },
        )
        .unwrap();
        assert_eq!(run.end, RunEnd::Exited(0));
        assert_eq!(seen, ["a\n", "b\n", "c"]);
    }

    #[test]
    fn draining_after_a_kill_has_an_overall_deadline() {
        // Un petit-enfant garde la sortie ouverte et écrit sans cesse après
        // la mort du processus : la vidange ne doit pas le suivre sans fin.
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let run = run_with_timeout(
                sh("(for i in $(seq 1 400); do echo x; sleep 0.05; done) & exec sleep 60"),
                Duration::from_millis(300),
                &[],
                &mut |_| Watch::Continue,
            );
            let _ = tx.send(run.map(|r| r.end));
        });
        let end = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("la vidange ne s'arrête pas");
        assert_eq!(end.unwrap(), RunEnd::TimedOut);
    }

    #[test]
    fn run_with_timeout_captures_all_output_on_exit() {
        let Run {
            end, output: out, ..
        } = run_with_timeout(
            sh("echo a; echo b; exit 0"),
            Duration::from_secs(30),
            &[],
            &mut |_| Watch::Continue,
        )
        .unwrap();
        assert!(matches!(end, RunEnd::Exited(0)));
        assert_eq!(out, "a\nb\n");
    }

    #[test]
    fn each_line_is_stamped_when_it_is_read() {
        // La seconde ligne n'est écrite qu'après que la première a été
        // vue, et 300 ms plus tard : l'écart ne dépend pas de la charge
        // de la machine, seulement de l'instant de lecture de chaque ligne.
        let flag = std::env::temp_dir().join(format!("basalte-xtask-stamp-{}", std::process::id()));
        let _ = std::fs::remove_file(&flag);
        let script = format!(
            "echo a; while [ ! -e '{}' ]; do sleep 0.01; done; echo bc; exit 0",
            flag.display()
        );
        let start = Instant::now();
        let mut released = None;
        let run = run_with_timeout(sh(&script), Duration::from_secs(30), &[], &mut |line| {
            if line.starts_with('a') {
                thread::sleep(Duration::from_millis(300));
                std::fs::write(&flag, b"").unwrap();
                released = Some(Instant::now());
            }
            Watch::Continue
        })
        .unwrap();
        let _ = std::fs::remove_file(&flag);
        let offsets: Vec<usize> = run.stamps.iter().map(|(at, _)| *at).collect();
        assert_eq!(offsets, [0, 2]);
        let (a, b) = (run.stamps[0].1, run.stamps[1].1);
        let released = released.unwrap();
        assert!(a >= start && released.duration_since(a) >= Duration::from_millis(300));
        assert!(b >= released);
    }
}
