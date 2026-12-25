//! Galet, chargeur de démarrage de Silex (application UEFI) : propose les
//! autres systèmes connus du micrologiciel (menu de démarrage), puis
//! charge `\silex\kernel.elf`, construit les tables de pages du noyau,
//! relève la carte mémoire, quitte les services de démarrage et saute dans
//! le noyau.
#![no_std]
#![no_main]

extern crate alloc;

mod chainload;
mod console;
mod dmesg;
mod gfx;
mod handoff;
mod heap;
mod load;
mod memory;
mod menu;
mod shared;
mod trace;

use core::convert::Infallible;
use core::fmt;
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use basalte_boot_info::{
    BOOT_INFO_DIAGNOSTIC, BOOT_INFO_MAGIC, BOOT_INFO_SMBIOS, BOOT_INFO_UTC, BOOT_INFO_VERSION,
    BootInfo, EfiTime, FramebufferInfo, PHYS_OFFSET, PixelFormat, boot_flags, efi_time_to_unix,
    freed_verdict,
};
use basalte_elf::{ElfError, ElfFile};
use basalte_paging::{KernelRanges, MapError, MapFailure, Mapper};
pub(crate) use galet_bootmenu::RETURN_PROMPT;
use galet_bootmenu::{
    KERNEL_VERSION_MAX, LogReport, Smbios, Spoken, Trouble, advice, find_smbios, kernel_version,
};
use galet_gfx::{
    BOOT_INFO_SCREEN_MAPPED, GopFormat, MARK_CONTRACT_WRITTEN, MARK_FIRMWARE_LEFT,
    MARK_KERNEL_TABLES, MARK_LAST_LINE, MARK_TIME_READ, ScreenWindow, kernel_screen, screen_window,
};
use uefi::system;
use uefi::table::cfg::ConfigTableEntry;
use uefi::{Status, cstr16, entry};

use console::{Text, say};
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

