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
    }
}

/// Étapes dans l'ordre d'exécution, en fonction des dossiers `lib/<dir>`
/// existants. L'étape Miri est toujours présente ; `run` la saute s'il n'y a
/// aucune crate de bibliothèque.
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
        },
        Step {
            name: "test-host",
            program: "cargo",
            args: cargo_args(&["test"], target_dir, &[]),
            needs_libs: false,
        },
        Step {
            name: "miri",
            program: "cargo",
            args: miri,
            needs_libs: true,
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

/// Exécute les étapes, s'arrête à la première qui échoue.
pub fn run() -> ExitCode {
    let root = workspace_root();
    let lib_dirs = lib_crates(&root.join("lib"));
    let binaries = Binaries {
        kernel_and_boot: root.join("kernel/Cargo.toml").is_file()
            && root.join("boot/Cargo.toml").is_file(),
        testos: root.join("test/testos/Cargo.toml").is_file(),
    };
    for step in steps(&lib_dirs, binaries, &crate::build::target_dir()) {
        if step.needs_libs && lib_dirs.is_empty() {
            println!("==> {} : sautée (aucune crate dans lib/)", step.name);
            continue;
        }
        println!(
            "==> {} : {} {}",
            step.name,
            step.program,
            step.args.join(" ")
        );
        // Entrée standard fermée : Miri attend sinon sur un terminal interactif.
        let status = Command::new(step.program)
            .args(&step.args)
            .stdin(Stdio::null())
            .status();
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
        assert_eq!(names, ["fmt", "clippy-host", "test-host", "miri"]);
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
