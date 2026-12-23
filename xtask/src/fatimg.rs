//! Volume FAT dans un fichier image, pour les scénarios qui relisent l'ESP
//! après l'exécution. Le disque que QEMU tire d'un dossier (`fat:rw:`,
//! vvfat) ne reporte pas fidèlement sur l'hôte ce que l'invité écrit :
//! avec l'OVMF d'Ubuntu 24.04, un fichier créé par le chargeur recevait
//! sur l'hôte le contenu de la dernière grappe d'un autre fichier, alors
//! que le volume vu par l'invité était juste (défaut de la 0.4.0 en CI).
//! Une image est un vrai disque : ce que l'invité y écrit est ce que
//! l'hôte y relit.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;

use fatfs::{FileSystem, FormatVolumeOptions, FsOptions};

/// Taille de l'image : assez pour le chargeur, le noyau et son image de
/// démarrage, et pour que le volume soit formaté en FAT32 comme une ESP.
const IMAGE_BYTES: u64 = 64 << 20;

/// Plus long fichier relu d'une image : bien au-delà de tout journal.
const READ_MAX: u64 = 1 << 20;

/// Crée l'image `image` (remplacée si elle existe), formatée en FAT sans
/// table de partitions, et y recopie l'arborescence du dossier `dir`.
pub fn build(dir: &Path, image: &Path) -> io::Result<()> {
    match fs::remove_file(image) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut disk = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(image)?;
    disk.set_len(IMAGE_BYTES)?;
    fatfs::format_volume(&mut disk, FormatVolumeOptions::new())?;
    let volume = FileSystem::new(disk, FsOptions::new())?;
    copy_dir(dir, &volume.root_dir())?;
    volume.unmount()
}

/// Recopie le contenu du dossier `from` de l'hôte dans le dossier `to` du
/// volume ; seuls les dossiers et les fichiers ordinaires sont admis.
fn copy_dir(from: &Path, to: &fatfs::Dir<'_, File>) -> io::Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| io::Error::other(format!("nom non Unicode sous {}", from.display())))?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_dir(&entry.path(), &to.create_dir(name)?)?;
        } else if kind.is_file() {
            let content = crate::build::read_regular_bounded(&entry.path(), IMAGE_BYTES)?;
            let mut file = to.create_file(name)?;
            file.truncate()?;
            file.write_all(&content)?;
            file.flush()?;
        } else {
            return Err(io::Error::other(format!(
                "{} : ni dossier ni fichier ordinaire",
                entry.path().display()
            )));
        }
    }
    Ok(())
}

/// Contenu du fichier `path` (séparateur `/`) du volume de l'image
/// `image`, `None` s'il n'existe pas ; un fichier de plus de [`READ_MAX`]
/// octets est une erreur.
pub fn read(image: &Path, path: &str) -> io::Result<Option<Vec<u8>>> {
    // En lecture seule : relire une image ne doit pas pouvoir la changer.
    let disk = OpenOptions::new().read(true).open(image)?;
    let volume = FileSystem::new(disk, FsOptions::new().update_accessed_date(false))?;
    let mut file = match volume.root_dir().open_file(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut content = Vec::new();
    Read::by_ref(&mut file)
        .take(READ_MAX + 1)
        .read_to_end(&mut content)?;
    if content.len() as u64 > READ_MAX {
        return Err(io::Error::other(format!(
            "{path} dépasse {READ_MAX} octets"
        )));
    }
    Ok(Some(content))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_image_holds_the_tree_and_gives_each_file_back() {
        let dir = crate::build::scratch_dir("fatimg");
        let _ = fs::remove_dir_all(&dir);
        let tree = dir.join("tree");
        fs::create_dir_all(tree.join("EFI/BOOT")).unwrap();
        fs::create_dir_all(tree.join("silex")).unwrap();
        // Plus d'une grappe, et un fichier court.
        let big: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        fs::write(tree.join("EFI/BOOT/BOOTX64.EFI"), &big).unwrap();
        fs::write(tree.join("silex/dmesg.log"), "older\n").unwrap();
        let image = dir.join("esp.img");
        // Une image précédente est remplacée, pas complétée.
        fs::write(&image, "stale").unwrap();
        build(&tree, &image).unwrap();
        assert_eq!(fs::metadata(&image).unwrap().len(), IMAGE_BYTES);
        assert_eq!(read(&image, "EFI/BOOT/BOOTX64.EFI").unwrap(), Some(big));
        assert_eq!(
            read(&image, "silex/dmesg.log").unwrap(),
            Some(b"older\n".to_vec())
        );
        assert_eq!(read(&image, "silex/dmesg.old").unwrap(), None);
        assert_eq!(read(&image, "absent/file").unwrap(), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_is_not_a_volume_is_an_error() {
        let dir = crate::build::scratch_dir("fatimg-bad");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let image = dir.join("bad.img");
        fs::write(&image, vec![0u8; 1 << 16]).unwrap();
        assert!(read(&image, "silex/dmesg.log").is_err());
        assert!(read(&dir.join("absent.img"), "a").is_err());
        // Audit 6.2.5 : une image en lecture seule se relit (elle n'est
        // ouverte qu'en lecture).
        let tree = dir.join("tree");
        fs::create_dir_all(tree.join("silex")).unwrap();
        fs::write(tree.join("silex/dmesg.log"), "x\n").unwrap();
        let image = dir.join("ro.img");
        build(&tree, &image).unwrap();
        let mut perms = fs::metadata(&image).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&image, perms).unwrap();
        assert_eq!(
            read(&image, "silex/dmesg.log").unwrap(),
            Some(b"x\n".to_vec())
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
