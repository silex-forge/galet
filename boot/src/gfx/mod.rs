//! Menu graphique : ouverture du GOP, choix de la sortie, arène, puis la
//! boucle touches-ticks-rendu de `galet_gfx::GfxMenu` ; toute décision est
//! dans `galet-gfx` (testée sur l'hôte), ce module ne fait que les
//! entrées-sorties UEFI. Tout échec rend la main au menu texte, avec la
//! raison et l'entrée choisie jusque-là.
//!
//! Le mode d'écran y est choisi aussi : avant le menu graphique, Galet lit
//! toutes les poignées GOP du micrologiciel, en retient une
//! (`galet_gfx::pick_head`) et prend le mode que `galet_gfx::survey` y
//! retient (la résolution native de la dalle selon l'EDID, sinon le plus
//! grand mode direct) ; les flèches gauche et droite du menu en posent un
//! autre, à la main. Ce qui a été vu et fait est redit en lignes `boot:`
//! ([`report`]). Ce mode ne vit qu'avec le menu graphique et le démarrage de
//! Silex qui le suit : le menu texte, la console de secours (Échap) et le
//! lancement d'un autre système retrouvent le mode du micrologiciel, que sa
//! console texte connaît seul.

mod choice;
mod heads;
mod report;
mod state;

use choice::*;
pub use choice::{current_mode, keep_mode_for_silex, restore_firmware_mode};
use heads::*;
pub use report::report;
pub use state::screen_choice;
use state::*;

use alloc::vec::Vec;
use core::ffi::c_void;
use core::fmt::{self, Write};
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, AtomicU32, AtomicUsize, Ordering};

use crate::console::{self, Text};
use crate::heap;
use crate::trace::trace;
use galet_bootmenu::{Event, RawKey};
use galet_gfx::{
    Action, Answer, Attempt, Candidate, Entry, Fate, GfxMenu, Gop, GopFormat, Head, Held, Kept,
    Larger, MAX_MODES, Mode, Modes, Output, PixelKind, Rect, ScreenNote, Sizes, Survey, TextReason,
    Theme, Told, Why, arena_bytes, buffer_usable, choose, choose_output, edid_native, fit_rows,
    framebuffer_fits, hold, kernel_screen, mode_key, pick_head, step_mode,
};
use uefi::boot::{self, ScopedProtocol, SearchType};
use uefi::proto::ProtocolPointer;
use uefi::proto::console::gop::{
    BltOp, BltPixel, BltRegion, EdidActive, EdidDiscovered, GraphicsOutput,
};
use uefi::proto::device_path::DevicePath;
use uefi::{Handle, Identify, Status};
use uefi_raw::protocol::console::{
    GraphicsOutputModeInformation, GraphicsOutputProtocol, GraphicsOutputProtocolMode,
    GraphicsPixelFormat,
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
    /// Menu texte, pour cette raison.
    Text(Fallback),
}

/// Repli du menu graphique vers le menu texte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fallback {
    pub reason: TextReason,
    /// L'entrée choisie, s'il y en a une.
    pub selected: Option<usize>,
    /// Plus de compte à rebours : une touche l'a arrêté (flèches comprises),
    /// ou le menu n'en avait pas.
    pub stopped: bool,
    /// Le menu graphique a été affiché : l'écran est à effacer.
    pub drawn: bool,
}

impl Fallback {
    /// Repli avant tout affichage, sans touche frappée.
    const fn early(reason: TextReason) -> Self {
        Self {
            reason,
            selected: None,
            stopped: false,
            drawn: false,
        }
    }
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
    // Le menu texte s'écrit par la console du micrologiciel, dans son mode ;
    // la raison du repli est retenue pour les lignes `boot: menu`.
    if let Outcome::Text(Fallback { reason, .. }) = outcome {
        MENU_TEXT.store(reason.code(), Ordering::Relaxed);
        restore_firmware_mode();
    }
    outcome
}

/// Fin d'un affichage du menu graphique.
enum End {
    /// Une entrée choisie, ou le repli en texte.
    Done(Outcome),
    /// Choix manuel du mode d'écran : le suivant (`forward`) ou le
    /// précédent, l'entrée `selected` restant choisie.
    Step {
        forward: bool,
        selected: Option<usize>,
    },
}

/// Le menu graphique, dans le mode d'écran choisi ; les flèches gauche et
/// droite changent ce mode, et le menu est refait dans le nouveau.
fn menu(labels: &[&str], default: usize, seconds: u32) -> Outcome {
    choose_head();
    let Some(mut gop) = open_gop() else {
        return Outcome::Text(Fallback::early(TextReason::NoGop));
    };
    choose_mode(&mut gop);
    let (mut default, mut seconds) = (default, seconds);
    let mut stepped = false;
    loop {
        match menu_in_mode(&mut gop, labels, default, seconds) {
            // Repli après un changement de mode : le menu a été affiché
            // dans le mode d'avant, une touche a été frappée, et l'entrée
            // choisie reste.
            End::Done(Outcome::Text(fallback)) if stepped => {
                return Outcome::Text(Fallback {
                    selected: fallback.selected.or(Some(default)),
                    stopped: true,
                    drawn: true,
                    ..fallback
                });
            }
            End::Done(outcome) => return outcome,
            End::Step { forward, selected } => {
                step(&mut gop, forward);
                stepped = true;
                // Une touche a été frappée : plus de compte à rebours.
                default = selected.unwrap_or(default);
                seconds = 0;
            }
        }
    }
}

