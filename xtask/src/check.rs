//! Commande `check` : formatage, lints, tests, puis Miri.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus, Stdio};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

use crate::changed::Plan;
use crate::timing;

/// Nightly figé, utilisé uniquement pour Miri (voir `docs/dependencies.md`).
pub const MIRI_TOOLCHAIN: &str = "nightly-2026-12-06";

/// Nom du paquet Cargo d'une crate `lib/<dir>` : `basalte-<dir>`.
fn package_name(dir: &str) -> String {
    format!("basalte-{dir}")
}

/// Une étape de vérification : un programme et ses arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub name: &'static str,
    pub program: &'static str,
    pub args: Vec<String>,
    /// Étape sautée tant qu'il n'existe aucune crate `lib/*`.
    pub needs_libs: bool,
    /// Étape sautée quand `docs/manual/` n'existe pas.
    pub needs_manual: bool,
}

/// Ce qui existe dans le dépôt, dont dépendent certaines étapes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Present {
    /// Au moins une crate `lib/*`.
    pub libs: bool,
    /// Le dossier `docs/manual/`.
    pub manual: bool,
}

/// Raison de sauter `step`, ou `None` pour l'exécuter.
pub fn skip_reason(step: &Step, present: Present) -> Option<&'static str> {
    if step.needs_libs && !present.libs {
        Some("aucune crate dans lib/")
    } else if step.needs_manual && !present.manual {
        Some("pas de docs/manual/")
    } else {
        None
    }
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| (*a).to_string()).collect()
}

/// Crates binaires présentes dans l'espace de travail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Binaries {
    /// Les crates `kernel/` et `boot/` existent.
    pub kernel_and_boot: bool,
    /// La crate `test/testos/` existe.
    pub testos: bool,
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

/// `cargo clippy --locked --target-dir <dir> -p <package> [--features
/// <features>] --target <target> -- -D warnings`.
fn clippy_target(
    name: &'static str,
    packages: &[&str],
    features: &[&str],
    target: &str,
    target_dir: &Path,
) -> Step {
    let mut tail: Vec<&str> = packages.iter().flat_map(|p| ["-p", p]).collect();
    tail.extend(features.iter().flat_map(|f| ["--features", f]));
    tail.extend(["--target", target, "--", "-D", "warnings"]);
    Step {
        name,
        program: "cargo",
        args: cargo_args(&["clippy"], target_dir, &tail),
        needs_libs: false,
        needs_manual: false,
    }
}

/// Étape lancée sans condition sur ce qui existe dans le dépôt.
fn plain_step(name: &'static str, args: Vec<String>) -> Step {
    Step {
        name,
        program: "cargo",
        args,
        needs_libs: false,
        needs_manual: false,
    }
}

/// `-p <package>` pour chaque paquet.
fn package_args(packages: &[String]) -> Vec<String> {
    packages
        .iter()
        .flat_map(|p| ["-p".to_string(), p.clone()])
        .collect()
}

fn fmt_step() -> Step {
    plain_step("fmt", strings(&["fmt", "--all", "--check"]))
}

/// Clippy sur l'hôte : tout l'espace de travail si `packages` est vide,
/// sinon ces seuls paquets.
fn clippy_host_step(packages: &[String], target_dir: &Path) -> Step {
    let mut rest = if packages.is_empty() {
        strings(&["--workspace"])
    } else {
        package_args(packages)
    };
    rest.extend(strings(&["--all-targets", "--", "-D", "warnings"]));
    let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
    plain_step("clippy-host", cargo_args(&["clippy"], target_dir, &rest))
}

/// Tests sur l'hôte : les membres par défaut si `packages` est vide, sinon
/// ces seuls paquets.
fn test_host_step(packages: &[String], target_dir: &Path) -> Step {
    let mut args = cargo_args(&["test"], target_dir, &[]);
    args.extend(package_args(packages));
    plain_step("test-host", args)
}

fn docs_step(target_dir: &Path) -> Step {
    Step {
        needs_manual: true,
        ..plain_step(
            "docs",
            cargo_args(&["run"], target_dir, &["-p", "xtask", "--", "docs"]),
        )
    }
}

