//! Commande `check` : formatage, lints, tests, Miri, puis les scénarios
//! QEMU du chargeur.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus, Stdio};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

use crate::timing;

/// Nightly figé, utilisé uniquement pour Miri (le même que Basalte).
pub const MIRI_TOOLCHAIN: &str = "nightly-2026-12-06";

/// Nom du paquet Cargo d'une crate `lib/<dir>` : `galet-<dir>`.
fn package_name(dir: &str) -> String {
    format!("galet-{dir}")
}

/// Une étape de vérification : un programme et ses arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub name: &'static str,
    pub program: &'static str,
    pub args: Vec<String>,
    /// Étape sautée tant qu'il n'existe aucune crate `lib/*`.
    pub needs_libs: bool,
    /// Résultats que sa sortie doit contenir (`missing_results`) : une
    /// étape qui finit bien sans les produire échoue.
    pub expects: Expect,
}

/// Résultats attendus dans la sortie d'une étape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expect {
    /// Rien (`cargo fmt --check` se tait quand tout va bien).
    Nothing,
    /// La ligne `Finished` de cargo (la compilation a eu lieu).
    Finished,
    /// Un `test result: ok.` par exécutable de test lancé (`Running`,
    /// `Doc-tests`), et au moins un.
    EveryTestBinary,
    /// Chacune de ces lignes (début de ligne, après les blancs).
    Lines(&'static [&'static str]),
    /// Autant de `scénario <nom> ... ok` que la première ligne de `test`
    /// en annonce, et au moins un.
    EveryScenario,
}

/// Lignes de `output`, codes de couleur ANSI (`ESC [ … m`) ôtés et blancs
/// de tête retirés.
fn plain_lines(output: &str) -> Vec<String> {
    output
        .lines()
        .map(|line| {
            let mut plain = String::with_capacity(line.len());
            let mut chars = line.chars();
            while let Some(c) = chars.next() {
                if c == '\u{1b}' {
                    // Jusqu'à la lettre finale de la séquence.
                    for c in chars.by_ref() {
                        if c.is_ascii_alphabetic() {
                            break;
                        }
                    }
                } else {
                    plain.push(c);
                }
            }
            plain.trim_start().to_string()
        })
        .collect()
}

/// Ce qui manque à `output` pour satisfaire `expect`, ou `None`.
pub fn missing_results(expect: Expect, output: &str) -> Option<String> {
    let lines = plain_lines(output);
    if lines.iter().any(|l| l == TRUNCATED) {
        return Some(TRUNCATED.to_string());
    }
    let count = |pred: &dyn Fn(&str) -> bool| lines.iter().filter(|l| pred(l)).count();
    match expect {
        Expect::Nothing => None,
        Expect::Finished => (count(&|l| l.starts_with("Finished ")) == 0)
            .then(|| "aucune ligne « Finished » de cargo".to_string()),
        Expect::EveryTestBinary => {
            let binaries = count(&|l| l.starts_with("Running ") || l.starts_with("Doc-tests "));
            let ok = count(&|l| l.starts_with("test result: ok."));
            (binaries == 0 || ok != binaries)
                .then(|| format!("{ok} « test result: ok. » pour {binaries} exécutable(s) de test"))
        }
        Expect::Lines(wanted) => {
            let absent: Vec<&str> = wanted
                .iter()
                .filter(|w| count(&|l| l.starts_with(**w)) == 0)
                .copied()
                .collect();
            (!absent.is_empty()).then(|| format!("lignes absentes : {absent:?}"))
        }
        Expect::EveryScenario => {
            let announced = lines.iter().find_map(|l| {
                l.split_once(" scénario")
                    .and_then(|(n, _)| n.parse::<usize>().ok())
            });
            let ok = count(&|l| l.starts_with("scénario ") && l.contains(" ... ok ("));
            match announced {
                Some(n) if n > 0 && n == ok => None,
                Some(n) => Some(format!("{ok} scénario(s) réussi(s) sur {n} annoncé(s)")),
                None => Some("nombre de scénarios jamais annoncé".to_string()),
            }
        }
    }
}

/// Ce qui existe dans le dépôt, dont dépendent certaines étapes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Present {
    /// Au moins une crate `lib/*`.
    pub libs: bool,
}

/// Raison de sauter `step`, ou `None` pour l'exécuter.
pub fn skip_reason(step: &Step, present: Present) -> Option<&'static str> {
    if step.needs_libs && !present.libs {
        Some("aucune crate dans lib/")
    } else {
        None
    }
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| (*a).to_string()).collect()
}

/// `cargo <command> --locked --target-dir <target_dir>` suivi de `rest` :
/// chaque appel de cargo qui compile refuse de modifier `Cargo.lock` et
/// écrit dans le dossier cible de `xtask` (voir `build::target_dir`), quel
/// que soit `CARGO_TARGET_DIR`.
fn cargo_args(command: &[&str], target_dir: &Path, rest: &[&str]) -> Vec<String> {
    let mut args = strings(command);
    args.extend(strings(&["--locked", "--target-dir"]));
    args.push(target_dir.display().to_string());
    args.extend(strings(rest));
    args
}

