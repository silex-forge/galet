//! Menu graphique : ouverture du GOP, choix de la sortie, arène, puis la
//! boucle touches-ticks-rendu de `galet_gfx::GfxMenu` ; toute décision est
//! dans `galet-gfx` (testée sur l'hôte), ce module ne fait que les
//! entrées-sorties UEFI. Tout échec rend la main au menu texte, avec la
//! raison et l'entrée choisie jusque-là.
//!
//! Le mode d'écran y est choisi aussi : avant le menu graphique, Galet
//! énumère les modes du GOP et prend celui que `galet_gfx::select` retient
//! (la résolution native de la dalle selon l'EDID, sinon le plus grand mode
//! direct). Ce mode ne vit qu'avec le menu graphique et le démarrage de
//! Silex qui le suit : le menu texte, la console de secours (Échap) et le
//! lancement d'un autre système retrouvent le mode du micrologiciel, que sa
//! console texte connaît seul.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};

use crate::console;
use crate::heap;
use crate::trace::trace;
use galet_bootmenu::{Event, RawKey};
use galet_gfx::{
    Action, Candidate, GfxMenu, GopFormat, Kept, MAX_MODES, Mode, Output, PixelKind, Rect,
    TextReason, Theme, Why, arena_bytes, choose_output, edid_native, kernel_screen, select,
};
use uefi::Handle;
use uefi::boot::{self, OpenProtocolAttributes, OpenProtocolParams, ScopedProtocol};
use uefi::proto::ProtocolPointer;
use uefi::proto::console::gop::{
    self, BltOp, BltPixel, BltRegion, EdidActive, EdidDiscovered, GraphicsOutput,
};

/// Thème choisi à la construction.
const THEME: Theme = if cfg!(feature = "theme-light") {
    Theme::Light
} else {
    Theme::Dark
};

/// Fin du menu graphique.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Démarrer l'entrée de ce rang (0 = Silex).
    Boot(usize),
    /// Menu texte, pour cette raison, avec l'entrée choisie s'il y en a une.
    Text(TextReason, Option<usize>),
}

/// Arène de la fonctionnalité `selftest-gfx-no-memory` : assez pour les
/// libellés, pas pour le tampon arrière d'un écran de 640 × 480 ou plus
/// (1 228 800 octets).
const SELFTEST_SMALL_ARENA: usize = 256 << 10;

/// Affiche le menu graphique des `labels`, `default` choisie, démarrée au
/// bout de `seconds` secondes sans touche (0 : pas de compte à rebours),
/// jusqu'au choix d'une entrée ou au repli en texte. L'arène est rendue
/// avant de revenir.
pub fn run(labels: &[&str], default: usize, seconds: u32) -> Outcome {
    // Le menu reprend l'écran aux lignes du chargeur.
    console::release_screen();
    let outcome = menu(labels, default, seconds);
    // Le menu texte s'écrit par la console du micrologiciel, dans son mode.
    if matches!(outcome, Outcome::Text(..)) {
        restore_firmware_mode();
    }
    outcome
}

/// Le menu graphique, dans le mode d'écran choisi.
fn menu(labels: &[&str], default: usize, seconds: u32) -> Outcome {
    let Some(mut gop) = open_gop() else {
        return Outcome::Text(TextReason::NoGop, None);
    };
    choose_mode(&mut gop);
    let (mode, _) = mode_of(&mut gop);
    trace!(
        "mode {}x{} stride {} {:?} framebuffer {} bytes",
        mode.width, mode.height, mode.stride, mode.kind, mode.framebuffer_bytes
    );
    let output = match choose_output(Some(&mode)) {
        Ok(output) => output,
        Err(reason) => return Outcome::Text(reason, None),
    };
    let Some(bytes) = arena_bytes(&mode, output) else {
        return Outcome::Text(TextReason::NoArena, None);
    };
    // Banc de test : une arène trop petite pour le tampon arrière du menu.
    let bytes = if cfg!(feature = "selftest-gfx-no-memory") {
        bytes.min(SELFTEST_SMALL_ARENA)
    } else {
        bytes
    };
    if !heap::install(bytes) {
        return Outcome::Text(TextReason::NoArena, None);
    }
    trace!("output {output:?} arena {bytes} bytes theme {THEME:?}");
    let outcome = session(&mut gop, &mode, output, labels, default, seconds);
    match heap::remove() {
        Some(stats) if stats.used == 0 => {
            trace!(
                "arena freed, peak {} of {} bytes",
                stats.peak, stats.capacity
            );
        }
        Some(stats) => trace!("arena KEPT, {} bytes still used", stats.used),
        None => trace!("arena missing"),
    }
    outcome
}

