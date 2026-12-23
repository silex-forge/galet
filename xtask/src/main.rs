//! Commande `cargo xtask` : automatisation du dépôt Galet, chargeur de
//! démarrage de Silex.
#![forbid(unsafe_code)]

mod build;
mod check;
mod env;
mod fatimg;
mod git;
#[cfg(test)]
mod memmap;
mod ovmf;
mod parallel;
mod qemu;
mod runner;
mod scenario;
mod screen;
mod timing;
mod version;

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};

use build::{KernelImage, Package, Variant};
use env::QemuSettings;
use qemu::QemuCommand;
use runner::{Run, RunEnd, Watch, run_with_timeout};
use scenario::{Display, Monitor, Scenario, scenarios, verdict};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const DEFAULT_TIMEOUT_SECS: u64 = 60;
const USAGE: &str = "usage : cargo xtask <check|step <étape>|build|run|test [--jobs <n>] [--slow|--list|<scénario>…]|dist|size|no-c|bump <X.Y.Z>>";

/// Code de sortie d'une commande dont l'erreur est un texte, affiché.
fn report(result: Result<(), String>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("erreur : {err}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("check") => return check::run(&args[1..]),
        Some("step") => return check::run_one(&args[1..]),
        Some("no-c") => no_c(),
        Some("build") => build_esp(),
        Some("run") => run_window(),
        Some("test") => return test(&args[1..]),
        Some("dist") => dist(),
        Some("size") => size(),
        Some("bump") => {
            return report(match &args[1..] {
                [version] => version::bump(&check::workspace_root(), version).map(|written| {
                    for path in written {
                        println!("version écrite : {}", path.display());
                    }
                }),
                _ => Err("usage : cargo xtask bump <X.Y.Z>".to_string()),
            });
        }
        Some(other) => {
            eprintln!("commande inconnue : {other}");
            return ExitCode::FAILURE;
        }
        None => {
            eprintln!("{USAGE}");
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

/// Le scénario `menu-default` (sans son inscription de testos), utilisé
/// par `build` et `run`.
fn boot_scenario() -> Scenario {
    scenarios()
        .into_iter()
        .find(|s| s.name == "menu-default")
        .expect("scénario menu-default")
}

/// Dossier de l'ESP de l'exécution vérifiée d'un scénario, sous le dossier
/// cible `target` : `<target>/esp/<nom>`, ou `<target>/esp/<nom>/run` s'il
/// a aussi une exécution d'inscription.
fn scenario_esp_dir(target: &Path, scenario: &Scenario) -> PathBuf {
    let dir = target.join("esp").join(scenario.name);
    if scenario.testos.is_some() {
        dir.join("run")
    } else {
        dir
    }
}

/// Dossier de l'ESP d'inscription d'un scénario du menu :
/// `<target>/esp/<nom>/register`.
fn register_esp_dir(target: &Path, scenario: &Scenario) -> PathBuf {
    target.join("esp").join(scenario.name).join("register")
}

/// Fichier des variables UEFI d'un scénario : `<target>/ovmf-vars-<nom>.fd`.
fn scenario_vars_file(target: &Path, scenario: &Scenario) -> PathBuf {
    target.join(format!("ovmf-vars-{}.fd", scenario.name))
}

/// Dossier de l'ESP de `build` et `run` : `<target>/run/esp`, hors de
/// `<target>/esp/`, pour qu'une fenêtre de `run` ouverte n'ait jamais sa
/// partition récrite par le scénario `menu-default` (ni l'inverse).
fn interactive_esp_dir(target: &Path) -> PathBuf {
    target.join("run").join("esp")
}

/// Fichier des variables UEFI de `run` : `<target>/run/ovmf-vars.fd`,
/// distinct de celui de chaque scénario.
fn interactive_vars_file(target: &Path) -> PathBuf {
    target.join("run").join("ovmf-vars.fd")
}

/// Prend le noyau de Basalte (`build::basalte_kernel`), assemble son ESP dans `esp_dir` (avec
/// `testos` dans `\EFI\testos\` si fourni).
fn build_scenario_esp(
    scenario: &Scenario,
    esp_dir: &Path,
    boot: &[u8],
    testos: Option<&[u8]>,
) -> io::Result<PathBuf> {
    let build::BasalteKernel { kernel, image } = build::basalte_kernel(true)?;
    build::assemble_esp(
        esp_dir,
        boot,
        &kernel,
        scenario.kernel_image,
        &image,
        testos,
    )
}

/// Remplace `dst` par une copie de `src`, inscriptible par son propriétaire
/// (le modèle installé est souvent en lecture seule).
fn fresh_vars_copy(src: &Path, dst: &Path) -> io::Result<()> {
    match fs::remove_file(dst) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
        _ => {}
    }
    fs::copy(src, dst)?;
    let mut permissions = fs::metadata(dst)?.permissions();
    permissions.set_mode(permissions.mode() | 0o200);
    fs::set_permissions(dst, permissions)
}

/// Micrologiciel OVMF d'un scénario : code et copie neuve des variables,
/// partagée par toutes les exécutions du scénario.
struct Firmware {
    code: PathBuf,
    vars: PathBuf,
}

/// Micrologiciel d'après les réglages validés `settings`, avec une copie
/// neuve des variables dans `vars` (dossier parent créé au besoin).
fn firmware(settings: &QemuSettings, vars: PathBuf) -> io::Result<Firmware> {
    if let Some(dir) = vars.parent() {
        fs::create_dir_all(dir)?;
    }
    fresh_vars_copy(&settings.ovmf.vars, &vars)?;
    Ok(Firmware {
        code: settings.ovmf.code.clone(),
        vars,
    })
}

/// Vrai si QEMU sera accéléré par KVM : `/dev/kvm` s'ouvre en écriture et
/// `GALET_NO_KVM` (déjà validée dans `settings`) ne l'écarte pas.
fn kvm_enabled(settings: &QemuSettings) -> bool {
    let kvm_usable = fs::OpenOptions::new().write(true).open("/dev/kvm").is_ok();
    qemu::use_kvm(settings.tcg_forced, kvm_usable)
}

/// Commande QEMU démarrant `esp` avec `firmware` sur `machine` (mémoire,
/// processeur, carte graphique) ; KVM s'il est utilisable et que
/// `GALET_NO_KVM` ne l'écarte pas (`kvm_enabled`).
fn qemu_command(
    settings: &QemuSettings,
    firmware: &Firmware,
    esp: &Path,
    headless: bool,
    monitor: bool,
    machine: Machine,
) -> Command {
    let qemu = QemuCommand::new(&firmware.code, &firmware.vars, esp)
        .headless(headless)
        .vga(machine.display.is_graphic())
        .vga_memory_mib(machine.display.video_memory_mib())
        .second_display(machine.display.has_second_card())
        .kvm(kvm_enabled(settings))
        .reboots(machine.reboots)
        .esp_image(esp.is_file())
        .memory_mib(machine.memory_mib)
        .cpu_flags(machine.cpu_flags)
        .machine_flags(machine.machine_flags)
        .monitor(monitor);
    let mut cmd = check::root_command("qemu-system-x86_64");
    cmd.args(qemu.args());
    cmd
}

/// Machine virtuelle d'une exécution : mémoire, propriétés du processeur,
/// carte graphique.
#[derive(Debug, Clone, Copy)]
struct Machine {
    reboots: bool,
    memory_mib: u32,
    cpu_flags: &'static [&'static str],
    machine_flags: &'static [&'static str],
    display: Display,
}