/// Test assez long sous Miri pour avoir sa propre étape : `dir` est le
/// dossier de sa bibliothèque dans `lib/`, `test` son chemin complet pour
/// libtest (`<module>::tests::<nom>`, dans `src/<module>.rs`), `label` le
/// suffixe de son étape.
pub struct MiriAlone {
    pub dir: &'static str,
    pub test: &'static str,
    pub label: &'static str,
}

/// Tests exécutés seuls sous Miri. Mesuré : sous Miri, ce test de
/// `basalte-paging` prend à lui seul 19,2 s et les 97 autres 17,5 s ;
/// ensemble, 36,6 s, l'étape Miri la plus longue de `check`. Les quatre de
/// `basalte-cap` (0.4.46) : mesurés seuls et en série, 108, 89, 73 et 56 s
/// sur environ 830 s pour le paquet ; l'étape `miri-cap` était la plus
/// longue de `check` (555 à 575 s). Le test aléatoire de l'attente par
/// adresse (0.4.50) : 33 s seul ; avec lui, `miri-cap` passait de 287 à
/// 350 s.
pub const MIRI_ALONE: &[MiriAlone] = &[
    MiriAlone {
        dir: "paging",
        test: "physmap::tests::the_walk_decides_like_a_walk_over_every_block",
        label: "walk",
    },
    MiriAlone {
        dir: "cap",
        test: "tests::protect_and_unmap_touch_at_most_512_entries_per_call_and_say_how_far",
        label: "protect",
    },
    MiriAlone {
        dir: "cap",
        test: "tests::a_deep_chain_of_processes_dies_without_recursion",
        label: "chain",
    },
    MiriAlone {
        dir: "cap",
        test: "tests::random_handle_operations_keep_every_list_consistent",
        label: "random",
    },
    MiriAlone {
        dir: "cap",
        test: "tests::a_long_sparse_range_walks_at_most_512_tables_per_call",
        label: "sparse",
    },
    MiriAlone {
        dir: "cap",
        test: "tests::interleaved_bucket_walks_keep_one_sorted_key_per_address_and_arrival_order",
        label: "futex",
    },
    MiriAlone {
        dir: "cap",
        test: "tests::object_destroy_empties_at_most_a_step_of_handles_and_the_work_list_the_rest",
        label: "destroy",
    },
    MiriAlone {
        dir: "cap",
        test: "tests::destroying_a_process_with_many_handles_kills_it_at_once_and_revokes_by_steps",
        label: "revoke",
    },
    MiriAlone {
        dir: "cap",
        test: "tests::random_interleavings_keep_notifications_waits_and_the_wheel_consistent",
        label: "interleave",
    },
    MiriAlone {
        dir: "cap",
        test: "tests::random_interleavings_with_a_crowd_keep_held_bits_moving_to_live_waiters",
        label: "crowd",
    },
    MiriAlone {
        dir: "cap",
        test: "tests::messages::random_exchanges_keep_queues_reply_slots_and_the_wheel_consistent",
        label: "exchange",
    },
    MiriAlone {
        dir: "cap",
        test: "tests::messages::the_fast_path_leaves_every_state_as_the_slow_path_does",
        label: "fastpath",
    },
];

/// Étapes Miri : une par paquet, `miri-<dossier>` (`basalte-` ôté), chacune
/// dans son propre groupe (`lanes`) ; sans paquet, une seule étape `miri`,
/// sautée faute de crate dans `lib/`. Miri exécute les tests d'un paquet
/// sur un seul cœur : un paquet par processus, les paquets en même temps,
/// et la durée de Miri est celle du paquet le plus long. Un test de
/// [`MIRI_ALONE`] a en plus sa propre étape, `miri-<dossier>-<label>`
/// (`-- --exact <test>`), et l'étape du paquet l'écarte
/// (`-- --exact --skip <test>`) : chaque test tourne une fois.
fn miri_steps(packages: &[String], target_dir: &Path) -> Vec<Step> {
    if packages.is_empty() {
        return vec![miri_step("miri", &[], &[], target_dir)];
    }
    // Quelques noms d'étapes, pour la durée de la commande.
    let leak = |name: String| -> &'static str { name.leak() };
    let mut steps = Vec::new();
    for package in packages {
        let dir = package.strip_prefix("basalte-").unwrap_or(package);
        let package = std::slice::from_ref(package);
        let alone: Vec<&MiriAlone> = MIRI_ALONE.iter().filter(|a| a.dir == dir).collect();
        let mut filter = Vec::new();
        if !alone.is_empty() {
            filter.push("--exact");
            for a in &alone {
                filter.extend(["--skip", a.test]);
            }
        }
        steps.push(miri_step(
            leak(format!("miri-{dir}")),
            package,
            &filter,
            target_dir,
        ));
        for a in alone {
            steps.push(miri_step(
                leak(format!("miri-{dir}-{}", a.label)),
                package,
                &["--exact", a.test],
                target_dir,
            ));
        }
    }
    steps
}

