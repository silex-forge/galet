//! Compilation du noyau et du chargeur, assemblage de l'ESP.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use silex_boot_info::KERNEL_PATH;
use silex_bootmenu::{FALLBACK_LOADER_PATH, testos};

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
    flags.extend(["-C", "relocation-model=static"]);
    flags.join(&ENCODED_SEPARATOR.to_string())
}

/// Dossier cible de cargo pour toutes les compilations lancées par `xtask`,
/// et d'où il lit les artefacts : `<racine>/target`. Passé explicitement à
/// cargo (`--target-dir`), il ne dépend ni de `CARGO_TARGET_DIR` ni d'une
/// configuration de cargo : `xtask` lit toujours ce que cargo vient
/// d'écrire, jamais un binaire périmé laissé ailleurs.
pub fn target_dir() -> PathBuf {
    workspace_root().join("target")
}

/// Dossier cible d'une construction avec `features` : `target` lui-même
/// pour une construction simple (sans fonctionnalité), sinon
/// `target/variants/<f1+f2…>` (noms triés, sans doublon). Chaque variante
/// (auto-tests du noyau ou du chargeur, modes d'inscription de testos) a
/// ainsi ses propres artefacts : les chemins que lisent `build`, `run` et
/// `dist` ne sont écrits que par des constructions simples, même quand un
/// `test` tourne en parallèle.
fn variant_target_dir(target: &Path, features: &[&str]) -> PathBuf {
    if features.is_empty() {
        return target.to_path_buf();
    }
    let mut names = features.to_vec();
    names.sort_unstable();
    names.dedup();
    target.join("variants").join(names.join("+"))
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

/// Compile `package` en `--release` pour `target` (avec `envs` en plus dans
/// l'environnement de cargo), dans le dossier cible de sa variante
/// (`variant_target_dir`), et renvoie l'artefact.
fn cargo_build(
    dir: &str,
    package: &str,
    target: &str,
    features: &[&str],
    envs: &[(&str, &str)],
    artifact: &str,
) -> io::Result<Vec<u8>> {
    let root = workspace_root();
    require_crate(&root, dir)?;
    let target_dir = variant_target_dir(&target_dir(), features);
    let status = cargo_build_command(package, target, features, &target_dir, envs).status()?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "la compilation de {package} a échoué"
        )));
    }
    fs::read(artifact_path(&target_dir, target, artifact))
}

/// Compile `silex-kernel` (avec ses fonctionnalités) et renvoie l'ELF.
/// `-C relocation-model=static` est passé par `CARGO_ENCODED_RUSTFLAGS`,
/// qui garde les drapeaux hérités (voir `kernel_rustflags`).
pub fn build_kernel(features: &[&str]) -> io::Result<Vec<u8>> {
    let encoded = env::var("CARGO_ENCODED_RUSTFLAGS").map_err(io::Error::other)?;
    let plain = env::var("RUSTFLAGS").map_err(io::Error::other)?;
    let rustflags = kernel_rustflags(encoded.as_deref(), plain.as_deref());
    cargo_build(
        "kernel",
        "silex-kernel",
        KERNEL_TARGET,
        features,
        &[("CARGO_ENCODED_RUSTFLAGS", &rustflags)],
        "silex-kernel",
    )
}

/// Compile `silex-testos` (application UEFI de test, avec ses
/// fonctionnalités) et la renvoie.
pub fn build_testos(features: &[&str]) -> io::Result<Vec<u8>> {
    cargo_build(
        "test/testos",
        "silex-testos",
        BOOT_TARGET,
        features,
        &[],
        "silex-testos.efi",
    )
}

/// Compile `silex-boot` (avec ses fonctionnalités) et renvoie l'application EFI.
pub fn build_boot(features: &[&str]) -> io::Result<Vec<u8>> {
    cargo_build(
        "boot",
        "silex-boot",
        BOOT_TARGET,
        features,
        &[],
        "silex-boot.efi",
    )
}

