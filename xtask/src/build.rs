//! Compilation du noyau et du chargeur, assemblage de l'ESP.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use basalte_boot_info::{BOOT_IMAGE_PATH, KERNEL_PATH};
use basalte_bootmenu::{FALLBACK_LOADER_PATH, testos};

use crate::check::{root_command, workspace_root};
use crate::env;

const KERNEL_TARGET: &str = "x86_64-unknown-none";
const BOOT_TARGET: &str = "x86_64-unknown-uefi";

/// Chemin relatif à la racine de l'ESP (séparateur `/`) d'un chemin UEFI
/// (depuis la racine du volume, séparateur `\`) : les chemins de l'ESP
/// n'ont ainsi qu'une définition, celle que lisent le chargeur et le
/// micrologiciel.
fn esp_path(uefi_path: &str) -> String {
    uefi_path.trim_start_matches('\\').replace('\\', "/")
}

/// Échoue clairement si le dossier `<dir>/Cargo.toml` est absent de `root`.
fn require_crate(root: &Path, dir: &str) -> io::Result<()> {
    if root.join(dir).join("Cargo.toml").is_file() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("la crate `{dir}` n'existe pas encore ({dir}/Cargo.toml introuvable)"),
        ))
    }
}

/// Séparateur des arguments de `CARGO_ENCODED_RUSTFLAGS`.
const ENCODED_SEPARATOR: char = '\x1f';

/// Drapeaux du compilateur pour le noyau, au format de
/// `CARGO_ENCODED_RUSTFLAGS` : ceux hérités de l'environnement, pris
/// exactement comme cargo les prend, suivis de `-C relocation-model=static`.
/// `encoded` est la valeur de `CARGO_ENCODED_RUSTFLAGS`, `plain` celle de
/// `RUSTFLAGS` (`None` : variable absente). Ordre de cargo : si
/// `CARGO_ENCODED_RUSTFLAGS` est définie, elle seule compte, même vide
/// (vide : aucun drapeau ; sinon coupée sur `0x1F`) ; sinon, si `RUSTFLAGS`
/// est définie, elle est coupée sur l'espace, chaque morceau débarrassé
/// des blancs à ses extrémités, les morceaux vides écartés ; sinon, aucun.
///
/// Pourquoi : le réglage de `.cargo/config.toml`
/// (`[target.x86_64-unknown-none] rustflags`) est ignoré dès que
/// `RUSTFLAGS` ou `CARGO_ENCODED_RUSTFLAGS` est défini ; le noyau serait
/// alors lié en exécutable relogeable (`ET_DYN`, sections dynamiques), que
/// le chargeur refuse et que le script d'édition de liens rejette. Placé en
/// dernier, notre modèle l'emporte sur un modèle hérité contraire.
///
/// Limite : comme `xtask` définit toujours `CARGO_ENCODED_RUSTFLAGS` pour
/// le noyau, cargo ignore pour lui tout drapeau venu d'un fichier de
/// configuration (`[target.x86_64-unknown-none] rustflags`,
/// `[target.<cfg>] rustflags`, `[build] rustflags`), celui du dépôt comme
/// ceux de l'utilisateur (`~/.cargo/config.toml`, dossiers parents). Pour
/// passer des drapeaux au noyau construit par `xtask`, il faut passer par
/// `RUSTFLAGS` ou `CARGO_ENCODED_RUSTFLAGS`.
fn kernel_rustflags(encoded: Option<&str>, plain: Option<&str>) -> String {
    with_inherited_rustflags(encoded, plain, &["-C", "relocation-model=static"])
}

/// Drapeaux hérités (voir `kernel_rustflags`), suivis de `extra`, au format
/// de `CARGO_ENCODED_RUSTFLAGS`.
fn with_inherited_rustflags(encoded: Option<&str>, plain: Option<&str>, extra: &[&str]) -> String {
    let mut flags: Vec<&str> = match (encoded, plain) {
        (Some(""), _) => Vec::new(),
        (Some(encoded), _) => encoded.split(ENCODED_SEPARATOR).collect(),
        (None, Some(plain)) => plain
            .split(' ')
            .map(str::trim)
            .filter(|flag| !flag.is_empty())
            .collect(),
        (None, None) => Vec::new(),
    };
    flags.extend(extra);
    flags.join(&ENCODED_SEPARATOR.to_string())
}

/// Drapeaux du compilateur pour le chargeur : ceux hérités (comme pour le
/// noyau, voir `kernel_rustflags`), puis de quoi rendre le binaire
/// anonyme et reproductible. Les emplacements des paniques de la crate
/// `uefi` (chemins de sa source, sous `cargo_home`) et ceux de l'espace de
/// travail (`root`) sont récrits en `/cargo` et `/basalte`
/// (`--remap-path-prefix`) : aucun chemin de la machine qui construit ; et
/// l'éditeur de liens PE/COFF reçoit `/Brepro`, qui remplace la date de
/// l'en-tête par une empreinte du contenu, et `/DEBUG:NONE` : ni fichier
/// PDB ni répertoire de débogage, dont l'identifiant changeait à chaque
/// édition de liens (mesuré : deux constructions des mêmes sources ne
/// différaient que par ces octets).
fn loader_rustflags(
    encoded: Option<&str>,
    plain: Option<&str>,
    cargo_home: &Path,
    root: &Path,
) -> String {
    let remap_cargo = format!("--remap-path-prefix={}=/cargo", cargo_home.display());
    let remap_root = format!("--remap-path-prefix={}=/basalte", root.display());
    with_inherited_rustflags(
        encoded,
        plain,
        &[
            &remap_cargo,
            &remap_root,
            "-C",
            "link-arg=/Brepro",
            "-C",
            "link-arg=/DEBUG:NONE",
        ],
    )
}

/// Dossier de cargo (`CARGO_HOME`, ou `.cargo` dans `HOME`), d'après les
/// valeurs `cargo_home` et `home` de ces variables (vides : absentes).
pub fn cargo_home(cargo_home: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
    match (cargo_home, home) {
        (Some(dir), _) if !dir.is_empty() => Some(PathBuf::from(dir)),
        (_, Some(home)) if !home.is_empty() => Some(Path::new(home).join(".cargo")),
        _ => None,
    }
}

/// [`cargo_home`] d'après l'environnement du processus ; une valeur qui
/// n'est pas de l'Unicode valide est une erreur.
fn process_cargo_home() -> io::Result<PathBuf> {
    let dir = env::var("CARGO_HOME").map_err(io::Error::other)?;
    let home = env::var("HOME").map_err(io::Error::other)?;
    cargo_home(dir.as_deref(), home.as_deref())
        .ok_or_else(|| io::Error::other("ni CARGO_HOME ni HOME : dossier de cargo inconnu"))
}

/// Premier de `paths` dont le texte figure dans `binary` : un binaire à
/// distribuer ne doit nommer aucun chemin de la machine qui l'a construit.
pub fn local_path_in(binary: &[u8], paths: &[&Path]) -> Option<PathBuf> {
    paths
        .iter()
        .find(|path| {
            let needle = path.as_os_str().as_encoded_bytes();
            !needle.is_empty() && binary.windows(needle.len()).any(|w| w == needle)
        })
        .map(|path| path.to_path_buf())
}

/// Refuse un binaire `name` qui nomme le dossier de cargo ou la racine du
/// dépôt de cette machine (voir [`local_path_in`]).
pub fn verify_anonymous(name: &str, binary: &[u8]) -> io::Result<()> {
    let (cargo, root) = (process_cargo_home()?, workspace_root());
    match local_path_in(binary, &[&cargo, &root]) {
        Some(path) => Err(io::Error::other(format!(
            "{name} contient le chemin local {}",
            path.display()
        ))),
        None => Ok(()),
    }
}

/// Début de la marque qu'un noyau compilé avec une fonctionnalité de test
/// porte dans ses données : toute fonctionnalité du noyau implique
/// `test-build` (`kernel/src/features.rs`, `TEST_BUILD`) ; les appels de
/// développement ont en plus la leur (`debug-syscalls` :
/// `kernel/src/dispatch.rs`, `DEBUG_BUILD`).
pub const TEST_BUILD_MARKER: &[u8] = b"BASALTE-TEST-BUILD: ";

/// Fonctionnalité des appels de développement (`debug_write`), ajoutée à
/// chaque noyau sauf celui de `dist`.
pub const DEBUG_SYSCALLS: &str = "debug-syscalls";

/// Refus d'un binaire qui porte [`TEST_BUILD_MARKER`] : jamais dans
/// l'archive de `dist`.
pub fn verify_not_test_build(name: &str, binary: &[u8]) -> io::Result<()> {
    if binary
        .windows(TEST_BUILD_MARKER.len())
        .any(|w| w == TEST_BUILD_MARKER)
    {
        return Err(io::Error::other(format!(
            "{name} est compilé avec une fonctionnalité de test (selftest-*, bench, test-kpti-on, test-kpti-off, debug-syscalls) ou contient l'init de test"
        )));
    }
    Ok(())
}

