//! Compilation du noyau et du chargeur, assemblage de l'ESP.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::check::workspace_root;

const KERNEL_TARGET: &str = "x86_64-unknown-none";
const BOOT_TARGET: &str = "x86_64-unknown-uefi";
/// Chemin de démarrage par défaut d'un support amovible x86_64.
const BOOT_PATH: &str = "EFI/BOOT/BOOTX64.EFI";
/// Emplacement de `silex-testos`, désigné par l'entrée `Boot0100`.
const TESTOS_PATH: &str = "EFI/testos/testos.efi";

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

/// Compile `package` en `--release` pour `target` et renvoie l'artefact.
fn cargo_build(
    dir: &str,
    package: &str,
    target: &str,
    features: &[&str],
    artifact: &str,
) -> io::Result<Vec<u8>> {
    let root = workspace_root();
    require_crate(&root, dir)?;
    let mut cmd = Command::new("cargo");
    cmd.current_dir(&root)
        .args(["build", "--release", "-p", package, "--target", target]);
    if !features.is_empty() {
        cmd.args(["--features", &features.join(",")]);
    }
    if !cmd.status()?.success() {
        return Err(io::Error::other(format!(
            "la compilation de {package} a échoué"
        )));
    }
    fs::read(
        root.join("target")
            .join(target)
            .join("release")
            .join(artifact),
    )
}

/// Compile `silex-kernel` (avec ses fonctionnalités) et renvoie l'ELF.
pub fn build_kernel(features: &[&str]) -> io::Result<Vec<u8>> {
    cargo_build(
        "kernel",
        "silex-kernel",
        KERNEL_TARGET,
        features,
        "silex-kernel",
    )
}

/// Compile `silex-testos` (application UEFI de test) et la renvoie.
pub fn build_testos() -> io::Result<Vec<u8>> {
    cargo_build(
        "test/testos",
        "silex-testos",
        BOOT_TARGET,
        &[],
        "silex-testos.efi",
    )
}

/// Compile `silex-boot` et renvoie l'application EFI.
pub fn build_boot() -> io::Result<Vec<u8>> {
    cargo_build("boot", "silex-boot", BOOT_TARGET, &[], "silex-boot.efi")
}

/// Dossier racine des ESP : `target/esp`.
pub fn esp_root() -> PathBuf {
    workspace_root().join("target").join("esp")
}

/// Vide `esp_dir` puis y écrit `files` (chemin relatif, contenu).
fn write_esp(esp_dir: &Path, files: &[(&str, &[u8])]) -> io::Result<PathBuf> {
    let _ = fs::remove_dir_all(esp_dir);
    for (path, content) in files {
        let path = esp_dir.join(path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, content)?;
    }
    Ok(esp_dir.to_path_buf())
}

/// Assemble l'ESP `<esp_dir>` : `EFI/BOOT/BOOTX64.EFI`, `silex/kernel.elf`
/// (64 octets `0xAA` si `corrupt_kernel`) et, si fourni,
/// `EFI/testos/testos.efi`. Renvoie `esp_dir`.
pub fn assemble_esp(
    esp_dir: &Path,
    boot: &[u8],
    kernel: &[u8],
    corrupt_kernel: bool,
    testos: Option<&[u8]>,
) -> io::Result<PathBuf> {
    let kernel: &[u8] = if corrupt_kernel { &[0xAA; 64] } else { kernel };
    let mut files = vec![(BOOT_PATH, boot), ("silex/kernel.elf", kernel)];
    if let Some(testos) = testos {
        files.push((TESTOS_PATH, testos));
    }
    write_esp(esp_dir, &files)
}

/// Assemble l'ESP d'inscription : `silex-testos` en `EFI/BOOT/BOOTX64.EFI`.
pub fn assemble_testos_esp(esp_dir: &Path, testos: &[u8]) -> io::Result<PathBuf> {
    write_esp(esp_dir, &[(BOOT_PATH, testos)])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("silex-xtask-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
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
    fn esp_contains_bootloader_and_kernel() {
        let root = temp_dir("esp");
        let esp = assemble_esp(&root, b"boot", b"kernel", false, None).unwrap();
        assert_eq!(fs::read(esp.join("EFI/BOOT/BOOTX64.EFI")).unwrap(), b"boot");
        assert_eq!(fs::read(esp.join("silex/kernel.elf")).unwrap(), b"kernel");
        assert!(!esp.join("EFI/testos").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn corrupt_esp_replaces_the_kernel_with_64_bytes() {
        let root = temp_dir("corrupt");
        let esp = assemble_esp(&root, b"boot", b"kernel", true, None).unwrap();
        assert_eq!(
            fs::read(esp.join("silex/kernel.elf")).unwrap(),
            vec![0xAA; 64]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn esp_places_testos_in_its_own_folder() {
        let root = temp_dir("testos");
        let esp = assemble_esp(&root, b"boot", b"kernel", false, Some(b"testos")).unwrap();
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
        assemble_esp(&root, b"boot", b"kernel", false, None).unwrap();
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
        assert!(segs.len() >= 2);
        assert!(
            segs.iter()
                .all(|s| s.virt_addr >= silex_boot_info::KERNEL_BASE)
        );
        assert!(segs.iter().all(|s| !(s.flags.write && s.flags.execute)));
    }
}