/// `cargo clippy --locked --target-dir <dir> -p <package> --target
/// x86_64-unknown-uefi <extra> -- -D warnings`.
fn clippy_target(name: &'static str, package: &str, extra: &[&str], target_dir: &Path) -> Step {
    let mut args = vec!["-p", package, "--target", "x86_64-unknown-uefi"];
    args.extend(extra);
    args.extend(["--", "-D", "warnings"]);
    plain_step(name, cargo_args(&["clippy"], target_dir, &args)).expecting(Expect::Finished)
}

/// Étape lancée sans condition sur ce qui existe dans le dépôt, sans
/// résultat attendu (à préciser par [`Step::expecting`]).
fn plain_step(name: &'static str, args: Vec<String>) -> Step {
    Step {
        name,
        program: "cargo",
        args,
        needs_libs: false,
        expects: Expect::Nothing,
    }
}

impl Step {
    /// La même étape, qui doit produire `expects`.
    #[must_use]
    pub fn expecting(self, expects: Expect) -> Self {
        Self { expects, ..self }
    }
}

/// `-p <package>` pour chaque paquet.
fn package_args(packages: &[String]) -> Vec<String> {
    packages
        .iter()
        .flat_map(|p| ["-p".to_string(), p.clone()])
        .collect()
}

/// Étapes Miri : une par paquet, `miri-<dossier>` (`galet-` ôté), chacune
/// dans son propre groupe (`lanes`) ; sans paquet, une seule étape `miri`,
/// sautée faute de crate dans `lib/`.
fn miri_steps(packages: &[String], target_dir: &Path) -> Vec<Step> {
    if packages.is_empty() {
        return vec![miri_step("miri", &[], target_dir)];
    }
    packages
        .iter()
        .map(|package| {
            let dir = package.strip_prefix("galet-").unwrap_or(package);
            // Quelques noms d'étapes, pour la durée de la commande.
            let name: &'static str = format!("miri-{dir}").leak();
            miri_step(name, std::slice::from_ref(package), target_dir)
        })
        .collect()
}

/// Étape Miri `name` sur `packages`.
fn miri_step(name: &'static str, packages: &[String], target_dir: &Path) -> Step {
    let mut args = cargo_args(
        &[&format!("+{MIRI_TOOLCHAIN}"), "miri", "test"],
        target_dir,
        &[],
    );
    args.extend(package_args(packages));
    Step {
        needs_libs: true,
        ..plain_step(name, args).expecting(Expect::EveryTestBinary)
    }
}

/// Étapes dans l'ordre d'exécution : `fmt`, clippy et tests de l'hôte, une
/// étape Miri par crate `lib/<dir>` (à côté des autres, voir `lanes`),
/// clippy du chargeur et de testos pour la cible UEFI, puis les scénarios
/// QEMU. Toutes sauf `fmt` passent `--locked` et `--target-dir
/// <target_dir>` à cargo.
pub fn steps(lib_dirs: &[String], target_dir: &Path) -> Vec<Step> {
    let libs: Vec<String> = lib_dirs.iter().map(|d| package_name(d)).collect();
    let mut steps = vec![
        plain_step("fmt", strings(&["fmt", "--all", "--check"])),
        plain_step(
            "clippy-host",
            cargo_args(
                &["clippy"],
                target_dir,
                &["--workspace", "--all-targets", "--", "-D", "warnings"],
            ),
        )
        .expecting(Expect::Finished),
        plain_step("test-host", cargo_args(&["test"], target_dir, &[]))
            .expecting(Expect::EveryTestBinary),
        // Aucun code C dans aucune dépendance, pour l'hôte et pour la cible
        // UEFI (`build::c_crates`).
        plain_step(
            "no-c",
            cargo_args(&["run"], target_dir, &["-p", "xtask", "--", "no-c"]),
        )
        .expecting(Expect::Lines(crate::build::NO_C_LINES)),
    ];
    steps.extend(miri_steps(&libs, target_dir));
    // Chaque cible deux fois : la variante de version, puis toutes les
    // variantes d'essai ensemble (`-all`), dont celles que seule la suite de
    // Basalte compile (audit 6.2.1).
    for (name, all, package) in [
        ("clippy-boot", "clippy-boot-all", crate::build::BOOT),
        ("clippy-testos", "clippy-testos-all", crate::build::TESTOS),
    ] {
        steps.push(clippy_target(name, package, &[], target_dir));
        steps.push(clippy_target(all, package, &["--all-features"], target_dir));
    }
    // Taille du chargeur de version, plafonnée (`build::LOADER_MAX_BYTES`).
    steps.push(
        plain_step(
            "size-boot",
            cargo_args(&["run"], target_dir, &["-p", "xtask", "--", "size"]),
        )
        .expecting(Expect::Lines(&["galet.efi : "])),
    );
    steps.push(
        plain_step(
            "qemu-test",
            cargo_args(&["run"], target_dir, &["-p", "xtask", "--", "test"]),
        )
        .expecting(Expect::EveryScenario),
    );
    // Les scénarios qui relisent le volume, de nouveau, sans KVM : la CI
    // hébergée émule (TCG), la machine du développeur non.
    steps.push(
        plain_step(
            "qemu-test-tcg",
            cargo_args(
                &["run"],
                target_dir,
                &["-p", "xtask", "--", "test", "--volume-tcg"],
            ),
        )
        .expecting(Expect::EveryScenario),
    );
    steps
}

/// Noms (triés) des sous-dossiers de `dir` contenant un `Cargo.toml`.
pub fn lib_crates(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|e| e.path().join("Cargo.toml").is_file())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    names.sort();
    names
}