/// Ouvre le protocole `P` de `handle` sans exclusivité.
fn open<P: ProtocolPointer + ?Sized>(handle: Handle) -> Option<ScopedProtocol<P>> {
    // SAFETY: ouverture non exclusive (`GetProtocol`), sans déconnecter le
    // pilote qui tient le protocole ; il n'est utilisé qu'avant la sortie
    // des services de démarrage, et refermé avant de revenir.
    unsafe {
        boot::open_protocol::<P>(
            OpenProtocolParams {
                handle,
                agent: boot::image_handle(),
                controller: None,
            },
            OpenProtocolAttributes::GetProtocol,
        )
    }
    .ok()
}

/// Le GOP, ouvert sans exclusivité (la console texte du micrologiciel
/// garde le sien).
fn open_gop() -> Option<ScopedProtocol<GraphicsOutput>> {
    open(boot::get_handle_for_protocol::<GraphicsOutput>().ok()?)
}

/// Les neuf mots de la description d'un mode (`QueryMode`) : version,
/// largeur, hauteur, format, quatre masques, pixels par ligne. Lus bruts :
/// `ModeInfo::pixel_format` de la crate `uefi` panique devant un format
/// inconnu, et un micrologiciel peut en annoncer un.
fn words(info: &gop::ModeInfo) -> [u32; 9] {
    // SAFETY: `ModeInfo` est `repr(transparent)` sur
    // `EFI_GRAPHICS_OUTPUT_MODE_INFORMATION`, structure `repr(C)` de neuf
    // mots de 32 bits sans remplissage (même taille : vérifié à la
    // compilation par `transmute`) ; toute valeur en est un tableau valide.
    unsafe { core::mem::transmute::<gop::ModeInfo, [u32; 9]>(*info) }
}

/// Largeur, hauteur, pas et format d'un mode. Un mode `PixelBitMask` aux
/// masques d'un format direct est ce format ; un format inconnu est pris
/// pour `PixelBltOnly` (aucun tampon d'image n'est demandé).
fn describe(info: &gop::ModeInfo) -> (usize, usize, usize, PixelKind) {
    let [_, width, height, format, red, green, blue, _, stride] = words(info);
    let kind = match format {
        0 => PixelKind::Rgb,
        1 => PixelKind::Bgr,
        2 => PixelKind::from_masks(red, green, blue),
        _ => PixelKind::BltOnly,
    };
    (width as usize, height as usize, stride as usize, kind)
}

/// Mode courant du GOP et adresse de son tampon d'image (0 : aucun). Le
/// tampon d'un mode `PixelBltOnly` n'est jamais demandé : `frame_buffer`
/// de la crate `uefi` paniquerait.
fn mode_of(gop: &mut GraphicsOutput) -> (Mode, u64) {
    let (width, height, stride, kind) = describe(&gop.current_mode_info());
    let kind = if cfg!(feature = "selftest-gfx-blt") {
        PixelKind::BltOnly
    } else {
        kind
    };
    let (framebuffer_bytes, addr) = if kind == PixelKind::BltOnly {
        (0, 0)
    } else {
        let mut framebuffer = gop.frame_buffer();
        (framebuffer.size(), framebuffer.as_mut_ptr() as u64)
    };
    let mode = Mode {
        width,
        height,
        stride,
        kind,
        framebuffer_bytes,
    };
    (mode, addr)
}

