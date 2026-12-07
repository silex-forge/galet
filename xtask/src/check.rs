//! Commande `check` : formatage, lints, tests, puis Miri.

use std::fs;
use std::path::Path;
use std::process::{Command, ExitCode};

/// Nightly figé, utilisé uniquement pour Miri (voir `docs/dependencies.md`).
pub const MIRI_TOOLCHAIN: &str = "nightly-2026-12-06";

/// Dossier contenant les crates de bibliothèque testées sous Miri.
const LIB_DIR: &str = "lib";

/// Une étape de vérification : un programme et ses arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub name: &'static str,
    pub program: &'static str,
    pub args: Vec<String>,
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| (*a).to_string()).collect()
}

/// Étapes dans l'ordre d'exécution. L'étape Miri est toujours présente ;
/// `run` la saute s'il n'existe aucune crate `lib/*`.
pub fn steps() -> Vec<Step> {
    let mut miri = strings(&[&format!("+{MIRI_TOOLCHAIN}"), "miri", "test"]);
    // Convention : le nom du paquet est celui de son dossier `lib/<nom>`.
    for name in lib_crates(Path::new(LIB_DIR)) {
        miri.push("-p".to_string());
        miri.push(name);
    }
    vec![
        Step {
            name: "fmt",
            program: "cargo",
            args: strings(&["fmt", "--all", "--check"]),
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
        },
        Step {
            name: "test-host",
            program: "cargo",
            args: strings(&["test"]),
        },
        Step {
            name: "miri",
            program: "cargo",
            args: miri,
        },
    ]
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

/// Exécute les étapes, s'arrête à la première qui échoue.
pub fn run() -> ExitCode {
    let has_libs = !lib_crates(Path::new(LIB_DIR)).is_empty();
    for step in steps() {
        if step.name == "miri" && !has_libs {
            println!("==> {} : sautée (aucune crate dans {LIB_DIR}/)", step.name);
            continue;
        }
        println!(
            "==> {} : {} {}",
            step.name,
            step.program,
            step.args.join(" ")
        );
        match Command::new(step.program).args(&step.args).status() {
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
        let names: Vec<_> = steps().iter().map(|s| s.name).collect();
        assert_eq!(names, ["fmt", "clippy-host", "test-host", "miri"]);
    }

    #[test]
    fn miri_is_the_only_step_using_nightly() {
        for s in steps() {
            let nightly = s.args.iter().any(|a| a.starts_with("+nightly"));
            assert_eq!(nightly, s.name == "miri");
        }
    }
}
