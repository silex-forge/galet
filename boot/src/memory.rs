//! Mémoire du chargeur : allocation de pages UEFI, accès aux tables de pages,
//! disposition de l'espace d'adressage du noyau et carte mémoire transmise.

use core::mem::size_of;
use core::ptr::NonNull;

use silex_boot_info::{
    BootInfo, KERNEL_STACK_PAGES, KERNEL_STACK_TOP, MemoryKind, MemoryRegion, PAGE_SIZE,
    PHYS_OFFSET, normalize,
};
use silex_paging::{
    FrameAllocator, KernelRange, Mapper, PageFlags, PageSize, PhysAddr, Table, TableAccess,
    VirtAddr, physmap_page, uses_five_level_paging,
};
use uefi::boot::{self, AllocateType, MemoryType};
use uefi::mem::memory_map::{MemoryDescriptor, MemoryMap};

use crate::handoff;
use crate::{BootError, MapFailure};

/// Type de mémoire UEFI propre au noyau (segments et pile), signalé `Kernel`.
pub const KERNEL_MEMORY: MemoryType = MemoryType::custom(0x8000_0000);

/// Entrées de la carte prévues en plus de celles relevées avant la sortie
/// des services de démarrage (la carte peut encore se fragmenter).
const SPARE_REGIONS: usize = 8;

const SIZE_2M: u64 = PageSize::Size2M.bytes();

/// Nombre de pages pour `bytes` octets.
pub fn page_count(bytes: u64) -> usize {
    // `usize` fait 64 bits sur x86_64 : la conversion est exacte.
    bytes.div_ceil(PAGE_SIZE) as usize
}

/// Alloue `pages` pages contiguës de type `ty`, n'importe où.
pub fn allocate_pages(ty: MemoryType, pages: usize) -> Result<NonNull<u8>, BootError> {
    boot::allocate_pages(AllocateType::AnyPages, ty, pages).map_err(|_| BootError::OutOfMemory)
}

/// Trames des tables de pages : pages UEFI `LOADER_DATA`, qui restent
/// réservées (`Loader`) après le passage de relais.
pub struct UefiFrames;

impl FrameAllocator for UefiFrames {
    fn allocate_frame(&mut self) -> Option<PhysAddr> {
        let page = allocate_pages(MemoryType::LOADER_DATA, 1).ok()?;
        Some(PhysAddr::new(page.as_ptr() as u64))
    }
}

/// Accès aux tables par la projection identité du firmware.
///
/// Valable uniquement pour des trames qui contiennent des tables de pages
/// (racine du firmware ou trames de `UefiFrames`), tant que les services de
/// démarrage sont actifs et que le firmware projette la mémoire à l'identique.
pub struct IdentityTables;

impl TableAccess for IdentityTables {
    fn table(&mut self, frame: PhysAddr) -> &mut Table {
        // SAFETY: `frame` est une table de pages (voir la doc du type) : trame
        // de 4 Kio alignée, donc un `[u64; 512]` valide et aligné, projeté à
        // l'identique et inscriptible par le firmware. Aucun objet Rust ne
        // possède ni n'emprunte cette mémoire, et le firmware n'y touche pas
        // pendant l'appel (services de démarrage mono-fil, aucun rappel).
        unsafe { &mut *(frame.as_u64() as *mut Table) }
    }
}

/// Nouvelle table racine : mise à zéro, puis entrées 0 à 255 recopiées de
/// la racine du firmware (le chargeur reste projeté après le changement de
/// `CR3`). Refuse un firmware en pagination à 5 niveaux, dont la racine
/// n'est pas une table de niveau 4.
pub fn new_root(
    frames: &mut UefiFrames,
    tables: &mut IdentityTables,
) -> Result<PhysAddr, BootError> {
    if uses_five_level_paging(handoff::read_cr4()) {
        return Err(BootError::UnsupportedPagingMode);
    }
    let root = frames.allocate_frame().ok_or(BootError::OutOfMemory)?;
    let mut lower_half = [0u64; 256];
    lower_half.copy_from_slice(&tables.table(handoff::current_root())[..256]);
    let table = tables.table(root);
    table.fill(0);
    table[..256].copy_from_slice(&lower_half);
    Ok(root)
}