/// Raisons du mode d'écran, dans l'ordre de leur code ([`WHY`]).
const WHYS: [Why; 7] = [
    Why::Firmware(Kept::Text),
    Why::Firmware(Kept::NoMode),
    Why::Firmware(Kept::Refused),
    Why::Firmware(Kept::Unusable),
    Why::Panel,
    Why::Largest,
    Why::Fitting,
];

/// Raison du mode d'écran courant (rang dans [`WHYS`]) : celui du
/// micrologiciel tant que Galet n'en a pas choisi d'autre.
static WHY: AtomicU8 = AtomicU8::new(0);
/// Vrai tant que le mode d'écran est celui que Galet a posé.
static OWN_MODE: AtomicBool = AtomicBool::new(false);
/// Mode du micrologiciel à l'arrivée de Galet : son rang parmi les modes
/// du GOP, sa largeur et sa hauteur (retenus quand Galet en pose un autre).
static FIRMWARE_RANK: AtomicUsize = AtomicUsize::new(0);
static FIRMWARE_WIDTH: AtomicUsize = AtomicUsize::new(0);
static FIRMWARE_HEIGHT: AtomicUsize = AtomicUsize::new(0);

fn set_why(why: Why) {
    let code = WHYS.iter().position(|w| *w == why).unwrap_or(0);
    WHY.store(u8::try_from(code).unwrap_or(0), Ordering::Relaxed);
}

/// Pourquoi l'écran est dans son mode courant, et, si Galet l'a changé, la
/// taille du mode que le micrologiciel avait choisi.
pub fn screen_choice() -> (Why, Option<(usize, usize)>) {
    let why = WHYS
        .get(usize::from(WHY.load(Ordering::Relaxed)))
        .copied()
        .unwrap_or(Why::Firmware(Kept::Text));
    let firmware = OWN_MODE.load(Ordering::Relaxed).then(|| {
        (
            FIRMWARE_WIDTH.load(Ordering::Relaxed),
            FIRMWARE_HEIGHT.load(Ordering::Relaxed),
        )
    });
    (why, firmware)
}

/// EDID de la fonctionnalité `selftest-edid` : une dalle de 1 024 × 768,
/// qu'OVMF offre sans jamais la choisir de lui-même ni la donner pour la
/// plus grande.
const SELFTEST_EDID: [u8; 128] = {
    let mut edid = [0; 128];
    let mut i = 1;
    while i < 7 {
        edid[i] = 0xFF;
        i += 1;
    }
    // Premier descripteur détaillé : horloge non nulle, 1 024 × 768.
    (edid[54], edid[55]) = (0x64, 0x19);
    (edid[56], edid[58]) = (0x00, 0x40);
    (edid[59], edid[61]) = (0x00, 0x30);
    let (mut sum, mut i) = (0u8, 0);
    while i < 127 {
        sum = sum.wrapping_add(edid[i]);
        i += 1;
    }
    edid[127] = 0u8.wrapping_sub(sum);
    edid
};

/// Résolution native de la dalle : l'EDID actif, sinon l'EDID découvert,
/// de l'écran du GOP ; à défaut ceux du premier écran qui en porte un (le
/// GOP ouvert peut être celui, virtuel, de la console du micrologiciel).
/// `None` : pas d'EDID lisible.
fn panel() -> Option<(usize, usize)> {
    if cfg!(feature = "selftest-edid") {
        return edid_native(&SELFTEST_EDID);
    }
    let active = |handle| open::<EdidActive>(handle).and_then(|p| edid_native(p.edid()?));
    let discovered = |handle| open::<EdidDiscovered>(handle).and_then(|p| edid_native(p.edid()?));
    let screen = boot::get_handle_for_protocol::<GraphicsOutput>().ok();
    screen
        .and_then(active)
        .or_else(|| screen.and_then(discovered))
        .or_else(|| active(boot::get_handle_for_protocol::<EdidActive>().ok()?))
        .or_else(|| discovered(boot::get_handle_for_protocol::<EdidDiscovered>().ok()?))
}

