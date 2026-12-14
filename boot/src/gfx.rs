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

use alloc::vec::Vec;
use core::ffi::c_void;
use core::fmt::{self, Write};
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, AtomicUsize, Ordering};

use crate::console::{self, Text};
use crate::heap;
use crate::trace::trace;
use galet_bootmenu::{Event, RawKey};
use galet_gfx::{
    Action, Candidate, GfxMenu, GopFormat, Head, Kept, Larger, MAX_MODES, Mode, Output, PixelKind,
    Rect, Surface, Survey, TextReason, Theme, Why, arena_bytes, choose_output, console_line,
    edid_native, kernel_screen, mode_key, pick_head, step_mode, survey,
};
use uefi::boot::{self, OpenProtocolAttributes, OpenProtocolParams, ScopedProtocol, SearchType};
use uefi::proto::ProtocolPointer;
use uefi::proto::console::gop::{
    self, BltOp, BltPixel, BltRegion, EdidActive, EdidDiscovered, GraphicsOutput,
};
use uefi::proto::device_path::DevicePath;
use uefi::{Handle, Status};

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
    // Le menu texte s'écrit par la console du micrologiciel, dans son mode ;
    // la raison du repli est retenue pour les lignes `boot: menu`.
    if let Outcome::Text(reason, _) = outcome {
        let code = TEXTS.iter().position(|text| *text == reason);
        MENU_TEXT.store(
            code.and_then(|code| u8::try_from(code + 1).ok())
                .unwrap_or(0),
            Ordering::Relaxed,
        );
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
        return Outcome::Text(TextReason::NoGop, None);
    };
    choose_mode(&mut gop);
    let (mut default, mut seconds) = (default, seconds);
    loop {
        match menu_in_mode(&mut gop, labels, default, seconds) {
            End::Done(outcome) => return outcome,
            End::Step { forward, selected } => {
                step(&mut gop, forward);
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
    let text = |reason| End::Done(Outcome::Text(reason, None));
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
    if !heap::install(bytes) {
        return text(TextReason::NoArena);
    }
    trace!("output {output:?} arena {bytes} bytes theme {THEME:?}");
    let end = session(gop, &mode, output, labels, default, seconds);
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
    end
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

/// Poignées GOP lues au plus : un micrologiciel en a d'ordinaire deux ou
/// trois (la console virtuelle, et une par sortie matérielle).
const MAX_HEADS: usize = 8;

/// Les poignées qui portent un GOP, dans l'ordre du micrologiciel.
struct Heads {
    handles: [Option<Handle>; MAX_HEADS],
    /// Nombre de poignées du micrologiciel (peut dépasser [`MAX_HEADS`]).
    total: usize,
}

/// Toutes les poignées GOP du micrologiciel.
fn heads() -> Heads {
    let mut handles = [None; MAX_HEADS];
    let mut total = 0;
    if let Ok(found) = boot::locate_handle_buffer(SearchType::from_proto::<GraphicsOutput>()) {
        total = found.len();
        for (slot, handle) in handles.iter_mut().zip(found.iter()) {
            *slot = Some(*handle);
        }
    }
    Heads { handles, total }
}

/// Poignée GOP retenue ([`choose_head`]) ; nulle : pas encore choisie.
static HEAD: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
/// Son rang parmi les poignées GOP.
static HEAD_INDEX: AtomicUsize = AtomicUsize::new(0);

/// La poignée GOP retenue ; avant le choix, la première du micrologiciel.
fn head() -> Option<Handle> {
    // SAFETY: le pointeur, s'il n'est pas nul, est celui d'une poignée
    // rendue par `LocateHandleBuffer` (`choose_head`) ; une poignée
    // détruite depuis est refusée par `OpenProtocol`, qui la cherche dans
    // la base du micrologiciel sans la déréférencer.
    unsafe { Handle::from_ptr(HEAD.load(Ordering::Relaxed)) }
        .or_else(|| boot::get_handle_for_protocol::<GraphicsOutput>().ok())
}

/// Le GOP retenu, ouvert sans exclusivité (la console texte du
/// micrologiciel garde le sien).
fn open_gop() -> Option<ScopedProtocol<GraphicsOutput>> {
    open(head()?)
}

/// Les modes d'un GOP, dans son ordre ([`MAX_MODES`] au plus).
struct Modes {
    list: [Candidate; MAX_MODES],
    len: usize,
}

impl Modes {
    fn of(gop: &GraphicsOutput) -> Self {
        let mut list = [Candidate {
            width: 0,
            height: 0,
            kind: PixelKind::BltOnly,
        }; MAX_MODES];
        let mut len = 0;
        for (slot, mode) in list.iter_mut().zip(gop.modes()) {
            let (width, height, _, kind) = describe(mode.info());
            *slot = Candidate {
                width,
                height,
                kind,
            };
            len += 1;
        }
        Self { list, len }
    }

    fn iter(&self) -> impl Iterator<Item = Candidate> + Clone + '_ {
        self.list.iter().take(self.len).copied()
    }
}

/// Ce qu'un protocole EDID d'une poignée donne.
#[derive(Clone, Copy)]
enum Edid {
    /// La poignée ne porte pas le protocole.
    Absent,
    /// Protocole présent, bloc de tant d'octets refusé (`edid_native`).
    Unreadable(usize),
    /// Résolution native lue.
    Native(usize, usize),
}

impl Edid {
    fn of(bytes: Option<&[u8]>) -> Self {
        let bytes = bytes.unwrap_or_default();
        edid_native(bytes).map_or(Self::Unreadable(bytes.len()), |(w, h)| Self::Native(w, h))
    }

    const fn native(self) -> Option<(usize, usize)> {
        match self {
            Self::Native(width, height) => Some((width, height)),
            Self::Absent | Self::Unreadable(_) => None,
        }
    }
}

impl fmt::Display for Edid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Absent => f.write_str("none"),
            Self::Unreadable(bytes) => write!(f, "unreadable ({bytes} bytes)"),
            Self::Native(width, height) => write!(f, "{width}x{height}"),
        }
    }
}