impl BootError {
    /// Ce que cette erreur est pour la personne devant l'écran
    /// (`galet_bootmenu::advice` : ce qui se passe et quoi faire).
    const fn trouble(&self) -> Trouble {
        match self {
            Self::KernelNotFound => Trouble::KernelMissing,
            Self::KernelUnreadable => Trouble::KernelUnreadable,
            Self::BootImageUnreadable => Trouble::BootImageUnreadable,
            Self::Elf(_) => Trouble::KernelDamaged,
            Self::OutOfMemory => Trouble::NoMemory,
            Self::CannotMap(_) => Trouble::CannotMap,
            Self::UnsupportedPagingMode => Trouble::FiveLevelPaging,
            Self::NoExecuteUnsupported => Trouble::NoExecuteOff,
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

/// Durée au plus de la pause du démarrage de diagnostic après les lignes
/// `boot: gop`, `boot: mode` et `boot: menu`, en secondes.
const SCREEN_REPORT_SECONDS: u64 = 30;
/// Invite de cette pause.
const SCREEN_REPORT_PROMPT: &str =
    "boot: screen report above; press a key to go on (goes on alone after 30 s)";

#[entry]
fn main() -> Status {
    START_TSC.store(handoff::read_tsc(), Ordering::Relaxed);
    // Avant toute autre allocation : la région du journal préservé est
    // réservée, et le journal du démarrage précédent, s'il est intègre,
    // écrit sur le volume. Jamais bloquant ; redit après le choix de Silex.
    let log = dmesg::reserve_and_recover();
    say!("{log}");
    // Entrée choisie au retour d'une erreur : le menu est alors montré
    // même si Silex est seul, sans compte à rebours.
    let mut back = None;
    // Nom de l'entrée de Silex : la version du noyau que le chargeur va
    // démarrer, lue dans sa bannière ; inconnue, « Silex » seul. Jamais la
    // version du chargeur.
    // Le noyau est lu une fois, pour sa version et pour le démarrage : il
    // est gardé jusque-là (rendu avant le lancement d'un autre système,
    // relu alors au besoin).
    let mut kernel = load::read_kernel_file().ok();
    let mut version = [0; KERNEL_VERSION_MAX];
    let version = kernel_version_into(kernel.as_ref(), &mut version);
    loop {
        let started = menu::run(version, back, &mut kernel);
        // `boot` prend le noyau lu d'avance et le rend en tout cas : ses
        // pages ne comptent pas dans le bilan de l'échec.
        let file = kernel.take();
        let file_pages = file.as_ref().map_or(0, load::KernelFile::pages);
        let held_before = cfg!(feature = "selftest")
            .then(|| memory::held_pages().map(|held| held.saturating_sub(file_pages)));
        // Le menu graphique occupait l'écran : la suite s'écrit en texte, par
        // Galet après le menu graphique (`gfx::keep_mode_for_silex`), par la
        // console du micrologiciel après le menu texte.
        console::clear();
        say!("{}", headline());
        // Le menu graphique a recouvert la ligne dite avant lui.
        if !matches!(log, LogReport::Empty) {
            say!("{log}");
        }
        if started.diagnostic {
            say!(
                "boot: diagnostic boot: the kernel reboots the machine 10 s after rest, at once after a panic"
            );
        }
        let err = match boot(started.diagnostic, file) {
            Ok(never) => match never {},
            Err(err) => err,
        };
        // Plus rien à transmettre : si l'écran ne montre pas les lignes de
        // Galet, la console du micrologiciel montrera l'erreur.
        if !console::shows_lines() {
            gfx::restore_firmware_mode();
            console::clear();
        }
        say!("boot: error: {err}");
        // En clair, pour qui est devant l'écran : ce qui se passe, quoi faire.
        let accents = accents();
        let (what, todo) = advice(err.trouble());
        say!(
            "{}",
            Spoken {
                text: what,
                accents
            }
        );
        say!(
            "{}",
            Spoken {
                text: todo,
                accents
            }
        );
        if let Some(before) = held_before {
            report_freed(before, memory::held_pages());
        }
        // Les touches frappées pendant le chargement ne valent pas réponse :
        // jetées avant l'invite, pas après (la réponse peut la suivre de près).
        menu::discard_pending_keys();
        say!("{RETURN_PROMPT}");
        console::wait_key();
        back = Some(started.index);
    }
}

/// Version du noyau (`\\silex\\kernel.elf`) copiée dans `buf` ; vide si le
/// fichier manque, est illisible ou ne porte pas de bannière bien formée
/// (`galet_bootmenu::kernel_version` : octets du disque lus comme
/// hostiles, version bornée).
fn kernel_version_into<'b>(
    file: Option<&load::KernelFile>,
    buf: &'b mut [u8; KERNEL_VERSION_MAX],
) -> &'b str {
    let Some(file) = file else {
        return "";
    };
    let version = kernel_version(file.bytes()).unwrap_or_default();
    let len = version.len().min(buf.len());
    buf[..len].copy_from_slice(&version.as_bytes()[..len]);
    core::str::from_utf8(&buf[..len]).unwrap_or_default()
}

/// Vrai si l'écran sait écrire les accents : la console du micrologiciel
/// le dit, et le chargeur qui écrit lui-même a la police du menu.
fn accents() -> bool {
    let firmware = console::with_out(|out| out.test_string(cstr16!("\u{e9}")).unwrap_or(false));
    firmware == Some(true) || console::owns_screen()
}

/// Première ligne après le choix de Silex ; sans accent si la console du
/// micrologiciel ne sait pas l'écrire.
fn headline() -> &'static str {
    if accents() {
        "D\u{e9}marrage de Silex..."
    } else {
        "Demarrage de Silex..."
    }
}

/// Fonctionnalité `selftest` : compare les pages tenues avant `boot()` et
/// après son échec (voir `basalte_boot_info::held_pages`) ; égalité : tout ce
/// que le chargement avait alloué a été rendu (`boot: freed`), sinon
/// `boot: LEAKED <n> pages` ou `boot: OVERFREED <n> pages` (voir
/// `basalte_boot_info::freed_verdict`).
fn report_freed(before: Option<u64>, after: Option<u64>) {
    say!("{}", freed_verdict(before, after));
}

