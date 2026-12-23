//! Mémoire du chargeur : allocation de pages UEFI, accès aux tables de pages,
//! disposition de l'espace d'adressage du noyau et carte mémoire transmise.

use core::mem::size_of;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use basalte_arch::{PAGE_SIZE, TABLE_ENTRIES};
use basalte_boot_info::{
    BOOT_INFO_SMBIOS_OFFSET, BootInfo, BootInfoSmbios, BootInfoWithSmbios, FilledRegions,
    KERNEL_STACK_GUARD, KERNEL_STACK_PAGES, KERNEL_STACK_TOP, LOADER_ALLOCATION_MAX, MemoryKind,
    MemoryRegion, PHYS_OFFSET, PHYSMAP_LIMIT, clip_usable, fill_regions, memory_kind_from_uefi,
    normalize, region_capacity, reserve_unmapped,
};
use basalte_paging::{
    CR4_LA57, FrameAllocator, KernelRange, KernelRanges, LOWER_HALF_ENTRIES, MAX_KERNEL_RANGES,
    MAX_RAM_RANGES, MapFailure, Mapper, PageFlags, PageSize, PhysAddr, PhysicalMemory, PhysmapPage,
    RamRange, TableAccess, VirtAddr, check_stack_guard, uses_five_level_paging, visit_tables,
};
use galet_bootmenu::{Owned, split_owned};
use galet_gfx::{ExitStep, ScreenWindow};
use uefi::Status;
use uefi::boot::{self, AllocateType, MemoryType};
use uefi::mem::memory_map::{MemoryDescriptor, MemoryMap, MemoryMapMut};

use crate::BootError;
use crate::console::say;
use crate::handoff;
use crate::trace::trace;

/// Régions que le chargeur alloue pour le noyau et que la carte transmise
/// doit nommer : les segments et la pile (`Kernel`), le journal préservé
/// (`PreservedLog`). Toutes sont allouées `LOADER_DATA`, type standard, et
/// reconnues par leur ADRESSE, tenue ici : aucun type de mémoire propre au
/// chargeur n'entre dans la carte du micrologiciel (des micrologiciels du
/// commerce se figent dans `ExitBootServices` devant un type de
/// `0x8000_0000` ou plus, voir `galet_bootmenu::split_owned`).
static LOG_START: AtomicU64 = AtomicU64::new(0);
static KERNEL_STARTS: [AtomicU64; MAX_KERNEL_RANGES] =
    [const { AtomicU64::new(0) }; MAX_KERNEL_RANGES];
static KERNEL_PAGES: [AtomicU64; MAX_KERNEL_RANGES] =
    [const { AtomicU64::new(0) }; MAX_KERNEL_RANGES];
static KERNEL_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Plus de régions que le chargeur n'en inscrit jamais.
const OWNED_MAX: usize = MAX_KERNEL_RANGES + 1;

/// Inscrit la région du journal préservé, allouée à `start`.
pub fn own_preserved_log(start: u64) {
    LOG_START.store(start, Ordering::Relaxed);
}

/// Inscrit `pages` pages du noyau à `start` ; sans place (jamais :
/// `KernelRanges` refuse avant), la plage resterait `Loader`.
fn own_kernel(start: u64, pages: u64) {
    let index = KERNEL_COUNT.load(Ordering::Relaxed);
    if let (Some(starts), Some(counts)) = (KERNEL_STARTS.get(index), KERNEL_PAGES.get(index)) {
        starts.store(start, Ordering::Relaxed);
        counts.store(pages, Ordering::Relaxed);
        KERNEL_COUNT.store(index + 1, Ordering::Relaxed);
    }
}

/// Les pages du noyau sont rendues au micrologiciel : plus aucune inscrite.
fn disown_kernel() {
    KERNEL_COUNT.store(0, Ordering::Relaxed);
}

/// Copie des régions inscrites, pour traduire une carte.
pub struct OwnedRegions {
    regions: [Owned<MemoryKind>; OWNED_MAX],
    len: usize,
}

impl OwnedRegions {
    pub fn as_slice(&self) -> &[Owned<MemoryKind>] {
        self.regions.get(..self.len).unwrap_or_default()
    }
}

/// Régions inscrites à cet instant. Aucun service du micrologiciel :
/// utilisable après la sortie des services de démarrage.
pub fn owned_regions() -> OwnedRegions {
    let mut owned = OwnedRegions {
        regions: [Owned {
            start: 0,
            pages: 0,
            kind: MemoryKind::Reserved,
        }; OWNED_MAX],
        len: 0,
    };
    let log = LOG_START.load(Ordering::Relaxed);
    let log = (log != 0).then_some(Owned {
        start: log,
        pages: basalte_boot_info::dmesg::PRESERVED_LOG_PAGES,
        kind: MemoryKind::PreservedLog,
    });
    let count = KERNEL_COUNT.load(Ordering::Relaxed);
    let kernel = KERNEL_STARTS
        .iter()
        .zip(&KERNEL_PAGES)
        .take(count)
        .map(|(start, pages)| Owned {
            start: start.load(Ordering::Relaxed),
            pages: pages.load(Ordering::Relaxed),
            kind: MemoryKind::Kernel,
        });
    for (slot, region) in owned.regions.iter_mut().zip(log.into_iter().chain(kernel)) {
        *slot = region;
        owned.len += 1;
    }
    owned
}