/// Racine de l'espace de travail (parent du dossier de `xtask`).
pub fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask est dans l'espace de travail")
        .to_path_buf()
}

/// Commande `program` lancée depuis la racine de l'espace de travail,
/// quel que soit le dossier d'où `xtask` a été appelé : dans un
/// sous-dossier, une commande cargo ne viserait que le paquet de ce
/// dossier. Toutes les commandes que lance `xtask` en partent.
pub fn root_command(program: &str) -> Command {
    let mut cmd = Command::new(program);
    cmd.current_dir(workspace_root());
    cmd
}

/// Commande d'une étape, lancée depuis la racine, entrée standard fermée
/// (Miri attend sinon sur un terminal interactif).
fn step_command(step: &Step) -> Command {
    let mut cmd = root_command(step.program);
    cmd.args(&step.args).stdin(Stdio::null());
    cmd
}

/// `check` : toutes les étapes, la porte avant chaque commit.
pub fn run(args: &[String]) -> ExitCode {
    if !args.is_empty() {
        eprintln!("erreur : arguments de check refusés : {args:?} (usage : cargo xtask check)");
        return ExitCode::FAILURE;
    }
    let root = workspace_root();
    let lib_dirs = lib_crates(&root.join("lib"));
    let present = Present {
        libs: !lib_dirs.is_empty(),
    };
    run_steps(&steps(&lib_dirs, &crate::build::target_dir()), present)
}

/// `step <étape>` : une seule étape de `check`, telle quelle (commande et
/// résultats attendus) ; l'intégration continue lance ainsi chacune.
pub fn run_one(args: &[String]) -> ExitCode {
    let root = workspace_root();
    let lib_dirs = lib_crates(&root.join("lib"));
    let all = steps(&lib_dirs, &crate::build::target_dir());
    let [name] = args else {
        eprintln!("usage : cargo xtask step <étape>");
        return ExitCode::FAILURE;
    };
    let Some(step) = all.into_iter().find(|s| s.name == name) else {
        eprintln!("erreur : étape inconnue : {name}");
        return ExitCode::FAILURE;
    };
    let present = Present {
        libs: !lib_dirs.is_empty(),
    };
    run_steps(&[step], present)
}

/// Vrai si `steps` lance QEMU (étapes `qemu-test…`) : les variables
/// `GALET_*` sont alors validées avant la première étape, pas après des
/// minutes de compilation.
pub fn launches_qemu(steps: &[Step]) -> bool {
    steps.iter().any(|step| step.name.starts_with("qemu-test"))
}

/// Groupes d'étapes, par indices dans `steps` : les étapes d'un groupe
/// s'enchaînent, les groupes tournent en même temps.
///
/// Miri a son propre dossier de construction (`target/miri`) : il ne se
/// dispute pas le verrou de `target` avec les autres étapes, et tourne à
/// côté d'elles, dans son propre groupe. Toutes les autres étapes
/// compilent dans `target` et s'attendraient de toute façon : elles
/// restent ensemble, dans leur ordre.
pub fn lanes(steps: &[Step]) -> Vec<Vec<usize>> {
    let is_miri = |i: &usize| steps[*i].name.starts_with("miri");
    let others: Vec<usize> = (0..steps.len()).filter(|i| !is_miri(i)).collect();
    let mut lanes: Vec<Vec<usize>> = Vec::new();
    if !others.is_empty() {
        lanes.push(others);
    }
    lanes.extend((0..steps.len()).filter(is_miri).map(|i| vec![i]));
    lanes
}