/// Dossier cible de cargo pour toutes les compilations lancées par `xtask`,
/// et d'où il lit les artefacts : `<racine>/target`. Passé explicitement à
/// cargo (`--target-dir`), il ne dépend ni de `CARGO_TARGET_DIR` ni d'une
/// configuration de cargo : `xtask` lit toujours ce que cargo vient
/// d'écrire, jamais un binaire périmé laissé ailleurs.
pub fn target_dir() -> PathBuf {
    workspace_root().join("target")
}

/// Paquet compilé pour les scénarios.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Package {
    Kernel,
    Boot,
    Testos,
    /// Le noyau de `dist` : sans [`DEBUG_SYSCALLS`] (scénario `dist-boot`).
    DistKernel,
}

impl Package {
    /// Nom du paquet Cargo.
    pub fn name(self) -> &'static str {
        match self {
            Self::Kernel | Self::DistKernel => crate::changed::KERNEL,
            Self::Boot => crate::changed::BOOT,
            Self::Testos => crate::changed::TESTOS,
        }
    }
}

/// Dossier cible d'une construction de `package` avec `features` :
/// `target` lui-même pour une construction simple (sans fonctionnalité),
/// sinon `target/variants/<paquet>`, commun à toutes les variantes du
/// paquet (auto-tests du noyau ou du chargeur, modes d'inscription de
/// testos). Les chemins que lisent `build`, `run` et `dist` ne sont donc
/// écrits que par des constructions simples, même quand un `test` tourne
/// en parallèle. Dans le dossier commun, les dépendances du paquet ne
/// sont compilées qu'une fois ; cargo y garde chaque variante dans son
/// propre fichier (`deps/<paquet>-<empreinte des fonctionnalités>`) et ne
/// recompile pas une variante inchangée, mais ne copie à l'emplacement lu
/// (`release/<artefact>`) que la dernière construite : une variante est
/// lue aussitôt après sa compilation, sous verrou (`cargo_build`).
fn variant_target_dir(target: &Path, package: Package, features: &[&str]) -> PathBuf {
    if features.is_empty() {
        target.to_path_buf()
    } else {
        target.join("variants").join(package.name())
    }
}

/// Variantes `variants` regroupées par dossier cible
/// (`variant_target_dir`), dans leur ordre : chaque groupe se compile
/// variante après variante (cargo n'en compilerait de toute façon qu'une à
/// la fois dans un même dossier), les groupes en même temps.
pub fn build_chains(target: &Path, variants: &[Variant]) -> Vec<Vec<Variant>> {
    let mut chains: Vec<(PathBuf, Vec<Variant>)> = Vec::new();
    for variant in variants {
        let dir = variant_target_dir(target, variant.package, &variant.features);
        match chains.iter_mut().find(|(d, _)| *d == dir) {
            Some((_, chain)) => chain.push(variant.clone()),
            None => chains.push((dir, vec![variant.clone()])),
        }
    }
    chains.into_iter().map(|(_, chain)| chain).collect()
}

/// Une construction d'un scénario : un paquet et ses fonctionnalités,
/// triées, sans doublon (même ensemble, même variante).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Variant {
    pub package: Package,
    pub features: Vec<&'static str>,
}

impl Variant {
    pub fn new(package: Package, features: &[&'static str]) -> Self {
        let mut features = features.to_vec();
        features.sort_unstable();
        features.dedup();
        Self { package, features }
    }

    /// Nom lisible : `basalte-kernel`, `basalte-kernel (dist)`, ou
    /// `basalte-boot (selftest, …)`.
    pub fn describe(&self) -> String {
        let package = self.package.name();
        if self.package == Package::DistKernel {
            format!("{package} (dist)")
        } else if self.features.is_empty() {
            package.to_string()
        } else {
            format!("{package} ({})", self.features.join(", "))
        }
    }
}

/// Arguments de `cargo` pour compiler `package` en `--release` pour
/// `target`, avec `features`, dans `target_dir` ; `--locked` : jamais de
/// mise à jour implicite de `Cargo.lock`.
fn cargo_build_args(
    package: &str,
    target: &str,
    features: &[&str],
    target_dir: &Path,
) -> Vec<String> {
    let mut args: Vec<String> = ["build", "--release", "--locked", "--target-dir"]
        .map(String::from)
        .to_vec();
    args.push(target_dir.display().to_string());
    args.extend(["-p", package, "--target", target].map(String::from));
    if !features.is_empty() {
        args.push("--features".to_string());
        args.push(features.join(","));
    }
    args
}

/// Artefact `artifact` d'une compilation `--release` pour `target` dans
/// `target_dir`.
fn artifact_path(target_dir: &Path, target: &str, artifact: &str) -> PathBuf {
    target_dir.join(target).join("release").join(artifact)
}

/// Commande cargo qui compile `package` (voir `cargo_build_args`), lancée
/// depuis la racine de l'espace de travail, avec `envs` en plus dans son
/// environnement.
fn cargo_build_command(
    package: &str,
    target: &str,
    features: &[&str],
    target_dir: &Path,
    envs: &[(&str, &str)],
) -> Command {
    let mut cmd = root_command("cargo");
    cmd.args(cargo_build_args(package, target, features, target_dir))
        .envs(envs.iter().copied());
    cmd
}

/// Sortie de cargo pendant une compilation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CargoOutput {
    /// Affichée au fil de l'eau (`build`, `run`, `dist`).
    Shown,
    /// Recueillie, et rendue entière dans l'erreur si la compilation
    /// échoue : les variantes des scénarios se compilent en même temps,
    /// leurs sorties ne s'entremêlent pas.
    Captured,
}

/// Compile `package` en `--release` pour `target` (avec `envs` en plus dans
/// l'environnement de cargo), dans le dossier cible de sa variante
/// (`variant_target_dir`), et renvoie l'artefact. Pour une variante (avec
/// fonctionnalités), compilation et lecture se font sous le verrou
/// `target/variants/<paquet>.lock` : un autre `xtask` qui compilerait au
/// même moment une autre variante du paquet dans le même dossier ne peut
/// pas remplacer l'artefact entre la fin de cargo et sa lecture.
fn cargo_build(
    package: Package,
    target: &str,
    features: &[&str],
    envs: &[(&str, &str)],
    artifact: &str,
    output: CargoOutput,
) -> io::Result<Vec<u8>> {
    let dir = match package {
        Package::Kernel | Package::DistKernel => "kernel",
        Package::Boot => "boot",
        Package::Testos => "test/testos",
    };
    require_crate(&workspace_root(), dir)?;
    let target_dir = variant_target_dir(&self::target_dir(), package, features);
    let _lock = if features.is_empty() {
        None
    } else {
        fs::create_dir_all(&target_dir)?;
        let lock = fs::File::create(target_dir.with_extension("lock"))?;
        lock.lock()?;
        Some(lock)
    };
    let name = package.name();
    let mut cmd = cargo_build_command(name, target, features, &target_dir, envs);
    let failure = match output {
        CargoOutput::Shown => (!cmd.status()?.success()).then(String::new),
        CargoOutput::Captured => {
            let out = cmd.stdin(Stdio::null()).output()?;
            (!out.status.success()).then(|| {
                format!(
                    "\n--- sortie de cargo ---\n{}{}--- fin ---",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                )
            })
        }
    };
    if let Some(details) = failure {
        return Err(io::Error::other(format!(
            "la compilation de {name} a échoué{details}"
        )));
    }
    fs::read(artifact_path(&target_dir, target, artifact))
}

/// Compile `basalte-kernel` (avec ses fonctionnalités) et renvoie l'ELF.
/// `-C relocation-model=static` est passé par `CARGO_ENCODED_RUSTFLAGS`,
/// qui garde les drapeaux hérités (voir `kernel_rustflags`).
pub fn build_kernel(features: &[&str]) -> io::Result<Vec<u8>> {
    kernel(features, CargoOutput::Shown)
}

/// Noyau de `dist` : sans aucune fonctionnalité, pas même
/// [`DEBUG_SYSCALLS`].
pub fn build_release_kernel() -> io::Result<Vec<u8>> {
    kernel_with(&[], CargoOutput::Shown)
}

/// Noyau de `run` et `test` : `features` plus [`DEBUG_SYSCALLS`].
fn kernel(features: &[&str], output: CargoOutput) -> io::Result<Vec<u8>> {
    let mut all = features.to_vec();
    all.push(DEBUG_SYSCALLS);
    kernel_with(&all, output)
}