/// Dossier racine des ESP : `target/esp`.
pub fn esp_root() -> PathBuf {
    target_dir().join("esp")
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
/// (selon `image`) et, si fourni, `EFI/testos/testos.efi`. Renvoie `esp_dir`.
pub fn assemble_esp(
    esp_dir: &Path,
    boot: &[u8],
    kernel: &[u8],
    image: KernelImage,
    testos: Option<&[u8]>,
) -> io::Result<PathBuf> {
    let kernel = kernel_bytes(image, kernel)?;
    let (boot_path, kernel_path) = (esp_path(FALLBACK_LOADER_PATH), esp_path(KERNEL_PATH));
    let testos_path = esp_path(testos::FILE_PATH);
    let mut files = vec![
        (boot_path.as_str(), boot),
        (kernel_path.as_str(), kernel.as_slice()),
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
pub fn verify_plain_esp(esp_dir: &Path, boot: &[u8], kernel: &[u8]) -> io::Result<()> {
    let expected = [
        (esp_path(FALLBACK_LOADER_PATH), boot),
        (esp_path(KERNEL_PATH), kernel),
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

/// Fichiers du dépôt joints à l'archive de `dist`, à côté de l'ESP.
pub const DIST_FILES: [&str; 4] = ["LICENSE-MIT", "LICENSE-APACHE", "README.md", "CHANGELOG.md"];
/// Dossier du manuel, joint en entier à l'archive de `dist`.
pub const DIST_MANUAL: &str = "docs/manual";

/// Commande `tar` qui crée l'archive de `dist` (voir `create_archive`),
/// lancée depuis la racine de l'espace de travail.
fn tar_command(archive: &Path, esp: &Path, root: &Path) -> Command {
    let mut cmd = root_command("tar");
    cmd.arg("-czf")
        .arg(archive)
        .arg("-C")
        .arg(esp)
        .arg(".")
        .arg("-C")
        .arg(root)
        .args(DIST_FILES)
        .arg(DIST_MANUAL);
    cmd
}

/// Crée l'archive `archive` (tar compressé par gzip) : l'arborescence de
/// l'ESP `esp` à la racine, puis, depuis le dépôt `root`, les fichiers
/// [`DIST_FILES`] et le dossier [`DIST_MANUAL`] sous leurs chemins
/// relatifs. Un fichier manquant est une erreur avant toute écriture.
pub fn create_archive(archive: &Path, esp: &Path, root: &Path) -> io::Result<()> {
    for file in DIST_FILES {
        if !root.join(file).is_file() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{file} manque dans {}", root.display()),
            ));
        }
    }
    if !root.join(DIST_MANUAL).is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{DIST_MANUAL} manque dans {}", root.display()),
        ));
    }
    let status = tar_command(archive, esp, root).status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other("tar a échoué"))
    }
}