/// Ce qu'il est advenu d'une étape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Sautée : ce dont elle a besoin n'existe pas (`skip_reason`).
    Skipped(&'static str),
    /// Pas lancée : l'étape nommée, avant elle dans son groupe ou dans le
    /// groupe affiché au fil de l'eau, a échoué.
    NotRun(&'static str),
    /// Interrompue (tous ses processus tués) : l'étape nommée, dans le
    /// groupe affiché au fil de l'eau, a échoué.
    Interrupted(&'static str),
    /// Exécutée : sortie complète (standard et erreur, dans l'ordre),
    /// durée, et raison de l'échec s'il y en a un.
    Ran {
        output: String,
        elapsed: Duration,
        failure: Option<String>,
    },
}

/// Exécute un groupe d'étapes l'une après l'autre ; après un échec, les
/// suivantes ne sont pas lancées. `live` : chaque étape s'affiche au fil
/// de l'eau (en-tête, sortie, durée), sinon sa sortie est recueillie dans
/// son [`Outcome`] et rien n'est affiché (`print_outcome` s'en charge).
fn run_lane(
    steps: &[&Step],
    present: Present,
    live: bool,
    stop: &OnceLock<&'static str>,
) -> Vec<Outcome> {
    let mut outcomes = Vec::new();
    let mut failed: Option<&'static str> = None;
    for step in steps {
        let elsewhere = if live { None } else { stop.get().copied() };
        let outcome = if let Some(name) = failed.or(elsewhere) {
            Outcome::NotRun(name)
        } else if let Some(reason) = skip_reason(step, present) {
            Outcome::Skipped(reason)
        } else {
            if live {
                print_header(step);
            }
            let start = Instant::now();
            // Sortie toujours recueillie (résultats attendus) ; au fil de
            // l'eau, elle est aussi recopiée à mesure.
            let result = run_captured(step_command(step), stop, live);
            let (output, failure) = match result {
                Ok(Captured::Interrupted(name)) => {
                    outcomes.push(Outcome::Interrupted(name));
                    failed = Some(name);
                    continue;
                }
                Ok(Captured::Finished(output, status)) if status.success() => {
                    let missing = missing_results(step.expects, &output)
                        .map(|what| format!("étape {} : résultats manquants ({what})", step.name));
                    (output, missing)
                }
                Ok(Captured::Finished(output, status)) => (
                    output,
                    Some(format!("étape {} en échec ({status})", step.name)),
                ),
                Err(err) => (
                    String::new(),
                    Some(format!(
                        "étape {} : lancement impossible ({err})",
                        step.name
                    )),
                ),
            };
            if failure.is_some() {
                failed = Some(step.name);
                if live {
                    let _ = stop.set(step.name);
                }
            }
            Outcome::Ran {
                output,
                elapsed: start.elapsed(),
                failure,
            }
        };
        if live {
            print_outcome(step, &outcome, false);
        }
        outcomes.push(outcome);
    }
    outcomes
}

/// En-tête d'une étape : `==> <étape> : <commande>`.
fn print_header(step: &Step) {
    println!(
        "==> {} : {} {}",
        step.name,
        step.program,
        step.args.join(" ")
    );
}

/// Ce qu'il est advenu de `step` ; `whole` : en-tête et sortie recueillie
/// compris (étape d'un groupe exécuté sans affichage), sinon seulement la
/// ligne de fin (l'en-tête et la sortie sont déjà affichés).
fn print_outcome(step: &Step, outcome: &Outcome, whole: bool) {
    match outcome {
        Outcome::Skipped(reason) => println!("==> {} : sautée ({reason})", step.name),
        Outcome::NotRun(failed) => {
            println!("==> {} : pas lancée (étape {failed} en échec)", step.name);
        }
        Outcome::Interrupted(failed) => {
            println!("==> {} : interrompue (étape {failed} en échec)", step.name);
        }
        Outcome::Ran {
            output, elapsed, ..
        } => {
            if whole {
                print_header(step);
                print!("{output}");
            }
            println!("==> {} : {}", step.name, timing::seconds(*elapsed));
        }
    }
}

/// Parent d'un processus, lu dans le contenu de `/proc/<pid>/stat`
/// (`pid (nom) état parent …` ; le nom peut contenir des espaces et des
/// parenthèses, d'où la lecture après la dernière `)`).
fn parent_of(stat: &str) -> Option<u32> {
    let (_, after_name) = stat.rsplit_once(')')?;
    after_name.split_whitespace().nth(1)?.parse().ok()
}

/// Descendants de `root` (enfants, petits-enfants…) dans `table`, liste
/// de couples (processus, parent).
fn descendants(table: &[(u32, u32)], root: u32) -> Vec<u32> {
    let mut found = Vec::new();
    let mut parents = vec![root];
    while let Some(parent) = parents.pop() {
        for &(pid, ppid) in table {
            if ppid == parent && !found.contains(&pid) {
                found.push(pid);
                parents.push(pid);
            }
        }
    }
    found
}

/// Table (processus, parent) de tous les processus visibles dans `/proc`.
fn process_table() -> Vec<(u32, u32)> {
    let Ok(entries) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let pid = entry.file_name().to_str()?.parse().ok()?;
            let stat = fs::read_to_string(entry.path().join("stat")).ok()?;
            Some((pid, parent_of(&stat)?))
        })
        .collect()
}

/// Envoie `signal` (`-STOP`, `-KILL`) à `pids`.
fn signal(signal: &str, pids: &[u32]) -> io::Result<()> {
    if pids.is_empty() {
        return Ok(());
    }
    Command::new("kill")
        .arg(signal)
        .arg("--")
        .args(pids.iter().map(u32::to_string))
        .stderr(Stdio::null())
        .status()
        .map(|_| ())
}

/// Tue `root` et tous ses descendants. Ils sont d'abord tous arrêtés
/// (`SIGSTOP`) jusqu'à ce que l'arbre ne grandisse plus : aucun ne peut
/// plus lancer de processus ni, tué trop tôt, laisser ses enfants
/// rattachés à un autre parent (introuvables) ; puis tous tués.
fn kill_tree(root: u32) -> io::Result<()> {
    let mut tree = vec![root];
    loop {
        signal("-STOP", &tree)?;
        let mut found = descendants(&process_table(), root);
        found.push(root);
        found.sort_unstable();
        if found == tree {
            break;
        }
        tree = found;
    }
    signal("-KILL", &tree)
}