fn kernel_with(features: &[&str], output: CargoOutput) -> io::Result<Vec<u8>> {
    let encoded = env::var("CARGO_ENCODED_RUSTFLAGS").map_err(io::Error::other)?;
    let plain = env::var("RUSTFLAGS").map_err(io::Error::other)?;
    let rustflags = kernel_rustflags(encoded.as_deref(), plain.as_deref());
    cargo_build(
        Package::Kernel,
        KERNEL_TARGET,
        features,
        &[("CARGO_ENCODED_RUSTFLAGS", &rustflags)],
        "basalte-kernel",
        output,
    )
}

/// Programmes de l'image de démarrage : (paquet, binaire), `init` d'abord.
pub const USER_PROGRAMS: [(&str, &str); 1] = [("basalte-init", "init")];

/// Drapeaux des programmes : exécutables statiques indépendants de la
/// position (`x86_64-unknown-none` les lie ainsi dès que le modèle de
/// relogement est `pie`), chaque segment au début d'une page
/// (`-z separate-loadable-segments` de `ld.lld`) comme l'exige
/// `basalte_elf::pie`.
fn user_rustflags(encoded: Option<&str>, plain: Option<&str>) -> String {
    with_inherited_rustflags(
        encoded,
        plain,
        &[
            "-C",
            "relocation-model=pie",
            "-C",
            "link-arg=-zseparate-loadable-segments",
        ],
    )
}

/// `init` de l'archive `dist` : (paquet, binaire), placé dans l'image sous
/// le nom `init`. Sans appel de développement : il ne fait que vérifier
/// sans écrire, puis attendre.
pub const DIST_INIT: (&str, &str) = ("basalte-dist-init", "dist-init");

/// Image de démarrage des scénarios, de `run` et de `build` : les
/// programmes de test (`USER_PROGRAMS`, chacun sous le nom de son binaire).
pub fn build_boot_image(shown: bool) -> io::Result<Vec<u8>> {
    let [(package, binary)] = USER_PROGRAMS;
    build_image(&[(package, binary, binary)], &[], shown)
}

/// Image de démarrage de `dist` (et du scénario `dist-boot`) : le seul
/// [`DIST_INIT`], sous le nom `init`.
pub fn build_dist_boot_image(shown: bool) -> io::Result<Vec<u8>> {
    build_image(&[(DIST_INIT.0, DIST_INIT.1, "init")], &[], shown)
}

/// Fonctionnalité de [`DIST_INIT`] qui le fait finir en code 0 juste après
/// ses vérifications (scénario `dist-checks`) ; elle lui donne la marque de
/// test ([`TEST_BUILD_MARKER`]).
pub const DIST_INIT_EXIT: &str = "exit-after-checks";

/// Image de démarrage du scénario `dist-checks` : [`DIST_INIT`] avec
/// [`DIST_INIT_EXIT`], sous le nom `init`. Jamais dans l'archive.
pub fn build_dist_checks_image(shown: bool) -> io::Result<Vec<u8>> {
    build_image(
        &[(DIST_INIT.0, DIST_INIT.1, "init")],
        &[DIST_INIT_EXIT],
        shown,
    )
}

/// Compile les programmes `programs` (paquet, binaire, nom dans l'image ;
/// avec `features` ; dans `target/user` : leurs drapeaux diffèrent de ceux
/// du noyau), vérifie chacun comme le noyau le fera
/// (`basalte_elf::pie::Pie::parse`) et rend l'image de démarrage
/// (`basalte-bootimg`).
fn build_image(
    programs: &[(&str, &str, &'static str)],
    features: &[&str],
    shown: bool,
) -> io::Result<Vec<u8>> {
    let encoded = env::var("CARGO_ENCODED_RUSTFLAGS").map_err(io::Error::other)?;
    let plain = env::var("RUSTFLAGS").map_err(io::Error::other)?;
    let rustflags = user_rustflags(encoded.as_deref(), plain.as_deref());
    let target_dir = target_dir().join("user");
    let mut built = Vec::new();
    for &(package, binary, name) in programs {
        let mut cmd = cargo_build_command(
            package,
            KERNEL_TARGET,
            features,
            &target_dir,
            &[("CARGO_ENCODED_RUSTFLAGS", &rustflags)],
        );
        let ok = if shown {
            cmd.status()?.success()
        } else {
            let out = cmd.stdin(Stdio::null()).output()?;
            if !out.status.success() {
                return Err(io::Error::other(format!(
                    "la compilation de {package} a échoué\n--- sortie de cargo ---\n{}--- fin ---",
                    String::from_utf8_lossy(&out.stderr)
                )));
            }
            true
        };
        if !ok {
            return Err(io::Error::other(format!(
                "la compilation de {package} a échoué"
            )));
        }
        let bytes = fs::read(artifact_path(&target_dir, KERNEL_TARGET, binary))?;
        basalte_elf::pie::Pie::parse(&bytes)
            .map_err(|e| io::Error::other(format!("{binary} refusé : {e}")))?;
        built.push((name, bytes));
    }
    boot_image(&built)
}

/// Image de démarrage des programmes `programs` (nom, octets).
pub fn boot_image(programs: &[(&str, Vec<u8>)]) -> io::Result<Vec<u8>> {
    let entries: Vec<(&str, &[u8])> = programs.iter().map(|(n, b)| (*n, b.as_slice())).collect();
    let lens: Vec<usize> = entries.iter().map(|e| e.1.len()).collect();
    let mut image = vec![0u8; basalte_bootimg::image_len(&lens)];
    basalte_bootimg::write(&entries, &mut image)
        .map_err(|e| io::Error::other(format!("image de démarrage : {e}")))?;
    Ok(image)
}

/// Compile `basalte-testos` (application UEFI de test, avec ses
/// fonctionnalités) et la renvoie.
fn testos(features: &[&str], output: CargoOutput) -> io::Result<Vec<u8>> {
    cargo_build(
        Package::Testos,
        BOOT_TARGET,
        features,
        &[],
        "basalte-testos.efi",
        output,
    )
}

/// Compile `basalte-boot` (avec ses fonctionnalités) et renvoie l'application EFI.
pub fn build_boot(features: &[&str]) -> io::Result<Vec<u8>> {
    boot(features, CargoOutput::Shown)
}

fn boot(features: &[&str], output: CargoOutput) -> io::Result<Vec<u8>> {
    let encoded = env::var("CARGO_ENCODED_RUSTFLAGS").map_err(io::Error::other)?;
    let plain = env::var("RUSTFLAGS").map_err(io::Error::other)?;
    let rustflags = loader_rustflags(
        encoded.as_deref(),
        plain.as_deref(),
        &process_cargo_home()?,
        &workspace_root(),
    );
    cargo_build(
        Package::Boot,
        BOOT_TARGET,
        features,
        &[("CARGO_ENCODED_RUSTFLAGS", &rustflags)],
        "basalte-boot.efi",
        output,
    )
}

/// Compile `variant` dans son propre dossier cible (`variant_target_dir`)
/// sans rien afficher, et renvoie son artefact ; en cas d'échec, l'erreur
/// contient toute la sortie de cargo.
pub fn build_variant(variant: &Variant) -> io::Result<Vec<u8>> {
    let output = CargoOutput::Captured;
    match variant.package {
        Package::Kernel => kernel(&variant.features, output),
        Package::DistKernel => kernel_with(&variant.features, output),
        Package::Boot => boot(&variant.features, output),
        Package::Testos => testos(&variant.features, output),
    }
}

/// Supprime le dossier `dir` et son contenu s'il existe ; son absence n'est
/// pas une erreur, tout autre échec l'est (avec le chemin) : une ESP dont
/// l'ancien contenu n'a pu être effacé ne doit pas servir à un scénario.
fn remove_dir_if_present(dir: &Path) -> io::Result<()> {
    match fs::remove_dir_all(dir) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(io::Error::new(
            err.kind(),
            format!("suppression de {} impossible : {err}", dir.display()),
        )),
        _ => Ok(()),
    }
}

/// Vide `esp_dir` puis y écrit `files` (chemin relatif, contenu).
fn write_esp(esp_dir: &Path, files: &[(&str, &[u8])]) -> io::Result<PathBuf> {
    remove_dir_if_present(esp_dir)?;
    for (path, content) in files {
        let path = esp_dir.join(path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, content)?;
    }
    Ok(esp_dir.to_path_buf())
}

/// `silex/kernel.elf` placé sur l'ESP d'un scénario.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KernelImage {
    /// Le noyau compilé, tel quel.
    Built,
    /// 64 octets `0xAA` : pas un ELF.
    Garbage,
    /// Le noyau compilé, dernier segment `PT_LOAD` déplacé à
    /// `LOWER_HALF_SEGMENT_ADDR` (moitié basse), pour éprouver le refus du
    /// chargeur.
    LowerHalfSegment,
    /// Le noyau compilé, dernier segment `PT_LOAD` (données, RW) rendu aussi
    /// exécutable, pour éprouver le refus W+X du chargeur.
    WritableExecutableSegment,
    /// Le noyau compilé, image de démarrage remplacée par 64 octets `0xAA`,
    /// pour éprouver le refus du noyau.
    CorruptBootImage,
    /// Le noyau compilé, image de démarrage valide dont `init` est 64
    /// octets `0xAA` (pas un ELF), pour éprouver la vérification d'`init`.
    InvalidInit,
    /// Le noyau de `dist` (sans appel de développement), tel quel, avec
    /// l'image de démarrage de `dist` (`build_dist_boot_image`) : ce que
    /// démarre l'archive (scénario `dist-boot`).
    Dist,
    /// Le noyau de `dist`, avec l'image de `build_dist_checks_image`
    /// (`init` de `dist` fini après ses vérifications : scénario
    /// `dist-checks`).
    DistChecks,
}