/// Étape Miri `name` sur `packages`, avec `filter` passé à libtest
/// (après `--`) s'il n'est pas vide.
fn miri_step(name: &'static str, packages: &[String], filter: &[&str], target_dir: &Path) -> Step {
    let mut args = cargo_args(
        &[&format!("+{MIRI_TOOLCHAIN}"), "miri", "test"],
        target_dir,
        &[],
    );
    args.extend(package_args(packages));
    if !filter.is_empty() {
        args.push("--".to_string());
        args.extend(strings(filter));
    }
    Step {
        needs_libs: true,
        ..plain_step(name, args)
    }
}

fn clippy_kernel_step(target_dir: &Path) -> Step {
    clippy_target(
        "clippy-kernel",
        &[
            crate::changed::KERNEL,
            crate::changed::USER_SYS,
            crate::changed::USER_INIT,
            crate::changed::USER_DIST_INIT,
        ],
        // Le module des mesures n'existe qu'avec `bench`, inerte sinon.
        &["basalte-kernel/bench"],
        "x86_64-unknown-none",
        target_dir,
    )
}

fn clippy_boot_step(target_dir: &Path) -> Step {
    clippy_target(
        "clippy-boot",
        &[crate::changed::BOOT],
        &[],
        "x86_64-unknown-uefi",
        target_dir,
    )
}

fn clippy_testos_step(target_dir: &Path) -> Step {
    clippy_target(
        "clippy-testos",
        &[crate::changed::TESTOS],
        &[],
        "x86_64-unknown-uefi",
        target_dir,
    )
}

fn qemu_step(target_dir: &Path) -> Step {
    plain_step(
        "qemu-test",
        cargo_args(&["run"], target_dir, &["-p", "xtask", "--", "test"]),
    )
}

/// Étapes dans l'ordre d'exécution, en fonction des dossiers `lib/<dir>`
/// existants. Les étapes Miri et `docs` sont toujours présentes ; `run`
/// saute la première s'il n'y a aucune crate de bibliothèque, la seconde
/// s'il n'y a pas de manuel (`skip_reason`).
///
/// Les étapes `clippy-kernel`, `clippy-boot` et `qemu-test` ne sont présentes
/// que si les crates `kernel/` et `boot/` existent ; `clippy-testos` que si
/// `test/testos/` existe. Toutes sauf `fmt` passent `--locked` et
/// `--target-dir <target_dir>` à cargo.
pub fn steps(lib_dirs: &[String], binaries: Binaries, target_dir: &Path) -> Vec<Step> {
    let libs: Vec<String> = lib_dirs.iter().map(|d| package_name(d)).collect();
    let mut steps = vec![
        fmt_step(),
        clippy_host_step(&[], target_dir),
        test_host_step(&[], target_dir),
        docs_step(target_dir),
    ];
    steps.extend(miri_steps(&libs, target_dir));
    if binaries.kernel_and_boot {
        steps.push(clippy_kernel_step(target_dir));
        steps.push(clippy_boot_step(target_dir));
    }
    if binaries.testos {
        steps.push(clippy_testos_step(target_dir));
    }
    if binaries.kernel_and_boot {
        steps.push(qemu_step(target_dir));
    }
    steps
}

