//! Lecture de `\silex\kernel.elf` et chargement de ses segments.

use core::ptr::NonNull;

use silex_boot_info::{KERNEL_BASE, PAGE_SIZE};
use silex_elf::Segment;
use silex_paging::{
    FrameAllocator, KernelRange, Mapper, PageFlags, PageSize, PhysAddr, TableAccess, VirtAddr,
};
use uefi::boot::{self, MemoryType};
use uefi::cstr16;
use uefi::proto::media::file::{File, FileAttribute, FileMode, RegularFile};

use crate::memory::{KERNEL_MEMORY, allocate_pages, page_count};
use crate::{BootError, MapFailure};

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

/// Lit `\silex\kernel.elf` sur le volume d'où le chargeur a démarré.
pub fn read_kernel_file() -> Result<KernelFile, BootError> {
    let mut fs =
        boot::get_image_file_system(boot::image_handle()).map_err(|_| BootError::KernelNotFound)?;
    let mut volume = fs.open_volume().map_err(|_| BootError::KernelNotFound)?;
    let mut file = volume
        .open(
            cstr16!("\\silex\\kernel.elf"),
            FileMode::Read,
            FileAttribute::empty(),
        )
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
    // SAFETY: `pages` pages fraîchement allouées, couvrant au moins `len`
    // octets, accessibles par la projection identité du firmware.
    let buffer = unsafe { core::slice::from_raw_parts_mut(start.as_ptr(), len) };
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

/// Copie un segment dans des pages du noyau (reste mis à zéro jusqu'à la fin
/// de la dernière page) et le projette avec ses permissions. Renvoie la
/// plage physique occupée (`None` pour un segment vide).
pub fn load_and_map_segment<A: FrameAllocator, T: TableAccess>(
    mapper: &mut Mapper<'_, A, T>,
    segment: &Segment<'_>,
) -> Result<Option<KernelRange>, BootError> {
    if segment.mem_size == 0 {
        return Ok(None);
    }
    if segment.virt_addr < KERNEL_BASE {
        return Err(MapFailure::BelowKernelBase.into());
    }
    if segment.flags.write && segment.flags.execute {
        return Err(MapFailure::WritableExecutable.into());
    }
    // `silex-elf` ne vérifie pas la fin du segment : arithmétique contrôlée.
    let len = segment
        .mem_size
        .checked_next_multiple_of(PAGE_SIZE)
        .filter(|len| segment.virt_addr.checked_add(*len).is_some())
        .ok_or(MapFailure::BadAddress)?;
    let virt = VirtAddr::new(segment.virt_addr).map_err(|_| MapFailure::BadAddress)?;
    let pages = usize::try_from(len / PAGE_SIZE).map_err(|_| BootError::OutOfMemory)?;
    let start = allocate_pages(KERNEL_MEMORY, pages)?;
    let size = usize::try_from(len).map_err(|_| BootError::OutOfMemory)?;
    // SAFETY: `pages` pages fraîchement allouées (`size` octets), accessibles
    // par la projection identité du firmware, non partagées.
    let memory = unsafe { core::slice::from_raw_parts_mut(start.as_ptr(), size) };
    let (data, rest) = memory.split_at_mut(segment.data.len());
    data.copy_from_slice(segment.data);
    rest.fill(0);

    let flags = PageFlags {
        writable: segment.flags.write,
        executable: segment.flags.execute,
        user: false,
        global: true,
    };
    let phys = PhysAddr::new(start.as_ptr() as u64);
    mapper.map_range(virt, phys, len, PageSize::Size4K, flags)?;
    Ok(Some(KernelRange {
        start: phys,
        len,
        writable: flags.writable,
    }))
}