/// Nombre de pages pour `bytes` octets.
pub fn page_count(bytes: u64) -> usize {
    // `usize` fait 64 bits sur x86_64 : la conversion est exacte.
    bytes.div_ceil(PAGE_SIZE) as usize
}

/// Alloue `pages` pages contiguës de type `ty`, toutes sous
/// `LOADER_ALLOCATION_MAX` (allocation `MaxAddress`) : ce que le chargeur
/// alloue pour le noyau (tables de pages, segments, pile, zone du
/// `BootInfo`) reste dans la projection physique, même quand le
/// micrologiciel sert les allocations libres du haut de la mémoire.
pub fn allocate_pages(ty: MemoryType, pages: usize) -> Result<NonNull<u8>, BootError> {
    boot::allocate_pages(AllocateType::MaxAddress(LOADER_ALLOCATION_MAX), ty, pages)
        .map_err(|_| BootError::OutOfMemory)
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

/// Accès aux tables par la projection identité du firmware, entrée par
/// entrée, par des accès volatils à travers un pointeur brut : jamais de
/// référence à une table, car la racine du firmware est active (`CR3`) et
/// le processeur y écrit les bits « accédé » et « modifié ». Ne se
/// construit que par `IdentityTables::new`, dont le contrat rend sûres les
/// méthodes `read` et `write`.
pub struct IdentityTables {
    _contract: (),
}

impl IdentityTables {
    /// # Safety
    ///
    /// Pendant toute la vie de la valeur :
    /// - les services de démarrage sont actifs et le firmware projette la
    ///   mémoire physique à l'identique, en lecture et écriture ;
    /// - seules des trames qui contiennent des tables de pages sont passées
    ///   à `read` et `write` (racine du firmware, trames de `UefiFrames`, ou
    ///   trames que ces tables désignent comme tables), trames qu'aucun objet
    ///   Rust ne possède ni n'emprunte ;
    /// - `write` ne touche jamais une table active du firmware (seulement
    ///   les tables du noyau, que `CR3` ne désigne pas encore).
    pub unsafe fn new() -> Self {
        Self { _contract: () }
    }
}

impl IdentityTables {
    /// Adresse de l'entrée `index` de la table de la trame `frame` ;
    /// panique (arrêt du chargeur) si `index` sort de la table.
    fn entry(frame: PhysAddr, index: usize) -> *mut u64 {
        assert!(index < TABLE_ENTRIES, "page-table index out of range");
        (frame.as_u64() as *mut u64).wrapping_add(index)
    }
}

impl TableAccess for IdentityTables {
    fn read(&mut self, frame: PhysAddr, index: usize) -> u64 {
        // SAFETY: contrat de `IdentityTables::new` : `frame` est une table de
        // pages, trame de 4 Kio alignée et projetée à l'identique ;
        // `index < TABLE_ENTRIES` (vérifié par `entry`), l'entrée est donc un
        // `u64` aligné dans la trame. Lecture volatile par pointeur brut,
        // sans référence : le processeur peut écrire les bits « accédé » et
        // « modifié » d'une table active, aucun objet Rust ne l'emprunte.
        unsafe { Self::entry(frame, index).read_volatile() }
    }

    fn write(&mut self, frame: PhysAddr, index: usize, value: u64) {
        // SAFETY: comme `read`, et la trame est inscriptible (projection
        // identité du firmware en lecture et écriture) ; contrat de
        // `IdentityTables::new` : seules les tables du noyau, inactives, sont
        // écrites, et aucun objet Rust ne les emprunte.
        unsafe { Self::entry(frame, index).write_volatile(value) }
    }
}

/// Nouvelle table racine : mise à zéro, puis entrées de la moitié basse
/// (0 à `LOWER_HALF_ENTRIES - 1`) recopiées de
/// la racine du firmware (le chargeur reste projeté après le changement de
/// `CR3`). Refuse un firmware en pagination à 5 niveaux, dont la racine
/// n'est pas une table de niveau 4.
pub fn new_root(
    frames: &mut UefiFrames,
    tables: &mut IdentityTables,
) -> Result<PhysAddr, BootError> {
    if uses_five_level_paging(paging_mode_cr4()) {
        return Err(BootError::UnsupportedPagingMode);
    }
    let root = frames.allocate_frame().ok_or(BootError::OutOfMemory)?;
    // La racine du firmware est active : lue entrée par entrée, jamais
    // écrite. La nouvelle racine, pas encore initialisée, n'est qu'écrite.
    let firmware_root = handoff::current_root();
    for idx in 0..TABLE_ENTRIES {
        let entry = if idx < LOWER_HALF_ENTRIES {
            tables.read(firmware_root, idx)
        } else {
            0
        };
        tables.write(root, idx, entry);
    }
    Ok(root)
}

/// `CR4` sur lequel se fonde le refus de la pagination à 5 niveaux. Avec la
/// fonctionnalité `selftest-la57`, le bit `LA57` y est ajouté : seule cette
/// valeur change, la décision et le refus restent ceux de toute exécution
/// (scénario `la57` ; l'OVMF de QEMU n'active jamais LA57).
fn paging_mode_cr4() -> u64 {
    let cr4 = handoff::read_cr4();
    if cfg!(feature = "selftest-la57") {
        cr4 | CR4_LA57
    } else {
        cr4
    }
}

/// Pile du noyau : `KERNEL_STACK_PAGES` pages RW non exécutables et
/// globales (comme les segments) finissant à `KERNEL_STACK_TOP` ; la page
/// juste en dessous reste non projetée. Ses pages sont inscrites dans
/// `guard`.
pub fn map_stack<A: FrameAllocator, T: TableAccess>(
    mapper: &mut Mapper<'_, A, T>,
    guard: &mut LoadGuard,
) -> Result<(), BootError> {
    let len = KERNEL_STACK_PAGES * PAGE_SIZE;
    let phys = PhysAddr::new(guard.allocate_kernel(len, true)?.as_ptr() as u64);
    let virt = VirtAddr::new(KERNEL_STACK_TOP - len).map_err(|_| MapFailure::BadAddress)?;
    let flags = PageFlags {
        global: true,
        ..DATA
    };
    mapper.map_range(virt, phys, len, PageSize::Size4K, flags)?;
    Ok(())
}

/// Fenêtre du tampon d'image dans les tables du noyau
/// (`galet_gfx::screen_window`) : pages de 2 Mio inscriptibles, jamais
/// exécutables, non globales, non cachables ([`SCREEN`]). Le noyau reçoit alors le drapeau
/// `BOOT_INFO_SCREEN_MAPPED` et peut écrire à l'écran dès sa première
/// instruction, sans rien projeter lui-même.
pub fn map_screen<A: FrameAllocator, T: TableAccess>(
    mapper: &mut Mapper<'_, A, T>,
    window: &ScreenWindow,
) -> Result<(), BootError> {
    let first = window.virt & !(PageSize::Size2M.bytes() - 1);
    let virt = VirtAddr::new(first).map_err(|_| MapFailure::BadAddress)?;
    mapper.map_range(
        virt,
        PhysAddr::new(window.phys),
        window.pages * PageSize::Size2M.bytes(),
        PageSize::Size2M,
        SCREEN,
    )?;
    // Constructions de test : le type de mémoire de la fenêtre, relu.
    trace!(
        "screen window uncached {:?}",
        mapper.translate(virt).map(|t| t.flags.uncached)
    );
    Ok(())
}

/// Contrôle final, une fois segments, pile et projection physique posés :
/// aucune entrée ne couvre la page de garde sous la pile
/// (`KERNEL_STACK_GUARD`), quelle que soit la taille de sa page (4 Kio,
/// 2 Mio, 1 Gio) ; sinon `kernel stack guard page mapped`.
pub fn check_stack_guard_unmapped<A: FrameAllocator, T: TableAccess>(
    mapper: &mut Mapper<'_, A, T>,
) -> Result<(), BootError> {
    let guard = VirtAddr::new(KERNEL_STACK_GUARD).map_err(|_| MapFailure::BadAddress)?;
    check_stack_guard(mapper, guard)?;
    Ok(())
}

/// Contrôle de défense, avant la sortie des services de démarrage : la
/// racine du noyau, chacune de ses tables de la moitié haute et chaque
/// plage de `kernel` (segments et pile) sont couvertes par la projection
/// physique `memory`, que le noyau utilise pour les lire ; sinon
/// `kernel memory outside the physical mapping` (voir
/// `basalte_paging::check_reachable_by_kernel`).
///
/// Avec la fonctionnalité `selftest-outside-physmap`, la racine est donnée
/// pour non couverte : seule cette entrée du contrôle change, le refus et
/// la libération des pages sont ceux de toute exécution (scénario
/// `outside-physmap`).
pub fn check_reachable_by_kernel(
    tables: &mut IdentityTables,
    root: PhysAddr,
    memory: &PhysicalMemory,
    kernel: &[KernelRange],
) -> Result<(), BootError> {
    let pretend_outside = cfg!(feature = "selftest-outside-physmap").then_some(root.as_u64());
    basalte_paging::check_reachable_by_kernel(tables, root, kernel, &mut |start, len| {
        Some(start) != pretend_outside && memory.covers(start, len)
    })?;
    Ok(())
}

/// Tout ce que le chargeur alloue pour le noyau : table racine (et, par
/// elle, toutes les tables de la moitié haute), segments et pile, zone du
/// `BootInfo`. Détruit, il rend ces pages au firmware : un échec du
/// chargement ne laisse aucune page orpheline à l'option de démarrage
/// suivante. `keep` l'abandonne au noyau, juste avant la sortie des
/// services de démarrage.
pub struct LoadGuard {
    root: Option<PhysAddr>,
    kernel: KernelRanges,
    handoff: Option<(NonNull<u8>, usize)>,
    final_map: Option<(NonNull<u8>, usize)>,
}

impl LoadGuard {
    pub const fn new() -> Self {
        Self {
            root: None,
            kernel: KernelRanges::new(),
            handoff: None,
            final_map: None,
        }
    }

    /// Inscrit la table racine du noyau, allouée par `UefiFrames`.
    pub fn set_root(&mut self, root: PhysAddr) {
        self.root = Some(root);
    }

    /// Alloue `len` octets (multiple de `PAGE_SIZE`) de pages du noyau et
    /// les inscrit comme plage `writable` ou non ; refuse au-delà de
    /// `MAX_KERNEL_RANGES` plages, avant toute allocation.
    pub fn allocate_kernel(&mut self, len: u64, writable: bool) -> Result<NonNull<u8>, BootError> {
        self.kernel.check_room()?;
        let start = allocate_pages(MemoryType::LOADER_DATA, page_count(len))?;
        self.kernel.push(KernelRange {
            start: PhysAddr::new(start.as_ptr() as u64),
            len,
            writable,
        })?;
        own_kernel(start.as_ptr() as u64, page_count(len) as u64);
        Ok(start)
    }

    /// Plages physiques des segments et de la pile.
    pub fn kernel_ranges(&self) -> &[KernelRange] {
        self.kernel.as_slice()
    }

    /// Le chargement a réussi : tout reste au noyau, rien n'est rendu.
    pub fn keep(self) {
        core::mem::forget(self);
    }
}

/// Rend une page (ou plusieurs) au firmware ; une erreur est ignorée :
/// au pire la page reste perdue, comme sans cette libération.
fn free(start: NonNull<u8>, pages: usize) {
    // SAFETY: appelé seulement par `LoadGuard::drop`, sur des pages allouées
    // par `allocate_pages` pendant ce chargement et jamais rendues ; les
    // services de démarrage sont actifs (`keep` est appelé avant leur
    // sortie) et plus aucun objet n'emprunte ces pages.
    let _ = unsafe { boot::free_pages(start, pages) };
}

fn free_frame(frame: PhysAddr) {
    if let Some(start) = NonNull::new(frame.as_u64() as *mut u8) {
        free(start, 1);
    }
}

impl Drop for LoadGuard {
    fn drop(&mut self) {
        if let Some(root) = self.root {
            // SAFETY: services de démarrage actifs (voir `keep`), projection
            // identité du firmware ; seules la racine du noyau et les tables
            // qu'elle désigne sont lues, et le `Mapper` qui les empruntait a
            // disparu avant ce garde (déclaré après lui).
            let mut tables = unsafe { IdentityTables::new() };
            // Moitié haute seulement : la moitié basse désigne les tables du
            // firmware. Chaque table est rendue après ses filles, donc après
            // sa dernière lecture.
            visit_tables(
                &mut tables,
                root,
                LOWER_HALF_ENTRIES..TABLE_ENTRIES,
                &mut |frame| free_frame(frame),
            );
            free_frame(root);
        }
        for range in self.kernel_ranges() {
            if let Some(start) = NonNull::new(range.start.as_u64() as *mut u8) {
                free(start, page_count(range.len));
            }
        }
        if let Some((start, pages)) = self.handoff {
            free(start, pages);
        }
        if let Some((start, pages)) = self.final_map {
            free(start, pages);
        }
        disown_kernel();
    }
}

/// La mémoire vive (et elle seule) à `PHYS_OFFSET`, jamais exécutable :
/// un bloc de 2 Mio entièrement en mémoire vive est une page de 2 Mio, un
/// bloc qui n'en contient pas n'est pas projeté, un bloc en partie vif ou
/// qui contient une trame du noyau est découpé en pages de 4 Kio, posées
/// pour ses seules trames de mémoire vive, et pour que l'alias d'un
/// segment en lecture seule le reste (voir `physmap_page`). Seuls les blocs
/// qui contiennent de la mémoire vive sont parcourus, et seulement sous
/// `PHYSMAP_LIMIT` (voir `PhysicalMemory::pages`) : un trou, même immense,
/// ne coûte rien.
pub fn map_physical_memory<A: FrameAllocator, T: TableAccess>(
    mapper: &mut Mapper<'_, A, T>,
    memory: &PhysicalMemory,
    kernel: &[KernelRange],
) -> Result<(), BootError> {
    for (phys, page) in memory.pages(kernel) {
        if let PhysmapPage::Mapped { size, writable } = page {
            let virt = PHYS_OFFSET
                .checked_add(phys.as_u64())
                .and_then(|v| VirtAddr::new(v).ok())
                .ok_or(MapFailure::BadAddress)?;
            let flags = PageFlags { writable, ..DATA };
            mapper.map(virt, phys, size, flags)?;
        }
    }
    Ok(())
}

/// Données du noyau : lecture et écriture, jamais d'exécution.
const DATA: PageFlags = PageFlags {
    writable: true,
    executable: false,
    user: false,
    global: false,
    uncached: false,
};

/// Fenêtre du tampon d'image : comme [`DATA`], mais non cachable (`PCD` et
/// `PWT`, entrée 3 de la PAT, UC). En Write-Back, les jalons écrits par
/// cette fenêtre pourraient rester dans le cache du processeur, et
/// l'arrondi à 2 Mio laisserait lire par anticipation les registres d'un
/// périphérique voisin : sous 4 Gio un MTRR du micrologiciel couvre
/// d'ordinaire l'écran, pas toujours au-delà (ouverture PCI de 64 bits).
/// Pas de Write-Combining : `basalte_paging` ne l'expose pas, il demande
/// une entrée de la PAT que seul le noyau programme, à son entrée, et la
/// fenêtre ne sert qu'à quelques pavés (le noyau projette l'écran
/// lui-même pour le reste).
const SCREEN: PageFlags = PageFlags {
    uncached: true,
    ..DATA
};

/// Mémoire vive d'après la carte UEFI actuelle, relevée après l'allocation
/// des segments et de la pile du noyau (régions `Kernel`), bornée à
/// `PHYSMAP_LIMIT` (au-delà, rien n'est projeté ; le noyau en reçoit les
/// régions `Reserved`, voir `HandoffArea::reserve_unmapped`). Tout ce que
/// le chargeur alloue ensuite (tables de pages de la projection, zone du
/// `BootInfo`) vient de la mémoire libre de cette carte et, par
/// `allocate_pages`, de sous la limite : de mémoire vive qu'elle projette.
/// `check_reachable_by_kernel` le vérifie avant le passage de relais, pour
/// les tables comme pour les segments et la pile. Une carte sans mémoire
/// vive sous la limite est
/// refusée (`no usable memory`) : le noyau n'aurait aucune projection. La
/// carte est triée par adresse avant d'être parcourue : les plages
/// retenues ne sont ainsi jamais plus nombreuses que les morceaux de la
/// mémoire vive, et `too many memory ranges` ne vient que d'une mémoire
/// vraiment fragmentée.
pub fn physical_memory() -> Result<PhysicalMemory, BootError> {
    let mut map = boot::memory_map(MemoryType::LOADER_DATA).map_err(|_| BootError::OutOfMemory)?;
    map.sort();
    let owned = owned_regions();
    // Morceaux de mémoire vive sous la limite, comptés avant d'être
    // retenus : le nombre est affiché, que la carte tienne ou non.
    let ram = || {
        map.entries()
            .flat_map(|desc| regions_of(desc, owned.as_slice()))
            .filter(|r| r.kind.is_ram_like() && r.start < PHYSMAP_LIMIT)
    };
    let (mut pieces, mut end) = (0usize, None);
    for region in ram() {
        if end.is_none_or(|end| region.start > end) {
            pieces += 1;
        }
        let region_end = region
            .start
            .saturating_add(region.page_count.saturating_mul(PAGE_SIZE));
        end = Some(end.map_or(region_end, |end: u64| end.max(region_end)));
    }
    say!(
        "boot: memory map: {} entries, {pieces} RAM ranges (limit {MAX_RAM_RANGES})",
        map.len()
    );
    let mut memory = PhysicalMemory::new(PHYSMAP_LIMIT);
    for region in ram() {
        memory.push(RamRange {
            start: PhysAddr::new(region.start),
            len: region.page_count.saturating_mul(PAGE_SIZE),
        })?;
    }
    if memory.is_empty() {
        return Err(MapFailure::NoUsableMemory.into());
    }
    Ok(memory)
}

/// Pages tenues d'après la carte UEFI actuelle (voir
/// `basalte_boot_info::held_pages`) ; `None` si la carte est illisible. La
/// carte est lue dans un tampon `BOOT_SERVICES_DATA`, type que le compte
/// ignore : la mesure ne se compte pas elle-même.
pub fn held_pages() -> Option<u64> {
    let map = boot::memory_map(MemoryType::BOOT_SERVICES_DATA).ok()?;
    Some(basalte_boot_info::held_pages(
        map.entries().map(|d| (d.ty.0, d.page_count)),
    ))
}

/// Régions du noyau pour le descripteur `desc` : son type UEFI traduit,
/// sauf les pages que le chargeur a allouées lui-même, reconnues par leur
/// adresse dans `owned` (`Kernel`, et `PreservedLog`, que le noyau reçoit
/// hors de la projection physique). Le micrologiciel fusionne les pages
/// voisines de même type : un descripteur peut donner plusieurs régions.
fn regions_of<'a>(
    desc: &MemoryDescriptor,
    owned: &'a [Owned<MemoryKind>],
) -> impl Iterator<Item = MemoryRegion> + 'a {
    // Aucun type UEFI ne désigne le noyau.
    let kind = match desc.ty.0 {
        u32::MAX => MemoryKind::Firmware,
        ty => memory_kind_from_uefi(ty, u32::MAX),
    };
    // Banc de test : tables ACPI laissées hors de la projection physique.
    #[cfg(feature = "selftest-acpi-reserved")]
    let kind = match kind {
        MemoryKind::AcpiReclaimable | MemoryKind::AcpiNvs => MemoryKind::Reserved,
        other => other,
    };
    split_owned(desc.phys_start, desc.page_count, owned).map(move |(start, page_count, own)| {
        MemoryRegion {
            start,
            page_count,
            kind: own.unwrap_or(kind),
        }
    })
}