/// Adresse virtuelle donnée au segment déplacé par `KernelImage::LowerHalfSegment`.
pub const LOWER_HALF_SEGMENT_ADDR: u64 = 0x40_0000;

const PT_LOAD: u32 = 1;

fn read_le<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    bytes.get(at..at.checked_add(N)?)?.try_into().ok()
}

/// Bit `PF_X` de `p_flags` : segment exécutable.
const PF_X: u32 = 1;

/// Copie de l'ELF `elf` où `patch` a modifié l'en-tête (56 octets) du
/// dernier segment `PT_LOAD` ; `None` si l'ELF n'a pas de tel segment ou si
/// sa table des segments est illisible.
fn patch_last_load_header(elf: &[u8], patch: impl FnOnce(&mut [u8])) -> Option<Vec<u8>> {
    let phoff = usize::try_from(u64::from_le_bytes(read_le(elf, 32)?)).ok()?;
    let phentsize = usize::from(u16::from_le_bytes(read_le(elf, 54)?));
    let phnum = usize::from(u16::from_le_bytes(read_le(elf, 56)?));
    let header = (0..phnum).rev().find_map(|i| {
        let at = phoff.checked_add(i.checked_mul(phentsize)?)?;
        (u32::from_le_bytes(read_le(elf, at)?) == PT_LOAD).then_some(at)
    })?;
    // L'en-tête entier (56 octets) doit tenir dans le fichier.
    let end = header.checked_add(56)?;
    let mut patched = elf.to_vec();
    patch(patched.get_mut(header..end)?);
    Some(patched)
}

/// Copie de l'ELF `elf` dont le dernier segment `PT_LOAD` reçoit l'adresse
/// virtuelle (et physique) `addr` (voir `patch_last_load_header`).
pub fn move_last_load_segment(elf: &[u8], addr: u64) -> Option<Vec<u8>> {
    patch_last_load_header(elf, |header| {
        // `p_vaddr` (+16) et `p_paddr` (+24).
        header[16..24].copy_from_slice(&addr.to_le_bytes());
        header[24..32].copy_from_slice(&addr.to_le_bytes());
    })
}

/// Copie de l'ELF `elf` dont le dernier segment `PT_LOAD` reçoit aussi le
/// droit d'exécution (`PF_X` dans `p_flags`, +4 ; voir
/// `patch_last_load_header`).
pub fn make_last_load_segment_executable(elf: &[u8]) -> Option<Vec<u8>> {
    patch_last_load_header(elf, |header| {
        let mut flags = [0; 4];
        flags.copy_from_slice(&header[4..8]);
        let flags = u32::from_le_bytes(flags) | PF_X;
        header[4..8].copy_from_slice(&flags.to_le_bytes());
    })
}

/// Contenu de `silex/kernel.elf` pour `image`, à partir du noyau compilé.
fn kernel_bytes(image: KernelImage, kernel: &[u8]) -> io::Result<Vec<u8>> {
    match image {
        KernelImage::Built
        | KernelImage::CorruptBootImage
        | KernelImage::InvalidInit
        | KernelImage::Dist
        | KernelImage::DistChecks => Ok(kernel.to_vec()),
        KernelImage::Garbage => Ok(vec![0xAA; 64]),
        KernelImage::LowerHalfSegment => move_last_load_segment(kernel, LOWER_HALF_SEGMENT_ADDR)
            .ok_or_else(|| {
                io::Error::other("noyau sans segment PT_LOAD : impossible de le déplacer")
            }),
        KernelImage::WritableExecutableSegment => make_last_load_segment_executable(kernel)
            .ok_or_else(|| {
                io::Error::other("noyau sans segment PT_LOAD : impossible de le rendre exécutable")
            }),
    }
}

/// Assemble l'ESP `<esp_dir>` : `EFI/BOOT/BOOTX64.EFI`, `silex/kernel.elf`
/// (selon `image`), `silex/boot.img` (`boot_image`) et, si fourni, `EFI/testos/testos.efi`. Renvoie `esp_dir`.
pub fn assemble_esp(
    esp_dir: &Path,
    boot: &[u8],
    kernel: &[u8],
    image: KernelImage,
    boot_image: &[u8],
    testos: Option<&[u8]>,
) -> io::Result<PathBuf> {
    let kernel = kernel_bytes(image, kernel)?;
    let (boot_path, kernel_path) = (esp_path(FALLBACK_LOADER_PATH), esp_path(KERNEL_PATH));
    let image_path = esp_path(BOOT_IMAGE_PATH);
    let invalid_init;
    let boot_image = match image {
        KernelImage::CorruptBootImage => &[0xAA; 64][..],
        KernelImage::InvalidInit => {
            invalid_init = self::boot_image(&[("init", vec![0xAA; 64])])?;
            invalid_init.as_slice()
        }
        _ => boot_image,
    };
    let testos_path = esp_path(testos::FILE_PATH);
    let mut files = vec![
        (boot_path.as_str(), boot),
        (kernel_path.as_str(), kernel.as_slice()),
        (image_path.as_str(), boot_image),
    ];
    if let Some(testos) = testos {
        files.push((testos_path.as_str(), testos));
    }
    write_esp(esp_dir, &files)
}

/// Fichiers (chemins relatifs, séparateur `/`, triés) sous `dir`.
fn files_under(dir: &Path) -> io::Result<Vec<String>> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(current) = pending.pop() {
        for entry in fs::read_dir(&current)? {
            let path = entry?.path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let relative = path.strip_prefix(dir).map_err(io::Error::other)?;
                found.push(relative.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    found.sort();
    Ok(found)
}

/// Vérifie que l'ESP `esp_dir` contient exactement le chargeur `boot` et le
/// noyau `kernel` (ceux que l'appelant vient de construire), et rien
/// d'autre ; sinon une erreur qui nomme le premier fichier en cause.
pub fn verify_plain_esp(
    esp_dir: &Path,
    boot: &[u8],
    kernel: &[u8],
    boot_image: &[u8],
) -> io::Result<()> {
    let expected = [
        (esp_path(FALLBACK_LOADER_PATH), boot),
        (esp_path(KERNEL_PATH), kernel),
        (esp_path(BOOT_IMAGE_PATH), boot_image),
    ];
    for file in files_under(esp_dir)? {
        match expected.iter().find(|(path, _)| *path == file) {
            Some((_, content)) if fs::read(esp_dir.join(&file))? == *content => {}
            Some(_) => {
                return Err(io::Error::other(format!(
                    "{file} n'est pas le binaire construit à l'instant"
                )));
            }
            None => return Err(io::Error::other(format!("{file} n'a rien à faire là"))),
        }
    }
    for (path, _) in &expected {
        if !esp_dir.join(path).is_file() {
            return Err(io::Error::other(format!("{path} manque")));
        }
    }
    Ok(())
}

/// Fichiers du dépôt joints à l'archive de `dist`, à côté de l'ESP : les
/// licences et le `NOTICE` qui les accompagne (ressources tierces), les
/// notes et la liste des dépendances.
pub const DIST_FILES: [&str; 6] = [
    "LICENSE-MIT",
    "LICENSE-APACHE",
    "NOTICE",
    "README.md",
    "CHANGELOG.md",
    "docs/dependencies.md",
];
/// Dossiers du dépôt dont l'archive de `dist` reprend les fichiers suivis
/// par git : le manuel, la conception et les plans, que le README cite.
/// Un fichier ignoré ou non suivi (pages de maquettes générées, par
/// exemple) n'entre jamais dans l'archive.
pub const DIST_DIRS: [&str; 3] = ["docs/manual", "docs/design", "docs/plans"];

/// Chemins de la sortie de `git ls-files -z` : chacun terminé par un octet
/// nul, sans guillemets ni échappement (`-z`). Un chemin qui n'est pas de
/// l'UTF-8 est converti avec remplacement : `tar` ne le trouve alors pas,
/// et l'archive échoue au lieu d'omettre le fichier.
pub fn parse_ls_files(output: &[u8]) -> Vec<String> {
    output
        .split(|&b| b == 0)
        .filter(|path| !path.is_empty())
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .collect()
}

/// Fichiers suivis par git sous les dossiers [`DIST_DIRS`] du dépôt
/// `root`, triés ; erreur si `git` échoue (pas un dépôt) ou si un dossier
/// n'a aucun fichier suivi.
fn tracked_dist_files(root: &Path) -> io::Result<Vec<String>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "-z", "--"])
        .args(DIST_DIRS)
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "git ls-files a échoué dans {}",
            root.display()
        )));
    }
    let mut files = parse_ls_files(&output.stdout);
    files.sort();
    for dir in DIST_DIRS {
        if !files.iter().any(|f| f.starts_with(&format!("{dir}/"))) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("aucun fichier suivi dans {dir}"),
            ));
        }
    }
    Ok(files)
}