/// Pile du noyau : `KERNEL_STACK_PAGES` pages RW non exécutables et
/// globales (comme les segments) finissant à `KERNEL_STACK_TOP` ; la page
/// juste en dessous reste non projetée. Renvoie
/// la plage physique de la pile.
pub fn map_stack<A: FrameAllocator, T: TableAccess>(
    mapper: &mut Mapper<'_, A, T>,
) -> Result<KernelRange, BootError> {
    let len = KERNEL_STACK_PAGES * PAGE_SIZE;
    let phys = PhysAddr::new(allocate_pages(KERNEL_MEMORY, page_count(len))?.as_ptr() as u64);
    let virt = VirtAddr::new(KERNEL_STACK_TOP - len).map_err(|_| MapFailure::BadAddress)?;
    let flags = PageFlags {
        global: true,
        ..DATA
    };
    mapper.map_range(virt, phys, len, PageSize::Size4K, flags)?;
    Ok(KernelRange {
        start: phys,
        len,
        writable: true,
    })
}

/// Plus grand nombre de plages du noyau (segments non vides et pile).
const MAX_KERNEL_RANGES: usize = 16;

/// Plages physiques des segments et de la pile du noyau.
pub struct KernelRanges {
    ranges: [KernelRange; MAX_KERNEL_RANGES],
    len: usize,
}

impl KernelRanges {
    pub const fn new() -> Self {
        Self {
            ranges: [KernelRange {
                start: PhysAddr::new(0),
                len: 0,
                writable: false,
            }; MAX_KERNEL_RANGES],
            len: 0,
        }
    }

    /// Ajoute une plage ; refuse au-delà de `MAX_KERNEL_RANGES`.
    pub fn push(&mut self, range: KernelRange) -> Result<(), BootError> {
        let slot = self
            .ranges
            .get_mut(self.len)
            .ok_or(MapFailure::TooManySegments)?;
        *slot = range;
        self.len += 1;
        Ok(())
    }

    fn as_slice(&self) -> &[KernelRange] {
        &self.ranges[..self.len]
    }
}

/// Toute la mémoire physique de 0 à `highest` (arrondi à 2 Mio), à
/// `PHYS_OFFSET`, jamais exécutable. Les blocs de 2 Mio qui contiennent une
/// trame du noyau sont découpés en pages de 4 Kio, pour que l'alias d'un
/// segment en lecture seule le reste (voir `physmap_page`).
pub fn map_physical_memory<A: FrameAllocator, T: TableAccess>(
    mapper: &mut Mapper<'_, A, T>,
    highest: u64,
    kernel: &KernelRanges,
) -> Result<(), BootError> {
    let end = highest
        .checked_next_multiple_of(SIZE_2M)
        .ok_or(MapFailure::BadAddress)?;
    let mut phys = 0;
    while phys < end {
        let page = physmap_page(kernel.as_slice(), PhysAddr::new(phys));
        let virt = PHYS_OFFSET
            .checked_add(phys)
            .and_then(|v| VirtAddr::new(v).ok())
            .ok_or(MapFailure::BadAddress)?;
        let flags = PageFlags {
            writable: page.writable,
            ..DATA
        };
        mapper.map(virt, PhysAddr::new(phys), page.size, flags)?;
        phys += page.size.bytes();
    }
    Ok(())
}

/// Données du noyau : lecture et écriture, jamais d'exécution.
const DATA: PageFlags = PageFlags {
    writable: true,
    executable: false,
    user: false,
    global: false,
};

/// Fin (exclue, saturée à `u64::MAX`) de la plus haute région de la carte
/// UEFI actuelle.
pub fn highest_physical_address() -> Result<u64, BootError> {
    let map = boot::memory_map(MemoryType::LOADER_DATA).map_err(|_| BootError::OutOfMemory)?;
    Ok(map
        .entries()
        .map(|d| {
            d.phys_start
                .saturating_add(d.page_count.saturating_mul(PAGE_SIZE))
        })
        .max()
        .unwrap_or(0))
}

