//! Lecture du noyau (`KERNEL_PATH`) et de l'image de démarrage
//! (`BOOT_IMAGE_PATH`), chargement des segments du noyau.

use core::ptr::NonNull;

use basalte_arch::PAGE_SIZE;

use basalte_boot_info::{
    BOOT_IMAGE_PATH, KERNEL_BASE, KERNEL_PATH, KERNEL_STACK_GUARD, KERNEL_STACK_TOP,
};
use basalte_elf::Segment;
use basalte_paging::{
    FrameAllocator, KernelRange, Mapper, PageFlags, PageSize, PhysAddr, TableAccess, plan_segment,
};
use uefi::CStr16;
use uefi::boot::{self, MemoryType};
use uefi::proto::media::file::{File, FileAttribute, FileMode, RegularFile};

use crate::BootError;
use crate::memory::{LoadGuard, allocate_pages, page_count};
use crate::trace::trace;

/// Contenu d'un fichier lu, dans des pages `LOADER_DATA` rendues au
/// firmware à la destruction, sauf après [`KernelFile::keep`].
pub struct KernelFile {
    start: NonNull<u8>,
    len: usize,
    pages: usize,
}

impl KernelFile {
    /// Pages tenues par le fichier.
    pub const fn pages(&self) -> u64 {
        self.pages as u64
    }

    pub fn bytes(&self) -> &[u8] {
        // SAFETY: `start` désigne `pages` pages allouées par `read_kernel_file`,
        // dont les `len` premiers octets ont été remplis par la lecture ; elles
        // restent allouées tant que `self` existe.
        unsafe { core::slice::from_raw_parts(self.start.as_ptr(), self.len) }
    }

    /// Plage physique des pages du fichier, en lecture seule : l'image de
    /// démarrage n'a qu'un alias non inscriptible dans la projection
    /// physique (le texte d'`init` est projeté depuis ses pages). `None`
    /// pour un fichier vide : aucune page, et `start` n'est alors qu'un
    /// pointeur factice, pas une adresse physique.
    pub fn read_only_range(&self) -> Option<KernelRange> {
        (self.pages != 0).then(|| KernelRange {
            start: PhysAddr::new(self.start.as_ptr() as u64),
            len: (self.pages * PAGE_SIZE as usize) as u64,
            writable: false,
        })
    }

    /// Garde les pages pour le noyau (elles restent `LOADER_DATA`, donc
    /// `Loader`, réservées) : adresse physique et longueur, (0, 0) pour un
    /// fichier vide.
    pub fn keep(self) -> (u64, u64) {
        let kept = if self.pages == 0 {
            (0, 0)
        } else {
            (self.start.as_ptr() as u64, self.len as u64)
        };
        core::mem::forget(self);
        kept
    }
}

/// Rend les pages au firmware (elles redeviennent utilisables).
impl Drop for KernelFile {
    fn drop(&mut self) {
        if self.pages > 0 {
            // SAFETY: pages allouées par `allocate_pages` ; `self` disparaît,
            // plus aucune tranche ne les emprunte.
            let _ = unsafe { boot::free_pages(self.start, self.pages) };
        }
    }
}

/// Lit le noyau (`KERNEL_PATH`, `\silex\kernel.elf`) sur le volume d'où
/// le chargeur a démarré.
pub fn read_kernel_file() -> Result<KernelFile, BootError> {
    read_file(KERNEL_PATH)
}

/// Lit l'image de démarrage (`BOOT_IMAGE_PATH`, `\silex\boot.img`) ;
/// `None` si elle est introuvable (le noyau refusera de continuer sans
/// `init`). Le chargeur ne la valide pas : le noyau le fait.
pub fn read_boot_image() -> Result<Option<KernelFile>, BootError> {
    match read_file(BOOT_IMAGE_PATH) {
        Ok(file) => Ok(Some(file)),
        Err(BootError::KernelNotFound) => Ok(None),
        Err(BootError::KernelUnreadable) => Err(BootError::BootImageUnreadable),
        Err(err) => Err(err),
    }
}