/// Séquence complète ; ne revient qu'en cas d'échec. `diagnostic` : le
/// noyau reçoit le drapeau `BOOT_INFO_DIAGNOSTIC`. `kernel` : le noyau lu
/// d'avance, lu ici sinon ; ses pages sont rendues avant la projection
/// physique, ou à l'échec.
fn boot(diagnostic: bool, kernel: Option<load::KernelFile>) -> Result<Infallible, BootError> {
    // Avant toute allocation : rien à rendre si le processeur est refusé.
    if !handoff::cpu_supports_no_execute() {
        return Err(BootError::NoExecuteUnsupported);
    }
    // L'écran d'abord : le bandeau d'erreur en dépend, et ce que le noyau
    // en recevra est dit avant tout le reste.
    // En diagnostic, le rapport de l'écran part du haut d'un écran vide :
    // il tient d'une pièce sur une photo, même en 800 × 600. Seulement
    // quand le chargeur écrit lui-même : la console du micrologiciel
    // défile sans rien perdre, et la réinitialiser pourrait changer le mode.
    if diagnostic && console::owns_screen() {
        console::clear();
    }
    let framebuffer = kernel_framebuffer();
    // Ce que le chargeur a vu des écrans et fait du mode : en diagnostic,
    // toutes les poignées GOP, et le temps de lire ou de photographier.
    let mut screens = false;
    gfx::report(diagnostic, |line| {
        screens = true;
        console::line(line);
    });
    if diagnostic && screens {
        menu::discard_pending_keys();
        say!("{SCREEN_REPORT_PROMPT}");
        console::wait_key_for(SCREEN_REPORT_SECONDS);
    }
    if diagnostic {
        let [cr0, cr4, efer, apic, pat, mtrr] = handoff::cpu_state();
        say!(
            "boot: cpu: cr0 {cr0:#x} cr4 {cr4:#x} efer {efer:#x} apic {apic:#x} pat {pat:#x} mtrr {mtrr:#x}"
        );
    }
    if cfg!(feature = "selftest-panic") {
        panic!("selftest: deliberate panic");
    }
    say!("boot: reading {}", basalte_boot_info::KERNEL_PATH);
    let file = match kernel {
        Some(file) => file,
        None => load::read_kernel_file()?,
    };
    // Noyau compilé avec une fonctionnalité de test (autotests, appels de
    // développement) : annoncé, jamais celui d'une archive de `dist`.
    if basalte_boot_info::is_test_build(file.bytes()) {
        say!("boot: test kernel");
    }
    say!("boot: loading the kernel ({} bytes)", file.bytes().len());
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
    say!("boot: reading {}", basalte_boot_info::BOOT_IMAGE_PATH);
    let boot_image = load::read_boot_image()?;
    if boot_image.is_none() {
        say!("boot: warning: no boot image, the kernel will stop without init");
    }
    say!("boot: mapping memory");
    memory::map_stack(&mut mapper, &mut guard)?;
    let physical_memory = memory::physical_memory()?;
    // Pages du noyau, et l'image de démarrage en lecture seule : son alias
    // dans la projection physique n'est jamais inscriptible.
    let mut aliases = KernelRanges::new();
    for range in guard.kernel_ranges() {
        aliases.push(*range)?;
    }
    if let Some(range) = boot_image
        .as_ref()
        .and_then(load::KernelFile::read_only_range)
    {
        aliases.push(range)?;
    }
    memory::map_physical_memory(&mut mapper, &physical_memory, aliases.as_slice())?;
    // Le tampon d'image dans les tables du noyau : il y écrit dès son
    // entrée, et le dernier jalon du chargeur passe par là.
    let screen_window = console::screen_buffer().and_then(|(_, bytes)| {
        screen_window(framebuffer.addr, bytes, handoff::physical_address_bits())
    });
    if let Some(window) = &screen_window {
        memory::map_screen(&mut mapper, window)?;
    }
    memory::check_stack_guard_unmapped(&mut mapper)?;

    let rsdp = rsdp();
    // Le point d'entrée SMBIOS, s'il est recevable : vérifié maintenant,
    // tant que la carte mémoire peut être lue ; dit, jamais son contenu.
    let smbios = smbios();
    say!("{smbios}");
    say!("boot: measuring the clock");
    let tsc_hz = handoff::measured_tsc_hz();
    gfx::selftest_screen_taken("late change");
    let cpuid_tsc_hz = handoff::cpuid_tsc_hz();
    let handoff = memory::allocate_handoff_area(&mut guard)?;
    handoff.check_mapped(&mut mapper)?;
    let final_map = memory::allocate_final_map(&mut guard)?;
    // Le `Mapper` ne sert plus : ses tables sont relues une dernière fois.
    memory::check_reachable_by_kernel(&mut tables, root, &physical_memory, aliases.as_slice())?;

    // Plus aucun échec qui rende la main : tout ce qui a été alloué revient
    // au noyau.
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
    leave_and_enter(Ready {
        diagnostic,
        framebuffer,
        screen_window,
        physical_memory,
        handoff,
        final_map,
        root,
        entry,
        rsdp,
        smbios,
        tsc_hz,
        cpuid_tsc_hz,
        boot_image,
        boot_image_len,
    })
}

