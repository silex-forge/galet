//! Compilation du chargeur et de testos, noyau de Basalte à la révision
//! épinglée, assemblage de l'ESP.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use basalte_boot_info::{BOOT_IMAGE_PATH, KERNEL_PATH};
use galet_bootmenu::{FALLBACK_LOADER_PATH, testos};

use crate::check::{root_command, workspace_root};
use crate::env;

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

/// Drapeaux hérités, suivis de `extra`, au format de
/// `CARGO_ENCODED_RUSTFLAGS`. Comme cargo : `encoded`
/// (`CARGO_ENCODED_RUSTFLAGS`) s'il est défini, même vide, sinon `plain`
/// (`RUSTFLAGS`, séparé par des espaces).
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

/// Drapeaux du compilateur pour le chargeur : ceux hérités (voir
/// `with_inherited_rustflags`), puis de quoi rendre le binaire
/// anonyme et reproductible. Les emplacements des paniques de la crate
/// `uefi` (chemins de sa source, sous `cargo_home`) et ceux de l'espace de
/// travail (`root`) sont récrits en `/cargo` et `/galet`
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
    let remap_root = format!("--remap-path-prefix={}=/galet", root.display());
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

/// Début de la marque qu'un chargeur compilé avec une fonctionnalité de
/// test porte dans ses données : toute fonctionnalité du chargeur implique
/// `test-build` (`boot/Cargo.toml`).
pub const TEST_BUILD_MARKER: &[u8] = b"GALET-TEST-BUILD: ";