/// Pose le mode `rank` (rang parmi les modes du GOP) ; faux s'il n'existe
/// plus ou si `SetMode` le refuse.
fn set_rank(gop: &mut GraphicsOutput, rank: usize) -> bool {
    let mode = gop.modes().take(MAX_MODES).nth(rank);
    mode.is_some_and(|mode| gop.set_mode(&mode).is_ok())
}

/// Choisit le mode d'écran et le pose ; un refus, ou un mode sans tampon
/// d'image où écrire, laisse (ou remet) celui du micrologiciel. La raison
/// est retenue pour la ligne `boot: screen:` ([`screen_choice`]).
fn choose_mode(gop: &mut GraphicsOutput) {
    // Retour au menu après une erreur du chargement : le mode est posé.
    if OWN_MODE.load(Ordering::Relaxed) {
        return;
    }
    let current = describe(&gop.current_mode_info());
    let (width, height, ..) = current;
    // Sans le rang du mode du micrologiciel, pas de retour possible : rien
    // n'est changé. Reconnu à sa taille, son pas et son format (le reste
    // de sa description peut différer d'une lecture à l'autre).
    let firmware = gop
        .modes()
        .take(MAX_MODES)
        .position(|mode| describe(mode.info()) == current);
    let panel = panel();
    let candidates = gop.modes().take(MAX_MODES).map(|mode| {
        let (width, height, _, kind) = describe(mode.info());
        Candidate {
            width,
            height,
            kind,
        }
    });
    let picked = select(candidates, panel);
    trace!(
        "screen {width}x{height} rank {firmware:?} of {}, panel {panel:?}, picked {picked:?}",
        gop.modes().len()
    );
    let (Some(firmware), Some((rank, why))) = (firmware, picked) else {
        set_why(Why::Firmware(Kept::NoMode));
        return;
    };
    let same = gop
        .modes()
        .take(MAX_MODES)
        .nth(rank)
        .is_some_and(|mode| describe(mode.info()) == current);
    if same {
        set_why(why);
        return;
    }
    // Curseur éteint tant que la console du micrologiciel est dans son
    // mode : elle n'est plus appelée ensuite.
    console::with_out(|out| {
        let _ = out.enable_cursor(false);
    });
    let refused = cfg!(feature = "selftest-setmode-refused");
    if refused || !set_rank(gop, rank) {
        trace!("screen SetMode refused");
        // Un mode laissé à moitié posé par le refus : celui d'avant.
        if describe(&gop.current_mode_info()) != current {
            set_rank(gop, firmware);
        }
        set_why(Why::Firmware(Kept::Refused));
        return;
    }
    let (mode, addr) = mode_of(gop);
    if addr == 0 || kernel_screen(&mode).is_err() {
        trace!("screen mode unusable, firmware mode set again");
        set_rank(gop, firmware);
        set_why(Why::Firmware(Kept::Unusable));
        return;
    }
    FIRMWARE_RANK.store(firmware, Ordering::Relaxed);
    FIRMWARE_WIDTH.store(width, Ordering::Relaxed);
    FIRMWARE_HEIGHT.store(height, Ordering::Relaxed);
    OWN_MODE.store(true, Ordering::Relaxed);
    set_why(why);
}

/// Remet le mode d'écran du micrologiciel, si Galet en avait posé un
/// autre : le menu texte, la console de secours et un autre système
/// passent par la console du micrologiciel, qui ne connaît que celui-là.
/// C'est aussi le mode sûr : Échap dans le menu y ramène.
pub fn restore_firmware_mode() {
    console::release_screen();
    if OWN_MODE.swap(false, Ordering::Relaxed)
        && let Some(mut gop) = open_gop()
    {
        let restored = set_rank(&mut gop, FIRMWARE_RANK.load(Ordering::Relaxed));
        trace!("screen firmware mode set again: {restored}");
    }
    set_why(Why::Firmware(Kept::Text));
}

