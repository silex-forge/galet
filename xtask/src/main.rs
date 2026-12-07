//! Commande `cargo xtask` : automatisation du dépôt Silex.
#![forbid(unsafe_code)]

mod build;
mod check;
mod ovmf;
mod qemu;
mod runner;
mod scenario;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Duration;

use qemu::QemuCommand;
use runner::{RunEnd, run_with_timeout};
use scenario::{Scenario, scenarios, verdict};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const DEFAULT_TIMEOUT_SECS: u64 = 60;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("check") => return check::run(),
        Some("build") => build_esp(),
        Some("run") => run_window(),
        Some("test") => return test_all(),
        Some("dist") => dist(),
        Some(other) => {
            eprintln!("commande inconnue : {other}");
            return ExitCode::FAILURE;
        }
        None => {
            eprintln!("usage : cargo xtask <check|build|run|test|dist>");
            return ExitCode::FAILURE;
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("erreur : {err}");
            ExitCode::FAILURE
        }
    }
}

/// Le scénario `boot`, utilisé par `build`, `run` et `dist`.
fn boot_scenario() -> Scenario {
    scenarios(VERSION).remove(0)
}

/// Compile le chargeur et le noyau d'un scénario, assemble son ESP.
fn build_scenario_esp(scenario: &Scenario, boot: &[u8]) -> io::Result<PathBuf> {
    let kernel = build::build_kernel(scenario.kernel_features)?;
    build::assemble_esp(
        &build::esp_root().join(scenario.name),
        boot,
        &kernel,
        scenario.corrupt_kernel,
    )
}

/// Prépare la commande QEMU d'un scénario (copie inscriptible des variables OVMF).
fn qemu_command(scenario: &Scenario, esp: &Path, headless: bool) -> io::Result<Command> {
    let ovmf = ovmf::locate_ovmf(&|k| std::env::var(k).ok(), &|p| p.exists())
        .map_err(|e| io::Error::new(io::ErrorKind::NotFound, e.to_string()))?;
    let vars_copy = build::esp_root()
        .parent()
        .expect("target/esp a un parent")
        .join(format!("ovmf-vars-{}.fd", scenario.name));
    fs::copy(&ovmf.vars, &vars_copy)?;
    let kvm = fs::OpenOptions::new().write(true).open("/dev/kvm").is_ok();
    let qemu = QemuCommand::new(&ovmf.code, &vars_copy, esp)
        .headless(headless)
        .kvm(kvm);
    let mut cmd = Command::new("qemu-system-x86_64");
    cmd.args(qemu.args());
    Ok(cmd)
}

fn build_esp() -> io::Result<()> {
    let boot = build::build_boot()?;
    let esp = build_scenario_esp(&boot_scenario(), &boot)?;
    println!("ESP assemblée : {}", esp.display());
    Ok(())
}

/// `run` : scénario `boot` avec fenêtre, sortie série sur le terminal.
fn run_window() -> io::Result<()> {
    let boot = build::build_boot()?;
    let scenario = boot_scenario();
    let esp = build_scenario_esp(&scenario, &boot)?;
    let status = qemu_command(&scenario, &esp, false)?.status()?;
    println!("QEMU terminé ({status})");
    Ok(())
}

fn timeout() -> Duration {
    let secs = std::env::var("SILEX_TEST_TIMEOUT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(DEFAULT_TIMEOUT_SECS);
    Duration::from_secs(secs)
}

/// Exécute un scénario et rend son verdict (avec la sortie en cas d'échec).
fn run_scenario(scenario: &Scenario, boot: &[u8], timeout: Duration) -> Result<(), String> {
    let esp = build_scenario_esp(scenario, boot).map_err(|e| e.to_string())?;
    let cmd = qemu_command(scenario, &esp, true).map_err(|e| e.to_string())?;
    let stop_early = scenario.exit_code.is_none();
    let (end, output) = run_with_timeout(cmd, timeout, &mut |out| {
        stop_early && scenario::check_output(out, &scenario.expects).is_ok()
    })
    .map_err(|e| format!("lancement de QEMU impossible : {e}"))?;
    verdict(scenario, &output, &end).map_err(|reason| {
        let timed_out = if end == RunEnd::TimedOut {
            format!(" (délai : {} s)", timeout.as_secs())
        } else {
            String::new()
        };
        format!("{reason}{timed_out}\n--- sortie série ---\n{output}--- fin ---")
    })
}

/// `test` : tous les scénarios, sans s'arrêter au premier échec.
fn test_all() -> ExitCode {
    let boot = match build::build_boot() {
        Ok(boot) => boot,
        Err(err) => {
            eprintln!("erreur : {err}");
            return ExitCode::FAILURE;
        }
    };
    let timeout = timeout();
    let mut failed = 0;
    for scenario in scenarios(VERSION) {
        match run_scenario(&scenario, &boot, timeout) {
            Ok(()) => println!("scénario {} ... ok", scenario.name),
            Err(reason) => {
                failed += 1;
                println!("scénario {} ... FAILED : {reason}", scenario.name);
            }
        }
    }
    if failed == 0 {
        ExitCode::SUCCESS
    } else {
        eprintln!("{failed} scénario(s) en échec");
        ExitCode::FAILURE
    }
}

/// `dist` : archive de l'ESP `boot` dans `target/dist/`.
fn dist() -> io::Result<()> {
    build_esp()?;
    let dist_dir = build::esp_root()
        .parent()
        .expect("target/esp a un parent")
        .join("dist");
    fs::create_dir_all(&dist_dir)?;
    let archive = dist_dir.join(format!("silex-{VERSION}-esp.tar.gz"));
    let status = Command::new("tar")
        .arg("-czf")
        .arg(&archive)
        .arg("-C")
        .arg(build::esp_root().join("boot"))
        .arg(".")
        .status()?;
    if !status.success() {
        return Err(io::Error::other("tar a échoué"));
    }
    println!("archive : {}", archive.display());
    Ok(())
}