/// Date (secondes depuis 1970) donnée à chaque entrée de l'archive
/// d'après `git_output`, sortie de `git log -1 --format=%ct` : la date du
/// commit `HEAD`, la même pour tous ceux qui construisent ce commit ; hors
/// de git (ou sortie illisible), l'époque fixe 0.
pub fn archive_mtime(git_output: Option<&str>) -> u64 {
    git_output
        .and_then(|out| out.trim().parse().ok())
        .unwrap_or(0)
}

/// Date de l'archive pour le dépôt courant (voir [`archive_mtime`]).
pub fn head_commit_time() -> u64 {
    let output = root_command("git")
        .args(["log", "-1", "--format=%ct"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok());
    archive_mtime(output.as_deref())
}

/// Cibles relatives des liens Markdown de `markdown` (`[texte](cible)`,
/// images comprises), sans ancre ; les adresses `http(s)://` sont omises.
/// Sert au test qui vérifie que l'archive contient tout ce que le README
/// cite.
#[cfg(test)]
fn relative_links(markdown: &str) -> Vec<&str> {
    markdown
        .split("](")
        .skip(1)
        .filter_map(|rest| rest.split(')').next())
        .map(|target| target.split('#').next().unwrap_or(target))
        .filter(|target| {
            !target.is_empty() && !target.starts_with("http://") && !target.starts_with("https://")
        })
        .collect()
}

/// Commande `tar` (GNU) qui crée l'archive de `dist` (voir
/// `create_archive`), lancée depuis la racine de l'espace de travail, avec
/// les fichiers suivis `tracked` des dossiers [`DIST_DIRS`] (chemins
/// relatifs à `root`, sans les dossiers eux-mêmes).
/// L'archive est reproductible et anonyme : entrées triées par nom,
/// propriétaire et groupe 0 sans nom, date `mtime` pour toutes, droits
/// fixés (`u=rwX,go=rX`, sans dépendre du `umask`), et `gzip -n`, qui
/// n'écrit ni nom ni date dans l'en-tête compressé.
fn tar_command(archive: &Path, esp: &Path, root: &Path, tracked: &[String], mtime: u64) -> Command {
    let mut cmd = root_command("tar");
    cmd.args([
        "--sort=name",
        "--owner=0",
        "--group=0",
        "--numeric-owner",
        "--mode=u=rwX,go=rX",
        "--format=gnu",
        "--use-compress-program=gzip -n",
    ])
    .arg(format!("--mtime=@{mtime}"))
    .arg("-cf")
    .arg(archive)
    .arg("-C")
    .arg(esp)
    .arg(".")
    .arg("-C")
    .arg(root)
    .args(DIST_FILES)
    .args(tracked);
    cmd
}

/// Crée l'archive `archive` (tar compressé par gzip, reproductible : voir
/// `tar_command`, chaque entrée datée `mtime`) : l'arborescence de l'ESP
/// `esp` à la racine, puis, depuis le dépôt git `root`, les fichiers
/// [`DIST_FILES`] et les fichiers suivis des dossiers [`DIST_DIRS`], sous
/// leurs chemins relatifs. Un fichier manquant, un dossier sans fichier
/// suivi ou un `root` qui n'est pas un dépôt git est une erreur avant
/// toute écriture.
pub fn create_archive(archive: &Path, esp: &Path, root: &Path, mtime: u64) -> io::Result<()> {
    for file in DIST_FILES {
        if !root.join(file).is_file() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{file} manque dans {}", root.display()),
            ));
        }
    }
    for dir in DIST_DIRS {
        if !root.join(dir).is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{dir} manque dans {}", root.display()),
            ));
        }
    }
    let tracked = tracked_dist_files(root)?;
    let status = tar_command(archive, esp, root, &tracked, mtime).status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other("tar a échoué"))
    }
}