/// Silex va démarrer dans le mode posé par Galet : les lignes du chargeur
/// s'écrivent désormais par Galet, dans le tampon d'image (la console du
/// micrologiciel ne suit pas ce mode). Sans tampon où écrire, le mode du
/// micrologiciel est remis.
pub fn keep_mode_for_silex() {
    if !OWN_MODE.load(Ordering::Relaxed) {
        return;
    }
    match current_mode() {
        Some((mode, addr)) if addr != 0 => match kernel_screen(&mode) {
            Ok(format) => console::own_screen(
                addr,
                mode.framebuffer_bytes,
                (mode.width, mode.height, mode.stride),
                format,
            ),
            Err(_) => restore_firmware_mode(),
        },
        _ => restore_firmware_mode(),
    }
}

/// Mode courant du GOP et adresse de son tampon d'image, pour ce que le
/// noyau reçoit de l'écran ; `None` sans GOP.
pub fn current_mode() -> Option<(Mode, u64)> {
    Some(mode_of(&mut *open_gop()?))
}

/// Le menu, de sa construction au choix ; l'interface et le tampon du
/// `Blt` sont détruits avant de revenir (l'arène peut alors être rendue).
fn session(
    gop: &mut GraphicsOutput,
    mode: &Mode,
    output: Output,
    labels: &[&str],
    default: usize,
    seconds: u32,
) -> Outcome {
    // Mémoire refusée au tampon arrière (`BootError::Memory` de
    // `jaspe-boot`) ou autre refus : le menu texte prend la suite.
    let mut menu = match GfxMenu::new(labels, default, seconds, mode.width, mode.height, THEME) {
        Ok(menu) => menu,
        Err(error) => return Outcome::Text(TextReason::of_boot_error(&error), None),
    };
    let mut blt = Vec::new();
    if output == Output::Blt {
        let pixels = mode.width.saturating_mul(mode.height);
        if blt.try_reserve_exact(pixels).is_err() {
            return Outcome::Text(TextReason::NoArena, menu.selected());
        }
        blt.resize(pixels, 0);
    }
    let mut screen = Screen {
        gop,
        mode,
        output,
        blt,
        frames: 0,
    };
    // Ni curseur clignotant ni touche frappée avant le menu (dans le mode
    // de Galet, le curseur est déjà éteint : la console du micrologiciel
    // n'y est plus appelée).
    if !OWN_MODE.load(Ordering::Relaxed) {
        console::with_out(|out| {
            let _ = out.enable_cursor(false);
        });
    }
    crate::menu::discard_pending_keys();
    let start = crate::handoff::read_tsc();
    if screen.draw(&mut menu).is_err() {
        return Outcome::Text(TextReason::Failed, menu.selected());
    }
    if cfg!(feature = "test-build") {
        report_first_frame(start);
    }
    loop {
        let event = crate::menu::next_event();
        let action = match event {
            Event::Key(RawKey { scan_code, unicode }) => {
                let action = menu.key(scan_code, unicode);
                trace!(
                    "key {scan_code:#x},{unicode:#x} selected {:?}",
                    menu.selected()
                );
                action
            }
            Event::Tick => menu.tick(),
        };
        match action {
            Ok(Some(Action::Boot(index))) => return Outcome::Boot(index),
            Ok(Some(Action::Console)) => {
                return Outcome::Text(TextReason::Console, menu.selected());
            }
            Ok(None) => {}
            Err(_) => return Outcome::Text(TextReason::Failed, menu.selected()),
        }
        if screen.draw(&mut menu).is_err() {
            return Outcome::Text(TextReason::Failed, menu.selected());
        }
    }
}

/// Trace : temps écoulé depuis l'entrée du chargeur et durée du premier
/// rendu, en microsecondes (TSC, fréquence de CPUID ou mesurée).
fn report_first_frame(start: u64) {
    let end = crate::handoff::read_tsc();
    let hz = match crate::handoff::cpuid_tsc_hz() {
        0 => crate::handoff::measured_tsc_hz(),
        hz => hz,
    };
    let us = |ticks: u64| {
        u64::try_from(u128::from(ticks) * 1_000_000 / u128::from(hz.max(1))).unwrap_or(u64::MAX)
    };
    let entry = crate::START_TSC.load(core::sync::atomic::Ordering::Relaxed);
    trace!(
        "first frame {} us after entry, render {} us",
        us(end.saturating_sub(entry)),
        us(end.saturating_sub(start))
    );
}

