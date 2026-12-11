//! Galet, chargeur de démarrage de Silex (application UEFI) : propose les
//! autres systèmes connus du micrologiciel (menu de démarrage), puis
//! charge `\silex\kernel.elf`, construit les tables de pages du noyau,
//! relève la carte mémoire, quitte les services de démarrage et saute dans
//! le noyau.
#![no_std]
#![no_main]

extern crate alloc;

mod chainload;
mod gfx;
mod handoff;
mod heap;
mod load;
mod memory;
mod menu;
mod trace;

use core::convert::Infallible;
use core::fmt;
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicU64, Ordering};

use basalte_boot_info::{
    BOOT_INFO_MAGIC, BOOT_INFO_UTC, BOOT_INFO_VERSION, BootInfo, EfiTime, FramebufferInfo,
    PHYS_OFFSET, PixelFormat, boot_flags, efi_time_to_unix, freed_verdict,
};
use basalte_elf::{ElfError, ElfFile};
use basalte_paging::{KernelRanges, MapError, MapFailure, Mapper};
use uefi::boot::{self, OpenProtocolAttributes, OpenProtocolParams};
use uefi::proto::console::gop::{self, GraphicsOutput};
use uefi::system;
use uefi::table::cfg::ConfigTableEntry;
use uefi::{Status, entry, println};

use memory::{IdentityTables, LoadGuard, UefiFrames};

/// Échec du chargement ; affiché `boot: error: <texte>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootError {
    /// `\silex\kernel.elf` introuvable.
    KernelNotFound,
    /// Lecture du fichier interrompue.
    KernelUnreadable,
    /// Lecture de `\silex\boot.img` interrompue.
    BootImageUnreadable,
    /// ELF refusé par `basalte-elf`.
    Elf(ElfError),
    /// Allocation de pages refusée par le firmware.
    OutOfMemory,
    /// Projection impossible ; affiché `cannot map kernel: <raison>`.
    CannotMap(MapFailure),
    /// Firmware en pagination à 5 niveaux (`CR4.LA57`) : non gérée.
    UnsupportedPagingMode,
    /// Processeur sans bit NX (`CPUID` 0x8000_0001, `EDX` bit 20).
    NoExecuteUnsupported,
}

impl fmt::Display for BootError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::KernelNotFound => f.write_str("kernel not found"),
            Self::KernelUnreadable => f.write_str("cannot read kernel"),
            Self::BootImageUnreadable => f.write_str("cannot read boot image"),
            Self::Elf(err) => err.fmt(f),
            Self::OutOfMemory => f.write_str("out of memory"),
            Self::CannotMap(reason) => write!(f, "cannot map kernel: {reason}"),
            Self::UnsupportedPagingMode => f.write_str("unsupported paging mode"),
            Self::NoExecuteUnsupported => f.write_str("unsupported CPU: no NX"),
        }
    }
}

impl From<MapFailure> for BootError {
    fn from(reason: MapFailure) -> Self {
        Self::CannotMap(reason)
    }
}

impl From<MapError> for BootError {
    fn from(err: MapError) -> Self {
        Self::CannotMap(MapFailure::Map(err))
    }
}

/// Marque d'un chargeur de test (`xtask`, `TEST_BUILD_MARKER`) : `dist`
/// refuse tout chargeur qui la porte. Chaque fonctionnalité `selftest*`
/// implique `test-build`.
#[cfg(feature = "test-build")]
#[used]
static TEST_BUILD: [u8; 29] = *b"GALET-TEST-BUILD: test loader";

/// TSC lu à l'entrée du chargeur (trace du temps jusqu'au menu).
pub static START_TSC: AtomicU64 = AtomicU64::new(0);

#[entry]
fn main() -> Status {
    START_TSC.store(handoff::read_tsc(), Ordering::Relaxed);
    menu::run(env!("CARGO_PKG_VERSION"));
    let held_before = cfg!(feature = "selftest").then(memory::held_pages);
    match boot() {
        Ok(never) => match never {},
        Err(err) => {
            println!("boot: error: {err}");
            if let Some(before) = held_before {
                report_freed(before, memory::held_pages());
            }
            Status::LOAD_ERROR
        }
    }
}

/// Fonctionnalité `selftest` : compare les pages tenues avant `boot()` et
/// après son échec (voir `basalte_boot_info::held_pages`) ; égalité : tout ce
/// que le chargement avait alloué a été rendu (`boot: freed`), sinon
/// `boot: LEAKED <n> pages` ou `boot: OVERFREED <n> pages` (voir
/// `basalte_boot_info::freed_verdict`).
fn report_freed(before: Option<u64>, after: Option<u64>) {
    println!("{}", freed_verdict(before, after));
}

