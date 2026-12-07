//! Compilation du noyau et du chargeur, assemblage de l'ESP.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::check::workspace_root;

const KERNEL_TARGET: &str = "x86_64-unknown-none";
const BOOT_TARGET: &str = "x86_64-unknown-uefi";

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

/// Compile `silex-boot` et renvoie l'application EFI.
pub fn build_boot() -> io::Result<Vec<u8>> {
    cargo_build("boot", "silex-boot", BOOT_TARGET, &[], "silex-boot.efi")
}

/// Dossier racine des ESP : `target/esp`.
pub fn esp_root() -> PathBuf {
    workspace_root().join("target").join("esp")
}

/// Assemble l'ESP `<esp_dir>` : `EFI/BOOT/BOOTX64.EFI` et `silex/kernel.elf`
/// (64 octets `0xAA` si `corrupt_kernel`). Renvoie `esp_dir`.
pub fn assemble_esp(
    esp_dir: &Path,
    boot: &[u8],
    kernel: &[u8],
    corrupt_kernel: bool,
) -> io::Result<PathBuf> {
    let _ = fs::remove_dir_all(esp_dir);
    fs::create_dir_all(esp_dir.join("EFI/BOOT"))?;
    fs::create_dir_all(esp_dir.join("silex"))?;
    fs::write(esp_dir.join("EFI/BOOT/BOOTX64.EFI"), boot)?;
    let kernel: &[u8] = if corrupt_kernel { &[0xAA; 64] } else { kernel };
    fs::write(esp_dir.join("silex/kernel.elf"), kernel)?;
    Ok(esp_dir.to_path_buf())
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
        let esp = assemble_esp(&root, b"boot", b"kernel", false).unwrap();
        assert_eq!(fs::read(esp.join("EFI/BOOT/BOOTX64.EFI")).unwrap(), b"boot");
        assert_eq!(fs::read(esp.join("silex/kernel.elf")).unwrap(), b"kernel");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn corrupt_esp_replaces_the_kernel_with_64_bytes() {
        let root = temp_dir("corrupt");
        let esp = assemble_esp(&root, b"boot", b"kernel", true).unwrap();
        assert_eq!(
            fs::read(esp.join("silex/kernel.elf")).unwrap(),
            vec![0xAA; 64]
        );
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