/// Vrai si la plage physique `[start, start + len)`, non vide, tient
/// entière dans UN descripteur de la carte mémoire actuelle que le
/// micrologiciel garde pour ses données (régions `Firmware`,
/// `FirmwareReserved`, `AcpiReclaimable`, `AcpiNvs` du noyau :
/// `basalte_boot_info::in_firmware_data`, la règle que le noyau applique) : de la mémoire qui existe, qui
/// n'est pas un périphérique, et que le noyau acceptera de lire. Faux si
/// la carte est illisible.
pub fn in_firmware_data(start: u64, len: u64) -> bool {
    if cfg!(feature = "selftest-smbios-unreadable") {
        return false;
    }
    let Ok(map) = boot::memory_map(MemoryType::LOADER_DATA) else {
        return false;
    };
    map.entries().any(|desc| {
        let kind = match desc.ty.0 {
            u32::MAX => MemoryKind::Firmware,
            ty => memory_kind_from_uefi(ty, u32::MAX),
        };
        let region = MemoryRegion {
            start: desc.phys_start,
            page_count: desc.page_count,
            kind,
        };
        basalte_boot_info::in_firmware_data(&[region], start, len)
    })
}

/// Pages `LOADER_DATA` qui reçoivent le `BootInfo`, sa suite SMBIOS, puis
/// le tableau des régions.
pub struct HandoffArea {
    base: u64,
    pages: usize,
    capacity: usize,
}