/// La dalle d'une poignée GOP : ses deux EDID, et la résolution native
/// retenue pour le choix du mode.
#[derive(Clone, Copy)]
struct Panel {
    active: Edid,
    discovered: Edid,
    /// EDID actif, sinon EDID découvert, de la poignée ; à défaut ceux de
    /// la première poignée qui en porte un (`borrowed`).
    native: Option<(usize, usize)>,
    borrowed: bool,
}

/// La dalle de la poignée GOP `handle`.
fn panel_of(handle: Handle) -> Panel {
    let active = open::<EdidActive>(handle).map_or(Edid::Absent, |p| Edid::of(p.edid()));
    let discovered = open::<EdidDiscovered>(handle).map_or(Edid::Absent, |p| Edid::of(p.edid()));
    let own = active.native().or(discovered.native());
    if cfg!(feature = "selftest-edid") {
        return Panel {
            active,
            discovered,
            native: edid_native(&SELFTEST_EDID),
            borrowed: true,
        };
    }
    // La console virtuelle du micrologiciel n'a pas d'EDID : celui du
    // premier écran qui en porte un.
    let elsewhere = || {
        let active = boot::get_handle_for_protocol::<EdidActive>().ok();
        let discovered = boot::get_handle_for_protocol::<EdidDiscovered>().ok();
        active
            .and_then(|h| edid_native(open::<EdidActive>(h)?.edid()?))
            .or_else(|| discovered.and_then(|h| edid_native(open::<EdidDiscovered>(h)?.edid()?)))
    };
    let native = own.or_else(elsewhere);
    Panel {
        active,
        discovered,
        native,
        borrowed: own.is_none() && native.is_some(),
    }
}

/// Ce qu'une poignée GOP offre.
struct HeadInfo {
    /// Vrai avec un chemin de périphérique : une sortie matérielle.
    physical: bool,
    panel: Panel,
    /// Taille du mode courant.
    now: (usize, usize),
    modes: Modes,
    survey: Survey,
}

/// Relevé de la poignée GOP `handle` ; `None` si son GOP ne s'ouvre pas.
fn inspect(handle: Handle) -> Option<HeadInfo> {
    let gop = open::<GraphicsOutput>(handle)?;
    let (width, height, ..) = describe(&gop.current_mode_info());
    let modes = Modes::of(&gop);
    let panel = panel_of(handle);
    let survey = survey(modes.iter(), panel.native);
    Some(HeadInfo {
        physical: open::<DevicePath>(handle).is_some(),
        panel,
        now: (width, height),
        modes,
        survey,
    })
}