impl Machine {
    /// La machine de `scenario`, avec la carte graphique `display`.
    fn of(scenario: &Scenario, display: Display) -> Self {
        Self {
            reboots: scenario.reboots,
            memory_mib: scenario.memory_mib,
            cpu_flags: scenario.cpu_flags,
            machine_flags: scenario.machine_flags,
            display,
        }
    }
}

/// Rapport d'échec : raison, délai éventuel et sortie série complète.
fn failure_report(reason: &str, end: RunEnd, output: &str, timeout: Duration) -> String {
    let timed_out = if end == RunEnd::TimedOut {
        format!(" (délai : {} s)", timeout.as_secs())
    } else {
        String::new()
    };
    format!("{reason}{timed_out}\n--- sortie série ---\n{output}--- fin ---")
}

/// `build` : le chargeur et le noyau du scénario `menu-default`, assemblés dans
/// l'ESP propre à `build` et `run` (`interactive_esp_dir`).
fn build_esp() -> io::Result<()> {
    let boot = build::build_boot(&[])?;
    let esp_dir = interactive_esp_dir(&build::target_dir());
    let esp = build_scenario_esp(&boot_scenario(), &esp_dir, &boot, None)?;
    println!("ESP assemblée : {}", esp.display());
    Ok(())
}

/// `run` : scénario `menu-default` avec fenêtre, sortie série sur le terminal, dans
/// l'ESP et avec les variables propres à `build` et `run`. Les variables
/// `GALET_*` sont validées avant toute compilation.
fn run_window() -> io::Result<()> {
    let settings = env::process_qemu_settings(false).map_err(io::Error::other)?;
    let boot = build::build_boot(&[])?;
    let target = build::target_dir();
    let esp = build_scenario_esp(&boot_scenario(), &interactive_esp_dir(&target), &boot, None)?;
    let firmware = firmware(&settings, interactive_vars_file(&target))?;
    let status = qemu_command(
        &settings,
        &firmware,
        &esp,
        false,
        false,
        Machine {
            reboots: false,
            memory_mib: qemu::MEMORY_MIB,
            cpu_flags: &[],
            machine_flags: &[],
            display: Display::Vga,
        },
    )
    .status()?;
    println!("QEMU terminé ({status})");
    Ok(())
}

/// Variable d'environnement du délai de chaque exécution de QEMU.
pub const ENV_TEST_TIMEOUT: &str = "GALET_TEST_TIMEOUT";

/// Délai de chaque exécution de QEMU d'après `raw`, valeur de
/// `GALET_TEST_TIMEOUT` : absente ou vide, 60 s ; sinon un nombre entier de
/// secondes supérieur à zéro. Toute autre valeur (`0`, texte, nombre négatif
/// ou décimal, blancs) est une erreur qui la cite, jamais remplacée en
/// silence par le défaut.
pub fn parse_timeout(raw: Option<&str>) -> Result<Duration, String> {
    let secs = match raw {
        None | Some("") => DEFAULT_TIMEOUT_SECS,
        Some(value) => match value.parse::<u64>() {
            Ok(secs) if secs > 0 && value.bytes().all(|b| b.is_ascii_digit()) => secs,
            _ => {
                return Err(format!(
                    "{ENV_TEST_TIMEOUT} vaut « {value} » : un nombre entier de \
                     secondes supérieur à zéro est attendu (défaut : \
                     {DEFAULT_TIMEOUT_SECS})"
                ));
            }
        },
    };
    Ok(Duration::from_secs(secs))
}

/// Exécution d'inscription : `galet-testos` en `BOOTX64.EFI` écrit
/// `Boot0100` dans les variables du scénario.
fn register_testos(
    settings: &QemuSettings,
    scenario: &Scenario,
    firmware: &Firmware,
    testos: &[u8],
    timeout: Duration,
) -> Result<(), String> {
    let esp_dir = register_esp_dir(&build::target_dir(), scenario);
    let esp = build::assemble_testos_esp(&esp_dir, testos).map_err(|e| e.to_string())?;
    let cmd = qemu_command(
        settings,
        firmware,
        &esp,
        true,
        false,
        Machine::of(scenario, Display::NoGop),
    );
    let Run { end, output, .. } = run_with_timeout(cmd, timeout, &[], &mut |_| Watch::Continue)
        .map_err(|e| format!("lancement de QEMU impossible : {e}"))?;
    scenario::registration_verdict(&output, &end)
        .map_err(|reason| failure_report(&reason, end, &output, timeout))
}

/// Ce que demande `cargo xtask test` d'après ses arguments.
#[derive(Debug)]
enum TestRequest {
    /// `--list` : afficher chaque scénario, son objet et s'il est lent.
    List,
    /// Exécuter ces scénarios, comptés rendus dans cet ordre, avec `jobs`
    /// tâches au plus (`--jobs`) ; `None` : `GALET_TEST_JOBS` ou le défaut.
    /// `tcg` : QEMU émulé même si KVM est offert (`--volume-tcg`).
    Run {
        selected: Vec<Scenario>,
        jobs: Option<usize>,
        tcg: bool,
    },
}