/// Les régions suivent le `BootInfo` (72 octets, multiple de leur alignement).
/// Juste après le `BootInfo` : sa suite SMBIOS (`BootInfoSmbios`, lue par
/// le noyau seulement si le drapeau `BOOT_INFO_SMBIOS` est posé) ; le
/// tableau des régions vient ensuite, que le point d'entrée SMBIOS soit
/// transmis ou non.
const SMBIOS_OFFSET: u64 = BOOT_INFO_SMBIOS_OFFSET as u64;
const REGIONS_OFFSET: u64 = size_of::<BootInfoWithSmbios>() as u64;
const _: () = assert!(SMBIOS_OFFSET.is_multiple_of(align_of::<BootInfoSmbios>() as u64));
const _: () = assert!(SMBIOS_OFFSET + size_of::<BootInfoSmbios>() as u64 <= REGIONS_OFFSET);
const _: () = assert!(REGIONS_OFFSET.is_multiple_of(align_of::<MemoryRegion>() as u64));

/// Capacité du tableau des régions avec `selftest-truncate` : bien moins
/// que les entrées d'une carte OVMF, pour que le noyau reçoive une carte
/// tronquée (scénario `truncate`), assez pour qu'elle porte quelques Mio
/// de mémoire libre (les quatre premières entrées d'OVMF, avec la région
/// du journal préservé, s'arrêtent à 640 Kio : un noyau récent n'y loge
/// pas son allocateur de trames).
const SELFTEST_REGION_CAPACITY: usize = 8;