/// Fin d'une commande lancée par `run_captured`.
enum Captured {
    /// Terminée d'elle-même : tout ce qu'elle a écrit, et son statut.
    Finished(String, ExitStatus),
    /// Interrompue parce que `stop` a reçu le nom d'une étape en échec.
    Interrupted(&'static str),
}

/// Lance `cmd`, sorties standard et d'erreur dans un même tube (dans
/// l'ordre où le programme les écrit). Si `stop` reçoit un nom d'étape
/// avant la fin, le processus et tous ses descendants (cargo,
/// compilateurs, programmes de test) sont tués (`kill_tree`). Il reste
/// dans le groupe de processus de `xtask` : un Ctrl-C au terminal
/// l'arrête comme les autres étapes.
fn run_captured(
    mut cmd: Command,
    stop: &OnceLock<&'static str>,
    echo: bool,
) -> io::Result<Captured> {
    let (mut reader, writer) = io::pipe()?;
    cmd.stdout(writer.try_clone()?).stderr(writer);
    let mut child = cmd.spawn()?;
    // Les extrémités d'écriture gardées par `cmd` doivent être fermées,
    // sinon la lecture n'atteindrait jamais la fin.
    drop(cmd);
    thread::scope(|scope| {
        let read = scope.spawn(move || read_output(&mut reader, echo));
        loop {
            if let Some(status) = child.try_wait()? {
                let output = read.join().expect("lecture de la sortie")?;
                return Ok(Captured::Finished(
                    String::from_utf8_lossy(&output).into_owned(),
                    status,
                ));
            }
            if let Some(&failed) = stop.get() {
                kill_tree(child.id())?;
                child.wait()?;
                // Tous les processus lancés sont morts : le tube est
                // fermé, la lecture finit.
                let _ = read.join();
                return Ok(Captured::Interrupted(failed));
            }
            thread::sleep(Duration::from_millis(50));
        }
    })
}

/// Octets de sortie gardés au plus par étape ; au-delà, la suite est
/// encore recopiée (au fil de l'eau) mais plus gardée, et une ligne le dit
/// à la fin de ce qui est gardé (les résultats attendus d'après manquent).
pub const MAX_OUTPUT_BYTES: usize = 64 << 20;

/// Dernière ligne d'une sortie tronquée : une étape tronquée échoue.
const TRUNCATED: &str = "(sortie tronquée : plus de 64 Mio)";

/// Lit `reader` jusqu'au bout ; `echo` : recopie chaque morceau lu sur la
/// sortie standard. Garde [`MAX_OUTPUT_BYTES`] au plus.
fn read_output(reader: &mut impl Read, echo: bool) -> io::Result<Vec<u8>> {
    use std::io::Write;
    let mut output = Vec::new();
    let mut truncated = false;
    let mut chunk = [0u8; 8192];
    loop {
        let n = match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        };
        let data = &chunk[..n];
        if echo {
            let mut out = io::stdout().lock();
            out.write_all(data)?;
            out.flush()?;
        }
        let room = MAX_OUTPUT_BYTES.saturating_sub(output.len());
        truncated |= n > room;
        output.extend_from_slice(&data[..n.min(room)]);
    }
    if truncated {
        output.push(b'\n');
        output.extend_from_slice(TRUNCATED.as_bytes());
        output.push(b'\n');
    }
    Ok(output)
}