/// Séquence complète ; ne revient qu'en cas d'échec.
fn boot() -> Result<Infallible, BootError> {
    // Avant toute allocation : rien à rendre si le processeur est refusé.
    if !handoff::cpu_supports_no_execute() {
        return Err(BootError::NoExecuteUnsupported);
    }
    let file = load::read_kernel_file()?;
    // Noyau compilé avec une fonctionnalité de test (autotests, appels de
    // développement) : annoncé, jamais celui d'une archive de `dist`.
    if basalte_boot_info::is_test_build(file.bytes()) {
        println!("boot: test kernel");
    }
    let elf = ElfFile::parse(file.bytes()).map_err(BootError::Elf)?;

    // Déclaré avant le `Mapper` : détruit après lui, il rend toutes les
    // pages allouées si une étape échoue.
    let mut guard = LoadGuard::new();
    let mut frames = UefiFrames;
    // SAFETY: services de démarrage actifs jusqu'à `exit_boot_services`,
    // après la dernière utilisation de `tables` ; le firmware projette la
    // mémoire à l'identique ; seuls la racine du firmware, les trames de
    // `UefiFrames` et les tables qu'elles désignent sont passées à `table`
    // (par `new_root` et le `Mapper`), sans autre emprunt Rust.
    let mut tables = unsafe { IdentityTables::new() };
    let root = memory::new_root(&mut frames, &mut tables)?;
    guard.set_root(root);
    let mut mapper = Mapper::new(root, &mut frames, &mut tables);
    for segment in elf.segments() {
        load::load_and_map_segment(&mut mapper, &segment, &mut guard)?;
    }
    let entry = elf.entry();
    drop(file);
    // Avant la projection physique : ses pages y sont, comme toute
    // mémoire `LOADER_DATA` sous `LOADER_ALLOCATION_MAX`.
    let boot_image = load::read_boot_image()?;
    memory::map_stack(&mut mapper, &mut guard)?;
    let physical_memory = memory::physical_memory()?;
    // Pages du noyau, et l'image de démarrage en lecture seule : son alias
    // dans la projection physique n'est jamais inscriptible.
    let mut aliases = KernelRanges::new();
    for range in guard.kernel_ranges() {
        aliases.push(*range)?;
    }
    if let Some(file) = &boot_image {
        aliases.push(file.read_only_range())?;
    }
    memory::map_physical_memory(&mut mapper, &physical_memory, aliases.as_slice())?;
    memory::check_stack_guard_unmapped(&mut mapper)?;

    let framebuffer = framebuffer();
    let rsdp = rsdp();
    let tsc_hz = handoff::measured_tsc_hz();
    let cpuid_tsc_hz = handoff::cpuid_tsc_hz();
    let handoff = memory::allocate_handoff_area(&mut guard)?;
    handoff.check_mapped(&mut mapper)?;
    // Le `Mapper` ne sert plus : ses tables sont relues une dernière fois.
    memory::check_reachable_by_kernel(&mut tables, root, &physical_memory, aliases.as_slice())?;

    // Plus aucun échec possible : tout ce qui a été alloué revient au noyau.
    guard.keep();
    let (image_phys, boot_image_len) = boot_image.map_or((0, 0), load::KernelFile::keep);
    // Image annoncée sur une page `Loader` du noyau (scénarios
    // `bootimg-over-*`), que le noyau doit refuser.
    let (image_phys, boot_image_len) = if cfg!(feature = "selftest-bootimg-over-bootinfo") {
        let regions = handoff.regions_virt() as u64;
        (regions - PHYS_OFFSET - size_of::<BootInfo>() as u64, 4096)
    } else if cfg!(feature = "selftest-bootimg-over-tables") {
        (root.as_u64(), 4096)
    } else {
        (image_phys, boot_image_len)
    };
    let boot_image = if image_phys == 0 {
        0
    } else {
        PHYS_OFFSET + image_phys
    };
    // Heure UTC juste avant la sortie, TSC aussitôt après la lecture.
    let utc = utc_now();
    let utc_tsc = handoff::read_tsc();
    // SAFETY: plus aucun service de démarrage n'est utilisé après cet appel
    // (ni affichage, ni allocation) ; la carte rendue est lue tout de suite.
    let map = unsafe { boot::exit_boot_services(None) };
    // Une région `Usable` qui en chevauche une autre est rognée : la
    // région non utilisable gagne (le noyau vérifie l'absence de
    // chevauchement à son entrée).
    let regions = handoff.clip_usable(handoff.fill_regions(&map));
    // La projection a été décidée sur une carte antérieure : une région
    // devenue mémoire vive depuis (mémoire « non acceptée » acceptée à la
    // sortie, par exemple) n'y est pas ; le noyau la reçoit `Reserved`.
    let (regions_len, unmapped_reserved) = handoff.reserve_unmapped(regions.len, &physical_memory);
    let info = BootInfo {
        magic: BOOT_INFO_MAGIC,
        version: BOOT_INFO_VERSION,
        flags: boot_flags(regions.truncated, unmapped_reserved)
            | if utc.is_some() { BOOT_INFO_UTC } else { 0 },
        phys_offset: PHYS_OFFSET,
        regions_ptr: handoff.regions_virt(),
        regions_len: regions_len as u64,
        framebuffer,
        rsdp,
        tsc_hz,
        cpuid_tsc_hz,
        boot_image,
        boot_image_len,
        utc_seconds: utc.map_or(0, |u| u.0),
        utc_nanos: utc.map_or(0, |u| u64::from(u.1)),
        utc_tsc,
    };
    let info_virt = handoff.write_boot_info(info);
    // SAFETY: `root` projette les segments du noyau (dont `entry`), sa pile
    // et la mémoire vive à `PHYS_OFFSET`, dont le `BootInfo` et les régions
    // (`check_mapped`, en mémoire `LOADER_DATA` qui reste réservée), toutes
    // les tables de pages, les segments et la pile
    // (`check_reachable_by_kernel`) ; la moitié basse
    // recopiée du firmware garde le chargeur projeté jusqu'au saut, et le
    // noyau la retire dès son entrée (rien de ce qu'il reçoit n'y pointe).
    unsafe { handoff::enter_kernel(root, entry, info_virt) }
}