/// Étapes de `check --changed` pour `plan`, dans l'ordre de [`steps`] :
/// toutes celles de `check` si le plan touche tout ; sinon `fmt`, puis
/// clippy et les tests de l'hôte et Miri limités aux paquets du plan, la
/// vérification du manuel, les clippy des cibles et les scénarios QEMU que
/// le plan demande (et dont les crates existent).
pub fn changed_steps(
    plan: &Plan,
    lib_dirs: &[String],
    binaries: Binaries,
    target_dir: &Path,
) -> Vec<Step> {
    if plan.everything.is_some() {
        return steps(lib_dirs, binaries, target_dir);
    }
    let mut steps = vec![fmt_step()];
    if !plan.host.is_empty() {
        steps.push(clippy_host_step(&plan.host, target_dir));
        steps.push(test_host_step(&plan.host, target_dir));
    }
    if plan.docs {
        steps.push(docs_step(target_dir));
    }
    if !plan.miri.is_empty() {
        steps.extend(miri_steps(&plan.miri, target_dir));
    }
    let kernel_and_boot = binaries.kernel_and_boot;
    if plan.clippy_kernel && kernel_and_boot {
        steps.push(clippy_kernel_step(target_dir));
    }
    if plan.clippy_boot && kernel_and_boot {
        steps.push(clippy_boot_step(target_dir));
    }
    if plan.clippy_testos && binaries.testos {
        steps.push(clippy_testos_step(target_dir));
    }
    if plan.qemu && kernel_and_boot {
        steps.push(qemu_step(target_dir));
    }
    steps
}

/// Ce que demande `cargo xtask check` d'après ses arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    /// `check` : toutes les étapes, la porte avant chaque commit.
    Full,
    /// `check --changed [<git-ref>]` : les étapes que touchent les fichiers
    /// modifiés depuis cette référence (`HEAD` par défaut).
    Changed(String),
}

