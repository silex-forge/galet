//! Menu graphique : ouverture du GOP, choix de la sortie, arène, puis la
//! boucle touches-ticks-rendu de `galet_gfx::GfxMenu` ; toute décision est
//! dans `galet-gfx` (testée sur l'hôte), ce module ne fait que les
//! entrées-sorties UEFI. Tout échec rend la main au menu texte, avec la
//! raison et l'entrée choisie jusque-là.

use alloc::vec::Vec;

use crate::console;
use crate::heap;
use crate::trace::trace;
use galet_bootmenu::{Event, RawKey};
use galet_gfx::{
    Action, GfxMenu, GopFormat, Mode, Output, PixelKind, Rect, TextReason, Theme, arena_bytes,
    choose_output,
};
use uefi::boot::{self, OpenProtocolAttributes, OpenProtocolParams, ScopedProtocol};
use uefi::proto::console::gop::{self, BltOp, BltPixel, BltRegion, GraphicsOutput};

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
    let Some(mut gop) = open_gop() else {
        return Outcome::Text(TextReason::NoGop, None);
    };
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

/// Le GOP, ouvert sans exclusivité (la console texte du micrologiciel
/// garde le sien).
fn open_gop() -> Option<ScopedProtocol<GraphicsOutput>> {
    let handle = boot::get_handle_for_protocol::<GraphicsOutput>().ok()?;
    // SAFETY: ouverture non exclusive (`GetProtocol`), sans déconnecter le
    // pilote de la console ; le protocole n'est utilisé que pendant le menu,
    // avant la sortie des services de démarrage.
    unsafe {
        boot::open_protocol::<GraphicsOutput>(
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

/// Mode courant du GOP (jamais changé : le noyau reçoit le même) et
/// adresse de son tampon d'image (0 : aucun). Un mode `PixelBitMask` aux
/// masques d'un format direct est ce format. Le tampon d'un mode
/// `PixelBltOnly` n'est jamais demandé : `frame_buffer` de la crate `uefi`
/// paniquerait.
fn mode_of(gop: &mut GraphicsOutput) -> (Mode, u64) {
    let info = gop.current_mode_info();
    let (width, height) = info.resolution();
    let kind = match info.pixel_format() {
        _ if cfg!(feature = "selftest-gfx-blt") => PixelKind::BltOnly,
        gop::PixelFormat::Rgb => PixelKind::Rgb,
        gop::PixelFormat::Bgr => PixelKind::Bgr,
        gop::PixelFormat::Bitmask => info.pixel_bitmask().map_or(PixelKind::BitMask, |m| {
            PixelKind::from_masks(m.red, m.green, m.blue)
        }),
        gop::PixelFormat::BltOnly => PixelKind::BltOnly,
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
        stride: info.stride(),
        kind,
        framebuffer_bytes,
    };
    (mode, addr)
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
    // Ni curseur clignotant ni touche frappée avant le menu.
    console::with_out(|out| {
        let _ = out.enable_cursor(false);
    });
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
        // (rien ne le change pendant le menu) ; adresse non nulle, alignée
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
