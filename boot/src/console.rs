//! Ce que le chargeur dit après le menu : lignes sur la console texte du
//! micrologiciel tant que les services de démarrage existent (elle dessine
//! aussi sur l'écran graphique), bandeau rouge écrit directement dans le
//! tampon d'image quand elle n'existe plus (services quittés, panique).
//! Après le menu graphique, la console du micrologiciel ne suit pas le mode
//! d'écran (elle garde la géométrie du sien, et sa réinitialisation le
//! remettrait), que Galet ait posé ce mode ou l'ait trouvé en place : le
//! chargeur écrit alors ses lignes lui-même dans le tampon d'image, et sur
//! le port série du micrologiciel s'il en a un.
//! Rien ici ne panique : une console absente ou qui refuse d'écrire est
//! ignorée, jamais une raison d'arrêter le chargeur.

use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use galet_bootmenu::Event;
use galet_gfx::{
    ExitStep, GopFormat, MARK_COLOURS, ScreenWindow, Surface, console_clear, console_line,
    error_band, handoff_mark, paint_exit_mark, paint_mark, same_screen,
};

use crate::handoff::KernelMark;
use crate::trace::trace;
use uefi::boot;
use uefi::proto::console::serial::Serial;
use uefi::proto::console::text::{Color, Output};

/// Vrai dès la première tentative de sortie des services de démarrage :
/// plus aucun appel au micrologiciel n'est permis ensuite, hors
/// `GetMemoryMap` et `ExitBootServices`.
static LEAVING: AtomicBool = AtomicBool::new(false);

/// Tampon d'image retenu pour le bandeau : adresse (0 : aucun), octets,
/// largeur, hauteur, pas, et vrai si le rouge est dans l'octet de poids
/// faible.
static BAND_ADDR: AtomicU64 = AtomicU64::new(0);
static BAND_BYTES: AtomicUsize = AtomicUsize::new(0);
static BAND_WIDTH: AtomicUsize = AtomicUsize::new(0);
static BAND_HEIGHT: AtomicUsize = AtomicUsize::new(0);
static BAND_STRIDE: AtomicUsize = AtomicUsize::new(0);
static BAND_RGB: AtomicBool = AtomicBool::new(false);

/// Vrai quand le chargeur écrit ses lignes lui-même dans le tampon d'image
/// retenu (après le menu graphique) ; la console du micrologiciel n'est
/// alors plus appelée.
static OWN: AtomicBool = AtomicBool::new(false);
/// Ordonnée, en pixels, de la prochaine ligne écrite par le chargeur.
static OWN_ROW: AtomicUsize = AtomicUsize::new(0);

/// Vrai pendant qu'une référence `&mut` à la console texte du micrologiciel
/// est prêtée ([`with_out`]), et pendant qu'une tranche du tampon d'image
/// est prêtée ([`with_screen`]). Une panique dans le code qui l'a reçue
/// rappelle la console (`last_words`) sans revenir : sans ces drapeaux,
/// elle créerait une seconde référence `&mut` sur la même mémoire, encore
/// vivante dans le cadre interrompu. Le chargeur ne se déroule pas
/// (`panic = "abort"`) : un drapeau pris par un cadre interrompu le reste,
/// et la panique se passe de cette sortie-là.
static IN_OUT: AtomicBool = AtomicBool::new(false);
static IN_SCREEN: AtomicBool = AtomicBool::new(false);