/// Réserve, avant la sortie des services de démarrage, la place du
/// `BootInfo` et de `region_capacity(entrées de la carte actuelle)`
/// régions (`SELFTEST_REGION_CAPACITY` avec `selftest-truncate`) ; les
/// pages sont inscrites dans `guard`.
pub fn allocate_handoff_area(guard: &mut LoadGuard) -> Result<HandoffArea, BootError> {
    let entries = boot::memory_map(MemoryType::LOADER_DATA)
        .map_err(|_| BootError::OutOfMemory)?
        .len();
    let capacity = if cfg!(feature = "selftest-truncate") {
        SELFTEST_REGION_CAPACITY
    } else {
        // Chaque région du chargeur peut couper un descripteur en trois.
        region_capacity(entries).saturating_add(2 * OWNED_MAX)
    };
    let bytes = REGIONS_OFFSET + (capacity * size_of::<MemoryRegion>()) as u64;
    let pages = page_count(bytes);
    let base = allocate_pages(MemoryType::LOADER_DATA, pages)?;
    guard.handoff = Some((base, pages));
    Ok(HandoffArea {
        base: base.as_ptr() as u64,
        pages,
        capacity,
    })
}

impl HandoffArea {
    /// Vérifie que chaque page de la zone est projetée, inscriptible, dans
    /// la projection physique de `mapper` (elle vient de la mémoire libre
    /// relevée par `physical_memory`, sous `LOADER_ALLOCATION_MAX`) :
    /// sinon `HandoffUnmapped`, avant tout passage de relais.
    pub fn check_mapped<A: FrameAllocator, T: TableAccess>(
        &self,
        mapper: &mut Mapper<'_, A, T>,
    ) -> Result<(), BootError> {
        for page in 0..self.pages as u64 {
            let phys = self.base + page * PAGE_SIZE;
            let mapped = VirtAddr::new(PHYS_OFFSET + phys)
                .ok()
                .and_then(|virt| mapper.translate(virt))
                .is_some_and(|t| t.phys.as_u64() == phys && t.flags.writable);
            if !mapped {
                return Err(MapFailure::HandoffUnmapped.into());
            }
        }
        Ok(())
    }