/// Nature, pour le noyau, d'un type de mémoire UEFI.
fn kind_of(ty: MemoryType) -> MemoryKind {
    match ty {
        MemoryType::CONVENTIONAL
        | MemoryType::BOOT_SERVICES_CODE
        | MemoryType::BOOT_SERVICES_DATA
        | MemoryType::LOADER_CODE => MemoryKind::Usable,
        MemoryType::LOADER_DATA => MemoryKind::Loader,
        KERNEL_MEMORY => MemoryKind::Kernel,
        MemoryType::ACPI_RECLAIM => MemoryKind::AcpiReclaimable,
        MemoryType::ACPI_NON_VOLATILE => MemoryKind::AcpiNvs,
        _ => MemoryKind::Reserved,
    }
}

fn region_of(desc: &MemoryDescriptor) -> MemoryRegion {
    MemoryRegion {
        start: desc.phys_start,
        page_count: desc.page_count,
        kind: kind_of(desc.ty),
    }
}

/// Pages `LOADER_DATA` qui reçoivent le `BootInfo` puis le tableau des régions.
pub struct HandoffArea {
    base: u64,
    capacity: usize,
}

/// Les régions suivent le `BootInfo` (72 octets, multiple de leur alignement).
const REGIONS_OFFSET: u64 = size_of::<BootInfo>() as u64;
const _: () = assert!(REGIONS_OFFSET.is_multiple_of(align_of::<MemoryRegion>() as u64));

/// Réserve, avant la sortie des services de démarrage, la place du
/// `BootInfo` et de (entrées de la carte actuelle + `SPARE_REGIONS`) régions.
pub fn allocate_handoff_area() -> Result<HandoffArea, BootError> {
    let entries = boot::memory_map(MemoryType::LOADER_DATA)
        .map_err(|_| BootError::OutOfMemory)?
        .len();
    let capacity = entries + SPARE_REGIONS;
    let bytes = REGIONS_OFFSET + (capacity * size_of::<MemoryRegion>()) as u64;
    let base = allocate_pages(MemoryType::LOADER_DATA, page_count(bytes))?;
    Ok(HandoffArea {
        base: base.as_ptr() as u64,
        capacity,
    })
}

impl HandoffArea {
    fn regions_ptr(&self) -> *mut MemoryRegion {
        (self.base + REGIONS_OFFSET) as *mut MemoryRegion
    }

    /// Adresse du tableau des régions dans la projection physique.
    pub fn regions_virt(&self) -> *const MemoryRegion {
        (PHYS_OFFSET + self.base + REGIONS_OFFSET) as *const MemoryRegion
    }

    /// Convertit la carte UEFI finale, la normalise et renvoie le nombre de
    /// régions. Les entrées au-delà de la capacité sont ignorées (la marge
    /// `SPARE_REGIONS` couvre la fragmentation due au chargeur).
    pub fn fill_regions(&self, map: &impl MemoryMap) -> u64 {
        let mut count = 0;
        for (index, desc) in map.entries().take(self.capacity).enumerate() {
            // SAFETY: `index < capacity` : emplacement dans les pages
            // réservées par `allocate_handoff_area`, aligné, non partagé.
            unsafe { self.regions_ptr().add(index).write(region_of(desc)) };
            count = index + 1;
        }
        // SAFETY: les `count` premiers emplacements viennent d'être écrits.
        let regions = unsafe { core::slice::from_raw_parts_mut(self.regions_ptr(), count) };
        normalize(regions) as u64
    }

    /// Écrit le `BootInfo` et renvoie son adresse dans la projection physique.
    pub fn write_boot_info(&self, info: BootInfo) -> u64 {
        // SAFETY: début des pages réservées, aligné sur 4 Kio, assez grand
        // pour un `BootInfo` (voir `allocate_handoff_area`).
        unsafe { (self.base as *mut BootInfo).write(info) };
        PHYS_OFFSET + self.base
    }
}