/// Assemble l'ESP d'inscription : `basalte-testos` en `EFI/BOOT/BOOTX64.EFI`.
pub fn assemble_testos_esp(esp_dir: &Path, testos: &[u8]) -> io::Result<PathBuf> {
    write_esp(esp_dir, &[(&esp_path(FALLBACK_LOADER_PATH), testos)])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("basalte-xtask-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    const STATIC: &str = "-C\x1frelocation-model=static";

    #[test]
    fn loader_rustflags_hide_local_paths_and_fix_the_pe_timestamp() {
        let flags = loader_rustflags(
            Some("-D\x1fwarnings"),
            None,
            Path::new("/h/.cargo"),
            Path::new("/w/basalte"),
        );
        assert_eq!(
            flags.split('\x1f').collect::<Vec<_>>(),
            [
                "-D",
                "warnings",
                "--remap-path-prefix=/h/.cargo=/cargo",
                "--remap-path-prefix=/w/basalte=/basalte",
                "-C",
                "link-arg=/Brepro",
                "-C",
                "link-arg=/DEBUG:NONE",
            ]
        );
        assert!(
            loader_rustflags(None, None, Path::new("/c"), Path::new("/r")).starts_with("--remap")
        );
    }

    #[test]
    fn cargo_home_is_the_variable_or_dot_cargo_in_home() {
        assert_eq!(
            cargo_home(Some("/opt/cargo"), Some("/h")),
            Some(PathBuf::from("/opt/cargo"))
        );
        assert_eq!(
            cargo_home(None, Some("/h")),
            Some(PathBuf::from("/h/.cargo"))
        );
        assert_eq!(
            cargo_home(Some(""), Some("/h")),
            Some(PathBuf::from("/h/.cargo"))
        );
        assert_eq!(cargo_home(None, None), None);
    }

    #[test]
    fn a_binary_holding_a_local_path_is_found() {
        let paths = [Path::new("/w/u/.cargo"), Path::new("/w/u/basalte")];
        assert_eq!(local_path_in(b"..../cargo/registry/x.rs..", &paths), None);
        assert_eq!(
            local_path_in(b"..panic /w/u/.cargo/registry/src/x.rs..", &paths),
            Some(PathBuf::from("/w/u/.cargo"))
        );
        assert_eq!(
            local_path_in(b"/w/u/basalte/boot", &paths),
            Some(PathBuf::from("/w/u/basalte"))
        );
    }

    #[test]
    fn user_programs_are_position_independent_with_page_aligned_segments() {
        let flags = user_rustflags(Some("-Cdebuginfo=0"), None);
        let parts: Vec<&str> = flags.split(ENCODED_SEPARATOR).collect();
        assert_eq!(
            parts,
            [
                "-Cdebuginfo=0",
                "-C",
                "relocation-model=pie",
                "-C",
                "link-arg=-zseparate-loadable-segments"
            ]
        );
        assert_eq!(USER_PROGRAMS[0].1, "init");
    }

    #[test]
    fn kernel_rustflags_add_the_static_relocation_model() {
        assert_eq!(kernel_rustflags(None, None), STATIC);
        assert_eq!(kernel_rustflags(None, Some("")), STATIC);
        assert_eq!(kernel_rustflags(Some(""), None), STATIC);
    }

    #[test]
    fn kernel_rustflags_keep_inherited_flags_first() {
        // `RUSTFLAGS` : séparés par des espaces.
        assert_eq!(
            kernel_rustflags(None, Some("  -D warnings  -C opt-level=3 ")),
            format!("-D\x1fwarnings\x1f-C\x1fopt-level=3\x1f{STATIC}")
        );
        // `CARGO_ENCODED_RUSTFLAGS` (séparés par 0x1F) prime sur
        // `RUSTFLAGS`, comme pour cargo ; un argument peut contenir un blanc.
        assert_eq!(
            kernel_rustflags(Some("--cfg\x1ffoo=\"a b\""), Some("-D warnings")),
            format!("--cfg\x1ffoo=\"a b\"\x1f{STATIC}")
        );
        // Un modèle hérité contraire est suivi du nôtre : le dernier gagne.
        assert!(kernel_rustflags(None, Some("-C relocation-model=pic")).ends_with(STATIC));
    }

    #[test]
    fn kernel_rustflags_follow_cargo_precedence_exactly() {
        // `CARGO_ENCODED_RUSTFLAGS` défini, même vide : cargo ignore alors
        // `RUSTFLAGS` (vide : aucun drapeau hérité).
        assert_eq!(kernel_rustflags(Some(""), Some("-D warnings")), STATIC);
        assert_eq!(kernel_rustflags(Some(""), None), STATIC);
        // `RUSTFLAGS` défini mais vide, ou fait de blancs : aucun drapeau.
        assert_eq!(kernel_rustflags(None, Some("")), STATIC);
        assert_eq!(kernel_rustflags(None, Some("   ")), STATIC);
        assert_eq!(kernel_rustflags(None, None), STATIC);
        // Cargo coupe `RUSTFLAGS` sur l'espace seul, puis retire les blancs
        // aux extrémités de chaque morceau : une tabulation au milieu d'un
        // morceau y reste.
        assert_eq!(
            kernel_rustflags(None, Some("-D\twarnings -C\topt-level=3\t ")),
            format!("-D\twarnings\x1f-C\topt-level=3\x1f{STATIC}")
        );
    }

    /// Dépendance `basalte-bootmenu` déclarée dans le manifeste `manifest`.
    fn bootmenu_dependency(manifest: &str) -> String {
        let root = crate::check::workspace_root();
        let text = std::fs::read_to_string(root.join(manifest)).unwrap();
        text.lines()
            .find(|line| line.starts_with("basalte-bootmenu ="))
            .unwrap_or_else(|| panic!("{manifest} : pas de dépendance basalte-bootmenu"))
            .to_string()
    }

    #[test]
    fn only_testos_and_xtask_enable_the_testos_module_of_bootmenu() {
        // Le chargeur compile `basalte-bootmenu` sans son module `testos`
        // (aide aux tests) ; seuls `basalte-testos` et le banc de test l'ont.
        let root = crate::check::workspace_root();
        let bootmenu = std::fs::read_to_string(root.join("lib/bootmenu/Cargo.toml")).unwrap();
        assert!(bootmenu.contains("\ntestos = []"), "fonctionnalité testos");
        for manifest in ["test/testos/Cargo.toml", "xtask/Cargo.toml"] {
            assert!(
                bootmenu_dependency(manifest).contains("features = [\"testos\"]"),
                "{manifest}"
            );
        }
        assert!(!bootmenu_dependency("boot/Cargo.toml").contains("features"));
    }

    #[test]
    fn esp_paths_come_from_the_uefi_paths() {
        assert_eq!(esp_path(FALLBACK_LOADER_PATH), "EFI/BOOT/BOOTX64.EFI");
        assert_eq!(esp_path(KERNEL_PATH), "silex/kernel.elf");
        assert_eq!(esp_path(testos::FILE_PATH), "EFI/testos/testos.efi");
    }

    #[test]
    fn missing_crate_error_names_the_crate() {
        let err = require_crate(Path::new("/nonexistent-root"), "kernel").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert!(
            err.to_string().contains("kernel") && err.to_string().contains("n'existe pas encore")
        );
    }

    #[test]
    fn plain_builds_use_the_target_directory_itself() {
        let target = Path::new("/w/target");
        for package in [Package::Kernel, Package::Boot, Package::Testos] {
            assert_eq!(variant_target_dir(target, package, &[]), target);
        }
    }

    #[test]
    fn the_variants_of_a_package_share_one_directory_under_variants() {
        // Les dépendances d'un paquet (`uefi`…) n'y sont compilées qu'une
        // fois pour toutes ses variantes : chaque variante n'ajoute que
        // le paquet lui-même, dans un fichier propre à ses fonctionnalités.
        let target = Path::new("/w/target");
        assert_eq!(
            variant_target_dir(target, Package::Boot, &["selftest"]),
            Path::new("/w/target/variants/basalte-boot")
        );
        assert_eq!(
            variant_target_dir(target, Package::Boot, &["selftest-la57"]),
            variant_target_dir(target, Package::Boot, &["selftest", "selftest-no-nx"])
        );
        assert_eq!(
            variant_target_dir(target, Package::Kernel, &["selftest-oom"]),
            Path::new("/w/target/variants/basalte-kernel")
        );
        assert_eq!(
            variant_target_dir(target, Package::Testos, &["register-return"]),
            Path::new("/w/target/variants/basalte-testos")
        );
    }

    #[test]
    fn no_scenario_variant_writes_the_plain_artifacts() {
        // Ce que lisent `build`, `run` et `dist` (et le scénario `boot`) :
        // le dossier des constructions simples. Aucune construction avec
        // fonctionnalités, celles des scénarios comprises, n'y écrit.
        let target = target_dir();
        for v in crate::scenario::variants(&crate::scenario::scenarios("1.2.3")) {
            let dir = variant_target_dir(&target, v.package, &v.features);
            assert_eq!(dir == target, v.features.is_empty(), "{v:?}");
            assert!(dir.starts_with(&target), "{v:?}");
        }
    }

    #[test]
    fn variants_sharing_a_directory_are_built_one_after_the_other() {
        let target = Path::new("/w/target");
        let variants = [
            Variant::new(Package::Kernel, &[]),
            Variant::new(Package::Kernel, &["selftest-oom"]),
            Variant::new(Package::Kernel, &["selftest-panic"]),
            Variant::new(Package::Boot, &[]),
            Variant::new(Package::Boot, &["selftest"]),
            Variant::new(Package::Testos, &[]),
        ];
        let chains = build_chains(target, &variants);
        // Un enchaînement par dossier cible, dans l'ordre des variantes :
        // `target` (constructions simples des trois paquets, compilées
        // l'une après l'autre comme cargo le ferait de toute façon),
        // `variants/basalte-kernel`, `variants/basalte-boot`.
        assert_eq!(
            chains,
            [
                vec![
                    variants[0].clone(),
                    variants[3].clone(),
                    variants[5].clone()
                ],
                vec![variants[1].clone(), variants[2].clone()],
                vec![variants[4].clone()],
            ]
        );
        assert!(build_chains(target, &[]).is_empty());
    }

    #[test]
    fn nested_cargo_builds_are_locked_and_name_their_target_directory() {
        let args = cargo_build_args(
            "basalte-boot",
            BOOT_TARGET,
            &["selftest", "selftest-la57"],
            Path::new("/w/target/variants/x"),
        );
        assert_eq!(
            args.join(" "),
            "build --release --locked --target-dir /w/target/variants/x -p basalte-boot \
             --target x86_64-unknown-uefi --features selftest,selftest-la57"
        );
        let plain = cargo_build_args("basalte-kernel", KERNEL_TARGET, &[], Path::new("/w/target"));
        assert_eq!(
            plain.join(" "),
            "build --release --locked --target-dir /w/target -p basalte-kernel \
             --target x86_64-unknown-none"
        );
    }

    #[test]
    fn nested_builds_and_the_archive_run_in_the_workspace_root() {
        let cargo = cargo_build_command("basalte-boot", BOOT_TARGET, &[], Path::new("/w/t"), &[]);
        assert_eq!(cargo.get_current_dir(), Some(workspace_root().as_path()));
        let tar = tar_command(
            Path::new("/a.tar.gz"),
            Path::new("/esp"),
            Path::new("/repo"),
            &[],
            0,
        );
        assert_eq!(tar.get_current_dir(), Some(workspace_root().as_path()));
        assert_eq!(tar.get_program(), "tar");
    }

    #[test]
    fn artifacts_are_read_where_cargo_was_told_to_write_them() {
        assert_eq!(
            artifact_path(Path::new("/w/target"), BOOT_TARGET, "basalte-boot.efi"),
            Path::new("/w/target/x86_64-unknown-uefi/release/basalte-boot.efi")
        );
        assert_eq!(target_dir(), workspace_root().join("target"));
    }

    #[test]
    fn a_plain_esp_is_exactly_the_built_loader_and_kernel() {
        let root = temp_dir("verify");
        let esp =
            assemble_esp(&root, b"boot", b"kernel", KernelImage::Built, b"img", None).unwrap();
        assert!(verify_plain_esp(&esp, b"boot", b"kernel", b"img").is_ok());
        // Un autre chargeur (une variante écrite entre-temps) : refus.
        let err = verify_plain_esp(&esp, b"other", b"kernel", b"img").unwrap_err();
        assert!(err.to_string().contains("EFI/BOOT/BOOTX64.EFI"), "{err}");
        let err = verify_plain_esp(&esp, b"boot", b"other", b"img").unwrap_err();
        assert!(err.to_string().contains("silex/kernel.elf"), "{err}");
        // Un fichier de plus (testos d'un scénario) : refus aussi.
        assemble_esp(
            &root,
            b"boot",
            b"kernel",
            KernelImage::Built,
            b"img",
            Some(b"t"),
        )
        .unwrap();
        let err = verify_plain_esp(&esp, b"boot", b"kernel", b"img").unwrap_err();
        assert!(err.to_string().contains("EFI/testos/testos.efi"), "{err}");
        fs::remove_dir_all(root).unwrap();
    }

    /// Fichiers listés par `tar -tzf archive`, sans le `./` initial ni les
    /// dossiers, triés.
    fn archived_files(archive: &Path) -> Vec<String> {
        let out = Command::new("tar")
            .arg("-tzf")
            .arg(archive)
            .output()
            .unwrap();
        assert!(out.status.success());
        let mut files: Vec<String> = String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .map(|l| l.trim_start_matches("./").to_string())
            .filter(|l| !l.is_empty() && !l.ends_with('/'))
            .collect();
        files.sort();
        files
    }

    /// Exécute `git` dans `dir` (identité fixée : aucune configuration
    /// globale requise) et exige sa réussite.
    fn git(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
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

    /// Page générée, ignorée par git, laissée dans `docs/design` du dépôt
    /// factice : les outils de conception du bureau en produisent de telles.
    const STRAY: &str = "docs/design/mockups/stray.html";

    /// Dépôt git factice : chaque fichier de [`DIST_FILES`] et un fichier
    /// dans chaque dossier de [`DIST_DIRS`], tous suivis et validés ; une
    /// page ignorée par git ([`STRAY`]) ; et une ESP. Rend (racine, ESP).
    fn dist_fixture(name: &str) -> (PathBuf, PathBuf) {
        let root = temp_dir(name);
        for file in DIST_FILES {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, file.as_bytes()).unwrap();
        }
        for dir in DIST_DIRS {
            fs::create_dir_all(root.join(dir)).unwrap();
            fs::write(root.join(dir).join("page.html"), dir).unwrap();
        }
        fs::write(root.join("docs/manual/style.css"), "css").unwrap();
        fs::write(
            root.join(".gitignore"),
            "/esp/\n/*.tar.gz\n/docs/design/mockups/\n",
        )
        .unwrap();
        git(&root, &["init", "--quiet"]);
        git(&root, &["add", "."]);
        git(&root, &["commit", "--quiet", "-m", "initial"]);
        fs::create_dir_all(root.join(STRAY).parent().unwrap()).unwrap();
        fs::write(root.join(STRAY), "générée").unwrap();
        let esp = assemble_esp(
            &root.join("esp"),
            b"boot",
            b"kernel",
            KernelImage::Built,
            b"img",
            None,
        )
        .unwrap();
        (root, esp)
    }

    #[test]
    fn the_archive_holds_the_esp_the_licences_the_notes_and_the_documents() {
        let (root, esp) = dist_fixture("dist-root");
        let archive = root.join("basalte.tar.gz");
        create_archive(&archive, &esp, &root, 0).unwrap();
        assert_eq!(
            archived_files(&archive),
            [
                "CHANGELOG.md",
                "EFI/BOOT/BOOTX64.EFI",
                "LICENSE-APACHE",
                "LICENSE-MIT",
                "NOTICE",
                "README.md",
                "docs/dependencies.md",
                "docs/design/page.html",
                "docs/manual/page.html",
                "docs/manual/style.css",
                "docs/plans/page.html",
                "silex/boot.img",
                "silex/kernel.elf",
            ]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_tar_command_is_sorted_anonymous_and_dated() {
        let tar = tar_command(
            Path::new("/a.tar.gz"),
            Path::new("/esp"),
            Path::new("/repo"),
            &["docs/manual/index.html".to_string()],
            1234,
        );
        let args: Vec<String> = tar
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        for expected in [
            "--sort=name",
            "--owner=0",
            "--group=0",
            "--numeric-owner",
            "--mtime=@1234",
            "--mode=u=rwX,go=rX",
            "--use-compress-program=gzip -n",
        ] {
            assert!(args.iter().any(|a| a == expected), "{expected} : {args:?}");
        }
        // Les options précèdent la création et les chemins.
        let create = args.iter().position(|a| a == "-cf").unwrap();
        assert!(
            args[..create].iter().all(|a| a.starts_with("--")),
            "{args:?}"
        );
    }

    #[test]
    fn the_archive_records_no_owner_and_the_given_time() {
        let (root, esp) = dist_fixture("dist-anon");
        let archive = root.join("basalte.tar.gz");
        create_archive(&archive, &esp, &root, 1_700_000_000).unwrap();
        let out = Command::new("tar")
            .args(["--numeric-owner", "--full-time", "-tvzf"])
            .arg(&archive)
            .env("TZ", "UTC")
            .output()
            .unwrap();
        let listing = String::from_utf8(out.stdout).unwrap();
        for line in listing.lines() {
            assert!(line.contains(" 0/0 "), "{line}");
            assert!(line.contains("2023-11-14 22:13:20"), "{line}");
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_same_sources_give_the_same_archive_bytes() {
        let (root, esp) = dist_fixture("dist-repro");
        let first = root.join("first.tar.gz");
        create_archive(&first, &esp, &root, 42).unwrap();
        // Dates de modification changées, fichiers récrits dans un autre
        // ordre : l'archive ne doit pas changer.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        for file in DIST_FILES.iter().rev() {
            fs::write(root.join(file), file.as_bytes()).unwrap();
        }
        let second = root.join("second.tar.gz");
        create_archive(&second, &esp, &root, 42).unwrap();
        assert_eq!(fs::read(&first).unwrap(), fs::read(&second).unwrap());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ignored_files_of_the_archived_directories_stay_out_and_change_nothing() {
        let (root, esp) = dist_fixture("dist-ignored");
        let with_stray = root.join("with.tar.gz");
        create_archive(&with_stray, &esp, &root, 42).unwrap();
        assert!(
            !archived_files(&with_stray).iter().any(|f| f == STRAY),
            "{STRAY} archivé"
        );
        // Sans la page ignorée : exactement les mêmes octets.
        fs::remove_file(root.join(STRAY)).unwrap();
        let without = root.join("without.tar.gz");
        create_archive(&without, &esp, &root, 42).unwrap();
        assert_eq!(fs::read(&with_stray).unwrap(), fs::read(&without).unwrap());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn tracked_files_are_read_from_git_ls_files() {
        assert_eq!(
            parse_ls_files(b"docs/a.html\0docs/b c.css\0"),
            ["docs/a.html", "docs/b c.css"]
        );
        assert!(parse_ls_files(b"").is_empty());
    }

    #[test]
    fn the_archive_date_is_the_commit_time_or_a_fixed_epoch() {
        assert_eq!(archive_mtime(Some("1765000000\n")), 1_765_000_000);
        assert_eq!(archive_mtime(Some("abc")), 0);
        assert_eq!(archive_mtime(Some("")), 0);
        assert_eq!(archive_mtime(None), 0);
    }

    #[test]
    fn every_file_the_archive_needs_exists_in_the_repository() {
        let root = workspace_root();
        for file in DIST_FILES {
            assert!(root.join(file).is_file(), "{file}");
        }
        for dir in DIST_DIRS {
            assert!(root.join(dir).is_dir(), "{dir}");
        }
        assert!(root.join("docs/manual/index.html").is_file());
    }

    #[test]
    fn every_relative_link_of_the_readme_is_in_the_archive() {
        let readme = fs::read_to_string(workspace_root().join("README.md")).unwrap();
        let links = relative_links(&readme);
        assert!(links.contains(&"docs/manual/index.html"), "{links:?}");
        for link in links {
            assert!(
                DIST_FILES.contains(&link)
                    || DIST_DIRS.iter().any(|d| link.starts_with(&format!("{d}/"))),
                "{link} : lien du README absent de l'archive"
            );
        }
        assert_eq!(
            relative_links("[a](x.md) [b](https://e.org) [c](d/e.html#f) ![g](h.svg)"),
            ["x.md", "d/e.html", "h.svg"]
        );
    }

    #[test]
    fn an_archive_with_a_missing_file_is_an_error() {
        let root = temp_dir("dist-missing");
        let esp = assemble_esp(
            &root.join("esp"),
            b"b",
            b"k",
            KernelImage::Built,
            b"img",
            None,
        )
        .unwrap();
        let archive = root.join("basalte.tar.gz");
        let err = create_archive(&archive, &esp, &root, 0).unwrap_err();
        assert!(err.to_string().contains("LICENSE-MIT manque"), "{err}");
        assert!(!archive.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn removing_an_absent_directory_is_not_an_error() {
        let dir = temp_dir("absent");
        assert!(remove_dir_if_present(&dir).is_ok());
    }

    #[test]
    fn a_directory_that_cannot_be_removed_is_an_error() {
        // Un fichier ordinaire à la place du dossier : `remove_dir_all`
        // échoue autrement que par « introuvable », l'erreur remonte.
        let dir = temp_dir("not-a-dir");
        fs::write(&dir, b"file").unwrap();
        let err = remove_dir_if_present(&dir).unwrap_err();
        assert_ne!(err.kind(), io::ErrorKind::NotFound);
        assert!(
            err.to_string().contains(&dir.display().to_string()),
            "{err}"
        );
        let err = write_esp(&dir, &[("a", b"x")]).unwrap_err();
        assert!(
            err.to_string().contains(&dir.display().to_string()),
            "{err}"
        );
        fs::remove_file(&dir).unwrap();
    }

    #[test]
    fn esp_contains_bootloader_and_kernel() {
        let root = temp_dir("esp");
        let esp =
            assemble_esp(&root, b"boot", b"kernel", KernelImage::Built, b"img", None).unwrap();
        assert_eq!(fs::read(esp.join("EFI/BOOT/BOOTX64.EFI")).unwrap(), b"boot");
        assert_eq!(fs::read(esp.join("silex/kernel.elf")).unwrap(), b"kernel");
        assert!(!esp.join("EFI/testos").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn corrupt_esp_replaces_the_kernel_with_64_bytes() {
        let root = temp_dir("corrupt");
        let esp = assemble_esp(
            &root,
            b"boot",
            b"kernel",
            KernelImage::Garbage,
            b"img",
            None,
        )
        .unwrap();
        assert_eq!(
            fs::read(esp.join("silex/kernel.elf")).unwrap(),
            vec![0xAA; 64]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_corrupt_boot_image_replaces_only_the_image() {
        let root = temp_dir("corrupt-image");
        let esp = assemble_esp(
            &root,
            b"boot",
            b"kernel",
            KernelImage::CorruptBootImage,
            b"img",
            None,
        )
        .unwrap();
        assert_eq!(fs::read(esp.join("silex/kernel.elf")).unwrap(), b"kernel");
        assert_eq!(fs::read(esp.join("silex/boot.img")).unwrap(), [0xAA; 64]);
        let esp = assemble_esp(
            &root,
            b"boot",
            b"kernel",
            KernelImage::InvalidInit,
            b"img",
            None,
        )
        .unwrap();
        let image = fs::read(esp.join("silex/boot.img")).unwrap();
        let image = basalte_bootimg::Image::parse(&image).unwrap();
        let init = image.entry(0).unwrap();
        assert_eq!(image.bytes(&init), [0xAA; 64]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn esp_places_testos_in_its_own_folder() {
        let root = temp_dir("testos");
        let esp = assemble_esp(
            &root,
            b"boot",
            b"kernel",
            KernelImage::Built,
            b"img",
            Some(b"testos"),
        )
        .unwrap();
        assert_eq!(fs::read(esp.join("EFI/BOOT/BOOTX64.EFI")).unwrap(), b"boot");
        assert_eq!(
            fs::read(esp.join("EFI/testos/testos.efi")).unwrap(),
            b"testos"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn registration_esp_boots_testos_and_replaces_old_content() {
        let root = temp_dir("register");
        assemble_esp(&root, b"boot", b"kernel", KernelImage::Built, b"img", None).unwrap();
        let esp = assemble_testos_esp(&root, b"testos").unwrap();
        assert_eq!(
            fs::read(esp.join("EFI/BOOT/BOOTX64.EFI")).unwrap(),
            b"testos"
        );
        assert!(!esp.join("silex").exists());
        fs::remove_dir_all(root).unwrap();
    }

    /// Relecture du jalon 1.5 (noyau, M2) : chaque `stac` du noyau construit
    /// (copies utilisateur) est suivi de `lfence`, barrière spéculative
    /// après le contrôle de plage.
    #[test]
    fn every_stac_of_the_kernel_is_followed_by_lfence() {
        const STAC: [u8; 3] = [0x0F, 0x01, 0xCB];
        const LFENCE: [u8; 3] = [0x0F, 0xAE, 0xE8];
        let bytes = build_kernel(&[]).unwrap();
        let stacs: Vec<usize> = bytes
            .windows(3)
            .enumerate()
            .filter(|(_, w)| *w == STAC)
            .map(|(i, _)| i)
            .collect();
        assert!(!stacs.is_empty(), "aucun stac");
        for i in stacs {
            assert_eq!(bytes[i + 3..i + 6], LFENCE, "stac à {i:#x} sans lfence");
        }
    }

    /// Re-relecture du jalon 1.5 (noyau, N2) : la boucle de purge de
    /// l'historique des branches est sur les deux chemins d'entrée depuis
    /// l'anneau 3, commun et piles de secours (NMI venue de l'anneau 3).
    #[test]
    fn the_branch_history_loop_is_on_both_entry_paths() {
        // `mov eax, 5 ; jmp +1 ; nop ; sub eax, 1` : cœur de la boucle.
        const LOOP: [u8; 11] = [0xB8, 5, 0, 0, 0, 0xEB, 0x01, 0x90, 0x83, 0xE8, 0x01];
        let bytes = build_kernel(&[]).unwrap();
        let count = bytes.windows(LOOP.len()).filter(|w| *w == LOOP).count();
        assert_eq!(count, 2, "boucle de purge par chemin d'entrée");
    }

    /// Compile le noyau : lent la première fois.
    #[test]
    fn kernel_elf_is_well_formed() {
        let bytes = build_kernel(&[]).unwrap();
        // Noyau de `run` et `test` : appels de développement compris, donc
        // refusé par `dist`.
        assert!(verify_not_test_build("k", &bytes).is_err());
        // `parse` n'accepte qu'un ELF64 `ET_EXEC` pour x86_64.
        let elf = basalte_elf::ElfFile::parse(&bytes).unwrap();
        assert!(elf.entry() >= basalte_boot_info::KERNEL_BASE);
        let segs: Vec<_> = elf.segments().collect();
        assert!(
            segs.iter()
                .all(|s| s.virt_addr >= basalte_boot_info::KERNEL_BASE)
        );
        // Exactement les trois segments du script d'édition de liens, dans
        // l'ordre : texte RX, données constantes R (`.data.rel.ro`
        // comprise), données RW. Une section orpheline ou des données
        // relogeables à l'exécution n'en ajoutent aucun.
        let rights: Vec<_> = segs
            .iter()
            .map(|s| (s.flags.read, s.flags.write, s.flags.execute))
            .collect();
        assert_eq!(
            rights,
            [
                (true, false, true),
                (true, false, false),
                (true, true, false)
            ]
        );
    }

    /// Compile le noyau : lent la première fois.
    #[test]
    fn lower_half_image_moves_only_the_last_load_segment() {
        let built = build_kernel(&[]).unwrap();
        let moved = kernel_bytes(KernelImage::LowerHalfSegment, &built).unwrap();
        let before: Vec<_> = basalte_elf::ElfFile::parse(&built)
            .unwrap()
            .segments()
            .collect();
        let elf = basalte_elf::ElfFile::parse(&moved).unwrap();
        let after: Vec<_> = elf.segments().collect();
        let (last, others) = after.split_last().unwrap();
        assert_eq!(last.virt_addr, LOWER_HALF_SEGMENT_ADDR);
        assert!(last.virt_addr < basalte_boot_info::KERNEL_BASE);
        assert_eq!(last.data, before.last().unwrap().data);
        assert_eq!(others, &before[..before.len() - 1]);
    }

    /// Compile le noyau : lent la première fois.
    #[test]
    fn writable_executable_image_adds_execute_to_the_last_load_segment_only() {
        let built = build_kernel(&[]).unwrap();
        let patched = kernel_bytes(KernelImage::WritableExecutableSegment, &built).unwrap();
        let before: Vec<_> = basalte_elf::ElfFile::parse(&built)
            .unwrap()
            .segments()
            .collect();
        let elf = basalte_elf::ElfFile::parse(&patched).unwrap();
        let after: Vec<_> = elf.segments().collect();
        let (last, others) = after.split_last().unwrap();
        let original = before.last().unwrap();
        assert!(original.flags.write && !original.flags.execute);
        assert!(last.flags.write && last.flags.execute && last.flags.read);
        assert_eq!(last.virt_addr, original.virt_addr);
        assert_eq!(last.data, original.data);
        assert_eq!(others, &before[..before.len() - 1]);
    }

    #[test]
    fn making_a_segment_executable_needs_a_readable_load_segment() {
        assert_eq!(make_last_load_segment_executable(&[0x7F; 16]), None);
        assert_eq!(make_last_load_segment_executable(&[0; 64]), None);
        assert!(kernel_bytes(KernelImage::WritableExecutableSegment, &[0; 64]).is_err());
    }

    #[test]
    fn moving_a_segment_needs_a_readable_load_segment() {
        assert_eq!(move_last_load_segment(&[0x7F; 16], 0x1000), None);
        assert_eq!(move_last_load_segment(&[0; 64], 0x1000), None);
        assert!(kernel_bytes(KernelImage::LowerHalfSegment, &[0; 64]).is_err());
    }
}
