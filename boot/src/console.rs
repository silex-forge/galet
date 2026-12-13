//! Ce que le chargeur dit après le menu : lignes sur la console texte du
//! micrologiciel tant que les services de démarrage existent (elle dessine
//! aussi sur l'écran graphique), bandeau rouge écrit directement dans le
//! tampon d'image quand elle n'existe plus (services quittés, panique).
//! Rien ici ne panique : une console absente ou qui refuse d'écrire est
//! ignorée, jamais une raison d'arrêter le chargeur.

use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use galet_bootmenu::Event;
use galet_gfx::{
    GopFormat, MARK_COLOURS, ScreenWindow, Surface, error_band, handoff_mark, paint_mark,
};

use crate::handoff::KernelMark;
use uefi::proto::console::text::{Color, Output};

/// Vrai dès la première tentative de sortie des services de démarrage :
/// plus aucun appel au micrologiciel n'est permis ensuite, hors
/// `GetMemoryMap` et `ExitBootServices`.
static LEAVING: AtomicBool = AtomicBool::new(false);
/// Vrai une fois les services de démarrage quittés : la console du
/// micrologiciel n'existe plus, y écrire planterait la machine.
static LEFT: AtomicBool = AtomicBool::new(false);

/// Tampon d'image retenu pour le bandeau : adresse (0 : aucun), octets,
/// largeur, hauteur, pas, et vrai si le rouge est dans l'octet de poids
/// faible.
static BAND_ADDR: AtomicU64 = AtomicU64::new(0);
static BAND_BYTES: AtomicUsize = AtomicUsize::new(0);
static BAND_WIDTH: AtomicUsize = AtomicUsize::new(0);
static BAND_HEIGHT: AtomicUsize = AtomicUsize::new(0);
static BAND_STRIDE: AtomicUsize = AtomicUsize::new(0);
static BAND_RGB: AtomicBool = AtomicBool::new(false);

/// Les services de démarrage vont être quittés : la console se tait.
pub fn leave_firmware() {
    LEAVING.store(true, Ordering::Relaxed);
}

/// Les services de démarrage sont quittés.
pub fn firmware_left() {
    LEFT.store(true, Ordering::Relaxed);
}

/// Vrai tant que la console du micrologiciel peut être appelée.
pub fn firmware_alive() -> bool {
    !LEAVING.load(Ordering::Relaxed)
}

/// Appelle `f` avec la console texte, si elle existe et que les services
/// de démarrage sont là ; sinon ne fait rien (là où
/// `uefi::system::with_stdout` paniquerait).
pub fn with_out<R>(f: impl FnOnce(&mut Output) -> R) -> Option<R> {
    if !firmware_alive() {
        return None;
    }
    forced_out(f)
}

/// Comme [`with_out`], même pendant la sortie des services de démarrage
/// (dernier recours d'un chargeur qui va s'arrêter) ; jamais après.
fn forced_out<R>(f: impl FnOnce(&mut Output) -> R) -> Option<R> {
    if LEFT.load(Ordering::Relaxed) {
        return None;
    }
    let table = uefi::table::system_table_raw()?;
    // SAFETY: table système posée par l'entrée de `uefi`, valide tant que
    // le chargeur s'exécute ; seuls deux pointeurs y sont lus.
    let (services, stdout) = unsafe {
        let table = table.as_ref();
        (table.boot_services, table.stdout)
    };
    if services.is_null() || stdout.is_null() {
        return None;
    }
    // SAFETY: `stdout` est non nul et reste valide tant que les services
    // de démarrage sont actifs (vérifié : non quittés, pointeur non nul) ;
    // `Output` est `repr(transparent)` sur le protocole brut ; `f` ne
    // rappelle pas la console (aucun appelant ne s'y emboîte).
    Some(f(unsafe { &mut *stdout.cast::<Output>() }))
}

/// Écrit `args` et une fin de ligne sur la console ; un échec est ignoré.
pub fn line(args: fmt::Arguments<'_>) {
    with_out(|out| {
        let _ = out.write_fmt(args);
        let _ = out.write_str("\n");
    });
}

/// `say!(…)` : une ligne sur la console du micrologiciel, sans jamais
/// paniquer (là où `uefi::println!` panique si l'écriture échoue).
macro_rules! say {
    ($($arg:tt)*) => {
        $crate::console::line(format_args!($($arg)*))
    };
}