/// Heure UTC (secondes Unix, nanosecondes) lue par `GetTime` ; `None` si
/// le service échoue ou rend une date invalide. Un fuseau non précisé
/// (`EFI_UNSPECIFIED_TIMEZONE`) est pris pour UTC.
fn utc_now() -> Option<(u64, u32)> {
    let t = uefi::runtime::get_time().ok()?;
    efi_time_to_unix(&EfiTime {
        year: t.year(),
        month: t.month(),
        day: t.day(),
        hour: t.hour(),
        minute: t.minute(),
        second: t.second(),
        nanosecond: t.nanosecond(),
        time_zone: t.time_zone(),
    })
}

/// Tampon d'affichage du GOP ; tout à zéro s'il est absent ou sans pixels
/// directement adressables.
fn framebuffer() -> FramebufferInfo {
    let absent = FramebufferInfo {
        addr: 0,
        width: 0,
        height: 0,
        stride: 0,
        format: PixelFormat::Rgb,
    };
    let Ok(handle) = boot::get_handle_for_protocol::<GraphicsOutput>() else {
        return absent;
    };
    // SAFETY: ouverture non exclusive (`GetProtocol`), sans déconnecter le
    // pilote de la console ; le protocole n'est utilisé que pour lire le mode
    // courant, avant la sortie des services de démarrage.
    let opened = unsafe {
        boot::open_protocol::<GraphicsOutput>(
            OpenProtocolParams {
                handle,
                agent: boot::image_handle(),
                controller: None,
            },
            OpenProtocolAttributes::GetProtocol,
        )
    };
    let Ok(mut gop) = opened else {
        return absent;
    };
    let mode = gop.current_mode_info();
    let format = match mode.pixel_format() {
        gop::PixelFormat::Rgb => PixelFormat::Rgb,
        gop::PixelFormat::Bgr => PixelFormat::Bgr,
        _ => return absent,
    };
    let (width, height) = mode.resolution();
    FramebufferInfo {
        addr: gop.frame_buffer().as_mut_ptr() as u64,
        width: u32::try_from(width).unwrap_or(0),
        height: u32::try_from(height).unwrap_or(0),
        stride: u32::try_from(mode.stride()).unwrap_or(0),
        format,
    }
}

/// Adresse physique de la RSDP (table ACPI 2.0) ; 0 si absente.
fn rsdp() -> u64 {
    system::with_config_table(|table| {
        table
            .iter()
            .find(|e| e.guid == ConfigTableEntry::ACPI2_GUID)
            .map_or(0, |e| e.address as u64)
    })
}

/// Aucun chemin du chargeur ne panique volontairement : en dernier recours,
/// arrêt du processeur (la console n'est peut-être plus utilisable).
#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    handoff::halt()
}