/// Lit le fichier `path` du volume du chargeur ; `KernelNotFound` s'il
/// est introuvable, `KernelUnreadable` si la lecture échoue.
fn read_file(path_str: &str) -> Result<KernelFile, BootError> {
    trace!("read {path_str}");
    // UTF-16 du chemin, zéro final compris.
    let mut path_buf = [0u16; 64];
    let path = CStr16::from_str_with_buf(path_str, &mut path_buf)
        .map_err(|_| BootError::KernelNotFound)?;
    let mut fs =
        boot::get_image_file_system(boot::image_handle()).map_err(|_| BootError::KernelNotFound)?;
    let mut volume = fs.open_volume().map_err(|_| BootError::KernelNotFound)?;
    let mut file = volume
        .open(path, FileMode::Read, FileAttribute::empty())
        .map_err(|_| BootError::KernelNotFound)?
        .into_regular_file()
        .ok_or(BootError::KernelNotFound)?;

    let len = file_len(&mut file)?;
    let pages = page_count(len as u64);
    if pages == 0 {
        return Ok(KernelFile {
            start: NonNull::dangling(),
            len: 0,
            pages: 0,
        });
    }
    let start = allocate_pages(MemoryType::LOADER_DATA, pages)?;
    let kernel = KernelFile { start, len, pages };
    // SAFETY: `pages` pages fraîchement allouées (au moins `len` octets),
    // accessibles en écriture par la projection identité du firmware, que
    // rien d'autre n'emprunte. Le firmware ne les initialise pas : elles
    // sont mises à zéro par un pointeur brut AVANT qu'une tranche ne les
    // désigne, la tranche ne couvre donc que des octets initialisés.
    let buffer = unsafe {
        start.as_ptr().write_bytes(0, pages * PAGE_SIZE as usize);
        core::slice::from_raw_parts_mut(start.as_ptr(), len)
    };
    let mut done = 0;
    while done < len {
        match file.read(&mut buffer[done..]) {
            Ok(0) | Err(_) => return Err(BootError::KernelUnreadable),
            Ok(n) => done += n,
        }
    }
    Ok(kernel)
}

/// Taille du fichier, lue en se plaçant à sa fin.
fn file_len(file: &mut RegularFile) -> Result<usize, BootError> {
    file.set_position(RegularFile::END_OF_FILE)
        .map_err(|_| BootError::KernelUnreadable)?;
    let len = file
        .get_position()
        .map_err(|_| BootError::KernelUnreadable)?;
    file.set_position(0)
        .map_err(|_| BootError::KernelUnreadable)?;
    usize::try_from(len).map_err(|_| BootError::OutOfMemory)
}

/// Copie un segment dans des pages du noyau, mises à zéro d'abord (le reste
/// est donc nul jusqu'à la fin de la dernière page) et le projette avec ses permissions. Les pages sont
/// inscrites dans `guard` avec leurs droits.
pub fn load_and_map_segment<A: FrameAllocator, T: TableAccess>(
    mapper: &mut Mapper<'_, A, T>,
    segment: &Segment<'_>,
    guard: &mut LoadGuard,
) -> Result<(), BootError> {
    // Contrôles avant toute allocation pour ce segment (`basalte-elf` ne
    // vérifie ni sa fin ni ses droits) ; la pile et sa page de garde lui
    // sont interdites.
    let Some(pages) = plan_segment(
        segment.virt_addr,
        segment.mem_size,
        segment.flags.write,
        segment.flags.execute,
        KERNEL_BASE,
        KERNEL_STACK_GUARD..KERNEL_STACK_TOP,
    )?
    else {
        return Ok(());
    };
    let (virt, len) = (pages.virt, pages.len);
    let size = usize::try_from(len).map_err(|_| BootError::OutOfMemory)?;
    let start = guard.allocate_kernel(len, segment.flags.write)?;
    // SAFETY: pages fraîchement allouées (`size` octets), accessibles en
    // écriture par la projection identité du firmware, non partagées. Le
    // firmware ne les initialise pas : elles sont mises à zéro par un
    // pointeur brut AVANT qu'une tranche ne les désigne, la tranche ne
    // couvre donc que des octets initialisés.
    let memory = unsafe {
        start.as_ptr().write_bytes(0, size);
        core::slice::from_raw_parts_mut(start.as_ptr(), size)
    };
    // Reste du segment (`.bss` et fin de page) : déjà à zéro.
    memory[..segment.data.len()].copy_from_slice(segment.data);

    let flags = PageFlags {
        writable: segment.flags.write,
        executable: segment.flags.execute,
        user: false,
        global: true,
        uncached: false,
    };
    let phys = PhysAddr::new(start.as_ptr() as u64);
    mapper.map_range(virt, phys, len, PageSize::Size4K, flags)?;
    Ok(())
}