pub(crate) use say;

/// Écran effacé, gris clair sur noir, curseur au début : le menu graphique
/// occupait l'écran, la suite s'écrit en texte.
pub fn clear() {
    with_out(|out| {
        let _ = out.reset(false);
        let _ = out.set_color(Color::LightGray, Color::Black);
        let _ = out.clear();
    });
}

/// Attend une touche.
pub fn wait_key() {
    while !matches!(crate::menu::next_event(), Event::Key(_)) {}
}

/// Texte de taille fixe, coupé à sa capacité sur une frontière de
/// caractère : ce que le chargeur compose sans allocation.
pub struct Text<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> Text<N> {
    pub const fn new() -> Self {
        Self {
            buf: [0; N],
            len: 0,
        }
    }

    /// Le texte de `args`.
    pub fn of(args: fmt::Arguments<'_>) -> Self {
        let mut text = Self::new();
        let _ = text.write_fmt(args);
        text
    }

    pub fn as_bytes(&self) -> &[u8] {
        self.buf.get(..self.len).unwrap_or_default()
    }

    pub fn as_str(&self) -> &str {
        // Rempli caractère par caractère : toujours de l'UTF-8 valide.
        core::str::from_utf8(self.as_bytes()).unwrap_or_default()
    }
}

impl<const N: usize> Write for Text<N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for c in s.chars() {
            let mut utf8 = [0; 4];
            let bytes = c.encode_utf8(&mut utf8).as_bytes();
            let Some(slot) = self.buf.get_mut(self.len..self.len + bytes.len()) else {
                break;
            };
            slot.copy_from_slice(bytes);
            self.len += bytes.len();
        }
        Ok(())
    }
}

/// Retient le tampon d'image du mode courant pour le bandeau d'erreur :
/// `bytes` octets à `addr`, `width` × `height` pixels, `stride` par ligne.
pub fn remember_screen(
    addr: u64,
    bytes: usize,
    (width, height, stride): (usize, usize, usize),
    format: GopFormat,
) {
    BAND_BYTES.store(bytes, Ordering::Relaxed);
    BAND_WIDTH.store(width, Ordering::Relaxed);
    BAND_HEIGHT.store(height, Ordering::Relaxed);
    BAND_STRIDE.store(stride, Ordering::Relaxed);
    BAND_RGB.store(format == GopFormat::Rgbx, Ordering::Relaxed);
    BAND_ADDR.store(addr, Ordering::Relaxed);
}

/// Tampon d'image retenu : adresse et octets de l'image ; `None` sans
/// écran.
pub fn screen_buffer() -> Option<(u64, u64)> {
    let addr = BAND_ADDR.load(Ordering::Relaxed);
    // Ce que l'image occupe, pas tout ce que le micrologiciel annonce
    // (parfois l'ouverture entière de la carte graphique).
    let shown = BAND_STRIDE
        .load(Ordering::Relaxed)
        .saturating_mul(BAND_HEIGHT.load(Ordering::Relaxed))
        .saturating_mul(4)
        .min(BAND_BYTES.load(Ordering::Relaxed));
    (addr != 0 && shown != 0).then_some((addr, shown as u64))
}

/// Aucun tampon d'image où écrire un bandeau.
pub fn forget_screen() {
    BAND_ADDR.store(0, Ordering::Relaxed);
}

/// Écrit `lines` en bandeau rouge en haut de l'écran, directement dans le
/// tampon d'image retenu ; sans tampon, rien. Aucun appel au
/// micrologiciel : utilisable après la sortie des services de démarrage.
pub fn band(lines: &[&str]) {
    let addr = BAND_ADDR.load(Ordering::Relaxed);
    let pixels = BAND_BYTES.load(Ordering::Relaxed) / 4;
    let base = addr as *mut u32;
    if addr == 0 || pixels == 0 || base.align_offset(4) != 0 {
        return;
    }
    // SAFETY: `remember_screen` n'est appelé qu'avec le tampon d'image du
    // mode courant du GOP (`FrameBufferSize` octets à `FrameBufferBase`,
    // projetés à l'identique par le micrologiciel et que ses tables,
    // recopiées dans la moitié basse, gardent projetés jusqu'au saut) ;
    // adresse non nulle et alignée (vérifié). Le mode n'est jamais changé.
    // Le chargeur n'a qu'un fil : pas d'autre tranche sur ce tampon
    // pendant l'appel (le menu a rendu la sienne).
    let pixels = unsafe { core::slice::from_raw_parts_mut(base, pixels) };
    let format = if BAND_RGB.load(Ordering::Relaxed) {
        GopFormat::Rgbx
    } else {
        GopFormat::Bgrx
    };
    let surface = Surface::new(
        pixels,
        BAND_STRIDE.load(Ordering::Relaxed),
        BAND_WIDTH.load(Ordering::Relaxed),
        BAND_HEIGHT.load(Ordering::Relaxed),
    );
    if let Some(mut surface) = surface {
        error_band(&mut surface, format, lines);
    }
}