    fn regions_ptr(&self) -> *mut MemoryRegion {
        (self.base + REGIONS_OFFSET) as *mut MemoryRegion
    }

    /// Adresse du tableau des régions dans la projection physique.
    pub fn regions_virt(&self) -> *const MemoryRegion {
        (PHYS_OFFSET + self.base + REGIONS_OFFSET) as *const MemoryRegion
    }

    /// Convertit la carte UEFI finale et la normalise dans le tableau des
    /// régions (voir `basalte_boot_info::fill_regions`) ; signale les entrées
    /// qui n'ont pas trouvé de place.
    pub fn fill_regions(&self, map: impl Iterator<Item = MemoryRegion>) -> FilledRegions {
        let empty = MemoryRegion {
            start: 0,
            page_count: 0,
            kind: MemoryKind::Reserved,
        };
        for index in 0..self.capacity {
            // SAFETY: `index < capacity` : emplacement dans les pages
            // réservées par `allocate_handoff_area`, aligné, non partagé.
            unsafe { self.regions_ptr().add(index).write(empty) };
        }
        // SAFETY: les `capacity` emplacements viennent d'être initialisés ;
        // ils ne sont empruntés que par cette tranche, le temps de l'appel.
        let regions = unsafe { core::slice::from_raw_parts_mut(self.regions_ptr(), self.capacity) };
        fill_regions(regions, map)
    }