/// Refus d'un binaire qui porte [`TEST_BUILD_MARKER`] : jamais dans
/// le chargeur de `dist`.
pub fn verify_not_test_build(name: &str, binary: &[u8]) -> io::Result<()> {
    if binary
        .windows(TEST_BUILD_MARKER.len())
        .any(|w| w == TEST_BUILD_MARKER)
    {
        return Err(io::Error::other(format!(
            "{name} est compilé avec une fonctionnalité de test (selftest-*)"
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

/// Dossier de travail d'un test, `target/essais/<name>-<pid>` (jamais sous
/// `/tmp`) ; `target/essais` est créé, pas le dossier rendu.
#[cfg(test)]
pub fn scratch_dir(name: &str) -> PathBuf {
    let essais = target_dir().join("essais");
    fs::create_dir_all(&essais).expect("target/essais");
    essais.join(format!("{name}-{}", std::process::id()))
}

/// Paquet compilé pour les scénarios.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Package {
    Boot,
    Testos,
}

/// Paquet du chargeur.
pub const BOOT: &str = "galet";
/// Paquet de l'application de test qui joue « l'autre système ».
pub const TESTOS: &str = "galet-testos";

impl Package {
    /// Nom du paquet Cargo.
    pub fn name(self) -> &'static str {
        match self {
            Self::Boot => BOOT,
            Self::Testos => TESTOS,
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

    /// Nom lisible : `galet`, ou `galet (selftest, …)`.
    pub fn describe(&self) -> String {
        let package = self.package.name();
        if self.features.is_empty() {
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

/// Compile `galet-testos` (application UEFI de test, avec ses
/// fonctionnalités) et la renvoie.
fn testos(features: &[&str], output: CargoOutput) -> io::Result<Vec<u8>> {
    cargo_build(
        Package::Testos,
        BOOT_TARGET,
        features,
        &[],
        "galet-testos.efi",
        output,
    )
}

/// Compile `galet` (avec ses fonctionnalités) et renvoie l'application EFI.
pub fn build_boot(features: &[&str]) -> io::Result<Vec<u8>> {
    boot(features, CargoOutput::Shown, &[])
}

/// Compile le chargeur de version hors ligne : les sources du verrou sont
/// d'abord récupérées (`cargo fetch --locked`), puis la compilation se fait
/// sans réseau (`CARGO_NET_OFFLINE`) : elle ne lit que ce que nomme
/// `Cargo.lock` (Basalte et Jaspe à leurs révisions épinglées).
pub fn build_boot_offline() -> io::Result<Vec<u8>> {
    let fetched = root_command("cargo")
        .args(["fetch", "--locked"])
        .status()?
        .success();
    if !fetched {
        return Err(io::Error::other("cargo fetch --locked a échoué"));
    }
    boot(&[], CargoOutput::Shown, &[("CARGO_NET_OFFLINE", "true")])
}

fn boot(features: &[&str], output: CargoOutput, more: &[(&str, &str)]) -> io::Result<Vec<u8>> {
    let encoded = env::var("CARGO_ENCODED_RUSTFLAGS").map_err(io::Error::other)?;
    let plain = env::var("RUSTFLAGS").map_err(io::Error::other)?;
    let rustflags = loader_rustflags(
        encoded.as_deref(),
        plain.as_deref(),
        &process_cargo_home()?,
        &workspace_root(),
    );
    let mut envs = vec![("CARGO_ENCODED_RUSTFLAGS", rustflags.as_str())];
    envs.extend_from_slice(more);
    cargo_build(
        Package::Boot,
        BOOT_TARGET,
        features,
        &envs,
        "galet.efi",
        output,
    )
}

/// Compile `variant` dans son propre dossier cible (`variant_target_dir`)
/// sans rien afficher, et renvoie son artefact ; en cas d'échec, l'erreur
/// contient toute la sortie de cargo.
pub fn build_variant(variant: &Variant) -> io::Result<Vec<u8>> {
    let output = CargoOutput::Captured;
    match variant.package {
        Package::Boot => boot(&variant.features, output, &[]),
        Package::Testos => testos(&variant.features, output),
    }
}

/// Noyau et image de démarrage de Basalte, que le chargeur démarre dans
/// les scénarios.
pub struct BasalteKernel {
    pub kernel: Vec<u8>,
    pub image: Vec<u8>,
}

/// URL du dépôt de Basalte et révision épinglée, lues dans les
/// `[workspace.dependencies]` du `Cargo.toml` racine `manifest` : toutes
/// les dépendances `basalte-*` doivent nommer le même dépôt et la même
/// révision (une seule version du protocole de démarrage).
pub fn basalte_pin(manifest: &str) -> Result<(String, String), String> {
    git_pin(manifest, "basalte", "Basalte")
}

/// Fichier de la racine qui nomme la révision épinglée de Jaspe (une ligne,
/// 40 chiffres hexadécimaux), la même que celle des dépendances `jaspe-*`.
pub const JASPE_REV_FILE: &str = "jaspe.rev";

/// URL du dépôt de Jaspe et révision épinglée, comme [`basalte_pin`] pour
/// les dépendances `jaspe-*` (une seule révision de la boîte à outils).
pub fn jaspe_pin(manifest: &str) -> Result<(String, String), String> {
    git_pin(manifest, "jaspe", "Jaspe")
}

/// Révision de Jaspe épinglée dans le `Cargo.toml` de `root`, refusée si
/// `jaspe.rev` en nomme une autre.
pub fn pinned_jaspe(root: &Path) -> io::Result<String> {
    let manifest = fs::read_to_string(root.join("Cargo.toml"))?;
    let (_, rev) = jaspe_pin(&manifest).map_err(io::Error::other)?;
    let file = fs::read_to_string(root.join(JASPE_REV_FILE))?;
    if file.trim() != rev {
        return Err(io::Error::other(format!(
            "{JASPE_REV_FILE} nomme {} mais Cargo.toml épingle Jaspe {rev}",
            file.trim()
        )));
    }
    Ok(rev)
}

/// Dépôt et révision uniques des dépendances `<family>-*` de `manifest`.
fn git_pin(manifest: &str, family: &str, project: &str) -> Result<(String, String), String> {
    let prefix = format!("{family}-");
    let mut pins = manifest
        .lines()
        .filter(|line| line.starts_with(&prefix))
        .map(|line| {
            let field = |key: &str| {
                let start = line.find(&format!("{key} = \""))? + key.len() + 4;
                let len = line[start..].find('"')?;
                Some(line[start..start + len].to_string())
            };
            match (field("git"), field("rev")) {
                (Some(git), Some(rev)) => Ok((git, rev)),
                _ => Err(format!("dépendance de {project} sans git ni rev : {line}")),
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    pins.dedup();
    match pins.as_slice() {
        [pin] if pin.1.len() == 40 && pin.1.bytes().all(|b| b.is_ascii_hexdigit()) => {
            Ok(pin.clone())
        }
        [(_, rev)] => Err(format!(
            "révision de {project} « {rev} » : 40 chiffres hexadécimaux attendus"
        )),
        [] => Err(format!("aucune dépendance {family}-* dans Cargo.toml")),
        _ => Err(format!(
            "les dépendances {family}-* nomment plusieurs révisions : {pins:?}"
        )),
    }
}

/// Cibles du contrôle « aucun C » : l'hôte (`None`, xtask et les tests)
/// et la cible UEFI du chargeur.
pub const NO_C_TARGETS: [Option<&str>; 2] = [None, Some(BOOT_TARGET)];

/// Début des lignes de `no-c`, une par cible de [`NO_C_TARGETS`] :
/// résultats attendus de l'étape (`check::Expect::Lines`).
pub const NO_C_LINES: &[&str] = &["aucun C : hôte", "aucun C : x86_64-unknown-uefi"];

/// Crates qui compilent ou lient du code C : liaisons `-sys` et outils de
/// construction C.
const C_BUILD_CRATES: [&str; 4] = ["cc", "cmake", "bindgen", "pkg-config"];

/// Crates sans doublon de l'arbre `tree` (`cargo tree --prefix none
/// --format {p}` : `nom vX.Y.Z …` par ligne), et celles qui amènent du C.
pub fn c_crates(tree: &str) -> (Vec<String>, Vec<String>) {
    let mut all: Vec<String> = tree
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .map(str::to_string)
        .collect();
    all.sort();
    all.dedup();
    let c = all
        .iter()
        .filter(|name| name.ends_with("-sys") || C_BUILD_CRATES.contains(&name.as_str()))
        .cloned()
        .collect();
    (all, c)
}

/// Ligne de `no-c` pour `target` (`None` : l'hôte) si l'arbre `tree` est
/// complet (le chargeur et `jaspe-boot` y sont) et sans C, sinon l'erreur.
pub fn verify_no_c(target: Option<&str>, tree: &str) -> Result<String, String> {
    let label = target.unwrap_or("hôte");
    let (all, c) = c_crates(tree);
    for needed in [BOOT, "jaspe-boot"] {
        if !all.iter().any(|name| name == needed) {
            return Err(format!(
                "arbre des dépendances ({label}) incomplet : {needed} absent"
            ));
        }
    }
    if c.is_empty() {
        Ok(format!("aucun C : {label} ({} crates)", all.len()))
    } else {
        Err(format!(
            "code C dans les dépendances ({label}) : {}",
            c.join(", ")
        ))
    }
}

/// Arguments de `cargo tree` pour [`dependency_tree`] : toutes les
/// variantes (`--all-features`), pour `target` s'il est donné.
fn tree_args(target: Option<&str>) -> Vec<&str> {
    let mut args = vec![
        "tree",
        "--locked",
        "--workspace",
        "--all-features",
        "-e",
        "normal,build,dev",
        "--prefix",
        "none",
        "--format",
        "{p}",
    ];
    if let Some(target) = target {
        args.extend(["--target", target]);
    }
    args
}

/// `cargo tree` de tout l'espace de travail, dépendances normales, de
/// construction et de développement, pour `target` (`None` : l'hôte),
/// verrou figé.
pub fn dependency_tree(target: Option<&str>) -> io::Result<String> {
    let mut cmd = root_command("cargo");
    cmd.args(tree_args(target));
    let out = cmd.stderr(Stdio::inherit()).output()?;
    if !out.status.success() {
        return Err(io::Error::other(format!(
            "cargo tree en échec ({})",
            out.status
        )));
    }
    String::from_utf8(out.stdout).map_err(io::Error::other)
}

/// Plafond de taille du chargeur : 320 Kio (`galet.efi` de version,
/// interface de Jaspe comprise). `size` et `dist` échouent au-delà.
pub const LOADER_MAX_BYTES: usize = 327_680;

/// Ligne de mesure : taille, plafond et marge restante.
pub fn size_line(name: &str, len: usize) -> String {
    format!(
        "{name} : {len} octets (plafond {LOADER_MAX_BYTES}, marge {})",
        LOADER_MAX_BYTES.saturating_sub(len)
    )
}

/// Refus d'un chargeur plus gros que [`LOADER_MAX_BYTES`].
pub fn verify_size(name: &str, binary: &[u8]) -> io::Result<()> {
    if binary.len() > LOADER_MAX_BYTES {
        return Err(io::Error::other(format!(
            "{name} pèse {} octets, au-delà du plafond de {LOADER_MAX_BYTES} octets",
            binary.len()
        )));
    }
    Ok(())
}

/// Variable d'environnement : dépôt git d'où cloner Basalte, à la place de
/// l'URL de `Cargo.toml` (par exemple un clone local à jour).
pub const ENV_BASALTE_SOURCE: &str = "GALET_BASALTE_SOURCE";

/// Source du clone de Basalte : `GALET_BASALTE_SOURCE` si elle est posée,
/// sinon le dépôt frère `../basalte` s'il existe, sinon l'URL épinglée.
pub fn basalte_source(env: Option<&str>, sibling: &Path, url: &str) -> String {
    match env {
        Some(source) if !source.is_empty() => source.to_string(),
        _ if sibling.join(".git").exists() => sibling.display().to_string(),
        _ => url.to_string(),
    }
}

/// Noyau et image de démarrage de Basalte à la révision épinglée : clone
/// en cache dans `target/basalte/<révision>` (fait une fois, voir
/// [`basalte_source`]), puis `cargo xtask kernel <dossier>` de Basalte,
/// qui écrit `kernel.elf` et `boot.img` tels que ses propres scénarios
/// les démarrent. Le clone a sa propre chaîne (`rust-toolchain.toml` de
/// Basalte) : `RUSTUP_TOOLCHAIN` et les variables de cargo héritées sont
/// retirées. Sous verrou : des `xtask` lancés en même temps ne clonent ni
/// ne construisent l'un sur l'autre.
pub fn basalte_kernel(shown: bool) -> io::Result<BasalteKernel> {
    let root = workspace_root();
    let manifest = fs::read_to_string(root.join("Cargo.toml"))?;
    let (url, rev) = basalte_pin(&manifest).map_err(io::Error::other)?;
    let cache = target_dir().join("basalte");
    fs::create_dir_all(&cache)?;
    let lock = fs::File::create(cache.join(".lock"))?;
    lock.lock()?;
    let checkout = cache.join(&rev);
    if !checkout.join(".git").exists() {
        let source = basalte_source(
            std::env::var(ENV_BASALTE_SOURCE).ok().as_deref(),
            &root.join("..").join("basalte"),
            &url,
        );
        let partial = cache.join(format!("{rev}.partial"));
        remove_dir_if_present(&partial)?;
        let ok = Command::new("git")
            .args(["clone", "--quiet", "--no-checkout", &source])
            .arg(&partial)
            .stdin(Stdio::null())
            .status()?
            .success()
            && Command::new("git")
                .current_dir(&partial)
                .args(["checkout", "--quiet", "--detach", &rev])
                .stdin(Stdio::null())
                .status()?
                .success();
        if !ok {
            return Err(io::Error::other(format!(
                "clone de Basalte à la révision {rev} impossible depuis {source}"
            )));
        }
        fs::rename(&partial, &checkout)?;
    }
    let out = checkout.join("target").join("galet");
    let mut cmd = Command::new("cargo");
    cmd.current_dir(&checkout)
        .args(["xtask", "kernel"])
        .arg(&out)
        .env_remove("RUSTUP_TOOLCHAIN")
        .env_remove("CARGO")
        .env_remove("CARGO_MANIFEST_DIR")
        .env_remove("CARGO_TARGET_DIR")
        .stdin(Stdio::null());
    let ok = if shown {
        cmd.status()?.success()
    } else {
        let output = cmd.output()?;
        if !output.status.success() {
            return Err(io::Error::other(format!(
                "cargo xtask kernel de Basalte a échoué\n--- sortie ---\n{}{}--- fin ---",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )));
        }
        true
    };
    if !ok {
        return Err(io::Error::other("cargo xtask kernel de Basalte a échoué"));
    }
    Ok(BasalteKernel {
        kernel: fs::read(out.join("kernel.elf"))?,
        image: fs::read(out.join("boot.img"))?,
    })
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

/// Vide `dir` puis le recrée, vide : un résultat périmé (capture d'écran
/// d'une exécution précédente) ne doit jamais être relu comme s'il venait
/// d'être produit. Un dossier qui ne peut être vidé (lecture seule) est une
/// erreur, avec son chemin.
pub fn fresh_dir(dir: &Path) -> io::Result<()> {
    remove_dir_if_present(dir)?;
    fs::create_dir_all(dir)?;
    if fs::read_dir(dir)?.next().is_some() {
        return Err(io::Error::other(format!(
            "{} n'est pas vide après effacement",
            dir.display()
        )));
    }
    Ok(())
}

/// Contenu du fichier ordinaire `path` (ni lien, ni périphérique, ni
/// tube), `max` octets au plus : un fichier de travail relu par la porte
/// ne peut ni la faire lire sans fin ni la faire grossir.
pub fn read_regular_bounded(path: &Path, max: u64) -> io::Result<Vec<u8>> {
    let refuse = |why: &str| {
        Err(io::Error::other(format!(
            "{} : {why}, refusé",
            path.display()
        )))
    };
    let meta = fs::symlink_metadata(path)?;
    if !meta.file_type().is_file() {
        return refuse("pas un fichier ordinaire");
    }
    if meta.len() > max {
        return refuse(&format!("plus de {max} octets"));
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(max.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if u64::try_from(bytes.len()).map_or(true, |n| n > max) {
        return refuse(&format!("plus de {max} octets"));
    }
    Ok(bytes)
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
    /// Le noyau de Basalte, tel quel.
    Built,
    /// 64 octets `0xAA` : pas un ELF.
    Garbage,
    /// Le noyau de Basalte, dernier segment `PT_LOAD` déplacé à
    /// `LOWER_HALF_SEGMENT_ADDR` (moitié basse), pour éprouver le refus du
    /// chargeur.
    LowerHalfSegment,
    /// Le noyau de Basalte, dernier segment `PT_LOAD` (données, RW) rendu aussi
    /// exécutable, pour éprouver le refus W+X du chargeur.
    WritableExecutableSegment,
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

/// Contenu de `silex/kernel.elf` pour `image`, à partir du noyau de Basalte.
fn kernel_bytes(image: KernelImage, kernel: &[u8]) -> io::Result<Vec<u8>> {
    match image {
        KernelImage::Built => Ok(kernel.to_vec()),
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

/// Assemble l'ESP d'inscription : `galet-testos` en `EFI/BOOT/BOOTX64.EFI`.
pub fn assemble_testos_esp(esp_dir: &Path, testos: &[u8]) -> io::Result<PathBuf> {
    write_esp(esp_dir, &[(&esp_path(FALLBACK_LOADER_PATH), testos)])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let d = scratch_dir(name);
        let _ = fs::remove_dir_all(&d);
        d
    }

    const PIN: &str = "0123456789abcdef0123456789abcdef01234567";

    fn manifest(revs: &[&str]) -> String {
        let mut text = String::from("[workspace.dependencies]\n");
        for (crate_name, rev) in ["basalte-arch", "basalte-elf"].iter().zip(revs) {
            text.push_str(&format!(
                "{crate_name} = {{ git = \"https://github.com/silex-forge/basalte.git\", rev = \"{rev}\" }}\n"
            ));
        }
        text
    }

    #[test]
    fn every_basalte_dependency_names_the_same_pinned_revision() {
        assert_eq!(
            basalte_pin(&manifest(&[PIN, PIN])),
            Ok((
                "https://github.com/silex-forge/basalte.git".to_string(),
                PIN.to_string()
            ))
        );
        let other = PIN.replace('0', "f");
        let err = basalte_pin(&manifest(&[PIN, &other])).unwrap_err();
        assert!(err.contains("plusieurs révisions"), "{err}");
        let err = basalte_pin(&manifest(&["main", "main"])).unwrap_err();
        assert!(err.contains("40 chiffres"), "{err}");
        assert!(basalte_pin("[workspace]\n").is_err());
        let err = basalte_pin("basalte-arch = { path = \"../basalte/lib/arch\" }\n").unwrap_err();
        assert!(err.contains("sans git ni rev"), "{err}");
    }

    #[test]
    fn jaspe_dependencies_are_pinned_like_basalte_ones() {
        let jaspe = "jaspe-geom = { git = \"https://github.com/silex-forge/jaspe.git\", rev = \"0123456789abcdef0123456789abcdef01234567\" }\n";
        let text = format!("{}{jaspe}", manifest(&[PIN, PIN]));
        assert_eq!(
            jaspe_pin(&text),
            Ok((
                "https://github.com/silex-forge/jaspe.git".to_string(),
                PIN.to_string()
            ))
        );
        // Les deux familles sont lues à part : une révision de Jaspe
        // différente de celle de Basalte est permise.
        let other = jaspe.replace('0', "f");
        let text = format!("{}{other}", manifest(&[PIN, PIN]));
        assert_eq!(basalte_pin(&text).map(|p| p.1), Ok(PIN.to_string()));
        assert!(jaspe_pin(&text).is_ok());
        let err = jaspe_pin(&manifest(&[PIN])).unwrap_err();
        assert!(err.contains("aucune dépendance jaspe-*"), "{err}");
    }

    #[test]
    fn the_repository_pins_the_revision_of_jaspe_rev() {
        let root = workspace_root();
        let manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap();
        let (url, rev) = jaspe_pin(&manifest).unwrap();
        assert_eq!(url, "https://github.com/silex-forge/jaspe.git");
        let pinned = fs::read_to_string(root.join(JASPE_REV_FILE)).unwrap();
        assert_eq!(
            pinned.trim(),
            rev,
            "{JASPE_REV_FILE} et Cargo.toml divergent"
        );
        let lock = fs::read_to_string(root.join("Cargo.lock")).unwrap();
        let sources = lock
            .lines()
            .filter(|l| l.starts_with("source = \"git+https://github.com/silex-forge/jaspe.git"))
            .collect::<Vec<_>>();
        assert!(!sources.is_empty());
        assert!(
            sources.iter().all(|l| l.ends_with(&format!("#{rev}\""))),
            "{sources:?}"
        );
    }

    #[test]
    fn the_loader_takes_the_atlas_and_never_the_font_engine() {
        let manifest = fs::read_to_string(workspace_root().join("Cargo.toml")).unwrap();
        let line = |name: &str| {
            manifest
                .lines()
                .find(|l| l.starts_with(&format!("{name} = ")))
                .unwrap_or_else(|| panic!("{name} absent de Cargo.toml"))
                .to_string()
        };
        let boot = line("jaspe-boot");
        assert!(boot.contains("default-features = false"), "{boot}");
        assert!(boot.contains("features = [\"atlas\"]"), "{boot}");
        let ui = line("jaspe-ui");
        assert!(ui.contains("default-features = false"), "{ui}");
        assert!(!manifest.contains("jaspe-text"), "moteur de polices refusé");
        // Ni le moteur dans le verrou : aucun paquet jaspe-text.
        let lock = fs::read_to_string(workspace_root().join("Cargo.lock")).unwrap();
        let in_lock = |name: &str| lock.contains(&format!("name = \"{name}\"\n"));
        assert!(in_lock("jaspe-atlas"));
        assert!(in_lock("jaspe-boot"));
    }

    /// Dossier de la crate `name` de l'espace de travail ou de ses
    /// dépendances (`cargo metadata`, hors ligne, verrou figé).
    fn package_dir(name: &str) -> PathBuf {
        let out = root_command("cargo")
            .args(["metadata", "--format-version", "1", "--locked", "--offline"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let json = String::from_utf8(out.stdout).unwrap();
        let tail = format!("/{name}/Cargo.toml\"");
        let end = json.find(&tail).expect("crate absente des métadonnées");
        let start = json[..end].rfind('"').unwrap() + 1;
        PathBuf::from(&json[start..end]).join(name)
    }

    #[test]
    fn the_embedded_font_license_is_the_one_of_the_pinned_jaspe() {
        let atlas = package_dir("jaspe-atlas");
        let upstream = atlas.join("../../assets/fonts/OFL-AtkinsonHyperlegibleNext.txt");
        let ours = workspace_root().join("OFL-AtkinsonHyperlegibleNext.txt");
        assert_eq!(fs::read(&ours).unwrap(), fs::read(&upstream).unwrap());
        let notice = fs::read_to_string(workspace_root().join("NOTICE")).unwrap();
        assert!(notice.contains("SIL OFL 1.1"), "NOTICE");
        assert!(
            notice.contains("OFL-AtkinsonHyperlegibleNext.txt"),
            "NOTICE"
        );
    }

    /// L'icône « autre système » vient d'IconPark (Apache-2.0) : sa licence
    /// et son avis sont recopiés de Jaspe à la révision épinglée ; le logo
    /// de Silex vient du fichier canonique de Jaspe, nommé dans `NOTICE`.
    #[test]
    fn the_embedded_icon_licenses_are_the_ones_of_the_pinned_jaspe() {
        let boot = package_dir("jaspe-boot");
        let upstream = boot.join("../../assets/icons/iconpark");
        for (ours, theirs) in [
            ("LICENSE-ICONPARK", "LICENSE"),
            ("NOTICE-ICONPARK", "NOTICE"),
        ] {
            assert_eq!(
                fs::read(workspace_root().join(ours)).unwrap(),
                fs::read(upstream.join(theirs)).unwrap(),
                "{ours}"
            );
        }
        assert!(
            boot.join("../../design/logo/silex.svg").is_file(),
            "logo canonique absent de Jaspe"
        );
        let notice = fs::read_to_string(workspace_root().join("NOTICE")).unwrap();
        for needle in [
            "LICENSE-ICONPARK",
            "NOTICE-ICONPARK",
            "design/logo/silex.svg",
        ] {
            assert!(notice.contains(needle), "NOTICE : {needle}");
        }
    }

    #[test]
    fn c_crates_are_found_by_name() {
        let tree = "galet v0.3.0 (/w/boot)\njaspe-boot v0.40.0 (https://x)\nuefi v0.42.0\nuefi v0.42.0 (*)\n";
        let (all, c) = c_crates(tree);
        assert_eq!(all, ["galet", "jaspe-boot", "uefi"]);
        assert!(c.is_empty());
        assert_eq!(
            verify_no_c(None, tree).unwrap(),
            "aucun C : hôte (3 crates)"
        );
        assert!(
            verify_no_c(Some(BOOT_TARGET), tree)
                .unwrap()
                .starts_with(NO_C_LINES[1])
        );
        for bad in ["cc", "cmake", "bindgen", "pkg-config", "openssl-sys"] {
            let with = format!("{tree}{bad} v1.0.0\n");
            let err = verify_no_c(None, &with).unwrap_err();
            assert!(err.contains(bad), "{err}");
        }
        // `ccc` ou `sys` seuls ne sont pas du C.
        assert!(c_crates("ccc v1\nsys v1\n").1.is_empty());
        // Arbre vide ou incomplet : aucun résultat, échec.
        assert!(verify_no_c(None, "").unwrap_err().contains("incomplet"));
        assert!(
            verify_no_c(None, "galet v0.3.0\n")
                .unwrap_err()
                .contains("jaspe-boot")
        );
    }

    /// Audit 6.2.1 : l'arbre lu par `no-c` est celui de toutes les
    /// variantes (`--all-features`), pas seulement de celle par défaut.
    #[test]
    fn the_tree_checked_for_c_holds_every_feature() {
        let args = tree_args(Some("x86_64-unknown-uefi"));
        assert!(args.contains(&"--all-features"), "{args:?}");
        assert!(
            args.ends_with(&["--target", "x86_64-unknown-uefi"]),
            "{args:?}"
        );
        assert!(!tree_args(None).contains(&"--target"));
    }

    #[test]
    fn the_no_c_lines_name_each_target() {
        assert_eq!(NO_C_TARGETS.len(), NO_C_LINES.len());
        assert_eq!(BOOT_TARGET, "x86_64-unknown-uefi");
    }

    #[test]
    fn the_loader_size_has_a_ceiling_of_320_kib() {
        assert_eq!(LOADER_MAX_BYTES, 327_680);
        assert!(verify_size("x", &vec![0; LOADER_MAX_BYTES]).is_ok());
        let err = verify_size("x", &vec![0; LOADER_MAX_BYTES + 1]).unwrap_err();
        assert!(err.to_string().contains("327680"), "{err}");
        assert_eq!(
            size_line("galet.efi", 251_392),
            "galet.efi : 251392 octets (plafond 327680, marge 76288)"
        );
    }

    #[test]
    fn the_repository_pins_one_revision_of_basalte() {
        let manifest = fs::read_to_string(workspace_root().join("Cargo.toml")).unwrap();
        let (url, _) = basalte_pin(&manifest).unwrap();
        assert_eq!(url, "https://github.com/silex-forge/basalte.git");
        // Le verrou suit : chaque paquet basalte-* vient de cette révision.
        let lock = fs::read_to_string(workspace_root().join("Cargo.lock")).unwrap();
        let (_, rev) = basalte_pin(&manifest).unwrap();
        let sources = lock
            .lines()
            .filter(|l| l.starts_with("source = \"git+https://github.com/silex-forge/basalte.git"))
            .collect::<Vec<_>>();
        assert!(!sources.is_empty());
        assert!(
            sources.iter().all(|l| l.ends_with(&format!("#{rev}\""))),
            "{sources:?}"
        );
    }

    #[test]
    fn basalte_is_cloned_from_the_variable_the_sibling_or_the_url() {
        let url = "https://github.com/silex-forge/basalte.git";
        let none = Path::new("/nonexistent/basalte");
        assert_eq!(basalte_source(Some("/src/b"), none, url), "/src/b");
        assert_eq!(basalte_source(Some(""), none, url), url);
        assert_eq!(basalte_source(None, none, url), url);
        let sibling = temp_dir("sibling");
        fs::create_dir_all(sibling.join(".git")).unwrap();
        assert_eq!(
            basalte_source(None, &sibling, url),
            sibling.display().to_string()
        );
        fs::remove_dir_all(sibling).unwrap();
    }

    #[test]
    fn loader_rustflags_hide_local_paths_and_fix_the_pe_timestamp() {
        let flags = loader_rustflags(
            Some("-D\x1fwarnings"),
            None,
            Path::new("/h/.cargo"),
            Path::new("/w/galet"),
        );
        assert_eq!(
            flags.split('\x1f').collect::<Vec<_>>(),
            [
                "-D",
                "warnings",
                "--remap-path-prefix=/h/.cargo=/cargo",
                "--remap-path-prefix=/w/galet=/galet",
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

    /// Dépendance `galet-bootmenu` déclarée dans le manifeste `manifest`.
    fn bootmenu_dependency(manifest: &str) -> String {
        let root = crate::check::workspace_root();
        let text = std::fs::read_to_string(root.join(manifest)).unwrap();
        text.lines()
            .find(|line| line.starts_with("galet-bootmenu ="))
            .unwrap_or_else(|| panic!("{manifest} : pas de dépendance galet-bootmenu"))
            .to_string()
    }

    #[test]
    fn only_testos_and_xtask_enable_the_testos_module_of_bootmenu() {
        // Le chargeur compile `galet-bootmenu` sans son module `testos`
        // (aide aux tests) ; seuls `galet-testos` et le banc de test l'ont.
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
        for package in [Package::Boot, Package::Testos] {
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
            Path::new("/w/target/variants/galet")
        );
        assert_eq!(
            variant_target_dir(target, Package::Boot, &["selftest-la57"]),
            variant_target_dir(target, Package::Boot, &["selftest", "selftest-no-nx"])
        );
        assert_eq!(
            variant_target_dir(target, Package::Testos, &["register-return"]),
            Path::new("/w/target/variants/galet-testos")
        );
    }

    #[test]
    fn no_scenario_variant_writes_the_plain_artifacts() {
        // Ce que lisent `build`, `run` et `dist` (et le scénario `menu-default`) :
        // le dossier des constructions simples. Aucune construction avec
        // fonctionnalités, celles des scénarios comprises, n'y écrit.
        let target = target_dir();
        for v in crate::scenario::variants(&crate::scenario::scenarios()) {
            let dir = variant_target_dir(&target, v.package, &v.features);
            assert_eq!(dir == target, v.features.is_empty(), "{v:?}");
            assert!(dir.starts_with(&target), "{v:?}");
        }
    }

    #[test]
    fn variants_sharing_a_directory_are_built_one_after_the_other() {
        let target = Path::new("/w/target");
        let variants = [
            Variant::new(Package::Boot, &[]),
            Variant::new(Package::Boot, &["selftest"]),
            Variant::new(Package::Boot, &["selftest-la57"]),
            Variant::new(Package::Testos, &[]),
            Variant::new(Package::Testos, &["register-return"]),
        ];
        let chains = build_chains(target, &variants);
        // Un enchaînement par dossier cible, dans l'ordre des variantes :
        // `target` (constructions simples des deux paquets, compilées
        // l'une après l'autre comme cargo le ferait de toute façon),
        // `variants/galet`, `variants/galet-testos`.
        assert_eq!(
            chains,
            [
                vec![variants[0].clone(), variants[3].clone()],
                vec![variants[1].clone(), variants[2].clone()],
                vec![variants[4].clone()],
            ]
        );
        assert!(build_chains(target, &[]).is_empty());
    }

    #[test]
    fn artifacts_are_read_where_cargo_was_told_to_write_them() {
        assert_eq!(
            artifact_path(Path::new("/w/target"), BOOT_TARGET, "galet.efi"),
            Path::new("/w/target/x86_64-unknown-uefi/release/galet.efi")
        );
        assert_eq!(target_dir(), workspace_root().join("target"));
    }

    /// Vrai si l'utilisateur courant ignore les droits (root) : les essais
    /// en lecture seule n'y prouvent rien.
    fn ignores_permissions(dir: &Path) -> bool {
        let probe = dir.join("sonde");
        let written = fs::write(&probe, b"x").is_ok();
        let _ = fs::remove_file(&probe);
        written
    }

    #[test]
    fn a_read_only_directory_of_stale_results_is_never_reused() {
        use std::os::unix::fs::PermissionsExt;
        // Essai de l'exécution précédente : captures et dossier en lecture
        // seule, QEMU ne peut plus rien y écrire ; la porte relisait les
        // anciennes captures et passait.
        let dir = temp_dir("stale").join("gfx-default");
        fs::create_dir_all(&dir).unwrap();
        let stale = dir.join("attente.ppm");
        fs::write(&stale, b"P6 1 1 255\n\0\0\0").unwrap();
        fs::set_permissions(&stale, fs::Permissions::from_mode(0o444)).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
        let skip = ignores_permissions(&dir);
        let result = fresh_dir(&dir);
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        if !skip {
            let err = result.unwrap_err();
            assert!(err.to_string().contains("gfx-default"), "{err}");
            assert!(stale.exists());
        }
        // Dossier inscriptible : vidé, recréé vide.
        fresh_dir(&dir).unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    #[test]
    fn only_a_bounded_regular_file_is_read_back() {
        let dir = temp_dir("bounded");
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("f");
        fs::write(&file, b"12345").unwrap();
        assert_eq!(read_regular_bounded(&file, 5).unwrap(), b"12345");
        let err = read_regular_bounded(&file, 4).unwrap_err();
        assert!(err.to_string().contains("plus de 4 octets"), "{err}");
        // Un lien (vers un fichier ordinaire, ou vers un périphérique sans
        // fin) n'est jamais suivi.
        let link = dir.join("lien");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        let err = read_regular_bounded(&link, 100).unwrap_err();
        assert!(
            err.to_string().contains("pas un fichier ordinaire"),
            "{err}"
        );
        // Un dossier non plus.
        assert!(read_regular_bounded(&dir, 100).is_err());
        assert!(read_regular_bounded(&dir.join("absent"), 100).is_err());
        fs::remove_dir_all(&dir).unwrap();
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

    /// ELF de 208 octets : deux segments `PT_LOAD` de 16 octets dans la
    /// moitié haute, code (R+X, point d'entrée) puis données (R+W). Les
    /// essais des en-têtes s'en servent au lieu de cloner et compiler le
    /// noyau de Basalte (audit 6.2.2) ; les scénarios QEMU gardent le vrai.
    fn synthetic_kernel() -> Vec<u8> {
        let base = basalte_boot_info::KERNEL_BASE;
        let mut elf = vec![0u8; 64 + 2 * 56 + 32];
        elf[..4].copy_from_slice(b"\x7fELF");
        elf[4] = 2; // 64 bits
        elf[5] = 1; // petit-boutiste
        elf[6] = 1;
        elf[16..18].copy_from_slice(&2u16.to_le_bytes()); // ET_EXEC
        elf[18..20].copy_from_slice(&62u16.to_le_bytes()); // EM_X86_64
        elf[20..24].copy_from_slice(&1u32.to_le_bytes());
        elf[24..32].copy_from_slice(&base.to_le_bytes());
        elf[32..40].copy_from_slice(&64u64.to_le_bytes());
        elf[52..54].copy_from_slice(&64u16.to_le_bytes());
        elf[54..56].copy_from_slice(&56u16.to_le_bytes());
        elf[56..58].copy_from_slice(&2u16.to_le_bytes());
        for (i, (flags, offset, vaddr)) in [(5u32, 176u64, base), (6, 192, base + 0x1000)]
            .into_iter()
            .enumerate()
        {
            let at = 64 + i * 56;
            let header = &mut elf[at..at + 56];
            header[..4].copy_from_slice(&PT_LOAD.to_le_bytes());
            header[4..8].copy_from_slice(&flags.to_le_bytes());
            header[8..16].copy_from_slice(&offset.to_le_bytes());
            header[16..24].copy_from_slice(&vaddr.to_le_bytes());
            header[24..32].copy_from_slice(&vaddr.to_le_bytes());
            header[32..40].copy_from_slice(&16u64.to_le_bytes());
            header[40..48].copy_from_slice(&16u64.to_le_bytes());
            header[48..56].copy_from_slice(&0x1000u64.to_le_bytes());
        }
        for (i, byte) in elf[176..].iter_mut().enumerate() {
            *byte = i as u8 + 1;
        }
        elf
    }

    #[test]
    fn the_synthetic_kernel_is_a_kernel_with_two_segments() {
        let elf = synthetic_kernel();
        let parsed = basalte_elf::ElfFile::parse(&elf).unwrap();
        let segments: Vec<_> = parsed.segments().collect();
        assert_eq!(segments.len(), 2);
        assert!(segments[0].flags.execute && !segments[0].flags.write);
        assert!(segments[1].flags.write && !segments[1].flags.execute);
    }

    #[test]
    fn lower_half_image_moves_only_the_last_load_segment() {
        let built = synthetic_kernel();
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

    #[test]
    fn writable_executable_image_adds_execute_to_the_last_load_segment_only() {
        let built = synthetic_kernel();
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
