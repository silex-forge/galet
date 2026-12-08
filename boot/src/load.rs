//! Lecture du noyau (`KERNEL_PATH`) et chargement de ses segments.

use core::ptr::NonNull;

use silex_arch::PAGE_SIZE;

use silex_boot_info::{KERNEL_BASE, KERNEL_PATH, KERNEL_STACK_GUARD, KERNEL_STACK_TOP};
use silex_elf::Segment;
use silex_paging::{
    FrameAllocator, Mapper, PageFlags, PageSize, PhysAddr, TableAccess, plan_segment,
};
use uefi::CStr16;
use uefi::boot::{self, MemoryType};
use uefi::proto::media::file::{File, FileAttribute, FileMode, RegularFile};

use crate::BootError;
use crate::memory::{LoadGuard, allocate_pages, page_count};

/// Contenu du fichier noyau, dans des pages `LOADER_DATA` à libérer.
pub struct KernelFile {
    start: NonNull<u8>,
    len: usize,
    pages: usize,
}

impl KernelFile {
    pub fn bytes(&self) -> &[u8] {
        // SAFETY: `start` désigne `pages` pages allouées par `read_kernel_file`,
        // dont les `len` premiers octets ont été remplis par la lecture ; elles
        // restent allouées tant que `self` existe.
        unsafe { core::slice::from_raw_parts(self.start.as_ptr(), self.len) }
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
    // UTF-16 de `KERNEL_PATH`, zéro final compris.
    let mut path_buf = [0u16; KERNEL_PATH.len() + 1];
    let path = CStr16::from_str_with_buf(KERNEL_PATH, &mut path_buf)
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
    // Contrôles avant toute allocation pour ce segment (`silex-elf` ne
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