/// Exécute les étapes par groupes (`lanes`), les groupes en même temps,
/// chaque groupe arrêté à sa première étape en échec ; si l'une lance
/// QEMU, les variables `GALET_*` sont validées avant toute étape. Le
/// premier groupe s'affiche au fil de l'eau ; la sortie des autres (Miri)
/// est recueillie et affichée d'un bloc après lui, encadrée de
/// `==> <étape> : <commande>` et `==> <étape> : <durée>`. Une étape sautée
/// ou pas lancée le dit. Le tableau `==> durées` (étapes exécutées, de la
/// plus coûteuse à la moins coûteuse, puis le temps écoulé de toute la
/// commande) vient ensuite, puis les échecs, un par ligne.
fn run_steps(steps: &[Step], present: Present) -> ExitCode {
    if launches_qemu(steps)
        && let Err(err) = crate::env::process_qemu_settings(true)
    {
        eprintln!("erreur : {err}");
        return ExitCode::FAILURE;
    }
    let start = Instant::now();
    let lanes = lanes(steps);
    let lane_steps =
        |lane: &Vec<usize>| -> Vec<&Step> { lane.iter().map(|&i| &steps[i]).collect() };
    // Nom de la première étape en échec du groupe affiché au fil de l'eau.
    let stop = &OnceLock::new();
    let results: Vec<(Vec<usize>, Vec<Outcome>)> = thread::scope(|scope| {
        let background: Vec<_> = lanes
            .iter()
            .skip(1)
            .map(|lane| {
                let lane_steps = lane_steps(lane);
                (
                    lane,
                    scope.spawn(move || run_lane(&lane_steps, present, false, stop)),
                )
            })
            .collect();
        let mut results = Vec::new();
        if let Some(first) = lanes.first() {
            results.push((
                first.clone(),
                run_lane(&lane_steps(first), present, true, stop),
            ));
        }
        for (lane, handle) in background {
            let outcomes = handle.join().expect("groupe d'étapes");
            for (&i, outcome) in lane.iter().zip(&outcomes) {
                print_outcome(&steps[i], outcome, true);
            }
            results.push((lane.clone(), outcomes));
        }
        results
    });
    let mut durations: Vec<(&str, Duration)> = Vec::new();
    let mut failures = Vec::new();
    for (lane, outcomes) in &results {
        for (&i, outcome) in lane.iter().zip(outcomes) {
            if let Outcome::Ran {
                elapsed, failure, ..
            } = outcome
            {
                durations.push((steps[i].name, *elapsed));
                failures.extend(failure.clone());
            }
        }
    }
    for line in timing::table(&durations, start.elapsed()) {
        println!("{line}");
    }
    for failure in &failures {
        eprintln!("{failure}");
    }
    if failures.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lane_names(steps: &[Step]) -> Vec<Vec<&'static str>> {
        lanes(steps)
            .iter()
            .map(|lane| lane.iter().map(|&i| steps[i].name).collect())
            .collect()
    }

    #[test]
    fn each_miri_crate_runs_beside_the_other_steps_which_keep_their_order() {
        let dirs = ["elf".to_string(), "heap".to_string()];
        let all = steps(&dirs, Path::new("/w/target"));
        assert_eq!(
            lane_names(&all),
            [
                vec![
                    "fmt",
                    "clippy-host",
                    "test-host",
                    "no-c",
                    "clippy-boot",
                    "clippy-boot-all",
                    "clippy-testos",
                    "clippy-testos-all",
                    "size-boot",
                    "qemu-test",
                    "qemu-test-tcg"
                ],
                vec!["miri-elf"],
                vec!["miri-heap"],
            ]
        );
    }

    #[test]
    fn without_miri_there_is_a_single_lane() {
        assert_eq!(lane_names(&steps(&[], Path::new("/t"))[..1]), [["fmt"]]);
        assert!(lanes(&[]).is_empty());
        let only_miri = miri_steps(&["galet-elf".to_string()], Path::new("/t"));
        assert_eq!(lane_names(&only_miri), [["miri-elf"]]);
    }

    /// Étape factice : `sh -c <script>`.
    fn sh_step(name: &'static str, script: &str) -> Step {
        Step {
            name,
            program: "sh",
            args: vec!["-c".to_string(), script.to_string()],
            needs_libs: false,
            expects: Expect::Nothing,
        }
    }

    const PRESENT: Present = Present { libs: true };

    #[test]
    fn a_lane_keeps_each_output_whole_stdout_and_stderr_in_order() {
        let step = sh_step("a", "echo un; echo deux >&2; echo trois");
        let outcomes = run_lane(&[&step], PRESENT, false, &OnceLock::new());
        let [
            Outcome::Ran {
                output, failure, ..
            },
        ] = outcomes.as_slice()
        else {
            panic!("{outcomes:?}")
        };
        assert_eq!(output, "un\ndeux\ntrois\n");
        assert_eq!(*failure, None);
    }

    #[test]
    fn a_live_lane_also_keeps_its_output_and_sees_failures() {
        // Sortie affichée au fil de l'eau, et gardée pour les résultats
        // attendus.
        let (ok, bad) = (
            sh_step("ok", "echo un"),
            sh_step("bad", "echo deux; exit 2"),
        );
        let outcomes = run_lane(&[&ok, &bad], PRESENT, true, &OnceLock::new());
        let [
            Outcome::Ran {
                output: first,
                failure: None,
                ..
            },
            Outcome::Ran {
                output: second,
                failure: Some(failure),
                ..
            },
        ] = outcomes.as_slice()
        else {
            panic!("{outcomes:?}")
        };
        assert_eq!((first.as_str(), second.as_str()), ("un\n", "deux\n"));
        assert!(failure.contains("étape bad en échec"), "{failure}");
    }

    #[test]
    fn a_failure_in_the_live_lane_is_announced_to_the_other_lanes() {
        let stop = OnceLock::new();
        let (ok, bad) = (sh_step("ok", "true"), sh_step("bad", "exit 2"));
        run_lane(&[&ok, &bad], PRESENT, true, &stop);
        assert_eq!(stop.get(), Some(&"bad"));
        // Un échec dans un groupe recueilli n'arrête personne : en
        // séquence, Miri venait en dernier, après toutes les autres étapes.
        let stop = OnceLock::new();
        run_lane(&[&bad], PRESENT, false, &stop);
        assert_eq!(stop.get(), None);
    }

    #[test]
    fn a_step_that_succeeds_without_its_expected_results_fails() {
        for live in [false, true] {
            let silent = Step {
                expects: Expect::Lines(&["galet.efi : "]),
                ..sh_step("size-boot", "echo rien")
            };
            let after = sh_step("after", "true");
            let outcomes = run_lane(&[&silent, &after], PRESENT, live, &OnceLock::new());
            let Outcome::Ran { failure, .. } = &outcomes[0] else {
                panic!("{outcomes:?}")
            };
            let failure = failure.as_deref().unwrap();
            assert!(failure.contains("résultats manquants"), "{failure}");
            assert!(failure.contains("galet.efi : "), "{failure}");
            assert_eq!(outcomes[1], Outcome::NotRun("size-boot"));
        }
    }

    #[test]
    fn missing_results_are_named() {
        use Expect::*;
        assert_eq!(missing_results(Nothing, ""), None);
        assert!(missing_results(Finished, "Compiling x\n").is_some());
        // Couleurs de cargo ôtées, blancs de tête aussi.
        assert_eq!(
            missing_results(Finished, "\u{1b}[1m\u{1b}[92m    Finished\u{1b}[0m `dev`\n"),
            None
        );
        let two_ok = "     Running unittests src/lib.rs (a)\ntest result: ok. 3 passed\n   Doc-tests x\ntest result: ok. 0 passed\n";
        assert_eq!(missing_results(EveryTestBinary, two_ok), None);
        // Un exécutable sans son résultat (arrêté, ou sortie perdue).
        let lost = "     Running unittests src/lib.rs (a)\n     Running tests/b.rs (b)\ntest result: ok. 1 passed\n";
        assert!(
            missing_results(EveryTestBinary, lost)
                .unwrap()
                .contains("1 « test result")
        );
        assert!(missing_results(EveryTestBinary, "").is_some());
        assert!(
            missing_results(Lines(&["a : ", "b : "]), "a : 1\n")
                .unwrap()
                .contains("b : ")
        );
        assert_eq!(missing_results(Lines(&["a : "]), "  a : 1\n"), None);
        let run =
            "2 scénarios, 8 à la fois au plus\nscénario x ... ok (1 s)\nscénario y ... ok (2 s)\n";
        assert_eq!(missing_results(EveryScenario, run), None);
        let short = "2 scénarios, 8 à la fois au plus\nscénario x ... ok (1 s)\n";
        assert!(
            missing_results(EveryScenario, short)
                .unwrap()
                .contains("1 scénario(s) réussi(s) sur 2")
        );
        assert!(missing_results(EveryScenario, "").is_some());
        assert!(missing_results(EveryScenario, "0 scénario, 1 à la fois au plus\n").is_some());
        // Une sortie tronquée échoue, quoi qu'elle contienne.
        let cut = format!("a : 1\n{TRUNCATED}\n");
        assert!(missing_results(Lines(&["a : "]), &cut).is_some());
    }

    #[test]
    fn the_output_kept_is_bounded() {
        let big = vec![b'x'; MAX_OUTPUT_BYTES + 10];
        let kept = read_output(&mut big.as_slice(), false).unwrap();
        assert!(kept.len() < MAX_OUTPUT_BYTES + 64);
        let text = String::from_utf8_lossy(&kept);
        assert!(missing_results(Expect::Nothing, &text).is_some());
    }

    #[test]
    fn every_step_but_fmt_expects_results() {
        for s in steps(&["elf".to_string()], Path::new("/w/target")) {
            assert_eq!(s.expects == Expect::Nothing, s.name == "fmt", "{}", s.name);
        }
    }

    #[test]
    fn the_parent_is_read_after_the_command_name_whatever_it_contains() {
        assert_eq!(parent_of("42 (cargo) S 7 42 42 0"), Some(7));
        // Le nom peut contenir espaces et parenthèses.
        assert_eq!(parent_of("43 (a) b (c)) R 12 1 1"), Some(12));
        assert_eq!(parent_of(""), None);
        assert_eq!(parent_of("44 (x) S"), None);
    }

    #[test]
    fn descendants_are_found_at_every_depth_and_nothing_else() {
        // (processus, parent)
        let table = [(2, 1), (3, 2), (4, 3), (5, 1), (6, 4), (7, 99)];
        let mut found = descendants(&table, 2);
        found.sort_unstable();
        assert_eq!(found, [3, 4, 6]);
        assert!(descendants(&table, 6).is_empty());
    }

    #[test]
    fn a_captured_lane_is_interrupted_with_all_it_started() {
        // `sleep` est un enfant du shell et garde la sortie ouverte : la
        // lecture ne finit vite que si tout le groupe de processus meurt.
        let stop = OnceLock::new();
        let (long, after) = (sh_step("long", "sleep 30 & wait"), sh_step("after", "true"));
        let start = Instant::now();
        let outcomes = thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(300));
                stop.set("fmt").unwrap();
            });
            run_lane(&[&long, &after], PRESENT, false, &stop)
        });
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{:?}",
            start.elapsed()
        );
        assert_eq!(
            outcomes,
            [Outcome::Interrupted("fmt"), Outcome::NotRun("fmt")]
        );
    }

    #[test]
    fn a_captured_lane_starts_nothing_after_a_failure_elsewhere() {
        let stop = OnceLock::new();
        stop.set("fmt").unwrap();
        let step = sh_step("a", "true");
        assert_eq!(
            run_lane(&[&step], PRESENT, false, &stop),
            [Outcome::NotRun("fmt")]
        );
    }

    #[test]
    fn a_lane_stops_at_its_first_failure_and_says_what_did_not_run() {
        let (ok, bad, after) = (
            sh_step("ok", "true"),
            sh_step("bad", "echo raison; exit 3"),
            sh_step("after", "true"),
        );
        let outcomes = run_lane(&[&ok, &bad, &after], PRESENT, false, &OnceLock::new());
        assert!(matches!(&outcomes[0], Outcome::Ran { failure: None, .. }));
        let Outcome::Ran {
            output, failure, ..
        } = &outcomes[1]
        else {
            panic!("{outcomes:?}")
        };
        assert_eq!(output, "raison\n");
        assert!(failure.as_deref().unwrap().contains("étape bad en échec"));
        assert_eq!(outcomes[2], Outcome::NotRun("bad"));
    }

    #[test]
    fn a_skipped_step_does_not_stop_its_lane() {
        let miri = Step {
            needs_libs: true,
            ..sh_step("miri", "exit 1")
        };
        let after = sh_step("after", "true");
        let none = Present { libs: false };
        let outcomes = run_lane(&[&miri, &after], none, false, &OnceLock::new());
        assert_eq!(outcomes[0], Outcome::Skipped("aucune crate dans lib/"));
        assert!(matches!(&outcomes[1], Outcome::Ran { failure: None, .. }));
    }

    #[test]
    fn a_step_that_cannot_start_fails_its_lane() {
        let missing = Step {
            program: "galet-programme-absent",
            ..sh_step("absent", "")
        };
        let outcomes = run_lane(&[&missing], PRESENT, false, &OnceLock::new());
        let Outcome::Ran { failure, .. } = &outcomes[0] else {
            panic!("{outcomes:?}")
        };
        assert!(failure.as_deref().unwrap().contains("lancement impossible"));
    }

    /// Audit 6.2.1 : les variantes d'essai que la suite ne compile pas
    /// (banc de Basalte) sont compilées ensemble par clippy.
    #[test]
    fn the_targets_are_also_linted_with_every_feature() {
        for s in steps(&[], Path::new("/w/target")) {
            let args = s.args.join(" ");
            assert_eq!(
                args.contains("--all-features"),
                s.name.ends_with("-all"),
                "{}: {args}",
                s.name
            );
        }
    }

    #[test]
    fn check_runs_fmt_clippy_tests_then_miri_in_order() {
        let names: Vec<_> = steps(&[], Path::new("/w/target"))
            .iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(
            names,
            [
                "fmt",
                "clippy-host",
                "test-host",
                "no-c",
                "miri",
                "clippy-boot",
                "clippy-boot-all",
                "clippy-testos",
                "clippy-testos-all",
                "size-boot",
                "qemu-test",
                "qemu-test-tcg"
            ]
        );
    }

    #[test]
    fn every_cargo_step_but_fmt_is_locked_and_names_the_target_directory() {
        for s in steps(&["elf".to_string()], Path::new("/w/target")) {
            let args = s.args.join(" ");
            if s.name == "fmt" {
                // `cargo fmt` ne compile rien : ni l'un ni l'autre n'existe.
                assert!(!args.contains("--locked"), "{args}");
                continue;
            }
            assert!(
                args.contains("--locked --target-dir /w/target"),
                "{}: {args}",
                s.name
            );
            // Avant `--` (arguments de cargo, pas du programme lancé).
            let cargo_part = args.split(" -- ").next().unwrap();
            assert!(cargo_part.contains("--locked"), "{}: {args}", s.name);
        }
    }

    #[test]
    fn a_root_command_runs_in_the_workspace_root() {
        let cmd = root_command("cargo");
        assert_eq!(cmd.get_current_dir(), Some(workspace_root().as_path()));
        assert_eq!(cmd.get_program(), "cargo");
    }

    #[test]
    fn every_step_runs_in_the_workspace_root() {
        // Lancé depuis un sous-dossier, `cargo test` ne viserait que son paquet.
        for step in steps(&["elf".to_string()], Path::new("/w/target")) {
            let cmd = step_command(&step);
            assert_eq!(
                cmd.get_current_dir(),
                Some(workspace_root().as_path()),
                "{}",
                step.name
            );
            let args: Vec<_> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
            assert_eq!(args, step.args, "{}", step.name);
        }
    }

    /// Workflow d'intégration continue, relatif à la racine. Il installe le
    /// nightly de Miri sous la variable `MIRI_TOOLCHAIN`.
    const CI_WORKFLOW: &str = ".github/workflows/ci.yml";

    #[test]
    fn the_ci_workflow_installs_the_miri_nightly_of_xtask() {
        // Le workflow répète le nom du nightly : il doit rester celui-ci.
        let path = workspace_root().join(CI_WORKFLOW);
        let workflow = fs::read_to_string(&path).unwrap();
        let line = format!("MIRI_TOOLCHAIN: {MIRI_TOOLCHAIN}\n");
        assert_eq!(
            workflow.matches(&line).count(),
            1,
            "{} doit définir une fois {line}",
            path.display()
        );
        // Aucun autre nightly nommé ailleurs dans le fichier.
        assert_eq!(
            workflow.matches("nightly-").count(),
            1,
            "{}",
            path.display()
        );
    }

    #[test]
    fn the_ci_workflow_runs_every_step_of_check() {
        // La CI répartit les étapes de `check` entre plusieurs travaux (les
        // scénarios QEMU seuls sur leur machine) : chacune y est lancée par
        // `xtask step`, avec ses résultats attendus, dossier cible `target`.
        let root = workspace_root();
        let workflow = fs::read_to_string(root.join(CI_WORKFLOW)).unwrap();
        let lib_dirs = lib_crates(&root.join("lib"));
        let all = steps(&lib_dirs, Path::new("target"));
        assert!(all.iter().any(|s| s.name == "qemu-test"));
        assert!(all.iter().any(|s| s.name == "no-c"));
        for step in all {
            let command = format!(
                "cargo run --locked --target-dir target -p xtask -- step {}\n",
                step.name
            );
            let command_closed = command.replace('\n', " </dev/null\n");
            assert!(
                workflow.contains(&command) || workflow.contains(&command_closed),
                "{CI_WORKFLOW} : étape {} absente ({command})",
                step.name
            );
        }
    }

    #[test]
    fn miri_is_the_only_step_using_nightly() {
        for s in steps(&["elf".to_string()], Path::new("/w/target")) {
            let nightly = s.args.iter().any(|a| a.starts_with("+nightly"));
            assert_eq!(nightly, s.name.starts_with("miri"), "{}", s.name);
        }
    }

    #[test]
    fn without_lib_crates_a_single_miri_step_says_it_is_skipped() {
        let miri = miri_steps(&[], Path::new("/w/target"));
        assert_eq!(miri.len(), 1);
        assert_eq!(miri[0].name, "miri");
        assert!(miri[0].needs_libs);
    }
}