    /// Rogne les régions `Usable` des `filled.len` premières (carte finale,
    /// normalisée par `fill_regions`) contre toute région qu'elles
    /// chevauchent, en place dans les `capacity` emplacements (voir
    /// `basalte_boot_info::clip_usable`) ; la carte est dite tronquée si elle
    /// l'était déjà ou si une coupe n'a pas trouvé de place. Aucun service
    /// de démarrage, aucune allocation : appelé après leur sortie.
    pub fn clip_usable(&self, filled: FilledRegions) -> FilledRegions {
        // SAFETY: les `capacity` emplacements ont été initialisés par
        // `fill_regions` (`filled.len <= capacity`) ; ils ne sont empruntés
        // que par cette tranche, le temps de l'appel.
        let regions = unsafe { core::slice::from_raw_parts_mut(self.regions_ptr(), self.capacity) };
        let clipped = clip_usable(regions, filled.len);
        FilledRegions {
            len: clipped.len,
            truncated: filled.truncated || clipped.truncated,
        }
    }

    /// Rend `Reserved` les régions de mémoire vive des `len` premières
    /// régions (carte finale, déjà normalisée) que `memory` (la projection
    /// physique) ne couvre pas, puis normalise de nouveau si l'une a changé
    /// (voir `basalte_boot_info::reserve_unmapped`). Renvoie la nouvelle
    /// longueur et vrai si une région a changé. Aucun service de démarrage,
    /// aucune allocation : appelé après leur sortie.
    ///
    /// Avec la fonctionnalité `selftest-unmapped`, la plus grande région
    /// `Usable` est donnée pour non projetée : seule cette entrée de la
    /// décision change, le déclassement et sa transmission au noyau sont
    /// ceux de toute exécution (scénario `unmapped`).
    pub fn reserve_unmapped(&self, len: usize, memory: &PhysicalMemory) -> (usize, bool) {
        // SAFETY: les `capacity` emplacements ont été initialisés par
        // `fill_regions`, dont `len` vient (`len <= capacity`) ; ils ne sont
        // empruntés que par cette tranche, le temps de l'appel.
        let regions = unsafe { core::slice::from_raw_parts_mut(self.regions_ptr(), len) };
        let mut pretend_unmapped = if cfg!(feature = "selftest-unmapped") {
            regions
                .iter()
                .filter(|r| r.kind == MemoryKind::Usable)
                .max_by_key(|r| r.page_count)
                .map(|r| r.start)
        } else {
            None
        };
        let changed = reserve_unmapped(regions, |start, len| {
            if pretend_unmapped == Some(start) {
                pretend_unmapped = None;
                return false;
            }
            memory.covers(start, len)
        });
        let len = if changed { normalize(regions) } else { len };
        (len, changed)
    }

    /// Écrit l'adresse physique du point d'entrée SMBIOS dans la suite du
    /// `BootInfo` (`basalte_boot_info::BootInfoWithSmbios`).
    pub fn write_smbios(&self, entry: u64) {
        // SAFETY: la suite du `BootInfo`, dans les pages réservées
        // (`allocate_handoff_area` la compte avant les régions, qui
        // commencent à `REGIONS_OFFSET`), alignée (`SMBIOS_OFFSET`,
        // vérifié à la compilation, depuis une base alignée sur 4 Kio).
        unsafe {
            ((self.base + SMBIOS_OFFSET) as *mut BootInfoSmbios).write(BootInfoSmbios { entry });
        }
    }

    /// Écrit le `BootInfo` et renvoie son adresse dans la projection physique.
    pub fn write_boot_info(&self, info: BootInfo) -> u64 {
        // SAFETY: début des pages réservées, aligné sur 4 Kio, assez grand
        // pour un `BootInfo` (voir `allocate_handoff_area`).
        unsafe { (self.base as *mut BootInfo).write(info) };
        PHYS_OFFSET + self.base
    }
}

/// Tentatives de sortie des services de démarrage : une carte relue et
/// une clé neuve à chacune (le micrologiciel refuse une clé périmée).
pub const EXIT_ATTEMPTS: usize = 4;

/// Tampon de la carte mémoire finale, pris d'avance : après une première
/// tentative de sortie, plus aucune allocation n'est permise.
pub struct FinalMap {
    buf: NonNull<u8>,
    bytes: usize,
}

/// Réserve le tampon de la carte finale : deux fois la carte actuelle plus
/// deux pages (chaque allocation d'ici la sortie peut couper une entrée) ;
/// les pages sont inscrites dans `guard`.
pub fn allocate_final_map(guard: &mut LoadGuard) -> Result<FinalMap, BootError> {
    let map = boot::memory_map(MemoryType::LOADER_DATA).map_err(|_| BootError::OutOfMemory)?;
    let bytes = map.len().saturating_mul(map.meta().desc_size);
    drop(map);
    let pages = page_count(bytes as u64).saturating_mul(2).saturating_add(2);
    let buf = allocate_pages(MemoryType::LOADER_DATA, pages)?;
    guard.final_map = Some((buf, pages));
    Ok(FinalMap {
        buf,
        bytes: pages * PAGE_SIZE as usize,
    })
}

/// Sortie refusée [`EXIT_ATTEMPTS`] fois : statut de la dernière lecture
/// de la carte ou du dernier refus.
#[derive(Debug, Clone, Copy)]
pub struct ExitRefused {
    pub status: usize,
}

/// Carte mémoire finale, lue par la tentative de sortie acceptée.
pub struct ExitedMap {
    buf: NonNull<u8>,
    len: usize,
    desc_size: usize,
    /// Tentative acceptée (1 : la première) ; tracée par les
    /// constructions de test.
    #[cfg_attr(not(feature = "test-build"), allow(dead_code))]
    pub attempt: usize,
}

