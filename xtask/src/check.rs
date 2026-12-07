//! Commande `check` : formatage, lints, tests, puis Miri.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use crate::changed::Plan;
use crate::timing;

/// Nightly figé, utilisé uniquement pour Miri (voir `docs/dependencies.md`).
pub const MIRI_TOOLCHAIN: &str = "nightly-2026-12-06";

/// Nom du paquet Cargo d'une crate `lib/<dir>` : `silex-<dir>`.
fn package_name(dir: &str) -> String {
    format!("silex-{dir}")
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

/// `cargo clippy --locked --target-dir <dir> -p <package> --target <target>
/// -- -D warnings`.
fn clippy_target(name: &'static str, package: &str, target: &str, target_dir: &Path) -> Step {
    Step {
        name,
        program: "cargo",
        args: cargo_args(
            &["clippy"],
            target_dir,
            &["-p", package, "--target", target, "--", "-D", "warnings"],
        ),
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

fn miri_step(packages: &[String], target_dir: &Path) -> Step {
    let mut args = cargo_args(
        &[&format!("+{MIRI_TOOLCHAIN}"), "miri", "test"],
        target_dir,
        &[],
    );
    args.extend(package_args(packages));
    Step {
        needs_libs: true,
        ..plain_step("miri", args)
    }
}

fn clippy_kernel_step(target_dir: &Path) -> Step {
    clippy_target(
        "clippy-kernel",
        crate::changed::KERNEL,
        "x86_64-unknown-none",
        target_dir,
    )
}

fn clippy_boot_step(target_dir: &Path) -> Step {
    clippy_target(
        "clippy-boot",
        crate::changed::BOOT,
        "x86_64-unknown-uefi",
        target_dir,
    )
}

fn clippy_testos_step(target_dir: &Path) -> Step {
    clippy_target(
        "clippy-testos",
        crate::changed::TESTOS,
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
        miri_step(&libs, target_dir),
    ];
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
        steps.push(miri_step(&plan.miri, target_dir));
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
/// `SILEX_*` sont alors validées avant la première étape, pas après des
/// minutes de compilation.
pub fn launches_qemu(steps: &[Step]) -> bool {
    steps.iter().any(|step| step.name == "qemu-test")
}

/// Exécute les étapes, s'arrête à la première qui échoue ; si l'une lance
/// QEMU, les variables `SILEX_*` sont validées avant toute étape. Chaque
/// étape exécutée affiche sa durée ; le tableau `==> durées` (étapes
/// exécutées, de la plus coûteuse à la moins coûteuse, puis le total) suit
/// la dernière, réussie ou non.
fn run_steps(steps: &[Step], present: Present) -> ExitCode {
    if launches_qemu(steps)
        && let Err(err) = crate::env::process_qemu_settings(true)
    {
        eprintln!("erreur : {err}");
        return ExitCode::FAILURE;
    }
    let start = Instant::now();
    let mut durations: Vec<(&str, Duration)> = Vec::new();
    let mut code = ExitCode::SUCCESS;
    for step in steps {
        if let Some(reason) = skip_reason(step, present) {
            println!("==> {} : sautée ({reason})", step.name);
            continue;
        }
        println!(
            "==> {} : {} {}",
            step.name,
            step.program,
            step.args.join(" ")
        );
        let step_start = Instant::now();
        let status = step_command(step).status();
        let elapsed = step_start.elapsed();
        durations.push((step.name, elapsed));
        let failure = match status {
            Ok(status) if status.success() => None,
            Ok(status) => Some(format!("étape {} en échec ({status})", step.name)),
            Err(err) => Some(format!(
                "étape {} : lancement impossible ({err})",
                step.name
            )),
        };
        println!("==> {} : {}", step.name, timing::seconds(elapsed));
        if let Some(failure) = failure {
            eprintln!("{failure}");
            code = ExitCode::FAILURE;
            break;
        }
    }
    for line in timing::table(&durations, start.elapsed()) {
        println!("{line}");
    }
    code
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
            "clippy --locked --target-dir /w/target -p silex-testos --target x86_64-unknown-uefi \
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
    fn miri_is_the_only_step_using_nightly() {
        for s in steps(&[], ALL, Path::new("/w/target")) {
            let nightly = s.args.iter().any(|a| a.starts_with("+nightly"));
            assert_eq!(nightly, s.name == "miri");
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
            host: vec!["silex-uart16550".to_string(), "xtask".to_string()],
            miri: vec!["silex-uart16550".to_string()],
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
                "miri",
                "clippy-kernel",
                "qemu-test"
            ]
        );
        let all = changed_steps(&plan, &[], ALL, Path::new("/w/target"));
        let args = |name: &str| all.iter().find(|s| s.name == name).unwrap().args.join(" ");
        assert_eq!(
            args("clippy-host"),
            "clippy --locked --target-dir /w/target -p silex-uart16550 -p xtask \
             --all-targets -- -D warnings"
        );
        assert_eq!(
            args("test-host"),
            "test --locked --target-dir /w/target -p silex-uart16550 -p xtask"
        );
        assert!(args("miri").ends_with("test --locked --target-dir /w/target -p silex-uart16550"));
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
    fn miri_targets_silex_prefixed_packages_of_each_lib_dir() {
        let dirs = vec!["elf".to_string(), "paging".to_string()];
        let miri = steps(&dirs, NONE, Path::new("/w/target"))
            .into_iter()
            .find(|s| s.name == "miri")
            .unwrap();
        let first = miri.args.iter().position(|a| a == "-p").unwrap();
        let tail = &miri.args[first..];
        assert_eq!(tail, ["-p", "silex-elf", "-p", "silex-paging"]);
    }
}