/// Choisit, une fois, la poignée GOP parmi toutes celles du micrologiciel
/// (`galet_gfx::pick_head`) : la première n'est pas toujours la bonne (ce
/// peut être la console virtuelle, qui n'offre que son mode). Sans aucune
/// poignée au mode utilisable, la première reste.
fn choose_head() {
    if !HEAD.load(Ordering::Relaxed).is_null() {
        return;
    }
    let heads = heads();
    let picked = pick_head(heads.handles.iter().map(|handle| {
        let info = handle.and_then(inspect);
        Head {
            pick: info.as_ref().and_then(|info| info.survey.pick),
            physical: info.is_some_and(|info| info.physical),
        }
    }));
    let index = picked.unwrap_or(0);
    if let Some(Some(handle)) = heads.handles.get(index) {
        HEAD.store(handle.as_ptr(), Ordering::Relaxed);
        HEAD_INDEX.store(index, Ordering::Relaxed);
    }
    trace!("gop handle {index} of {}", heads.total);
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
const WHYS: [Why; 8] = [
    Why::Firmware(Kept::Text),
    Why::Firmware(Kept::NoMode),
    Why::Firmware(Kept::Refused),
    Why::Firmware(Kept::Unusable),
    Why::Panel,
    Why::Largest,
    Why::Fitting,
    Why::Manual,
];

/// Raisons du menu texte, dans l'ordre de leur code ([`MENU_TEXT`]).
const TEXTS: [TextReason; 8] = [
    TextReason::NoGop,
    TextReason::BitMask,
    TextReason::TooSmall,
    TextReason::TooLarge,
    TextReason::NoArena,
    TextReason::NoMemory,
    TextReason::Failed,
    TextReason::Console,
];

/// Raison du dernier repli du menu graphique en texte (rang dans [`TEXTS`]
/// plus un) ; 0 : aucun repli.
static MENU_TEXT: AtomicU8 = AtomicU8::new(0);

/// Raison du dernier repli du menu graphique en texte.
fn menu_text() -> Option<TextReason> {
    let code = usize::from(MENU_TEXT.load(Ordering::Relaxed));
    TEXTS.get(code.checked_sub(1)?).copied()
}

/// [`SET_STATUS`] : aucun mode demandé.
const NOT_ASKED: usize = usize::MAX;
/// [`SET_STATUS`] : mode demandé déjà en place, `SetMode` non appelé.
const ALREADY_SET: usize = usize::MAX - 1;
/// Taille du dernier mode demandé au micrologiciel.
static ASKED_WIDTH: AtomicUsize = AtomicUsize::new(0);
static ASKED_HEIGHT: AtomicUsize = AtomicUsize::new(0);
/// Ce que `SetMode` en a dit : son code UEFI brut (0 : accepté), ou
/// [`NOT_ASKED`], [`ALREADY_SET`].
static SET_STATUS: AtomicUsize = AtomicUsize::new(NOT_ASKED);

/// Rang du mode choisi à la main dans le menu ; `usize::MAX` : aucun.
static MANUAL_RANK: AtomicUsize = AtomicUsize::new(usize::MAX);
/// Vrai quand le rang du mode du micrologiciel est connu ([`FIRMWARE_RANK`]).
static FIRMWARE_KNOWN: AtomicBool = AtomicBool::new(false);
/// Choix manuel : rien encore, mode posé, mode refusé, choix impossible.
static STEP_STATE: AtomicU8 = AtomicU8::new(STEP_NONE);
const STEP_NONE: u8 = 0;
const STEP_SET: u8 = 1;
const STEP_REFUSED: u8 = 2;
const STEP_IMPOSSIBLE: u8 = 3;
/// Dernier mode essayé à la main : taille, place et nombre de tailles.
static STEP_WIDTH: AtomicUsize = AtomicUsize::new(0);
static STEP_HEIGHT: AtomicUsize = AtomicUsize::new(0);
static STEP_POSITION: AtomicUsize = AtomicUsize::new(0);
static STEP_TOTAL: AtomicUsize = AtomicUsize::new(0);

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

/// Pose le mode `rank` (rang parmi les modes du GOP) ; faux s'il n'existe
/// plus ou si `SetMode` le refuse.
fn set_rank(gop: &mut GraphicsOutput, rank: usize) -> bool {
    let mode = gop.modes().take(MAX_MODES).nth(rank);
    mode.is_some_and(|mode| gop.set_mode(&mode).is_ok())
}

/// Choisit le mode d'écran et le pose ; un refus, ou un mode sans tampon
/// d'image où écrire, laisse (ou remet) celui du micrologiciel. La raison
/// est retenue pour la ligne `boot: screen:` ([`screen_choice`]). Un mode
/// choisi à la main dans le menu passe avant celui de `galet_gfx::survey`.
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
    if let Some(rank) = firmware {
        FIRMWARE_RANK.store(rank, Ordering::Relaxed);
        FIRMWARE_WIDTH.store(width, Ordering::Relaxed);
        FIRMWARE_HEIGHT.store(height, Ordering::Relaxed);
        FIRMWARE_KNOWN.store(true, Ordering::Relaxed);
    }
    let panel = head().and_then(|handle| panel_of(handle).native);
    let picked = match MANUAL_RANK.load(Ordering::Relaxed) {
        usize::MAX => survey(Modes::of(gop).iter(), panel)
            .pick
            .map(|pick| (pick.rank, pick.why)),
        rank => Some((rank, Why::Manual)),
    };
    trace!(
        "screen {width}x{height} rank {firmware:?} of {}, panel {panel:?}, picked {picked:?}",
        gop.modes().len()
    );
    let (Some(_), Some((rank, why))) = (firmware, picked) else {
        set_why(Why::Firmware(Kept::NoMode));
        return;
    };
    if let Err(kept) = apply(gop, rank, why) {
        set_why(Why::Firmware(kept));
    }
}