impl ExitedMap {
    /// Descripteurs de la carte, dans l'ordre du micrologiciel.
    fn descriptors(&self) -> impl Iterator<Item = &MemoryDescriptor> + '_ {
        // Un descripteur plus court que la structure, ou mal aligné, ne
        // peut pas être lu : carte vide.
        let readable = self.desc_size >= size_of::<MemoryDescriptor>()
            && self
                .desc_size
                .is_multiple_of(align_of::<MemoryDescriptor>());
        let count = if readable {
            self.len / self.desc_size
        } else {
            0
        };
        (0..count).map(|index| {
            // SAFETY: `index * desc_size + desc_size <= len` : descripteur
            // entier dans les `len` octets écrits par `GetMemoryMap` dans
            // des pages alignées ; `desc_size` multiple de l'alignement
            // (vérifié) ; plus personne n'écrit dans ce tampon.
            unsafe {
                &*self
                    .buf
                    .as_ptr()
                    .add(index * self.desc_size)
                    .cast::<MemoryDescriptor>()
            }
        })
    }

    /// Régions de la carte, dans l'ordre du micrologiciel, celles du
    /// chargeur (`owned`) reconnues par leur adresse.
    pub fn regions<'a>(
        &'a self,
        owned: &'a [Owned<MemoryKind>],
    ) -> impl Iterator<Item = MemoryRegion> + 'a {
        self.descriptors()
            .flat_map(move |desc| regions_of(desc, owned))
    }

    /// Nombre de descripteurs, et combien portent un type hors des types
    /// standard (plages réservées aux fabricants, `0x7000_0000`, et aux
    /// chargeurs, `0x8000_0000`) ; tracé par les constructions de test.
    #[cfg(feature = "test-build")]
    pub fn custom_types(&self) -> (usize, usize) {
        let custom = self
            .descriptors()
            .filter(|desc| desc.ty.0 >= 0x7000_0000)
            .count();
        (self.descriptors().count(), custom)
    }
}

impl FinalMap {
    /// `GetMemoryMap` puis `ExitBootServices`, appels bruts, au plus
    /// [`EXIT_ATTEMPTS`] fois : aucune allocation, aucune panique, aucun
    /// redémarrage (là où `uefi::boot::exit_boot_services` alloue, panique
    /// si l'allocation échoue et redémarre la machine au second refus).
    ///
    /// Avec `selftest-exit-retry`, les deux premières clés sont faussées ;
    /// avec `selftest-exit-refused`, toutes : seule la clé change, les
    /// tentatives et le refus sont ceux de toute exécution.
    ///
    /// # Safety
    ///
    /// Dès l'appel, plus aucun service de démarrage ne doit être utilisé
    /// (ni console, ni allocation), que la sortie réussisse ou non.
    pub unsafe fn exit_boot_services(self) -> Result<ExitedMap, ExitRefused> {
        let Some(table) = uefi::table::system_table_raw() else {
            return Err(ExitRefused { status: usize::MAX });
        };
        // SAFETY: table système posée par l'entrée de `uefi`, valide tant que
        // le chargeur s'exécute ; seul un pointeur y est lu.
        let services = unsafe { table.as_ref().boot_services };
        // Sans services de démarrage (table hostile ou abîmée), rien à
        // quitter : refus, comme `console::with_out` s'abstient.
        if services.is_null() {
            return Err(ExitRefused { status: usize::MAX });
        }
        let mut status = Status::ABORTED;
        for attempt in 1..=EXIT_ATTEMPTS {
            let (mut size, mut key, mut desc_size, mut version) =
                (self.bytes, 0usize, 0usize, 0u32);
            // Chaque appel au micrologiciel est encadré de petits pavés,
            // écrits dans le tampon d'image sans lui : s'il ne revient pas,
            // le dernier pavé dit de quel appel.
            crate::console::exit_mark(attempt, ExitStep::MapAsked);
            // SAFETY: services de démarrage non nuls (vérifié) et présents
            // (jamais quittés avant) ; le tampon fait `size` octets, à nous
            // seuls.
            let read = unsafe {
                ((*services).get_memory_map)(
                    &mut size,
                    self.buf.as_ptr().cast(),
                    &mut key,
                    &mut desc_size,
                    &mut version,
                )
            };
            if read.is_error() {
                crate::console::exit_mark(attempt, ExitStep::MapFailed);
                status = read;
                continue;
            }
            crate::console::exit_mark(attempt, ExitStep::MapRead);
            let wrong = cfg!(feature = "selftest-exit-refused")
                || (cfg!(feature = "selftest-exit-retry") && attempt <= 2);
            let key = if wrong { key ^ 0x5A5A_5A5A } else { key };
            crate::console::exit_mark(attempt, ExitStep::ExitAsked);
            // SAFETY: comme ci-dessus ; `key` vient de la carte lue à
            // l'instant ; contrat de la fonction : plus aucun service de
            // démarrage n'est utilisé ensuite.
            let left =
                unsafe { ((*services).exit_boot_services)(boot::image_handle().as_ptr(), key) };
            if !left.is_error() {
                return Ok(ExitedMap {
                    buf: self.buf,
                    len: size.min(self.bytes),
                    desc_size,
                    attempt,
                });
            }
            crate::console::exit_mark(attempt, ExitStep::Refused);
            status = left;
        }
        Err(ExitRefused { status: status.0 })
    }
}
