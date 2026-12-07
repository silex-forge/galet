//! Commande `check` : formatage, lints, tests, puis Miri.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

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
    let mut miri = cargo_args(
        &[&format!("+{MIRI_TOOLCHAIN}"), "miri", "test"],
        target_dir,
        &[],
    );
    for dir in lib_dirs {
        miri.push("-p".to_string());
        miri.push(package_name(dir));
    }
    let mut steps = vec![
        Step {
            name: "fmt",
            program: "cargo",
            args: strings(&["fmt", "--all", "--check"]),
            needs_libs: false,
            needs_manual: false,
        },
        Step {
            name: "clippy-host",
            program: "cargo",
            args: cargo_args(
                &["clippy"],
                target_dir,
                &["--workspace", "--all-targets", "--", "-D", "warnings"],
            ),
            needs_libs: false,
            needs_manual: false,
        },
        Step {
            name: "test-host",
            program: "cargo",
            args: cargo_args(&["test"], target_dir, &[]),
            needs_libs: false,
            needs_manual: false,
        },
        Step {
            name: "docs",
            program: "cargo",
            args: cargo_args(&["run"], target_dir, &["-p", "xtask", "--", "docs"]),
            needs_libs: false,
            needs_manual: true,
        },
        Step {
            name: "miri",
            program: "cargo",
            args: miri,
            needs_libs: true,
            needs_manual: false,
        },
    ];
    if binaries.kernel_and_boot {
        steps.push(clippy_target(
            "clippy-kernel",
            "silex-kernel",
            "x86_64-unknown-none",
            target_dir,
        ));
        steps.push(clippy_target(
            "clippy-boot",
            "silex-boot",
            "x86_64-unknown-uefi",
            target_dir,
        ));
    }
    if binaries.testos {
        steps.push(clippy_target(
            "clippy-testos",
            "silex-testos",
            "x86_64-unknown-uefi",
            target_dir,
        ));
    }
    if binaries.kernel_and_boot {
        steps.push(Step {
            name: "qemu-test",
            program: "cargo",
            args: cargo_args(&["run"], target_dir, &["-p", "xtask", "--", "test"]),
            needs_libs: false,
            needs_manual: false,
        });
    }
    steps
}

/// Noms (triés) des sous-dossiers de `dir` contenant un `Cargo.toml`.
fn lib_crates(dir: &Path) -> Vec<String> {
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

/// Exécute les étapes, s'arrête à la première qui échoue.
pub fn run() -> ExitCode {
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
    for step in steps(&lib_dirs, binaries, &crate::build::target_dir()) {
        if let Some(reason) = skip_reason(&step, present) {
            println!("==> {} : sautée ({reason})", step.name);
            continue;
        }
        println!(
            "==> {} : {} {}",
            step.name,
            step.program,
            step.args.join(" ")
        );
        let status = step_command(&step).status();
        match status {
            Ok(status) if status.success() => {}
            Ok(status) => {
                eprintln!("étape {} en échec ({status})", step.name);
                return ExitCode::FAILURE;
            }
            Err(err) => {
                eprintln!("étape {} : lancement impossible ({err})", step.name);
                return ExitCode::FAILURE;
            }
        }
    }
    ExitCode::SUCCESS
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

    #[test]
    fn miri_is_the_only_step_using_nightly() {
        for s in steps(&[], ALL, Path::new("/w/target")) {
            let nightly = s.args.iter().any(|a| a.starts_with("+nightly"));
            assert_eq!(nightly, s.name == "miri");
        }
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