/// Requête de `test <args>` parmi les scénarios `all` : rien, tous les
/// scénarios sauf les lents ; `--slow`, tous, lents compris ; `--list`, la
/// liste ; sinon des noms de scénarios (lents compris), comptés rendus dans
/// l'ordre donné, chacun une fois. `--jobs <n>`, en tête, fixe le nombre de
/// scénarios exécutés en même temps (sauf avec `--list`). Un nom inconnu
/// est une erreur qui donne les noms valides ; `--slow` et `--list` ne se
/// combinent avec rien d'autre que `--jobs`.
fn test_request(args: &[String], all: Vec<Scenario>) -> Result<TestRequest, String> {
    let (jobs, args) = match args {
        [flag, value, rest @ ..] if flag == "--jobs" => {
            (Some(parallel::parse_jobs("--jobs", value)?), rest)
        }
        [flag] if flag == "--jobs" => {
            return Err("--jobs attend un nombre de tâches : --jobs <n>".to_string());
        }
        _ => (None, args),
    };
    let run = |selected| {
        Ok(TestRequest::Run {
            selected,
            jobs,
            tcg: false,
        })
    };
    match args {
        [] => return run(all.into_iter().filter(|s| !s.slow).collect()),
        [flag] if flag == "--slow" => return run(all),
        [flag] if flag == "--list" && jobs.is_none() => return Ok(TestRequest::List),
        // Les scénarios qui relisent le volume après l'exécution, sans
        // KVM : ce que le chargeur écrit sur le disque est éprouvé aussi
        // sur la machine émulée de la CI hébergée.
        [flag] if flag == "--volume-tcg" => {
            return Ok(TestRequest::Run {
                selected: all
                    .into_iter()
                    .filter(|s| !s.esp_after.is_empty())
                    .collect(),
                jobs,
                tcg: true,
            });
        }
        _ => {}
    }
    if let Some(option) = args.iter().find(|a| a.starts_with('-')) {
        return Err(format!(
            "option de test refusée : « {option} » (seules --slow, --list ou \
             --volume-tcg, employées seules, sont admises, --slow et \
             --volume-tcg éventuellement après --jobs <n> ; sinon des noms \
             de scénarios)"
        ));
    }
    let mut selected: Vec<Scenario> = Vec::new();
    for name in args {
        if selected.iter().any(|s| s.name == name) {
            continue;
        }
        match all.iter().find(|s| s.name == name) {
            Some(scenario) => selected.push(scenario.clone()),
            None => {
                let valid: Vec<&str> = all.iter().map(|s| s.name).collect();
                return Err(format!(
                    "scénario inconnu : « {name} » ; scénarios valides : {}",
                    valid.join(", ")
                ));
            }
        }
    }
    run(selected)
}

/// Lignes de `test --list` : nom, `lent` ou `normal`, objet, en colonnes.
fn list_lines(all: &[Scenario]) -> Vec<String> {
    let width = all.iter().map(|s| s.name.len()).max().unwrap_or(0);
    all.iter()
        .map(|s| {
            let speed = if s.slow { "lent" } else { "normal" };
            format!("{:width$}  {speed:6}  {}", s.name, s.purpose)
        })
        .collect()
}

/// Artefacts des variantes compilées pour les scénarios choisis, avant
/// qu'aucun ne démarre (`build_variants`).
struct Artifacts {
    built: Vec<(Variant, Vec<u8>)>,
    /// Noyau de Basalte à la révision épinglée, le même pour tous les
    /// scénarios (`build::basalte_kernel`).
    kernel: Vec<u8>,
    /// Image de démarrage de Basalte, la même pour tous les scénarios.
    image: Vec<u8>,
}