/// Peint le jalon `step` du passage de relais (`galet_gfx::paint_mark`),
/// directement dans le tampon d'image retenu, comme [`band`] : aucun appel
/// au micrologiciel, utilisable après la sortie des services de démarrage.
pub fn mark(step: usize) {
    let addr = BAND_ADDR.load(Ordering::Relaxed);
    let pixels = BAND_BYTES.load(Ordering::Relaxed) / 4;
    let base = addr as *mut u32;
    if addr == 0 || pixels == 0 || base.align_offset(4) != 0 {
        return;
    }
    // SAFETY: comme `band` : tampon d'image du mode courant, projeté à
    // l'identique jusqu'au saut, adresse non nulle et alignée, un seul fil.
    let pixels = unsafe { core::slice::from_raw_parts_mut(base, pixels) };
    let format = if BAND_RGB.load(Ordering::Relaxed) {
        GopFormat::Rgbx
    } else {
        GopFormat::Bgrx
    };
    let surface = Surface::new(
        pixels,
        BAND_STRIDE.load(Ordering::Relaxed),
        BAND_WIDTH.load(Ordering::Relaxed),
        BAND_HEIGHT.load(Ordering::Relaxed),
    );
    if let Some(mut surface) = surface {
        paint_mark(&mut surface, format, step);
    }
}

/// Jalon `step` tel que `enter_kernel` le peint par la fenêtre `window`
/// des tables du noyau, une fois celles-ci chargées : adresse virtuelle du
/// premier pixel, côté, octets d'une ligne à la suivante, valeur du pixel.
/// `None` sans écran, ou si le pavé ne tient pas dans le tampon.
pub fn mark_through(window: &ScreenWindow, step: usize) -> Option<KernelMark> {
    let (width, height, stride) = (
        BAND_WIDTH.load(Ordering::Relaxed),
        BAND_HEIGHT.load(Ordering::Relaxed),
        BAND_STRIDE.load(Ordering::Relaxed),
    );
    let mark = handoff_mark(width, height, step)?;
    let colour = *MARK_COLOURS.get(step)?;
    let last = stride
        .checked_mul(mark.y + mark.side - 1)?
        .checked_add(mark.x + mark.side)?
        .checked_mul(4)?;
    if stride < width || last > BAND_BYTES.load(Ordering::Relaxed) {
        return None;
    }
    let format = if BAND_RGB.load(Ordering::Relaxed) {
        GopFormat::Rgbx
    } else {
        GopFormat::Bgrx
    };
    Some(KernelMark {
        first: window.virt + ((stride * mark.y + mark.x) * 4) as u64,
        side: mark.side as u64,
        pitch: (stride * 4) as u64,
        pixel: format.convert(colour),
    })
}

/// Derniers mots d'un chargeur qui s'arrête : `band` en bandeau rouge dans
/// le tampon d'image, et `console` sur la console du micrologiciel si les
/// services de démarrage ne sont pas quittés (au mieux pendant leur
/// sortie : le chargeur s'arrête de toute façon). Dans les constructions
/// de test, `console` part aussi sur COM1, par ses ports.
pub fn last_words(band_lines: &[&str], console: fmt::Arguments<'_>) {
    band(band_lines);
    #[cfg(feature = "test-build")]
    {
        let text = Text::<256>::of(format_args!("{console}\r\n"));
        crate::handoff::com1_write(text.as_bytes());
    }
    forced_out(|out| {
        let _ = out.write_fmt(console);
        let _ = out.write_str("\n");
    });
}