/// Tout ce que la seconde moitié du démarrage passe au noyau, décidé et
/// vérifié pendant que les services de démarrage étaient là (audit 6.3).
struct Ready {
    diagnostic: bool,
    framebuffer: FramebufferInfo,
    screen_window: Option<ScreenWindow>,
    physical_memory: basalte_paging::PhysicalMemory,
    handoff: memory::HandoffArea,
    final_map: memory::FinalMap,
    root: basalte_paging::PhysAddr,
    entry: u64,
    rsdp: u64,
    smbios: Smbios,
    tsc_hz: u64,
    cpuid_tsc_hz: u64,
    boot_image: u64,
    boot_image_len: u64,
}

/// Seconde moitié du démarrage : sortie des services de démarrage, carte
/// finale, `BootInfo` et saut dans le noyau. Plus rien ne peut échouer en
/// rendant la main au micrologiciel.
fn leave_and_enter(ready: Ready) -> ! {
    let Ready {
        diagnostic,
        framebuffer,
        screen_window,
        physical_memory,
        handoff,
        final_map,
        root,
        entry,
        rsdp,
        smbios,
        tsc_hz,
        cpuid_tsc_hz,
        boot_image,
        boot_image_len,
    } = ready;
    // Dernière ligne écrite par la console : elle reste à l'écran après
    // la sortie. Sans bandeau rouge au-dessus d'elle, le saut a eu lieu,
    // et ce qui suit à l'écran est écrit par le noyau.
    say!("boot: leaving the firmware, starting the kernel");
    // À partir d'ici le chargeur ne peut plus rien écrire en clair : chaque
    // étape franchie laisse un pavé de couleur en bas à droite de l'écran
    // (`galet_gfx::handoff_mark`), le noyau peint les siens à la suite.
    console::mark(MARK_LAST_LINE);
    // Heure UTC juste avant la sortie, TSC aussitôt après la lecture.
    let utc = utc_now();
    let utc_tsc = handoff::read_tsc();
    // Dernier usage des services avant la sortie : ce que le noyau reçoit
    // est l'écran tel qu'il est là, pas tel qu'il était avant le chargement.
    #[cfg(feature = "test-build")]
    let sent = framebuffer.addr;
    let (framebuffer, screen_window) = framebuffer_at_exit(framebuffer, screen_window);
    console::mark(MARK_TIME_READ);
    console::leave_firmware();
    // SAFETY: plus aucun service de démarrage n'est utilisé après cet appel
    // (ni console, ni allocation : `leave_firmware` fait taire la console) ;
    // la carte rendue est lue tout de suite.
    let map = match unsafe { final_map.exit_boot_services() } {
        Ok(map) => map,
        Err(refused) => exit_refused(refused),
    };
    console::mark(MARK_FIRMWARE_LEFT);
    #[cfg(feature = "test-build")]
    {
        let (descriptors, custom) = map.custom_types();
        handoff::com1_write(
            Text::<96>::of(format_args!(
                "boot: final map: {descriptors} descriptors, {custom} of a custom type\r\n"
            ))
            .as_bytes(),
        );
    }
    #[cfg(feature = "test-build")]
    handoff::com1_write(
        Text::<64>::of(format_args!(
            "gfx: firmware left at attempt {}\r\n",
            map.attempt
        ))
        .as_bytes(),
    );
    if cfg!(feature = "selftest-panic-late") {
        panic!("selftest: deliberate late panic");
    }
    // Une région `Usable` qui en chevauche une autre est rognée : la
    // région non utilisable gagne (le noyau vérifie l'absence de
    // chevauchement à son entrée).
    let owned = memory::owned_regions();
    // Banc de test : le tampon d'image annoncé au noyau, seize pages avant
    // lui et seize pages après, déclarés `FirmwareReserved` (une seule
    // région).
    #[cfg(feature = "selftest-reserved-framebuffer")]
    let reserved_screen = (framebuffer.addr != 0).then(|| {
        let start = framebuffer.addr.saturating_sub(16 * 4096);
        let bytes = u64::from(framebuffer.stride) * u64::from(framebuffer.height) * 4;
        basalte_boot_info::MemoryRegion {
            start,
            page_count: (framebuffer.addr - start) / 4096 + bytes.div_ceil(4096) + 16,
            kind: basalte_boot_info::MemoryKind::FirmwareReserved,
        }
    });
    #[cfg(not(feature = "selftest-reserved-framebuffer"))]
    let reserved_screen: Option<basalte_boot_info::MemoryRegion> = None;
    let regions = handoff
        .clip_usable(handoff.fill_regions(map.regions(owned.as_slice()).chain(reserved_screen)));
    // La projection a été décidée sur une carte antérieure : une région
    // devenue mémoire vive depuis (mémoire « non acceptée » acceptée à la
    // sortie, par exemple) n'y est pas ; le noyau la reçoit `Reserved`.
    let (regions_len, unmapped_reserved) = handoff.reserve_unmapped(regions.len, &physical_memory);
    let info = BootInfo {
        magic: BOOT_INFO_MAGIC,
        version: BOOT_INFO_VERSION,
        flags: boot_flags(regions.truncated, unmapped_reserved)
            | if utc.is_some() { BOOT_INFO_UTC } else { 0 }
            | if diagnostic { BOOT_INFO_DIAGNOSTIC } else { 0 }
            | if screen_window.is_some() {
                BOOT_INFO_SCREEN_MAPPED
            } else {
                0
            }
            | if smbios.entry().is_some() {
                BOOT_INFO_SMBIOS
            } else {
                0
            },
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
    #[cfg(feature = "test-build")]
    handoff::com1_write(
        Text::<64>::of(format_args!("boot: flags {:#x}\r\n", info.flags)).as_bytes(),
    );
    // La suite du `BootInfo`, que le noyau ne lit qu'avec son drapeau.
    if let Some(entry) = smbios.entry() {
        handoff.write_smbios(entry);
    }
    let info_virt = handoff.write_boot_info(info);
    console::mark(MARK_CONTRACT_WRITTEN);
    #[cfg(feature = "test-build")]
    {
        // SAFETY: le `BootInfo` que `write_boot_info` vient d'écrire, à cette
        // adresse dans la projection physique, relu à son adresse physique,
        // que les tables du micrologiciel projettent à l'identique.
        let read = unsafe { &(*((info_virt - PHYS_OFFSET) as *const BootInfo)).framebuffer };
        handoff::com1_write(
            Text::<128>::of(format_args!(
                "boot: boot info screen {}x{} stride {} {:?}, address kept {}\r\n",
                read.width,
                read.height,
                read.stride,
                read.format,
                read.addr == sent
            ))
            .as_bytes(),
        );
    }
    // Avec `selftest-high-framebuffer`, la fenêtre des tables du noyau
    // projette l'adresse annoncée, où il n'y a pas de tampon : le dernier
    // jalon n'est pas peint.
    let last_mark = screen_window
        .as_ref()
        .filter(|_| !cfg!(feature = "selftest-high-framebuffer"))
        .and_then(|window| console::mark_through(window, MARK_KERNEL_TABLES));
    // SAFETY: `root` projette les segments du noyau (dont `entry`), sa pile
    // et la mémoire vive à `PHYS_OFFSET`, dont le `BootInfo` et les régions
    // (`check_mapped`, en mémoire `LOADER_DATA` qui reste réservée), toutes
    // les tables de pages, les segments et la pile
    // (`check_reachable_by_kernel`) ; la moitié basse
    // recopiée du firmware garde le chargeur projeté jusqu'au saut, et le
    // noyau la retire dès son entrée (rien de ce qu'il reçoit n'y pointe) ;
    // `last_mark` tient dans la fenêtre du tampon d'image que `map_screen`
    // a posée dans ces tables (`mark_through` le borne au tampon).
    unsafe { handoff::enter_kernel(root, entry, info_virt, last_mark) }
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

/// Le micrologiciel a refusé de passer la main : plus aucun service de
/// démarrage n'est sûr, rien à rendre ni menu où revenir. Le refus est
/// écrit en bandeau dans le tampon d'image, sans aucun appel au
/// micrologiciel (sa console n'est plus sûre), puis le chargeur s'arrête,
/// message à l'écran.
fn exit_refused(refused: memory::ExitRefused) -> ! {
    let detail = Text::<128>::of(format_args!(
        "ExitBootServices refus\u{e9} {} fois, dernier statut {:#x}.",
        memory::EXIT_ATTEMPTS,
        refused.status
    ));
    console::last_words(
        &[
            "Galet : le micrologiciel n'a pas pass\u{e9} la main au noyau.",
            detail.as_str(),
            "\u{c9}teignez la machine par son bouton d'alimentation.",
        ],
        format_args!(
            "boot: error: firmware refused to exit boot services {} times (status {:#x}); power the machine off",
            memory::EXIT_ATTEMPTS,
            refused.status
        ),
    );
    handoff::halt()
}

/// Ce que le noyau reçoit de l'écran : le tampon d'image du mode courant
/// du GOP (celui que Galet a choisi avant le menu graphique, ou celui du
/// micrologiciel) s'il peut y écrire (`galet_gfx::kernel_screen`), retenu aussi
/// pour le bandeau d'erreur ; sinon un tampon vide, et la raison affichée.
fn kernel_framebuffer() -> FramebufferInfo {
    let absent = NO_SCREEN;
    gfx::hold_screen();
    console::forget_screen();
    let Some((mode, addr)) = gfx::current_mode() else {
        say!("boot: no screen for the kernel: no graphics output");
        return absent;
    };
    let sides = (
        u32::try_from(mode.width),
        u32::try_from(mode.height),
        u32::try_from(mode.stride),
    );
    match (kernel_screen(&mode), sides) {
        (Ok(format), (Ok(width), Ok(height), Ok(stride))) if addr != 0 => {
            console::remember_screen(
                addr,
                mode.framebuffer_bytes,
                (mode.width, mode.height, mode.stride),
                format,
            );
            let (name, format) = match format {
                GopFormat::Rgbx => ("RGB", PixelFormat::Rgb),
                GopFormat::Bgrx => ("BGR", PixelFormat::Bgr),
            };
            // Le mode retenu et pourquoi ; s'il a changé, celui d'avant.
            let (why, firmware) = gfx::screen_choice();
            let why = why.as_str();
            match firmware {
                Some((w, h)) => say!(
                    "boot: screen: {width}x{height} {name} at {addr:#x}, {why}, firmware had {w}x{h}"
                ),
                None => say!("boot: screen: {width}x{height} {name} at {addr:#x}, {why}"),
            }
            FramebufferInfo {
                addr: if cfg!(feature = "selftest-high-framebuffer") {
                    0x40_0000_0000
                } else {
                    addr
                },
                width,
                height,
                stride,
                format,
            }
        }
        (Err(reason), _) => {
            say!(
                "boot: warning: no screen for the kernel: {}",
                reason.as_str()
            );
            absent
        }
        _ => {
            say!("boot: warning: no screen for the kernel: mode out of range");
            absent
        }
    }
}

/// Aucun écran pour le noyau.
const NO_SCREEN: FramebufferInfo = FramebufferInfo {
    addr: 0,
    width: 0,
    height: 0,
    stride: 0,
    format: PixelFormat::Rgb,
};

/// L'écran `sent`, projeté par `window`, relu juste avant la sortie du
/// micrologiciel : un mode défait pendant le chargement est reposé ; s'il ne
/// revient pas, le noyau reçoit celui qui est en place tant que la fenêtre
/// de ses tables le couvre. Sinon, ou sans fenêtre, aucun écran, plutôt qu'une adresse ou une
/// taille fausses. Rien n'est écrit : la console pourrait en changer encore.
fn framebuffer_at_exit(
    sent: FramebufferInfo,
    window: Option<ScreenWindow>,
) -> (FramebufferInfo, Option<ScreenWindow>) {
    // Banc de test : l'adresse annoncée n'est pas celle de l'écran.
    if sent.addr == 0 || cfg!(feature = "selftest-high-framebuffer") {
        return (sent, window);
    }
    gfx::hold_screen();
    let now = gfx::current_mode().and_then(|(mode, addr)| {
        let format = kernel_screen(&mode).ok().filter(|_| addr != 0)?;
        let info = FramebufferInfo {
            addr,
            width: u32::try_from(mode.width).ok()?,
            height: u32::try_from(mode.height).ok()?,
            stride: u32::try_from(mode.stride).ok()?,
            format: match format {
                GopFormat::Rgbx => PixelFormat::Rgb,
                GopFormat::Bgrx => PixelFormat::Bgr,
            },
        };
        Some((mode, format, info))
    });
    if let (Some((mode, format, info)), Some(window)) = (now, window) {
        if info == sent {
            return (sent, Some(window));
        }
        let bytes = u64::from(info.stride) * u64::from(info.height) * 4;
        if let Some(window) = window.follow(info.addr, bytes) {
            console::remember_screen(
                info.addr,
                mode.framebuffer_bytes,
                (mode.width, mode.height, mode.stride),
                format,
            );
            return (info, Some(window));
        }
    }
    console::forget_screen();
    (NO_SCREEN, None)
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

/// Point d'entrée SMBIOS à remettre au noyau : celui de la table de
/// configuration de l'UEFI pour SMBIOS 3, sinon pour SMBIOS, s'il tient
/// dans la mémoire que le micrologiciel garde pour ses données et s'il est
/// bien formé (`galet_bootmenu::find_smbios`). Seul le point d'entrée est
/// lu ; la table de structures, qui porte les numéros de série de la
/// machine, ne l'est pas.
fn smbios() -> Smbios {
    let address = |guid| {
        system::with_config_table(|table| {
            table
                .iter()
                .find(|e| e.guid == guid)
                .map(|e| e.address as u64)
        })
    };
    find_smbios(
        address(ConfigTableEntry::SMBIOS3_GUID),
        address(ConfigTableEntry::SMBIOS_GUID),
        memory::in_firmware_data,
        |start, buf| {
            // SAFETY: `find_smbios` ne lit qu'une plage que
            // `in_firmware_data` vient de permettre : `buf.len()` octets
            // d'un seul descripteur de la carte mémoire, de la mémoire que
            // le micrologiciel garde pour ses données et projette à
            // l'identique tant que ses services de démarrage sont là ;
            // lecture seule, vers un tampon du chargeur.
            unsafe {
                core::ptr::copy_nonoverlapping(start as *const u8, buf.as_mut_ptr(), buf.len());
            }
        },
    )
}

/// Aucun chemin du chargeur ne panique volontairement. Si cela arrive
/// (défaut du chargeur, d'une crate, allocation refusée), la panique est
/// dite — bandeau rouge dans le tampon d'image, ligne sur la console tant
/// qu'elle existe — puis le processeur est arrêté, message à l'écran.
#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    static PANICKING: AtomicBool = AtomicBool::new(false);
    // Une panique pendant l'affichage d'une panique : arrêt sans un mot.
    if !PANICKING.swap(true, Ordering::Relaxed) {
        let message = Text::<256>::of(format_args!("{}", info.message()));
        let place = info.location().map_or_else(Text::<128>::new, |at| {
            Text::of(format_args!("{}:{}", at.file(), at.line()))
        });
        console::last_words(
            &[
                "Galet : panique du chargeur, machine arr\u{ea}t\u{e9}e.",
                message.as_str(),
                place.as_str(),
            ],
            format_args!("boot: panic: {} at {}", message.as_str(), place.as_str()),
        );
    }
    handoff::halt()
}