/// Le menu graphique dans le mode courant du GOP, de la prise de l'arène à
/// son rendu.
fn menu_in_mode(gop: &mut GraphicsOutput, labels: &[&str], default: usize, seconds: u32) -> End {
    let text = |reason| End::Done(Outcome::Text(Fallback::early(reason)));
    let (mode, _) = mode_of(gop);
    trace!(
        "mode {}x{} stride {} {:?} framebuffer {} bytes",
        mode.width, mode.height, mode.stride, mode.kind, mode.framebuffer_bytes
    );
    let output = match choose_output(Some(&mode)) {
        Ok(output) => output,
        Err(reason) => return text(reason),
    };
    let Some(bytes) = arena_bytes(&mode, output) else {
        return text(TextReason::NoArena);
    };
    // Banc de test : une arène trop petite pour le tampon arrière du menu.
    let bytes = if cfg!(feature = "selftest-gfx-no-memory") {
        bytes.min(SELFTEST_SMALL_ARENA)
    } else {
        bytes
    };
    // Banc de test : l'arène refusée après un changement de mode.
    let refused =
        cfg!(feature = "selftest-step-no-arena") && STEP_STATE.load(Ordering::Relaxed) == STEP_SET;
    if refused || !heap::install(bytes) {
        return text(TextReason::NoArena);
    }
    trace!("output {output:?} arena {bytes} bytes theme {THEME:?}");
    let end = session(gop, &mode, output, labels, default, seconds);
    let stats = heap::remove();
    // Le contrat de `heap::install` : au moins `bytes` octets de données.
    if let Some(stats) = stats
        && stats.capacity < bytes
    {
        trace!("arena short, {} of {bytes} bytes", stats.capacity);
    }
    match stats {
        Some(stats) if stats.used == 0 => {
            trace!(
                "arena freed, peak {} of {} bytes",
                stats.peak, stats.capacity
            );
        }
        Some(stats) => trace!("arena KEPT, {} bytes still used", stats.used),
        None => trace!("arena missing"),
    }
    end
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
) -> End {
    // `drawn` : une image du menu est (peut-être en partie) à l'écran.
    let text = |reason, menu: &GfxMenu, drawn| {
        End::Done(Outcome::Text(Fallback {
            reason,
            selected: menu.selected(),
            stopped: menu.countdown().is_none(),
            drawn,
        }))
    };
    // Mémoire refusée au tampon arrière (`BootError::Memory` de
    // `jaspe-boot`) ou autre refus : le menu texte prend la suite.
    let mut menu = match GfxMenu::new(labels, default, seconds, mode.width, mode.height, THEME) {
        Ok(menu) => menu,
        Err(error) => {
            return End::Done(Outcome::Text(Fallback::early(TextReason::of_boot_error(
                &error,
            ))));
        }
    };
    let mut blt = Vec::new();
    if output == Output::Blt {
        let pixels = mode.width.saturating_mul(mode.height);
        if blt.try_reserve_exact(pixels).is_err() {
            return text(TextReason::NoArena, &menu, false);
        }
        blt.resize(pixels, 0);
    }
    menu.set_screen_note(screen_note());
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
        return text(TextReason::Failed, &menu, true);
    }
    if cfg!(feature = "test-build") {
        report_first_frame(start);
    }
    let mut ticker = crate::menu::Ticker::new();
    loop {
        let event = ticker.next_event();
        let action = match event {
            Event::Key(RawKey { scan_code, unicode }) => {
                // Flèche gauche ou droite : un autre mode d'écran.
                if let Some(forward) = mode_key(scan_code, unicode) {
                    return End::Step {
                        forward,
                        selected: menu.selected(),
                    };
                }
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
            Ok(Some(Action::Boot(index))) => return End::Done(Outcome::Boot(index)),
            Ok(Some(Action::Console)) => {
                return text(TextReason::Console, &menu, true);
            }
            Ok(None) => {}
            Err(_) => return text(TextReason::Failed, &menu, true),
        }
        if screen.draw(&mut menu).is_err() {
            return text(TextReason::Failed, &menu, true);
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
        // Le micrologiciel a changé le mode sous le menu : plus rien de ce
        // qui a été vérifié ne vaut.
        let (mode, addr) = mode_of(self.gop);
        if mode != *self.mode {
            return Err(());
        }
        let rect = match self.output {
            Output::Framebuffer(format) => self.draw_framebuffer(menu, format, addr)?,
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
    fn draw_framebuffer(
        &mut self,
        menu: &mut GfxMenu,
        format: GopFormat,
        addr: u64,
    ) -> Result<Rect, ()> {
        let base = addr as *mut u32;
        if base.is_null() || !framebuffer_fits(self.mode) {
            return Err(());
        }
        // Le mode seul, pas tout ce que le micrologiciel annonce.
        let pixels = self.mode.stride.saturating_mul(self.mode.height);
        // SAFETY: le micrologiciel garantit `FrameBufferSize` octets
        // accessibles à `FrameBufferBase` tant que le mode ne change pas
        // (relu juste avant par `draw`) ; adresse non nulle (vérifié),
        // alignée sur 4, fin dans l'espace d'adressage (`buffer_usable`) ;
        // `pixels × 4` octets au plus `FrameBufferSize` et `isize::MAX`
        // (`framebuffer_fits`, vérifié) ;
        // personne d'autre n'écrit dans ce tampon pendant le menu (aucun
        // texte n'est écrit sur la console).
        let out = unsafe { core::slice::from_raw_parts_mut(base, pixels) };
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
        const {
            assert!(size_of::<BltPixel>() == 4 && align_of::<BltPixel>() == 1);
        }
        // SAFETY: `BltPixel` est `repr(C)` de quatre octets (bleu, vert,
        // rouge, réservé), d'alignement 1 (vérifié à la compilation
        // ci-dessus) : chaque `u32` du tampon (petit-boutiste, 0x00RRGGBB) a
        // exactement cette disposition ; la tranche garde la longueur et la
        // durée de vie de `self.blt`.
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