/// Mode de `check <args>` ; une référence ne peut pas commencer par `-`
/// (elle serait prise pour une option de git).
pub fn mode(args: &[String]) -> Result<Mode, String> {
    match args {
        [] => Ok(Mode::Full),
        [flag] if flag == "--changed" => Ok(Mode::Changed("HEAD".to_string())),
        [flag, reference] if flag == "--changed" && !reference.starts_with('-') => {
            Ok(Mode::Changed(reference.clone()))
        }
        _ => Err(format!(
            "arguments de check refusés : {args:?} (usage : cargo xtask check \
             [--changed [<git-ref>]])"
        )),
    }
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

/// Dernière ligne de `check --changed`.
pub const CHANGED_REMINDER: &str =
    "rappel : --changed est une boucle rapide ; avant chaque commit, `cargo xtask check` complet";

/// `check <args>` : toutes les étapes, ou celles du plan de `--changed`
/// (affiché d'abord, puis suivi de [`CHANGED_REMINDER`]).
pub fn run(args: &[String]) -> ExitCode {
    let mode = match mode(args) {
        Ok(mode) => mode,
        Err(err) => {
            eprintln!("erreur : {err}");
            return ExitCode::FAILURE;
        }
    };
    let root = workspace_root();
    let lib_dirs = lib_crates(&root.join("lib"));
    let binaries = Binaries {
        kernel_and_boot: root.join("kernel/Cargo.toml").is_file()
            && root.join("boot/Cargo.toml").is_file(),
        testos: root.join("test/testos/Cargo.toml").is_file(),
    };
    let present = Present {
        libs: !lib_dirs.is_empty(),
        manual: root.join(crate::docs::MANUAL_DIR).is_dir(),
    };
    let target_dir = crate::build::target_dir();
    match mode {
        Mode::Full => run_steps(&steps(&lib_dirs, binaries, &target_dir), present),
        Mode::Changed(reference) => {
            let plan = crate::changed::changed_files(&root, &reference).and_then(|changed| {
                let members = crate::changed::members(&root, &lib_dirs)?;
                let plan = crate::changed::plan(&changed, &members);
                for line in crate::changed::describe(&plan, changed.len()) {
                    println!("{line}");
                }
                Ok(plan)
            });
            let code = match plan {
                Ok(plan) => run_steps(
                    &changed_steps(&plan, &lib_dirs, binaries, &target_dir),
                    present,
                ),
                Err(err) => {
                    eprintln!("erreur : {err}");
                    ExitCode::FAILURE
                }
            };
            println!("{CHANGED_REMINDER}");
            code
        }
    }
}

/// Vrai si `steps` lance QEMU (étape `qemu-test`) : les variables
/// `BASALTE_*` sont alors validées avant la première étape, pas après des
/// minutes de compilation.
pub fn launches_qemu(steps: &[Step]) -> bool {
    steps.iter().any(|step| step.name == "qemu-test")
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
            let result = if live {
                step_command(step)
                    .status()
                    .map(|status| Captured::Finished(String::new(), status))
            } else {
                run_captured(step_command(step), stop)
            };
            let (output, failure) = match result {
                Ok(Captured::Interrupted(name)) => {
                    outcomes.push(Outcome::Interrupted(name));
                    failed = Some(name);
                    continue;
                }
                Ok(Captured::Finished(output, status)) if status.success() => (output, None),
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
fn run_captured(mut cmd: Command, stop: &OnceLock<&'static str>) -> io::Result<Captured> {
    let (mut reader, writer) = io::pipe()?;
    cmd.stdout(writer.try_clone()?).stderr(writer);
    let mut child = cmd.spawn()?;
    // Les extrémités d'écriture gardées par `cmd` doivent être fermées,
    // sinon la lecture n'atteindrait jamais la fin.
    drop(cmd);
    thread::scope(|scope| {
        let read = scope.spawn(move || {
            let mut output = Vec::new();
            reader.read_to_end(&mut output).map(|_| output)
        });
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

/// Exécute les étapes par groupes (`lanes`), les groupes en même temps,
/// chaque groupe arrêté à sa première étape en échec ; si l'une lance
/// QEMU, les variables `BASALTE_*` sont validées avant toute étape. Le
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

    const NONE: Binaries = Binaries {
        kernel_and_boot: false,
        testos: false,
    };
    const ALL: Binaries = Binaries {
        kernel_and_boot: true,
        testos: true,
    };

    fn names(binaries: Binaries) -> Vec<&'static str> {
        steps(&[], binaries, Path::new("/w/target"))
            .iter()
            .map(|s| s.name)
            .collect()
    }

    #[test]
    fn only_a_plan_with_the_qemu_step_validates_the_qemu_settings() {
        let target = Path::new("/w/target");
        assert!(launches_qemu(&steps(&[], ALL, target)));
        assert!(!launches_qemu(&steps(&[], NONE, target)));
        assert!(!launches_qemu(&[fmt_step()]));
    }

    fn lane_names(steps: &[Step]) -> Vec<Vec<&'static str>> {
        lanes(steps)
            .iter()
            .map(|lane| lane.iter().map(|&i| steps[i].name).collect())
            .collect()
    }

    #[test]
    fn each_miri_crate_runs_beside_the_other_steps_which_keep_their_order() {
        let dirs = ["elf".to_string(), "heap".to_string()];
        let all = steps(&dirs, ALL, Path::new("/w/target"));
        assert_eq!(
            lane_names(&all),
            [
                vec![
                    "fmt",
                    "clippy-host",
                    "test-host",
                    "docs",
                    "clippy-kernel",
                    "clippy-boot",
                    "clippy-testos",
                    "qemu-test"
                ],
                vec!["miri-elf"],
                vec!["miri-heap"],
            ]
        );
    }

    #[test]
    fn without_miri_there_is_a_single_lane() {
        assert_eq!(lane_names(&[fmt_step()]), [["fmt"]]);
        assert!(lanes(&[]).is_empty());
        let only_miri = miri_steps(&["basalte-elf".to_string()], Path::new("/t"));
        assert_eq!(lane_names(&only_miri), [["miri-elf"]]);
    }

    /// Étape factice : `sh -c <script>`.
    fn sh_step(name: &'static str, script: &str) -> Step {
        Step {
            name,
            program: "sh",
            args: vec!["-c".to_string(), script.to_string()],
            needs_libs: false,
            needs_manual: false,
        }
    }

    const PRESENT: Present = Present {
        libs: true,
        manual: true,
    };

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
    fn a_live_lane_keeps_no_output_but_still_sees_failures() {
        // Sortie affichée au fil de l'eau : rien à recueillir.
        let (ok, bad) = (sh_step("ok", "true"), sh_step("bad", "exit 2"));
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
        assert!(first.is_empty() && second.is_empty());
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
        let docs = Step {
            needs_manual: true,
            ..sh_step("docs", "exit 1")
        };
        let after = sh_step("after", "true");
        let none = Present {
            libs: false,
            manual: false,
        };
        let outcomes = run_lane(&[&docs, &after], none, false, &OnceLock::new());
        assert_eq!(outcomes[0], Outcome::Skipped("pas de docs/manual/"));
        assert!(matches!(&outcomes[1], Outcome::Ran { failure: None, .. }));
    }

    #[test]
    fn a_step_that_cannot_start_fails_its_lane() {
        let missing = Step {
            program: "basalte-programme-absent",
            ..sh_step("absent", "")
        };
        let outcomes = run_lane(&[&missing], PRESENT, false, &OnceLock::new());
        let Outcome::Ran { failure, .. } = &outcomes[0] else {
            panic!("{outcomes:?}")
        };
        assert!(failure.as_deref().unwrap().contains("lancement impossible"));
    }

    #[test]
    fn check_runs_fmt_clippy_tests_then_miri_in_order() {
        let names = names(NONE);
        assert_eq!(names, ["fmt", "clippy-host", "test-host", "docs", "miri"]);
    }

    #[test]
    fn check_adds_kernel_boot_and_qemu_steps_when_both_crates_exist() {
        let only_kernel_and_boot = Binaries {
            kernel_and_boot: true,
            testos: false,
        };
        assert_eq!(
            names(only_kernel_and_boot),
            [
                "fmt",
                "clippy-host",
                "test-host",
                "docs",
                "miri",
                "clippy-kernel",
                "clippy-boot",
                "qemu-test"
            ]
        );
    }

    #[test]
    fn check_adds_clippy_testos_after_clippy_boot_when_testos_exists() {
        assert_eq!(
            names(ALL),
            [
                "fmt",
                "clippy-host",
                "test-host",
                "docs",
                "miri",
                "clippy-kernel",
                "clippy-boot",
                "clippy-testos",
                "qemu-test"
            ]
        );
        let clippy = steps(&[], ALL, Path::new("/w/target"))
            .into_iter()
            .find(|s| s.name == "clippy-testos")
            .unwrap();
        assert_eq!(
            clippy.args.join(" "),
            "clippy --locked --target-dir /w/target -p basalte-testos --target x86_64-unknown-uefi \
             -- -D warnings"
        );
    }

    #[test]
    fn every_cargo_step_but_fmt_is_locked_and_names_the_target_directory() {
        for s in steps(&["elf".to_string()], ALL, Path::new("/w/target")) {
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
    fn the_docs_step_runs_the_xtask_docs_command_and_needs_the_manual() {
        let docs = steps(&[], NONE, Path::new("/w/target"))
            .into_iter()
            .find(|s| s.name == "docs")
            .unwrap();
        assert_eq!(
            docs.args.join(" "),
            "run --locked --target-dir /w/target -p xtask -- docs"
        );
        assert!(docs.needs_manual && !docs.needs_libs);
        let others = steps(&[], ALL, Path::new("/w/target"));
        assert!(others.iter().filter(|s| s.needs_manual).count() == 1);
    }

    #[test]
    fn a_step_is_skipped_only_when_what_it_needs_is_missing() {
        let all = steps(&[], ALL, Path::new("/w/target"));
        let by_name = |name: &str| all.iter().find(|s| s.name == name).unwrap().clone();
        let present = Present {
            libs: true,
            manual: true,
        };
        assert_eq!(skip_reason(&by_name("docs"), present), None);
        assert_eq!(skip_reason(&by_name("miri"), present), None);
        let none = Present {
            libs: false,
            manual: false,
        };
        assert!(
            skip_reason(&by_name("docs"), none)
                .unwrap()
                .contains("docs/manual")
        );
        assert!(
            skip_reason(&by_name("miri"), none)
                .unwrap()
                .contains("lib/")
        );
        assert_eq!(skip_reason(&by_name("fmt"), none), None);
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
        for step in steps(&["elf".to_string()], ALL, Path::new("/w/target")) {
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
        // scénarios QEMU seuls sur leur machine) : chacune doit y figurer
        // telle quelle, dossier cible `target`, nightly par sa variable.
        let root = workspace_root();
        let workflow = fs::read_to_string(root.join(CI_WORKFLOW)).unwrap();
        let lib_dirs = lib_crates(&root.join("lib"));
        let all = steps(&lib_dirs, ALL, Path::new("target"));
        assert!(all.iter().any(|s| s.name == "qemu-test"));
        for step in all {
            let command = format!("{} {}", step.program, step.args.join(" "))
                .replace(&format!("+{MIRI_TOOLCHAIN} "), "+$MIRI_TOOLCHAIN ");
            assert!(
                workflow.contains(&command),
                "{CI_WORKFLOW} : étape {} absente ({command})",
                step.name
            );
        }
    }

    #[test]
    fn miri_is_the_only_step_using_nightly() {
        for s in steps(&["elf".to_string()], ALL, Path::new("/w/target")) {
            let nightly = s.args.iter().any(|a| a.starts_with("+nightly"));
            assert_eq!(nightly, s.name.starts_with("miri"), "{}", s.name);
        }
    }

    fn strings_of(args: &[&str]) -> Vec<String> {
        strings(args)
    }

    #[test]
    fn check_arguments_choose_the_full_check_or_the_changed_files() {
        assert_eq!(mode(&[]), Ok(Mode::Full));
        assert_eq!(
            mode(&strings_of(&["--changed"])),
            Ok(Mode::Changed("HEAD".to_string()))
        );
        assert_eq!(
            mode(&strings_of(&["--changed", "main"])),
            Ok(Mode::Changed("main".to_string()))
        );
        for bad in [
            &["--fast"][..],
            &["main"],
            &["--changed", "--cached"],
            &["--changed", "main", "x"],
        ] {
            let err = mode(&strings_of(bad)).unwrap_err();
            assert!(err.contains("--changed"), "{err}");
        }
    }

    fn step_names(plan: &Plan) -> Vec<&'static str> {
        let libs = vec!["arch".to_string(), "uart16550".to_string()];
        changed_steps(plan, &libs, ALL, Path::new("/w/target"))
            .iter()
            .map(|s| s.name)
            .collect()
    }

    #[test]
    fn an_empty_plan_runs_fmt_only() {
        assert_eq!(step_names(&Plan::default()), ["fmt"]);
    }

    #[test]
    fn a_plan_touching_everything_is_the_full_check() {
        let plan = Plan {
            everything: Some("Cargo.lock".to_string()),
            ..Plan::default()
        };
        let libs = vec!["arch".to_string()];
        assert_eq!(
            changed_steps(&plan, &libs, ALL, Path::new("/w/target")),
            steps(&libs, ALL, Path::new("/w/target"))
        );
    }

    #[test]
    fn a_lib_plan_runs_its_packages_only_then_its_targets_and_qemu() {
        let plan = Plan {
            host: vec!["basalte-uart16550".to_string(), "xtask".to_string()],
            miri: vec!["basalte-uart16550".to_string()],
            clippy_kernel: true,
            qemu: true,
            ..Plan::default()
        };
        assert_eq!(
            step_names(&plan),
            [
                "fmt",
                "clippy-host",
                "test-host",
                "miri-uart16550",
                "clippy-kernel",
                "qemu-test"
            ]
        );
        let all = changed_steps(&plan, &[], ALL, Path::new("/w/target"));
        let args = |name: &str| all.iter().find(|s| s.name == name).unwrap().args.join(" ");
        assert_eq!(
            args("clippy-host"),
            "clippy --locked --target-dir /w/target -p basalte-uart16550 -p xtask \
             --all-targets -- -D warnings"
        );
        assert_eq!(
            args("test-host"),
            "test --locked --target-dir /w/target -p basalte-uart16550 -p xtask"
        );
        assert!(
            args("miri-uart16550")
                .ends_with("test --locked --target-dir /w/target -p basalte-uart16550")
        );
        assert_eq!(
            args("qemu-test"),
            "run --locked --target-dir /w/target -p xtask -- test"
        );
    }

    #[test]
    fn a_manual_plan_runs_fmt_and_docs() {
        let plan = Plan {
            docs: true,
            ..Plan::default()
        };
        assert_eq!(step_names(&plan), ["fmt", "docs"]);
    }

    #[test]
    fn target_lints_follow_the_plan_and_the_existing_crates() {
        let plan = Plan {
            clippy_boot: true,
            clippy_testos: true,
            qemu: true,
            ..Plan::default()
        };
        assert_eq!(
            step_names(&plan),
            ["fmt", "clippy-boot", "clippy-testos", "qemu-test"]
        );
        let none = changed_steps(&plan, &[], NONE, Path::new("/w/target"));
        assert_eq!(none.iter().map(|s| s.name).collect::<Vec<_>>(), ["fmt"]);
    }

    #[test]
    fn miri_runs_one_step_per_basalte_prefixed_package_of_each_lib_dir() {
        let dirs = vec!["elf".to_string(), "heap".to_string()];
        let miri: Vec<(&str, Vec<String>)> = steps(&dirs, NONE, Path::new("/w/target"))
            .into_iter()
            .filter(|s| s.name.starts_with("miri"))
            .map(|s| {
                let first = s.args.iter().position(|a| a == "-p").unwrap();
                (s.name, s.args[first..].to_vec())
            })
            .collect();
        assert_eq!(
            miri,
            [
                ("miri-elf", strings_of(&["-p", "basalte-elf"])),
                ("miri-heap", strings_of(&["-p", "basalte-heap"])),
            ]
        );
    }

    #[test]
    fn a_test_too_long_under_miri_runs_in_its_own_step() {
        let miri = miri_steps(&["basalte-paging".to_string()], Path::new("/w/target"));
        let tails: Vec<(&str, String)> = miri
            .iter()
            .map(|s| {
                let first = s.args.iter().position(|a| a == "-p").unwrap();
                (s.name, s.args[first..].join(" "))
            })
            .collect();
        let walk = "physmap::tests::the_walk_decides_like_a_walk_over_every_block";
        assert_eq!(
            tails,
            [
                (
                    "miri-paging",
                    format!("-p basalte-paging -- --exact --skip {walk}")
                ),
                (
                    "miri-paging-walk",
                    format!("-p basalte-paging -- --exact {walk}")
                ),
            ]
        );
        // Les autres paquets : une étape, tous leurs tests.
        let elf = miri_steps(&["basalte-elf".to_string()], Path::new("/w/target"));
        assert_eq!(elf.len(), 1);
        assert!(elf[0].args.ends_with(&strings_of(&["-p", "basalte-elf"])));
    }

    #[test]
    fn each_test_run_alone_under_miri_exists_where_it_is_said_to_be() {
        // Un test renommé ou déplacé ferait tourner une étape vide (et
        // l'autre, avec `--skip`, le reprendrait) : il est cherché dans son
        // fichier.
        for alone in MIRI_ALONE {
            // `<module>::tests::<nom>`, `tests::<nom>` pour un fichier
            // `tests.rs` à la racine du paquet (`basalte-cap`), ou
            // `tests::<sous-module>::<nom>` pour `tests/<sous-module>.rs`.
            let (module, name) = match alone.test.split("::").collect::<Vec<_>>()[..] {
                [module, "tests", name] => (module.to_string(), name),
                ["tests", name] => ("tests".to_string(), name),
                ["tests", sub, name] => (format!("tests/{sub}"), name),
                _ => panic!("{} : <module>::tests::<nom> attendu", alone.test),
            };
            let file = workspace_root()
                .join("lib")
                .join(alone.dir)
                .join("src")
                .join(format!("{module}.rs"));
            let source = fs::read_to_string(&file).unwrap();
            assert!(source.contains(&format!("fn {name}()")), "{}", alone.test);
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