/// Pose le mode `rank` pour la raison `why` ; ce qui est demandé et ce que
/// `SetMode` répond est retenu pour les lignes `boot: mode` ([`report`]).
/// Un refus, ou un mode sans tampon d'image où écrire, remet le mode
/// d'avant et rend la raison de l'échec.
fn apply(gop: &mut GraphicsOutput, rank: usize, why: Why) -> Result<(), Kept> {
    let before = describe(&gop.current_mode_info());
    let previous = gop
        .modes()
        .take(MAX_MODES)
        .position(|mode| describe(mode.info()) == before);
    let Some(asked) = gop.modes().take(MAX_MODES).nth(rank) else {
        return Err(Kept::NoMode);
    };
    let wanted = describe(asked.info());
    ASKED_WIDTH.store(wanted.0, Ordering::Relaxed);
    ASKED_HEIGHT.store(wanted.1, Ordering::Relaxed);
    if wanted == before {
        SET_STATUS.store(ALREADY_SET, Ordering::Relaxed);
        set_why(why);
        return Ok(());
    }
    // Curseur éteint tant que la console du micrologiciel est dans son
    // mode : elle n'est plus appelée ensuite.
    console::with_out(|out| {
        let _ = out.enable_cursor(false);
    });
    let status = if cfg!(feature = "selftest-setmode-refused") {
        Status::UNSUPPORTED
    } else {
        gop.set_mode(&asked)
            .map_or_else(|err| err.status(), |()| Status::SUCCESS)
    };
    SET_STATUS.store(status.0, Ordering::Relaxed);
    let back = |gop: &mut GraphicsOutput| {
        if let Some(previous) = previous {
            set_rank(gop, previous);
        }
    };
    if status != Status::SUCCESS {
        trace!("screen SetMode refused");
        // Un mode laissé à moitié posé par le refus : celui d'avant.
        if describe(&gop.current_mode_info()) != before {
            back(gop);
        }
        return Err(Kept::Refused);
    }
    let (mode, addr) = mode_of(gop);
    if addr == 0 || kernel_screen(&mode).is_err() {
        trace!("screen mode unusable, firmware mode set again");
        back(gop);
        return Err(Kept::Unusable);
    }
    OWN_MODE.store(true, Ordering::Relaxed);
    set_why(why);
    Ok(())
}

