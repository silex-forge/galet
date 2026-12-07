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

/// Étapes dans l'ordre d'exécution, en fonction des dossiers `lib/<dir>`
/// existants. L'étape Miri est toujours présente ; `run` la saute s'il n'y a
/// aucune crate de bibliothèque.
///
/// Les étapes `clippy-kernel`, `clippy-boot` et `qemu-test` ne sont présentes
/// que si `has_kernel_and_boot` (les crates `kernel/` et `boot/` existent).
pub fn steps(lib_dirs: &[String], has_kernel_and_boot: bool) -> Vec<Step> {
    let mut miri = strings(&[&format!("+{MIRI_TOOLCHAIN}"), "miri", "test"]);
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
            args: strings(&[
                "clippy",
                "--workspace",
                "--all-targets",
                "--",
                "-D",
                "warnings",
            ]),
            needs_libs: false,
        },
        Step {
            name: "test-host",
            program: "cargo",
            args: strings(&["test"]),
            needs_libs: false,
        },
        Step {
            name: "miri",
            program: "cargo",
            args: miri,
            needs_libs: true,
        },
    ];
    if has_kernel_and_boot {
        steps.extend([
            Step {
                name: "clippy-kernel",
                program: "cargo",
                args: strings(&[
                    "clippy",
                    "-p",
                    "silex-kernel",
                    "--target",
                    "x86_64-unknown-none",
                    "--",
                    "-D",
                    "warnings",
                ]),
                needs_libs: false,
            },
            Step {
                name: "clippy-boot",
                program: "cargo",
                args: strings(&[
                    "clippy",
                    "-p",
                    "silex-boot",
                    "--target",
                    "x86_64-unknown-uefi",
                    "--",
                    "-D",
                    "warnings",
                ]),
                needs_libs: false,
            },
            Step {
                name: "qemu-test",
                program: "cargo",
                args: strings(&["run", "-p", "xtask", "--", "test"]),
                needs_libs: false,
            },
        ]);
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
    let has_kernel_and_boot =
        root.join("kernel/Cargo.toml").is_file() && root.join("boot/Cargo.toml").is_file();
    for step in steps(&lib_dirs, has_kernel_and_boot) {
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

    #[test]
    fn check_runs_fmt_clippy_tests_then_miri_in_order() {
        let names: Vec<_> = steps(&[], false).iter().map(|s| s.name).collect();
        assert_eq!(names, ["fmt", "clippy-host", "test-host", "miri"]);
    }

    #[test]
    fn check_adds_kernel_boot_and_qemu_steps_when_both_crates_exist() {
        let names: Vec<_> = steps(&[], true).iter().map(|s| s.name).collect();
        assert_eq!(
            names,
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
    fn miri_is_the_only_step_using_nightly() {
        for s in steps(&[], false) {
            let nightly = s.args.iter().any(|a| a.starts_with("+nightly"));
            assert_eq!(nightly, s.name == "miri");
        }
    }

    #[test]
    fn miri_targets_silex_prefixed_packages_of_each_lib_dir() {
        let dirs = vec!["elf".to_string(), "paging".to_string()];
        let miri = steps(&dirs, false)
            .into_iter()
            .find(|s| s.name == "miri")
            .unwrap();
        let tail = &miri.args[3..];
        assert_eq!(tail, ["-p", "silex-elf", "-p", "silex-paging"]);
    }
}