/// Prêt exclusif d'une sortie, rendu à la fin du prêt.
struct Lent(&'static AtomicBool);

impl Lent {
    /// Prend `flag` ; `None` s'il l'est déjà (sortie prêtée plus haut).
    fn take(flag: &'static AtomicBool) -> Option<Self> {
        (!flag.swap(true, Ordering::Acquire)).then_some(Self(flag))
    }
}

impl Drop for Lent {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Les services de démarrage vont être quittés : la console se tait.
pub fn leave_firmware() {
    LEAVING.store(true, Ordering::Relaxed);
}

/// Vrai tant que la console du micrologiciel peut être appelée.
pub fn firmware_alive() -> bool {
    !LEAVING.load(Ordering::Relaxed)
}

/// Appelle `f` avec la console texte, si elle existe et que les services
/// de démarrage sont là ; sinon ne fait rien (là où
/// `uefi::system::with_stdout` paniquerait).
pub fn with_out<R>(f: impl FnOnce(&mut Output) -> R) -> Option<R> {
    // Dès la première tentative de sortie, même refusée, la console du
    // micrologiciel n'est plus appelée : la spécification UEFI ne permet
    // alors plus que `GetMemoryMap` et `ExitBootServices` (les pilotes ont
    // reçu l'avis de sortie), et un appel pourrait ne jamais revenir.
    // Dans le mode d'écran de Galet, elle dessinerait avec la géométrie du
    // sien.
    if !firmware_alive() || owns_screen() {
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
    let _lent = Lent::take(&IN_OUT)?;
    // SAFETY: `stdout` est non nul et reste valide tant que les services
    // de démarrage sont actifs (vérifié : non quittés, pointeur non nul) ;
    // `Output` est `repr(transparent)` sur le protocole brut ; aucune autre
    // référence à la console n'est vivante : `IN_OUT`, pris jusqu'au retour
    // de `f`, refuse tout prêt emboîté (une panique dans `f` comprise).
    Some(f(unsafe { &mut *stdout.cast::<Output>() }))
}

/// Le chargeur écrit désormais ses lignes lui-même, dans ce tampon d'image
/// (celui du mode du menu graphique), à partir du haut.
pub fn own_screen(addr: u64, bytes: usize, sides: (usize, usize, usize), format: GopFormat) {
    remember_screen(addr, bytes, sides, format);
    OWN_ROW.store(0, Ordering::Relaxed);
    OWN.store(true, Ordering::Relaxed);
}

/// Aucun tampon d'image où écrire : les lignes du chargeur ne vont que sur
/// le port série. La console du micrologiciel n'est pas appelée pour autant.
pub fn own_serial() {
    forget_screen();
    OWN.store(true, Ordering::Relaxed);
}

/// Vrai si une ligne écrite maintenant se voit à l'écran.
pub fn shows_lines() -> bool {
    !owns_screen() || screen_current()
}

/// Les lignes repassent par la console du micrologiciel.
pub fn release_screen() {
    OWN.store(false, Ordering::Relaxed);
}

/// Vrai quand le chargeur écrit ses lignes lui-même.
pub fn owns_screen() -> bool {
    OWN.load(Ordering::Relaxed)
}

/// Écrit `parts`, l'un après l'autre, sur le port série du micrologiciel,
/// s'il en a un et que les services de démarrage sont là, en une seule
/// ouverture du protocole ; une écriture coupée par l'échéance du port est
/// reprise là où elle s'est arrêtée (`write_exact`, nombre d'essais borné).
/// Un échec est ignoré.
fn serial_write(parts: &[&[u8]]) {
    if !firmware_alive() {
        return;
    }
    let Ok(handle) = boot::get_handle_for_protocol::<Serial>() else {
        return;
    };
    let serial = crate::shared::open::<Serial>(handle);
    if let Ok(mut serial) = serial {
        for part in parts {
            if serial.write_exact(part).is_err() {
                return;
            }
        }
    }
}

/// Plus longue ligne écrite par [`line`] dans le mode d'écran de Galet ; au
/// delà, elle est coupée.
pub const LINE_BYTES: usize = 768;

/// Écrit `args` et une fin de ligne : sur la console du micrologiciel, ou,
/// dans le mode d'écran de Galet, dans le tampon d'image et sur le port
/// série ; un échec est ignoré.
pub fn line(args: fmt::Arguments<'_>) {
    if owns_screen() {
        let text = Text::<LINE_BYTES>::of(args);
        with_screen(|surface, format| {
            let row = OWN_ROW.load(Ordering::Relaxed);
            let next = console_line(surface, format, row, text.as_str());
            OWN_ROW.store(next, Ordering::Relaxed);
        });
        serial_write(&[text.as_bytes(), b"\r\n"]);
        return;
    }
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
    if owns_screen() {
        with_screen(|surface, _| console_clear(surface));
        OWN_ROW.store(0, Ordering::Relaxed);
        return;
    }
    with_out(|out| {
        let _ = out.reset(false);
        let _ = out.set_color(Color::LightGray, Color::Black);
        let _ = out.clear();
    });
    trace!("text console reset");
    crate::gfx::selftest_screen_taken("text console");
}

/// Attend une touche.
pub fn wait_key() {
    let mut ticker = crate::menu::Ticker::new();
    while !matches!(ticker.next_event(), Event::Key(_)) {}
}

/// Attend une touche, `seconds` secondes au plus.
pub fn wait_key_for(seconds: u64) {
    let mut ticks = seconds * 1000 / galet_bootmenu::TICK_MS;
    let mut ticker = crate::menu::Ticker::new();
    while ticks > 0 && !matches!(ticker.next_event(), Event::Key(_)) {
        ticks -= 1;
    }
}

/// Texte de taille fixe, coupé à sa capacité sur une frontière de
/// caractère : ce que le chargeur compose sans allocation.
pub struct Text<const N: usize> {
    buf: [u8; N],
    len: usize,
    /// Vrai si la fin manque.
    cut: bool,
}

impl<const N: usize> Text<N> {
    pub const fn new() -> Self {
        Self {
            buf: [0; N],
            len: 0,
            cut: false,
        }
    }

    /// Ce qui suit le texte : une marque si sa fin manque.
    pub const fn ending(&self) -> &'static str {
        if self.cut { " [...]" } else { "" }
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
            if self.cut {
                break;
            }
            let mut utf8 = [0; 4];
            let bytes = c.encode_utf8(&mut utf8).as_bytes();
            let Some(slot) = self.buf.get_mut(self.len..self.len + bytes.len()) else {
                self.cut = true;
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

/// Vrai si le tampon d'image retenu est encore celui de l'écran : tout appel
/// au micrologiciel a pu changer le mode. Après la première tentative de
/// sortie, le GOP ne peut plus être relu : la dernière relecture vaut.
fn screen_current() -> bool {
    screen_buffer().is_some()
        && (!firmware_alive()
            || same_screen(
                BAND_ADDR.load(Ordering::Relaxed),
                (
                    BAND_WIDTH.load(Ordering::Relaxed),
                    BAND_HEIGHT.load(Ordering::Relaxed),
                    BAND_STRIDE.load(Ordering::Relaxed),
                ),
                band_format(),
                crate::gfx::current_mode(),
            ))
}

/// Format des pixels du tampon retenu.
fn band_format() -> GopFormat {
    if BAND_RGB.load(Ordering::Relaxed) {
        GopFormat::Rgbx
    } else {
        GopFormat::Bgrx
    }
}

/// Prête à `f` le tampon d'image retenu et son format ; sans tampon, ou s'il
/// n'est plus celui de l'écran, rien. Aucun appel au micrologiciel dès la
/// première tentative de sortie des services de démarrage ; avant, le GOP
/// est relu.
fn with_screen(f: impl FnOnce(&mut Surface<'_>, GopFormat)) {
    let Some((addr, bytes)) = screen_buffer() else {
        return;
    };
    let pixels = usize::try_from(bytes / 4).unwrap_or(0);
    let base = addr as *mut u32;
    if pixels == 0 || base.align_offset(4) != 0 {
        return;
    }
    if !screen_current() {
        trace!("screen lines suspended");
        return;
    }
    let Some(_lent) = Lent::take(&IN_SCREEN) else {
        return;
    };
    // SAFETY: `remember_screen` n'est appelé qu'avec le tampon d'image du
    // mode courant du GOP, jugé par `kernel_screen` (pas × hauteur × 4
    // octets au plus `FrameBufferSize` et `isize::MAX`, la longueur prise
    // ici ; `FrameBufferSize` octets à `FrameBufferBase`,
    // projetés à l'identique par le micrologiciel et que ses tables,
    // recopiées dans la moitié basse, gardent projetés jusqu'au saut) ;
    // adresse non nulle et alignée (vérifié). Tant que le micrologiciel est
    // là, l'écran vient d'être relu et n'a pas changé (`screen_current`).
    // Le chargeur n'a qu'un fil : pas d'autre tranche sur ce tampon
    // pendant l'appel (le menu a rendu la sienne, et `IN_SCREEN`, pris
    // jusqu'au retour de `f`, refuse tout prêt emboîté, une panique dans
    // `f` comprise).
    let pixels = unsafe { core::slice::from_raw_parts_mut(base, pixels) };
    let format = band_format();
    let surface = Surface::new(
        pixels,
        BAND_STRIDE.load(Ordering::Relaxed),
        BAND_WIDTH.load(Ordering::Relaxed),
        BAND_HEIGHT.load(Ordering::Relaxed),
    );
    if let Some(mut surface) = surface {
        f(&mut surface, format);
    }
}

/// Écrit `lines` en bandeau rouge en haut de l'écran, directement dans le
/// tampon d'image retenu ; sans tampon, rien. Aucun appel au
/// micrologiciel : utilisable après la sortie des services de démarrage.
pub fn band(lines: &[&str]) {
    with_screen(|surface, format| {
        error_band(surface, format, lines);
    });
}

/// Peint le jalon `step` du passage de relais (`galet_gfx::paint_mark`),
/// directement dans le tampon d'image retenu, comme [`band`].
pub fn mark(step: usize) {
    with_screen(|surface, format| paint_mark(surface, format, step));
}

/// Peint le petit pavé de l'étape `step` de la tentative `attempt` de
/// sortie des services de démarrage (`galet_gfx::paint_exit_mark`), comme
/// [`mark`] : aucun appel au micrologiciel.
pub fn exit_mark(attempt: usize, step: ExitStep) {
    with_screen(|surface, format| paint_exit_mark(surface, format, attempt, step));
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
    let format = band_format();
    Some(KernelMark {
        first: window.virt + ((stride * mark.y + mark.x) * 4) as u64,
        side: mark.side as u64,
        pitch: (stride * 4) as u64,
        pixel: format.convert(colour),
    })
}

/// Derniers mots d'un chargeur qui s'arrête : `band` en bandeau rouge dans
/// le tampon d'image, d'abord et sans le micrologiciel ; puis `console`
/// comme une [`line`] : dans le mode d'écran de Galet, sur le port série
/// du micrologiciel (le bandeau tient lieu d'écran), sinon sur la console
/// du micrologiciel ; dans les deux cas seulement si aucune sortie des
/// services de démarrage n'a été tentée (voir [`with_out`] et
/// `firmware_alive`). Dans les constructions de test, `console` part aussi
/// sur COM1, par ses ports, et pas une seconde fois par le port série du
/// micrologiciel.
pub fn last_words(band_lines: &[&str], console: fmt::Arguments<'_>) {
    band(band_lines);
    // Rien ne se voit et la machine s'arrête : la console peut servir.
    if !shows_lines() {
        release_screen();
    }
    let text = Text::<256>::of(format_args!("{console}\r\n"));
    #[cfg(feature = "test-build")]
    crate::handoff::com1_write(text.as_bytes());
    if owns_screen() {
        if !cfg!(feature = "test-build") {
            serial_write(&[text.as_bytes()]);
        }
        return;
    }
    with_out(|out| {
        let _ = out.write_fmt(console);
        let _ = out.write_str("\n");
    });
}