/// Choix manuel : pose le mode suivant (`forward`) ou précédent parmi les
/// tailles offertes (`galet_gfx::step_mode`), à partir du dernier essayé.
/// Un mode refusé laisse l'écran comme il était ; le bandeau du menu dit
/// ce qu'il en est ([`step_text`]).
fn step(gop: &mut GraphicsOutput, forward: bool) {
    // Sans le rang du mode du micrologiciel, le mode sûr ne pourrait plus
    // le remettre : rien n'est changé.
    if !FIRMWARE_KNOWN.load(Ordering::Relaxed) {
        STEP_STATE.store(STEP_IMPOSSIBLE, Ordering::Relaxed);
        return;
    }
    let (width, height, ..) = describe(&gop.current_mode_info());
    let from = match STEP_STATE.load(Ordering::Relaxed) {
        STEP_SET | STEP_REFUSED => (
            STEP_WIDTH.load(Ordering::Relaxed),
            STEP_HEIGHT.load(Ordering::Relaxed),
        ),
        _ => (width, height),
    };
    let Some(next) = step_mode(Modes::of(gop).iter(), from, forward) else {
        STEP_STATE.store(STEP_IMPOSSIBLE, Ordering::Relaxed);
        return;
    };
    STEP_WIDTH.store(next.width, Ordering::Relaxed);
    STEP_HEIGHT.store(next.height, Ordering::Relaxed);
    STEP_POSITION.store(next.position, Ordering::Relaxed);
    STEP_TOTAL.store(next.total, Ordering::Relaxed);
    let set = apply(gop, next.rank, Why::Manual).is_ok();
    trace!(
        "step to {}x{} ({} of {}): {set}",
        next.width, next.height, next.position, next.total
    );
    if set {
        MANUAL_RANK.store(next.rank, Ordering::Relaxed);
    }
    STEP_STATE.store(if set { STEP_SET } else { STEP_REFUSED }, Ordering::Relaxed);
}

/// Bandeau du choix manuel, en haut du menu graphique ; vide tant que les
/// flèches gauche et droite n'ont pas servi.
fn step_text() -> Text<192> {
    let (width, height) = (
        STEP_WIDTH.load(Ordering::Relaxed),
        STEP_HEIGHT.load(Ordering::Relaxed),
    );
    let (position, total) = (
        STEP_POSITION.load(Ordering::Relaxed),
        STEP_TOTAL.load(Ordering::Relaxed),
    );
    const KEYS: &str = "gauche, droite : autre mode";
    match STEP_STATE.load(Ordering::Relaxed) {
        STEP_SET => Text::of(format_args!(
            "\u{c9}cran {position}/{total} : {width} \u{d7} {height} \u{2014} {KEYS} ; Entr\u{e9}e : d\u{e9}marrer"
        )),
        STEP_REFUSED => Text::of(format_args!(
            "\u{c9}cran {position}/{total} : {width} \u{d7} {height} refus\u{e9} par le micrologiciel, \u{e9}cran inchang\u{e9} \u{2014} {KEYS}"
        )),
        STEP_IMPOSSIBLE => Text::of(format_args!(
            "\u{c9}cran : aucun autre mode \u{e0} proposer"
        )),
        _ => Text::new(),
    }
}