/// L'écran du menu : le GOP et sa sortie.
struct Screen<'g, 'm> {
    gop: &'g mut GraphicsOutput,
    mode: &'m Mode,
    output: Output,
    /// Tampon posé par `Blt` (vide pour le tampon d'image).
    blt: Vec<u32>,
    frames: u32,
}

impl Screen<'_, '_> {
    /// Rend les dégâts du menu et les recopie à l'écran.
    fn draw(&mut self, menu: &mut GfxMenu) -> Result<(), ()> {
        let rect = match self.output {
            Output::Framebuffer(format) => self.draw_framebuffer(menu, format)?,
            Output::Blt => self.draw_blt(menu)?,
        };
        if !rect.is_empty() {
            self.frames += 1;
            trace!(
                "frame {} rect {},{} {}x{} selected {:?} countdown {:?}",
                self.frames,
                rect.x0(),
                rect.y0(),
                rect.width(),
                rect.height(),
                menu.selected(),
                menu.countdown()
            );
        }
        Ok(())
    }

    /// Recopie directe dans le tampon d'image, au format du mode.
    fn draw_framebuffer(&mut self, menu: &mut GfxMenu, format: GopFormat) -> Result<Rect, ()> {
        let mut fb = self.gop.frame_buffer();
        let base = fb.as_mut_ptr();
        if base.is_null() || base.align_offset(4) != 0 {
            return Err(());
        }
        let pixels = fb.size() / 4;
        // SAFETY: le micrologiciel garantit `FrameBufferSize` octets
        // accessibles à `FrameBufferBase` tant que le mode ne change pas
        // (posé avant le menu, rien ne le change pendant) ; adresse non nulle, alignée
        // sur 4 (vérifié) ; `choose_output` a vérifié que le mode y tient
        // (`framebuffer_fits`), et `render` vérifie encore la longueur ;
        // personne d'autre n'écrit dans ce tampon pendant le menu (aucun
        // texte n'est écrit sur la console).
        let out = unsafe { core::slice::from_raw_parts_mut(base.cast::<u32>(), pixels) };
        menu.render(out, self.mode.stride, format).map_err(|_| ())
    }

    /// Rendu dans le tampon de Galet (en BGRX, l'ordre des pixels de
    /// `Blt`), puis `Blt(EfiBltBufferToVideo)` du rectangle rendu.
    fn draw_blt(&mut self, menu: &mut GfxMenu) -> Result<Rect, ()> {
        let width = self.mode.width;
        let rect = menu
            .render(&mut self.blt, width, GopFormat::Bgrx)
            .map_err(|_| ())?;
        if rect.is_empty() {
            return Ok(rect);
        }
        // SAFETY: `BltPixel` est `repr(C)` de quatre octets (bleu, vert,
        // rouge, réservé), d'alignement 1 : chaque `u32` du tampon (petit-
        // boutiste, 0x00RRGGBB) a exactement cette disposition ; la tranche
        // garde la longueur et la durée de vie de `self.blt`.
        let pixels = unsafe {
            core::slice::from_raw_parts(self.blt.as_ptr().cast::<BltPixel>(), self.blt.len())
        };
        let at = (
            usize::try_from(rect.x0()).map_err(|_| ())?,
            usize::try_from(rect.y0()).map_err(|_| ())?,
        );
        let dims = (
            usize::try_from(rect.width()).map_err(|_| ())?,
            usize::try_from(rect.height()).map_err(|_| ())?,
        );
        self.gop
            .blt(BltOp::BufferToVideo {
                buffer: pixels,
                src: BltRegion::SubRectangle {
                    coords: at,
                    px_stride: width,
                },
                dest: at,
                dims,
            })
            .map_err(|_| ())?;
        Ok(rect)
    }
}