/// Assemble l'ESP d'inscription : `silex-testos` en `EFI/BOOT/BOOTX64.EFI`.
pub fn assemble_testos_esp(esp_dir: &Path, testos: &[u8]) -> io::Result<PathBuf> {
    write_esp(esp_dir, &[(&esp_path(FALLBACK_LOADER_PATH), testos)])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("silex-xtask-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    const STATIC: &str = "-C\x1frelocation-model=static";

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
        assert_eq!(variant_target_dir(target, &[]), target);
    }

    #[test]
    fn each_feature_set_has_its_own_directory_under_variants() {
        let target = Path::new("/w/target");
        assert_eq!(
            variant_target_dir(target, &["selftest"]),
            Path::new("/w/target/variants/selftest")
        );
        // Même ensemble, même dossier, quel que soit l'ordre.
        assert_eq!(
            variant_target_dir(target, &["b", "a"]),
            variant_target_dir(target, &["a", "b"])
        );
        assert_ne!(
            variant_target_dir(target, &["a"]),
            variant_target_dir(target, &["a", "b"])
        );
    }

    #[test]
    fn no_scenario_variant_writes_the_plain_artifacts() {
        // Ce que lisent `build`, `run` et `dist` (et le scénario `boot`) :
        // le dossier des constructions simples. Aucune construction avec
        // fonctionnalités, celles des scénarios comprises, n'y écrit.
        let target = target_dir();
        for s in crate::scenario::scenarios("1.2.3") {
            let testos = s.testos.map_or(&[][..], |t| t.features);
            for features in [s.kernel_features, s.boot_features, testos] {
                let dir = variant_target_dir(&target, features);
                assert_eq!(dir == target, features.is_empty(), "{}", s.name);
                assert!(dir.starts_with(&target), "{}", s.name);
            }
        }
    }

    #[test]
    fn nested_cargo_builds_are_locked_and_name_their_target_directory() {
        let args = cargo_build_args(
            "silex-boot",
            BOOT_TARGET,
            &["selftest", "selftest-la57"],
            Path::new("/w/target/variants/x"),
        );
        assert_eq!(
            args.join(" "),
            "build --release --locked --target-dir /w/target/variants/x -p silex-boot \
             --target x86_64-unknown-uefi --features selftest,selftest-la57"
        );
        let plain = cargo_build_args("silex-kernel", KERNEL_TARGET, &[], Path::new("/w/target"));
        assert_eq!(
            plain.join(" "),
            "build --release --locked --target-dir /w/target -p silex-kernel \
             --target x86_64-unknown-none"
        );
    }

    #[test]
    fn nested_builds_and_the_archive_run_in_the_workspace_root() {
        let cargo = cargo_build_command("silex-boot", BOOT_TARGET, &[], Path::new("/w/t"), &[]);
        assert_eq!(cargo.get_current_dir(), Some(workspace_root().as_path()));
        let tar = tar_command(
            Path::new("/a.tar.gz"),
            Path::new("/esp"),
            Path::new("/repo"),
        );
        assert_eq!(tar.get_current_dir(), Some(workspace_root().as_path()));
        assert_eq!(tar.get_program(), "tar");
    }

    #[test]
    fn artifacts_are_read_where_cargo_was_told_to_write_them() {
        assert_eq!(
            artifact_path(Path::new("/w/target"), BOOT_TARGET, "silex-boot.efi"),
            Path::new("/w/target/x86_64-unknown-uefi/release/silex-boot.efi")
        );
        assert_eq!(esp_root(), target_dir().join("esp"));
        assert_eq!(target_dir(), workspace_root().join("target"));
    }

    #[test]
    fn a_plain_esp_is_exactly_the_built_loader_and_kernel() {
        let root = temp_dir("verify");
        let esp = assemble_esp(&root, b"boot", b"kernel", KernelImage::Built, None).unwrap();
        assert!(verify_plain_esp(&esp, b"boot", b"kernel").is_ok());
        // Un autre chargeur (une variante écrite entre-temps) : refus.
        let err = verify_plain_esp(&esp, b"other", b"kernel").unwrap_err();
        assert!(err.to_string().contains("EFI/BOOT/BOOTX64.EFI"), "{err}");
        let err = verify_plain_esp(&esp, b"boot", b"other").unwrap_err();
        assert!(err.to_string().contains("silex/kernel.elf"), "{err}");
        // Un fichier de plus (testos d'un scénario) : refus aussi.
        assemble_esp(&root, b"boot", b"kernel", KernelImage::Built, Some(b"t")).unwrap();
        let err = verify_plain_esp(&esp, b"boot", b"kernel").unwrap_err();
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

    #[test]
    fn the_archive_holds_the_esp_the_licences_the_notes_and_the_manual() {
        let root = temp_dir("dist-root");
        for file in DIST_FILES {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, file.as_bytes()).unwrap();
        }
        fs::create_dir_all(root.join(DIST_MANUAL)).unwrap();
        for page in ["index.html", "style.css"] {
            fs::write(root.join(DIST_MANUAL).join(page), page).unwrap();
        }
        let esp = assemble_esp(
            &root.join("esp"),
            b"boot",
            b"kernel",
            KernelImage::Built,
            None,
        )
        .unwrap();
        let archive = root.join("silex.tar.gz");
        create_archive(&archive, &esp, &root).unwrap();
        assert_eq!(
            archived_files(&archive),
            [
                "CHANGELOG.md",
                "EFI/BOOT/BOOTX64.EFI",
                "LICENSE-APACHE",
                "LICENSE-MIT",
                "README.md",
                "docs/manual/index.html",
                "docs/manual/style.css",
                "silex/kernel.elf",
            ]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn every_file_the_archive_needs_exists_in_the_repository() {
        let root = workspace_root();
        for file in DIST_FILES {
            assert!(root.join(file).is_file(), "{file}");
        }
        assert!(root.join(DIST_MANUAL).join("index.html").is_file());
    }

    #[test]
    fn an_archive_with_a_missing_file_is_an_error() {
        let root = temp_dir("dist-missing");
        let esp = assemble_esp(&root.join("esp"), b"b", b"k", KernelImage::Built, None).unwrap();
        let archive = root.join("silex.tar.gz");
        let err = create_archive(&archive, &esp, &root).unwrap_err();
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
        let esp = assemble_esp(&root, b"boot", b"kernel", KernelImage::Built, None).unwrap();
        assert_eq!(fs::read(esp.join("EFI/BOOT/BOOTX64.EFI")).unwrap(), b"boot");
        assert_eq!(fs::read(esp.join("silex/kernel.elf")).unwrap(), b"kernel");
        assert!(!esp.join("EFI/testos").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn corrupt_esp_replaces_the_kernel_with_64_bytes() {
        let root = temp_dir("corrupt");
        let esp = assemble_esp(&root, b"boot", b"kernel", KernelImage::Garbage, None).unwrap();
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
        assemble_esp(&root, b"boot", b"kernel", KernelImage::Built, None).unwrap();
        let esp = assemble_testos_esp(&root, b"testos").unwrap();
        assert_eq!(
            fs::read(esp.join("EFI/BOOT/BOOTX64.EFI")).unwrap(),
            b"testos"
        );
        assert!(!esp.join("silex").exists());
        fs::remove_dir_all(root).unwrap();
    }

    /// Compile le noyau : lent la première fois.
    #[test]
    fn kernel_elf_is_well_formed() {
        let bytes = build_kernel(&[]).unwrap();
        // `parse` n'accepte qu'un ELF64 `ET_EXEC` pour x86_64.
        let elf = silex_elf::ElfFile::parse(&bytes).unwrap();
        assert!(elf.entry() >= silex_boot_info::KERNEL_BASE);
        let segs: Vec<_> = elf.segments().collect();
        assert!(
            segs.iter()
                .all(|s| s.virt_addr >= silex_boot_info::KERNEL_BASE)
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
        let before: Vec<_> = silex_elf::ElfFile::parse(&built)
            .unwrap()
            .segments()
            .collect();
        let elf = silex_elf::ElfFile::parse(&moved).unwrap();
        let after: Vec<_> = elf.segments().collect();
        let (last, others) = after.split_last().unwrap();
        assert_eq!(last.virt_addr, LOWER_HALF_SEGMENT_ADDR);
        assert!(last.virt_addr < silex_boot_info::KERNEL_BASE);
        assert_eq!(last.data, before.last().unwrap().data);
        assert_eq!(others, &before[..before.len() - 1]);
    }

    /// Compile le noyau : lent la première fois.
    #[test]
    fn writable_executable_image_adds_execute_to_the_last_load_segment_only() {
        let built = build_kernel(&[]).unwrap();
        let patched = kernel_bytes(KernelImage::WritableExecutableSegment, &built).unwrap();
        let before: Vec<_> = silex_elf::ElfFile::parse(&built)
            .unwrap()
            .segments()
            .collect();
        let elf = silex_elf::ElfFile::parse(&patched).unwrap();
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