impl Artifacts {
    /// Artefact de `package` compilé avec `features`.
    fn get(&self, package: Package, features: &[&'static str]) -> Result<&[u8], String> {
        let wanted = Variant::new(package, features);
        self.built
            .iter()
            .find(|(variant, _)| *variant == wanted)
            .map(|(_, bytes)| bytes.as_slice())
            .ok_or_else(|| format!("variante non construite : {}", wanted.describe()))
    }
}

/// Compile les variantes `variants` sans rien afficher : celles qui
/// partagent un dossier cible l'une après l'autre, les dossiers en même
/// temps (`build::build_chains`) ; puis une ligne de bilan avec la durée.
/// En cas d'échec, chaque erreur avec toute la sortie de cargo.
fn build_variants(variants: &[Variant]) -> Result<Artifacts, Vec<String>> {
    let start = Instant::now();
    let build::BasalteKernel { kernel, image } =
        build::basalte_kernel(false).map_err(|e| vec![format!("noyau de Basalte : {e}")])?;
    let chains = build::build_chains(&build::target_dir(), variants);
    let flags = vec![(false, false); chains.len()];
    let build_chain = |chain: &Vec<Variant>| {
        chain
            .iter()
            .map(|variant| (variant.clone(), build::build_variant(variant)))
            .collect::<Vec<_>>()
    };
    let mut built = Vec::new();
    let mut errors = Vec::new();
    parallel::run_in_order(
        &chains,
        &parallel::schedule(&flags),
        chains.len(),
        &build_chain,
        &mut |_, results| {
            for (variant, result) in results {
                match result {
                    Ok(bytes) => built.push((variant, bytes)),
                    Err(err) => errors.push(format!("{} : {err}", variant.describe())),
                }
            }
        },
    );
    if !errors.is_empty() {
        return Err(errors);
    }
    let plural = if variants.len() > 1 { "s" } else { "" };
    println!(
        "{} variante{plural} compilée{plural} ({})",
        variants.len(),
        timing::seconds(start.elapsed())
    );
    Ok(Artifacts {
        built,
        kernel,
        image,
    })
}

/// Exécute un scénario et rend son verdict (avec la sortie en cas d'échec).
/// L'exécution vérifiée a le délai propre du scénario s'il est plus long
/// que `timeout`. Les binaires viennent de `artifacts`, compilés d'avance.
fn run_scenario(
    settings: &QemuSettings,
    scenario: &Scenario,
    artifacts: &Artifacts,
    timeout: Duration,
) -> Result<(), String> {
    let target = build::target_dir();
    let firmware =
        firmware(settings, scenario_vars_file(&target, scenario)).map_err(|e| e.to_string())?;
    let testos = match scenario.testos {
        Some(setup) => {
            let testos = artifacts.get(Package::Testos, setup.features)?;
            register_testos(settings, scenario, &firmware, testos, timeout)?;
            setup.on_esp.then_some(testos)
        }
        None => None,
    };
    let boot = artifacts.get(Package::Boot, scenario.boot_features)?;
    let kernel = match scenario.kernel_image {
        // Pas un ELF : aucun noyau n'y entre.
        KernelImage::Garbage => &[][..],
        _ => &artifacts.kernel,
    };
    let image = &artifacts.image;
    let esp_dir = scenario_esp_dir(&target, scenario);
    let esp = build::assemble_esp(&esp_dir, boot, kernel, scenario.kernel_image, image, testos)
        .map_err(|e| e.to_string())?;
    for (path, content) in scenario.esp_before {
        fs::write(esp.join(path), content).map_err(|e| format!("ESP, {path} : {e}"))?;
    }
    // Un scénario qui relit l'ESP démarre sur un fichier image : le disque
    // que QEMU tire d'un dossier ne rend pas fidèlement à l'hôte ce que
    // l'invité écrit (`fatimg`).
    let image_of_esp = (!scenario.esp_after.is_empty()).then(|| esp_dir.with_extension("img"));
    if let Some(image) = &image_of_esp {
        fatimg::build(&esp, image).map_err(|e| format!("image de l'ESP : {e}"))?;
    }
    let cmd = qemu_command(
        settings,
        &firmware,
        image_of_esp.as_deref().unwrap_or(&esp),
        true,
        scenario.uses_monitor(),
        Machine::of(scenario, scenario.display),
    );
    if let Some(first) = scenario.shots.first() {
        let dir = scenario::shot_path(scenario.name, first.name);
        // Vidé ou rien : une capture périmée ne passe jamais pour neuve.
        if let Some(dir) = dir.parent() {
            build::fresh_dir(dir).map_err(|e| format!("dossier des captures : {e}"))?;
        }
    }
    let timeout = scenario.timeout.map_or(timeout, |own| own.max(timeout));
    let mut monitor = Monitor::new(scenario);
    let Run {
        end,
        output,
        sent_at,
        ..
    } = run_with_timeout(cmd, timeout, &scenario.input, &mut |line| {
        monitor.line(line)
    })
    .map_err(|e| format!("lancement de QEMU impossible : {e}"))?;
    verdict(scenario, &output, &end, &sent_at)
        // Le menu attendu nomme Silex par la version de son noyau, lue
        // comme le chargeur la lit.
        .and_then(|()| {
            let version = galet_bootmenu::kernel_version(kernel).unwrap_or_default();
            screen::verify(scenario, version)
        })
        .and_then(|()| match &image_of_esp {
            Some(image) => scenario::verify_esp(
                |path| fatimg::read(image, path).map_err(|e| format!("ESP, {path} : {e}")),
                scenario.esp_after,
            ),
            None => Ok(()),
        })
        .map_err(|reason| failure_report(&reason, end, &output, timeout))?;
    // Mesures du menu graphique (constructions de test) : temps jusqu'à la
    // première image, pic de l'arène.
    for line in output
        .lines()
        .filter(|l| l.contains("gfx: first frame") || l.contains("gfx: arena freed"))
    {
        println!("  {} : {}", scenario.name, line.trim());
    }
    Ok(())
}

/// `test <args>` : liste les scénarios, ou exécute ceux que désignent les
/// arguments (`test_request`).
fn test(args: &[String]) -> ExitCode {
    match test_request(args, scenarios()) {
        Ok(TestRequest::List) => {
            for line in list_lines(&scenarios()) {
                println!("{line}");
            }
            ExitCode::SUCCESS
        }
        Ok(TestRequest::Run {
            selected,
            jobs,
            tcg,
        }) => test_scenarios(&selected, jobs, tcg),
        Err(err) => report(Err(err)),
    }
}

/// Ligne de résultat du scénario `name`, avec sa durée `elapsed`
/// (compilations, inscription et exécution vérifiée comprises) :
/// `scénario <nom> ... ok (<durée>)`, ou `… FAILED (<durée>) : <raison>`.
fn scenario_line(name: &str, result: &Result<(), String>, elapsed: Duration) -> String {
    let elapsed = timing::seconds(elapsed);
    match result {
        Ok(()) => format!("scénario {name} ... ok ({elapsed})"),
        Err(reason) => format!("scénario {name} ... FAILED ({elapsed}) : {reason}"),
    }
}

/// Exécute `selected` sans s'arrêter au premier échec, `jobs` scénarios
/// au plus en même temps (`--jobs`, sinon `GALET_TEST_JOBS`, sinon
/// `parallel::default_jobs`), les scénarios `serial` seuls ; une ligne par
/// scénario, dans l'ordre de `selected`. `tcg` impose l'émulation, comme
/// `GALET_NO_KVM=1`.
fn test_scenarios(selected: &[Scenario], jobs: Option<usize>, tcg: bool) -> ExitCode {
    // Toutes les variables `GALET_*` d'abord : une valeur refusée arrête
    // tout avant de compiler.
    let settings = match env::process_qemu_settings(true) {
        Ok(settings) => QemuSettings {
            tcg_forced: settings.tcg_forced || tcg,
            ..settings
        },
        Err(err) => {
            eprintln!("erreur : {err}");
            return ExitCode::FAILURE;
        }
    };
    let timeout = settings
        .timeout
        .unwrap_or(Duration::from_secs(DEFAULT_TIMEOUT_SECS));
    let jobs = jobs
        .or(settings.jobs)
        .unwrap_or_else(|| parallel::host_default_jobs(u64::from(qemu::MEMORY_MIB)));
    let beside = selected.iter().filter(|s| s.slow && !s.serial).count();
    println!("{}", jobs_line(selected.len(), jobs, beside));
    // Toutes les variantes d'abord, en même temps : aucun scénario ne
    // compile, et une compilation en échec arrête tout avant QEMU.
    let artifacts = match build_variants(&scenario::variants(selected)) {
        Ok(artifacts) => artifacts,
        Err(errors) => {
            for err in &errors {
                eprintln!("erreur : {err}");
            }
            eprintln!(
                "{} compilation(s) en échec : aucun scénario lancé",
                errors.len()
            );
            return ExitCode::FAILURE;
        }
    };
    let flags: Vec<(bool, bool)> = selected.iter().map(|s| (s.slow, s.serial)).collect();
    let run = |scenario: &Scenario| {
        let start = Instant::now();
        let result = run_scenario(&settings, scenario, &artifacts, timeout);
        (result, start.elapsed())
    };
    let mut failed = 0;
    parallel::run_in_order(
        selected,
        &parallel::schedule(&flags),
        jobs,
        &run,
        &mut |index, (result, elapsed)| {
            if result.is_err() {
                failed += 1;
            }
            println!("{}", scenario_line(selected[index].name, &result, elapsed));
        },
    );
    if failed == 0 {
        ExitCode::SUCCESS
    } else {
        eprintln!("{failed} scénario(s) en échec");
        ExitCode::FAILURE
    }
}

/// Première ligne de `test` : nombre de scénarios et de tâches.
fn jobs_line(scenarios: usize, jobs: usize, slow: usize) -> String {
    let plural = |n: usize| if n > 1 { "s" } else { "" };
    let beside = if slow > 0 {
        format!(", et {slow} lent{} à côté", plural(slow))
    } else {
        String::new()
    };
    format!(
        "{scenarios} scénario{}, {jobs} à la fois au plus{beside}",
        plural(scenarios)
    )
}

/// `dist` : le chargeur à distribuer, `target/dist/galet-<version>/BOOTX64.EFI`.
///
/// Compilé ici même, sans fonctionnalité, juste avant la copie : son
/// artefact est celui du dossier des constructions simples, qu'aucune
/// variante n'écrit (`build::variant_target_dir`). Refusé s'il nomme un
/// chemin de cette machine (`build::verify_anonymous`) ou porte la marque
/// d'une construction de test (`build::verify_not_test_build`). Un arbre
/// de travail qui diffère de `HEAD` (fichier suivi modifié, ou nouveau
/// fichier non ignoré) est refusé avant toute construction
/// (`refuse_dirty_tree`) : même commit, même chargeur.
/// `size` : compile le chargeur de version (sans fonctionnalité de test,
/// comme `dist`, mais sur un arbre quelconque), affiche sa taille et
/// échoue au-delà de [`build::LOADER_MAX_BYTES`].
fn size() -> io::Result<()> {
    let jaspe = build::pinned_jaspe(&check::workspace_root())?;
    println!("Jaspe épinglé : {jaspe}");
    let boot = build::build_boot(&[])?;
    println!("{}", build::size_line("galet.efi", boot.len()));
    build::verify_size("galet.efi", &boot)
}

/// `no-c` : aucune crate de code C (`-sys`, `cc`, `cmake`, `bindgen`,
/// `pkg-config`) dans l'arbre des dépendances de l'espace de travail —
/// normales, de construction et de développement — pour l'hôte puis pour
/// la cible UEFI (`build::c_crates`).
fn no_c() -> io::Result<()> {
    for target in build::NO_C_TARGETS {
        let tree = build::dependency_tree(target)?;
        let line = build::verify_no_c(target, &tree).map_err(io::Error::other)?;
        println!("{line}");
    }
    Ok(())
}

fn dist() -> io::Result<()> {
    let root = check::workspace_root();
    refuse_dirty_tree(&root).map_err(|err| io::Error::other(format!("chargeur refusé : {err}")))?;
    build::pinned_jaspe(&root)?;
    let boot = build::build_boot_offline()?;
    println!("{}", build::size_line("BOOTX64.EFI", boot.len()));
    build::verify_anonymous("BOOTX64.EFI", &boot)
        .and_then(|()| build::verify_not_test_build("BOOTX64.EFI", &boot))
        .and_then(|()| build::verify_size("BOOTX64.EFI", &boot))
        .map_err(|err| io::Error::other(format!("chargeur refusé : {err}")))?;
    let dir = build::target_dir()
        .join("dist")
        .join(format!("galet-{VERSION}"));
    fs::create_dir_all(&dir)?;
    let file = dir.join("BOOTX64.EFI");
    fs::write(&file, &boot)?;
    println!("chargeur : {}", file.display());
    Ok(())
}

/// Refus de `dist` quand l'arbre de travail du dépôt `root` diffère de
/// `HEAD` : fichier suivi modifié ou nouveau fichier non ignoré
/// (`git::changed_files`, décision de `dirty_tree_refusal`). Une erreur
/// de git est un refus, jamais un succès silencieux.
fn refuse_dirty_tree(root: &Path) -> Result<(), String> {
    git::changed_files(root, "HEAD").and_then(|changed| dirty_tree_refusal(&changed))
}

/// Refus de `dist` quand l'arbre de travail diffère de `HEAD` : `changed`
/// liste les fichiers modifiés (suivis) ou nouveaux (non ignorés). Une
/// archive doit être celle d'un commit : même commit, même archive.
fn dirty_tree_refusal(changed: &[String]) -> Result<(), String> {
    const NAMED: usize = 5;
    if changed.is_empty() {
        return Ok(());
    }
    let mut names = changed
        .iter()
        .take(NAMED)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    if changed.len() > NAMED {
        names.push_str(&format!(" et {} autres", changed.len() - NAMED));
    }
    Err(format!(
        "arbre de travail modifié ({} fichier{} : {names}) ; une archive doit être celle \
         d'un commit : validez ou mettez de côté ces changements, puis relancez",
        changed.len(),
        if changed.len() > 1 { "s" } else { "" }
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Re-relecture du jalon 1.5 (remarque) : le chargeur a sa marque aussi,
    /// que chacune de ses fonctionnalités `selftest*` implique.
    #[test]
    fn every_loader_feature_implies_the_test_build_marker() {
        every_feature_implies_test_build(include_str!("../../boot/Cargo.toml"), 9);
    }

    /// Fonctionnalités de configuration du chargeur (thème du menu) : les
    /// seules qui n'impliquent pas `test-build`.
    const CONFIG_FEATURES: &[&str] = &["theme-light"];

    /// Chaque fonctionnalité du manifeste `manifest` (plus de `min`), hors
    /// [`CONFIG_FEATURES`], implique `test-build`.
    fn every_feature_implies_test_build(manifest: &str, min: usize) {
        let features = manifest
            .split("[features]")
            .nth(1)
            .expect("section [features]");
        let features = features.split("\n[").next().unwrap_or(features);
        let mut seen = 0;
        for line in features.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (name, deps) = line.split_once('=').expect("fonctionnalité");
            if name.trim() == "test-build" {
                continue;
            }
            // Réglage de construction du chargeur de version, pas un test.
            if CONFIG_FEATURES.contains(&name.trim()) {
                assert!(!deps.contains("test-build"), "{name}");
                continue;
            }
            seen += 1;
            assert!(
                deps.contains("\"test-build\""),
                "{} sans test-build",
                name.trim()
            );
        }
        assert!(seen > min, "{seen} fonctionnalités lues");
    }

    #[test]
    fn dist_accepts_a_clean_working_tree() {
        assert_eq!(dirty_tree_refusal(&[]), Ok(()));
    }

    #[test]
    fn dist_refuses_a_modified_working_tree_and_names_the_files() {
        let changed = args(&["README.md", "boot/src/main.rs"]);
        let err = dirty_tree_refusal(&changed).unwrap_err();
        assert!(err.contains("arbre de travail modifié"), "{err}");
        assert!(
            err.contains("README.md") && err.contains("boot/src/main.rs"),
            "{err}"
        );
        assert!(err.contains("commit"), "{err}");
    }

    /// Exécute `git` dans `dir` (identité fixée : aucune configuration
    /// globale requise) et exige sa réussite.
    fn git(dir: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .args([
                "-c",
                "user.name=basalte",
                "-c",
                "user.email=basalte@localhost",
            ])
            .args(args)
            .current_dir(dir)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    #[test]
    fn dist_checks_the_real_working_tree_against_head() {
        let dir = crate::build::scratch_dir("dirty");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "--quiet"]);
        fs::write(dir.join("README.md"), "propre\n").unwrap();
        fs::write(dir.join(".gitignore"), "/target/\n").unwrap();
        git(&dir, &["add", "README.md", ".gitignore"]);
        git(&dir, &["commit", "--quiet", "-m", "initial"]);

        // Arbre propre : accepté.
        assert_eq!(refuse_dirty_tree(&dir), Ok(()));

        // Fichier non suivi mais ignoré : accepté.
        fs::create_dir_all(dir.join("target")).unwrap();
        fs::write(dir.join("target/artefact"), "construit").unwrap();
        assert_eq!(refuse_dirty_tree(&dir), Ok(()));

        // Fichier suivi modifié : refusé, et nommé.
        fs::write(dir.join("README.md"), "modifié\n").unwrap();
        let err = refuse_dirty_tree(&dir).unwrap_err();
        assert!(err.contains("README.md"), "{err}");

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn dist_names_at_most_five_files_then_counts_the_rest() {
        let changed: Vec<String> = (0..8).map(|i| format!("f{i}")).collect();
        let err = dirty_tree_refusal(&changed).unwrap_err();
        assert!(err.contains("f4") && !err.contains("f5"), "{err}");
        assert!(err.contains("8 fichiers"), "{err}");
        assert!(err.contains("et 3 autres"), "{err}");
    }

    #[test]
    fn build_and_run_never_share_a_file_with_a_scenario() {
        let target = Path::new("/t");
        let esp = interactive_esp_dir(target);
        let vars = interactive_vars_file(target);
        assert_eq!(esp, Path::new("/t/run/esp"));
        assert_eq!(vars, Path::new("/t/run/ovmf-vars.fd"));
        for scenario in scenarios() {
            for dir in [
                scenario_esp_dir(target, &scenario),
                register_esp_dir(target, &scenario),
            ] {
                // Ni le même dossier, ni l'un dans l'autre.
                assert!(
                    !dir.starts_with(&esp) && !esp.starts_with(&dir),
                    "{}",
                    scenario.name
                );
                assert!(!vars.starts_with(&dir), "{}", scenario.name);
            }
            assert_ne!(
                vars,
                scenario_vars_file(target, &scenario),
                "{}",
                scenario.name
            );
        }
        // Le scénario `menu-default` garde ses propres fichiers.
        let boot = boot_scenario();
        assert_eq!(
            scenario_esp_dir(target, &boot),
            Path::new("/t/esp/menu-default/run")
        );
        assert_eq!(
            scenario_vars_file(target, &boot),
            Path::new("/t/ovmf-vars-menu-default.fd")
        );
    }

    #[test]
    fn no_two_scenarios_share_a_file_so_they_can_run_at_once() {
        // Chaque scénario écrit ses partitions et ses variables UEFI ; QEMU
        // ne partage rien d'autre (sortie série sur son propre tube,
        // fichier temporaire de la partition `fat:rw:` créé unique par
        // QEMU, réseau utilisateur isolé sans port de l'hôte).
        let target = Path::new("/t");
        let mut dirs = Vec::new();
        let mut vars = Vec::new();
        for scenario in scenarios() {
            dirs.push((scenario.name, scenario_esp_dir(target, &scenario)));
            dirs.push((scenario.name, register_esp_dir(target, &scenario)));
            vars.push(scenario_vars_file(target, &scenario));
        }
        for (i, (a, dir_a)) in dirs.iter().enumerate() {
            for (b, dir_b) in &dirs[i + 1..] {
                if a == b {
                    // Inscription et exécution vérifiée d'un même scénario
                    // se suivent ; leurs dossiers restent distincts.
                    assert_ne!(dir_a, dir_b, "{a}");
                    continue;
                }
                assert!(
                    !dir_a.starts_with(dir_b) && !dir_b.starts_with(dir_a),
                    "{a} et {b}"
                );
            }
        }
        let mut unique = vars.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), vars.len());
    }