/// Ce que Galet a vu des écrans et ce qu'il en a fait, en lignes `boot:` :
/// les poignées GOP et celle qui est retenue, ses modes (nombre, le plus
/// grand, ce qui est écarté et pourquoi), son EDID, le mode demandé, la
/// réponse de `SetMode`, le mode où l'écran se trouve, et le menu montré.
/// `full` : toutes les poignées (démarrage de diagnostic), sinon la seule
/// retenue. Rien n'est écrit sans aucun GOP.
pub fn report(full: bool, mut emit: impl FnMut(fmt::Arguments<'_>)) {
    let heads = heads();
    if heads.total == 0 {
        return;
    }
    let using = HEAD_INDEX.load(Ordering::Relaxed);
    emit(format_args!(
        "boot: gop: {} handles, using #{using}",
        heads.total
    ));
    for (index, handle) in heads.handles.iter().enumerate() {
        let Some(handle) = handle else {
            continue;
        };
        if !full && index != using {
            continue;
        }
        let Some(info) = inspect(*handle) else {
            emit(format_args!("boot: gop #{index}: cannot be opened"));
            continue;
        };
        let kind = if info.physical {
            "device"
        } else {
            "no device path"
        };
        let (width, height) = info.now;
        emit(format_args!(
            "boot: gop #{index}: {kind}, now {width}x{height}, {}",
            info.survey
        ));
        let mut edid = Text::<128>::of(format_args!(
            "edid active {}, discovered {}",
            info.panel.active, info.panel.discovered
        ));
        if let Some((width, height)) = info.panel.native.filter(|_| info.panel.borrowed) {
            let _ = write!(edid, ", panel {width}x{height} taken from another handle");
        }
        emit(format_args!("boot: gop #{index}: {}", edid.as_str()));
        let larger = Text::<256>::of(format_args!(
            "{}",
            Larger {
                modes: info.modes.iter(),
                panel: info.panel.native,
                kept_area: info
                    .survey
                    .pick
                    .map_or(0, |pick| pick.width.saturating_mul(pick.height)),
            }
        ));
        if !larger.as_str().is_empty() {
            emit(format_args!(
                "boot: gop #{index}: larger modes skipped: {}",
                larger.as_str()
            ));
        }
    }
    if full && heads.total > MAX_HEADS {
        emit(format_args!(
            "boot: gop: {} more handles not read",
            heads.total - MAX_HEADS
        ));
    }
    let mut mode = Text::<160>::new();
    let (width, height) = (
        ASKED_WIDTH.load(Ordering::Relaxed),
        ASKED_HEIGHT.load(Ordering::Relaxed),
    );
    let _ = match SET_STATUS.load(Ordering::Relaxed) {
        NOT_ASKED => write!(mode, "none asked"),
        ALREADY_SET => write!(
            mode,
            "asked {width}x{height}, already set, SetMode not called"
        ),
        0 => write!(mode, "asked {width}x{height}, SetMode ok"),
        status => write!(
            mode,
            "asked {width}x{height}, SetMode refused (status {status:#x})"
        ),
    };
    if let Some((now, _)) = current_mode() {
        let _ = write!(mode, ", now {}x{}", now.width, now.height);
    }
    emit(format_args!("boot: mode: {}", mode.as_str()));
    match menu_text() {
        Some(reason) => emit(format_args!("boot: menu: text ({})", reason.as_str())),
        None => emit(format_args!("boot: menu: graphical")),
    }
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
    // Menu graphique manqué faute de mémoire : le mode retenu n'y est pour
    // rien, Silex le reçoit quand même.
    if !OWN_MODE.load(Ordering::Relaxed)
        && matches!(
            menu_text(),
            Some(TextReason::NoArena | TextReason::NoMemory)
        )
        && let Some(mut gop) = open_gop()
    {
        choose_mode(&mut gop);
    }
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
) -> End {
    let text = |reason, selected| End::Done(Outcome::Text(reason, selected));
    // Mémoire refusée au tampon arrière (`BootError::Memory` de
    // `jaspe-boot`) ou autre refus : le menu texte prend la suite.
    let mut menu = match GfxMenu::new(labels, default, seconds, mode.width, mode.height, THEME) {
        Ok(menu) => menu,
        Err(error) => return text(TextReason::of_boot_error(&error), None),
    };
    let mut blt = Vec::new();
    if output == Output::Blt {
        let pixels = mode.width.saturating_mul(mode.height);
        if blt.try_reserve_exact(pixels).is_err() {
            return text(TextReason::NoArena, menu.selected());
        }
        blt.resize(pixels, 0);
    }
    let step = step_text();
    let mut screen = Screen {
        gop,
        mode,
        output,
        blt,
        frames: 0,
        banner: step.as_str(),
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
        return text(TextReason::Failed, menu.selected());
    }
    if cfg!(feature = "test-build") {
        report_first_frame(start);
    }
    loop {
        let event = crate::menu::next_event();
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
                return text(TextReason::Console, menu.selected());
            }
            Ok(None) => {}
            Err(_) => return text(TextReason::Failed, menu.selected()),
        }
        if screen.draw(&mut menu).is_err() {
            return text(TextReason::Failed, menu.selected());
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
struct Screen<'g, 'm, 't> {
    gop: &'g mut GraphicsOutput,
    mode: &'m Mode,
    output: Output,
    /// Tampon posé par `Blt` (vide pour le tampon d'image).
    blt: Vec<u32>,
    frames: u32,
    /// Bandeau du choix manuel du mode, écrit en haut du menu (vide :
    /// aucun) ; seulement dans le tampon d'image.
    banner: &'t str,
}

impl Screen<'_, '_, '_> {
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
        let rect = menu.render(out, self.mode.stride, format).map_err(|_| ())?;
        // Le bandeau du choix manuel, par-dessus ce que le menu vient de
        // recopier.
        if !self.banner.is_empty()
            && !rect.is_empty()
            && let Some(mut surface) =
                Surface::new(out, self.mode.stride, self.mode.width, self.mode.height)
        {
            console_line(&mut surface, format, 0, self.banner);
        }
        Ok(rect)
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