    fn args(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| (*a).to_string()).collect()
    }

    /// Noms des scénarios que `test <args>` exécuterait.
    fn names(raw: &[&str]) -> Vec<&'static str> {
        match test_request(&args(raw), scenarios()) {
            Ok(TestRequest::Run { selected, .. }) => selected.iter().map(|s| s.name).collect(),
            other => panic!("{raw:?} : {other:?}"),
        }
    }

    #[test]
    fn test_runs_every_scenario_but_the_slow_ones() {
        let normal = names(&[]);
        assert!(normal.contains(&"menu-default") && normal.contains(&"chainload"));
        assert!(!normal.contains(&"watchdog"));
        assert_eq!(normal.len(), scenarios().len() - 1);
    }

    #[test]
    fn test_slow_runs_every_scenario_the_slow_ones_included() {
        let all: Vec<&str> = scenarios().iter().map(|s| s.name).collect();
        assert_eq!(names(&["--slow"]), all);
    }

    #[test]
    fn test_with_names_runs_exactly_those_in_the_given_order() {
        assert_eq!(
            names(&["chainload", "menu-default"]),
            ["chainload", "menu-default"]
        );
        assert_eq!(names(&["menu-default", "menu-default"]), ["menu-default"]);
    }

    #[test]
    fn a_slow_scenario_runs_when_named() {
        assert_eq!(
            names(&["watchdog", "menu-default"]),
            ["watchdog", "menu-default"]
        );
    }

    #[test]
    fn an_unknown_name_is_an_error_listing_the_valid_names() {
        let err = test_request(&args(&["menu-default", "bot"]), scenarios()).unwrap_err();
        assert!(err.contains("« bot »"), "{err}");
        for s in scenarios() {
            assert!(err.contains(s.name), "{err}");
        }
    }

    #[test]
    fn options_do_not_combine_with_anything_else() {
        for bad in [
            &["--fast"][..],
            &["--slow", "menu-default"],
            &["menu-default", "--slow"],
            &["--list", "menu-default"],
            &["--slow", "--list"],
        ] {
            let err = test_request(&args(bad), scenarios()).unwrap_err();
            assert!(err.contains("--slow") && err.contains("--list"), "{err}");
        }
    }

    /// Nombre de tâches que `test <args>` demande.
    fn jobs(raw: &[&str]) -> Option<usize> {
        match test_request(&args(raw), scenarios()) {
            Ok(TestRequest::Run { jobs, .. }) => jobs,
            other => panic!("{raw:?} : {other:?}"),
        }
    }

    #[test]
    fn jobs_come_first_and_combine_with_any_selection() {
        assert_eq!(jobs(&[]), None);
        assert_eq!(jobs(&["--jobs", "3"]), Some(3));
        assert_eq!(names(&["--jobs", "3"]), names(&[]));
        assert_eq!(jobs(&["--jobs", "1", "--slow"]), Some(1));
        assert_eq!(names(&["--jobs", "1", "--slow"]).len(), scenarios().len());
        assert_eq!(jobs(&["--jobs", "2", "menu-default", "la57"]), Some(2));
        assert_eq!(
            names(&["--jobs", "2", "menu-default", "la57"]),
            ["menu-default", "la57"]
        );
    }

    #[test]
    fn volume_tcg_selects_the_scenarios_that_read_the_volume_and_forces_emulation() {
        let request = |raw: &[&str]| test_request(&args(raw), scenarios()).unwrap();
        let TestRequest::Run {
            selected,
            jobs,
            tcg,
        } = request(&["--jobs", "2", "--volume-tcg"])
        else {
            panic!("pas une exécution");
        };
        assert!(tcg);
        assert_eq!(jobs, Some(2));
        assert_eq!(
            selected.iter().map(|s| s.name).collect::<Vec<_>>(),
            [
                "dmesg-recovered",
                "dmesg-rotated",
                "dmesg-corrupt",
                "dmesg-unverified",
                "dmesg-undeletable"
            ]
        );
        // Partout ailleurs, KVM s'il est offert.
        for plain in [&[][..], &["--slow"], &["dmesg-recovered"]] {
            assert!(matches!(
                request(plain),
                TestRequest::Run { tcg: false, .. }
            ));
        }
        assert!(test_request(&args(&["--volume-tcg", "la57"]), scenarios()).is_err());
    }

    #[test]
    fn jobs_must_be_a_positive_number_given_once_in_front() {
        for bad in [
            &["--jobs"][..],
            &["--jobs", "0"],
            &["--jobs", "x", "menu-default"],
            &["--jobs", "2", "--jobs", "3"],
            &["menu-default", "--jobs", "2"],
            &["--jobs", "2", "--list"],
        ] {
            let err = test_request(&args(bad), scenarios()).unwrap_err();
            assert!(err.contains("--jobs"), "{bad:?} : {err}");
        }
    }

    #[test]
    fn the_first_line_gives_the_number_of_scenarios_and_of_jobs() {
        assert_eq!(jobs_line(28, 8, 0), "28 scénarios, 8 à la fois au plus");
        assert_eq!(jobs_line(1, 1, 0), "1 scénario, 1 à la fois au plus");
        // Les lents attendent plus qu'ils ne calculent : à côté.
        assert_eq!(
            jobs_line(29, 8, 1),
            "29 scénarios, 8 à la fois au plus, et 1 lent à côté"
        );
        assert_eq!(
            jobs_line(3, 1, 2),
            "3 scénarios, 1 à la fois au plus, et 2 lents à côté"
        );
    }

    #[test]
    fn list_is_a_request_of_its_own() {
        assert!(matches!(
            test_request(&args(&["--list"]), scenarios()),
            Ok(TestRequest::List)
        ));
    }

    #[test]
    fn the_list_names_every_scenario_with_its_purpose_and_speed() {
        let all = scenarios();
        let lines = list_lines(&all);
        assert_eq!(lines.len(), all.len());
        for (line, s) in lines.iter().zip(&all) {
            assert!(line.starts_with(s.name), "{line}");
            assert!(line.ends_with(s.purpose), "{line}");
            let speed = line[s.name.len()..].split_whitespace().next().unwrap();
            assert_eq!(speed, if s.slow { "lent" } else { "normal" }, "{line}");
        }
        // Colonnes alignées : l'objet commence au même endroit partout.
        let starts: Vec<usize> = lines
            .iter()
            .zip(&all)
            .map(|(line, s)| line.len() - s.purpose.len())
            .collect();
        assert!(starts.windows(2).all(|w| w[0] == w[1]), "{lines:#?}");
    }

    #[test]
    fn each_scenario_line_gives_its_duration() {
        let elapsed = Duration::from_millis(2_340);
        assert_eq!(
            scenario_line("menu-default", &Ok(()), elapsed),
            "scénario menu-default ... ok (2,4 s)"
        );
        assert_eq!(
            scenario_line("la57", &Err("délai dépassé".to_string()), elapsed),
            "scénario la57 ... FAILED (2,4 s) : délai dépassé"
        );
    }

    #[test]
    fn test_timeout_defaults_to_sixty_seconds() {
        assert_eq!(parse_timeout(None), Ok(Duration::from_secs(60)));
        assert_eq!(parse_timeout(Some("")), Ok(Duration::from_secs(60)));
    }

    #[test]
    fn test_timeout_takes_a_positive_number_of_seconds() {
        assert_eq!(parse_timeout(Some("1")), Ok(Duration::from_secs(1)));
        assert_eq!(parse_timeout(Some("120")), Ok(Duration::from_secs(120)));
    }

    #[test]
    fn test_timeout_rejects_zero_and_non_numbers() {
        for bad in [
            "0",
            "abc",
            "-5",
            "1.5",
            " 60",
            "60s",
            "99999999999999999999",
        ] {
            let err = parse_timeout(Some(bad)).unwrap_err();
            assert!(
                err.contains("GALET_TEST_TIMEOUT") && err.contains(bad),
                "{bad} : {err}"
            );
        }
    }

    /// Exécute `script` (QEMU simulé par `sh`) sous le moniteur du scénario
    /// `name`, comme `run_scenario` ; renvoie la fin, le verdict et la durée.
    fn simulated(name: &str, script: &str) -> (RunEnd, Result<(), String>, Duration) {
        let s = scenarios().into_iter().find(|s| s.name == name).unwrap();
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script]);
        let start = std::time::Instant::now();
        let mut monitor = Monitor::new(&s);
        let run = run_with_timeout(cmd, Duration::from_secs(20), &s.input, &mut |line| {
            monitor.line(line)
        })
        .unwrap();
        let verdict = verdict(&s, &run.output, &run.end, &run.sent_at);
        (run.end, verdict, start.elapsed())
    }

    const REFUSED_THEN_RETURNED: &str = "echo 'boot: error: cannot map kernel: writable and \
         executable segment'; echo 'Appuyez sur une touche pour revenir au menu.'; echo 'Silex boot menu'";

    #[test]
    fn a_refusal_followed_by_a_boot_fails_the_scenario() {
        let (end, verdict, elapsed) = simulated(
            "wx-segment",
            &format!(
                "{REFUSED_THEN_RETURNED}; sleep 0.5; echo 'init: all checks passed'; exec sleep 60"
            ),
        );
        assert_eq!(end, RunEnd::Stopped);
        let err = verdict.unwrap_err();
        assert!(err.contains("init: all checks passed"), "{err}");
        assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
    }

    #[test]
    fn a_refusal_alone_passes_after_the_grace_period() {
        let (end, verdict, elapsed) = simulated(
            "wx-segment",
            &format!("{REFUSED_THEN_RETURNED}; exec sleep 60"),
        );
        assert_eq!(end, RunEnd::Matched);
        assert_eq!(verdict, Ok(()));
        assert!(elapsed >= scenario::GRACE, "{elapsed:?}");
        assert!(
            elapsed < scenario::GRACE + Duration::from_secs(2),
            "{elapsed:?}"
        );
    }

    #[test]
    fn a_forbidden_text_fails_at_once_even_when_expectations_are_unmet() {
        // Avant : rien ne s'arrêtait avant le délai (« délai dépassé »).
        let (end, verdict, elapsed) = simulated(
            "corrupt-kernel",
            "echo 'init: all checks passed'; exec sleep 60",
        );
        assert_eq!(end, RunEnd::Stopped);
        assert!(
            verdict
                .unwrap_err()
                .contains("texte interdit présent : « init: all checks passed »")
        );
        assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
    }

    #[test]
    fn qemu_runs_in_the_workspace_root() {
        let firmware = Firmware {
            code: PathBuf::from("/c.fd"),
            vars: PathBuf::from("/v.fd"),
        };
        let settings = QemuSettings {
            ovmf: ovmf::Ovmf {
                code: PathBuf::from("/c.fd"),
                vars: PathBuf::from("/v.fd"),
            },
            tcg_forced: true,
            timeout: None,
            jobs: None,
        };
        let cmd = qemu_command(
            &settings,
            &firmware,
            Path::new("/esp"),
            true,
            false,
            Machine {
                reboots: false,
                memory_mib: 512,
                cpu_flags: &[],
                machine_flags: &[],
                display: Display::NoGop,
            },
        );
        assert!(
            cmd.get_args()
                .collect::<Vec<_>>()
                .windows(2)
                .any(|w| w == ["-vga", "none"]),
            "{cmd:?}"
        );
        assert!(cmd.get_args().any(|a| a == "max,la57=off"), "{cmd:?}");
        assert!(cmd.get_args().any(|a| a == "512M"), "{cmd:?}");
        assert_eq!(
            cmd.get_current_dir(),
            Some(check::workspace_root().as_path())
        );
        assert_eq!(cmd.get_program(), "qemu-system-x86_64");
    }

    #[test]
    fn vars_copy_is_fresh_and_writable_even_from_a_read_only_source() {
        let dir = crate::build::scratch_dir("vars");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("OVMF_VARS.fd");
        let dst = dir.join("copy.fd");
        fs::write(&src, b"pristine").unwrap();
        let mut read_only = fs::metadata(&src).unwrap().permissions();
        read_only.set_readonly(true);
        fs::set_permissions(&src, read_only).unwrap();

        fresh_vars_copy(&src, &dst).unwrap();
        fs::write(&dst, b"modified by a run").unwrap();
        fresh_vars_copy(&src, &dst).unwrap();

        assert_eq!(fs::read(&dst).unwrap(), b"pristine");
        assert!(!fs::metadata(&dst).unwrap().permissions().readonly());
        fs::remove_dir_all(&dir).unwrap();
    }
}
