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
    Rect, ScreenNote, Sizes, Survey, TextReason, Theme, Why, arena_bytes, choose_output,
    edid_native, keeps_firmware_mode, kernel_screen, mode_key, pick_head, step_mode, survey,
    survey_unbound,
};
use uefi::boot::{self, OpenProtocolAttributes, OpenProtocolParams, ScopedProtocol, SearchType};
use uefi::proto::ProtocolPointer;
use uefi::proto::console::gop::{
    self, BltOp, BltPixel, BltRegion, EdidActive, EdidDiscovered, GraphicsOutput,
};
use uefi::proto::device_path::DevicePath;
use uefi::{Handle, Identify, Status};
use uefi_raw::protocol::console::{GraphicsOutputModeInformation, GraphicsPixelFormat};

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

impl Panel {
    /// La dalle qui borne le choix : celle que la poignée annonce
    /// elle-même. Un EDID pris ailleurs peut être celui d'un autre écran.
    fn bound(&self) -> Option<(usize, usize)> {
        self.native.filter(|_| !self.borrowed)
    }

    /// Relevé de `modes` pour cette dalle : bornés par elle si elle est
    /// celle de la poignée ; sinon elle n'est qu'un indice (son mode natif
    /// est pris s'il est offert, rien n'est écarté pour elle).
    fn survey(&self, modes: impl Iterator<Item = Candidate>) -> Survey {
        if self.borrowed {
            survey_unbound(modes, self.native)
        } else {
            survey(modes, self.native)
        }
    }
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
            borrowed: false,
        };
    }
    // La console virtuelle du micrologiciel n'a pas d'EDID : celui du
    // premier écran qui en porte un lisible, parmi toutes les poignées qui
    // offrent le protocole (la première peut être une sortie éteinte).
    let elsewhere = || {
        first_native(&EdidActive::GUID, |h| {
            edid_native(open::<EdidActive>(h)?.edid()?)
        })
        .or_else(|| {
            first_native(&EdidDiscovered::GUID, |h| {
                edid_native(open::<EdidDiscovered>(h)?.edid()?)
            })
        })
    };
    let native = own.or_else(elsewhere);
    Panel {
        active,
        discovered,
        native,
        borrowed: own.is_none() && native.is_some(),
    }
}

/// Longueur de la liste des tailles de `boot: gop #N: sizes:` ; la ligne
/// entière tient dans une ligne de la console de Galet, sans coupure.
const SIZES_BYTES: usize = 640;
// 32 octets pour le préfixe « boot: gop #N: sizes: ».
const _: () = assert!(SIZES_BYTES + 32 <= console::LINE_BYTES);

/// Taille native du premier EDID lisible (`native`) des poignées qui
/// offrent le protocole `guid`.
fn first_native(
    guid: &uefi::Guid,
    native: impl Fn(Handle) -> Option<(usize, usize)>,
) -> Option<(usize, usize)> {
    let handles = boot::locate_handle_buffer(SearchType::ByProtocol(guid)).ok()?;
    handles.iter().find_map(|&handle| native(handle))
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
    let survey = panel.survey(modes.iter());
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
    }
    trace!("gop handle {index} of {}", heads.total);
}

/// La description d'un mode (`QueryMode`), lue par les champs nommés de
/// `EFI_GRAPHICS_OUTPUT_MODE_INFORMATION` (spécification UEFI, 12.9 ;
/// `uefi_raw`) et non par l'accesseur `ModeInfo::pixel_format` de la crate
/// `uefi`, qui panique devant un format inconnu, qu'un micrologiciel peut
/// annoncer.
fn raw_info(info: &gop::ModeInfo) -> &GraphicsOutputModeInformation {
    const {
        assert!(size_of::<gop::ModeInfo>() == size_of::<GraphicsOutputModeInformation>());
        assert!(align_of::<gop::ModeInfo>() == align_of::<GraphicsOutputModeInformation>());
    }
    // SAFETY: `ModeInfo` (crate `uefi` 0.42) est `repr(transparent)` sur
    // `GraphicsOutputModeInformation` (crate `uefi_raw` 0.18, la même que
    // la sienne : `Cargo.lock` n'en porte qu'une), structure `repr(C)` de la
    // spécification ; même taille et même alignement (vérifiés à la
    // compilation ci-dessus) ; toute valeur de ses champs, des `u32`, est
    // valide ; la référence rendue garde la durée de vie de `info`.
    unsafe { &*ptr::from_ref(info).cast::<GraphicsOutputModeInformation>() }
}

/// Largeur, hauteur, pas et format d'un mode. Un mode `PixelBitMask` aux
/// masques d'un format direct est ce format ; un format inconnu est pris
/// pour `PixelBltOnly` (aucun tampon d'image n'est demandé).
fn describe(info: &gop::ModeInfo) -> (usize, usize, usize, PixelKind) {
    let info = raw_info(info);
    let masks = info.pixel_information;
    let kind = match info.pixel_format {
        GraphicsPixelFormat::PIXEL_RED_GREEN_BLUE_RESERVED_8_BIT_PER_COLOR => PixelKind::Rgb,
        GraphicsPixelFormat::PIXEL_BLUE_GREEN_RED_RESERVED_8_BIT_PER_COLOR => PixelKind::Bgr,
        GraphicsPixelFormat::PIXEL_BIT_MASK => {
            PixelKind::from_masks(masks.red, masks.green, masks.blue)
        }
        _ => PixelKind::BltOnly,
    };
    (
        info.horizontal_resolution as usize,
        info.vertical_resolution as usize,
        info.pixels_per_scan_line as usize,
        kind,
    )
}

/// Tampon d'image du mode courant : `FrameBufferBase` et
/// `FrameBufferSize`. Avec `selftest-framebuffer-null`, une adresse nulle,
/// comme l'annoncerait un micrologiciel défaillant.
fn framebuffer(gop: &mut GraphicsOutput) -> (*mut u8, usize) {
    let mut framebuffer = gop.frame_buffer();
    let base = if cfg!(feature = "selftest-framebuffer-null") {
        ptr::null_mut()
    } else {
        framebuffer.as_mut_ptr()
    };
    (base, framebuffer.size())
}

/// Mode courant du GOP et adresse de son tampon d'image (0 : aucun). Le
/// tampon d'un mode `PixelBltOnly` n'est jamais demandé : `frame_buffer`
/// de la crate `uefi` paniquerait. Un tampon nul ou non aligné sur 4 octets
/// fait du mode un mode `PixelBltOnly`.
fn mode_of(gop: &mut GraphicsOutput) -> (Mode, u64) {
    let (width, height, stride, kind) = describe(&gop.current_mode_info());
    let kind = if cfg!(feature = "selftest-gfx-blt") {
        PixelKind::BltOnly
    } else {
        kind
    };
    let (base, bytes) = if kind == PixelKind::BltOnly {
        (ptr::null_mut(), 0)
    } else {
        framebuffer(gop)
    };
    // Un tampon d'image nul ou mal aligné n'est jamais écrit : le mode est
    // pris pour `PixelBltOnly` (menu par `Blt`, aucun écran pour le noyau,
    // et `apply` passe au mode suivant), comme partout ailleurs.
    let (kind, framebuffer_bytes, addr) = if base.is_null() || base.align_offset(4) != 0 {
        (PixelKind::BltOnly, 0, 0)
    } else {
        (kind, bytes, base as u64)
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
const WHYS: [Why; 9] = [
    Why::Firmware(Kept::Text),
    Why::Firmware(Kept::NoMode),
    Why::Firmware(Kept::Refused),
    Why::Firmware(Kept::Unusable),
    Why::Panel,
    Why::Largest,
    Why::Fitting,
    Why::Manual,
    Why::Firmware(Kept::Larger),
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

/// Réponse retenue pour un mode demandé déjà en place : `SetMode` n'est
/// pas appelé.
const ALREADY_SET: usize = usize::MAX - 1;
/// Modes essayés au plus avant de garder celui du micrologiciel : le
/// meilleur, puis les suivants si `SetMode` refuse.
const TRIES: usize = 4;
/// Les modes demandés au micrologiciel depuis le dernier choix, dans
/// l'ordre : largeur, hauteur, et ce que `SetMode` en a dit (son code UEFI
/// brut, 0 : accepté, ou [`ALREADY_SET`]).
static ASKS: [[AtomicUsize; 3]; TRIES] = [const { [const { AtomicUsize::new(0) }; 3] }; TRIES];
/// Nombre de modes demandés retenus dans [`ASKS`].
static ASK_COUNT: AtomicUsize = AtomicUsize::new(0);
/// Appels à `SetMode` (`selftest-setmode-refused-once` refuse le premier).
static SET_CALLS: AtomicUsize = AtomicUsize::new(0);

/// Retient un mode demandé et la réponse (les [`TRIES`] premiers).
fn note_ask(width: usize, height: usize, status: usize) {
    let count = ASK_COUNT.load(Ordering::Relaxed);
    if let Some([w, h, s]) = ASKS.get(count) {
        w.store(width, Ordering::Relaxed);
        h.store(height, Ordering::Relaxed);
        s.store(status, Ordering::Relaxed);
        ASK_COUNT.store(count + 1, Ordering::Relaxed);
    }
}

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

/// Choisit le mode d'écran et le pose. La raison est retenue pour la ligne
/// `boot: screen:` ([`screen_choice`]). Un mode choisi à la main dans le
/// menu passe avant celui de `galet_gfx::survey`. Le chargeur ne réduit
/// jamais l'écran : un mode du micrologiciel plus grand que le mode retenu
/// reste (`galet_gfx::keeps_firmware_mode`). Si `SetMode` refuse le mode
/// retenu, ou s'il n'a pas de tampon d'image où écrire, le meilleur des
/// autres est essayé ([`TRIES`] essais), puis le mode du micrologiciel
/// reste ou revient.
fn choose_mode(gop: &mut GraphicsOutput) {
    // Retour au menu après une erreur du chargement : le mode est posé.
    if OWN_MODE.load(Ordering::Relaxed) {
        return;
    }
    let current = describe(&gop.current_mode_info());
    let (width, height, _, kind) = current;
    // Le mode du micrologiciel est celui de la première fois : un système
    // lancé puis revenu a pu en poser un autre, que le mode sûr ne doit pas
    // prendre pour celui du micrologiciel.
    let known = FIRMWARE_KNOWN.load(Ordering::Relaxed);
    if !known {
        FIRMWARE_WIDTH.store(width, Ordering::Relaxed);
        FIRMWARE_HEIGHT.store(height, Ordering::Relaxed);
    }
    // Sans le rang du mode du micrologiciel, pas de retour possible : rien
    // n'est changé. Reconnu à sa taille, son pas et son format (le reste
    // de sa description peut différer d'une lecture à l'autre).
    let firmware = gop
        .modes()
        .take(MAX_MODES)
        .position(|mode| describe(mode.info()) == current);
    if let Some(rank) = firmware.filter(|_| !known) {
        FIRMWARE_RANK.store(rank, Ordering::Relaxed);
        FIRMWARE_KNOWN.store(true, Ordering::Relaxed);
    }
    ASK_COUNT.store(0, Ordering::Relaxed);
    trace!(
        "screen {width}x{height} rank {firmware:?} of {}",
        gop.modes().len()
    );
    if firmware.is_none() {
        set_why(Why::Firmware(Kept::NoMode));
        return;
    }
    let manual = MANUAL_RANK.load(Ordering::Relaxed);
    if manual != usize::MAX {
        if let Err(kept) = apply(gop, manual, Why::Manual) {
            set_why(Why::Firmware(kept));
        }
        return;
    }
    let panel = head().map(panel_of);
    let modes = Modes::of(gop);
    let mut refused = [usize::MAX; TRIES];
    let mut failure = None;
    for slot in 0..TRIES {
        // Un mode déjà refusé ne compte plus.
        let left = modes.iter().enumerate().map(|(rank, mode)| Candidate {
            kind: if refused.contains(&rank) {
                PixelKind::BltOnly
            } else {
                mode.kind
            },
            ..mode
        });
        let pick = match &panel {
            Some(panel) => panel.survey(left).pick,
            None => survey(left, None).pick,
        };
        trace!("screen try {slot}: picked {pick:?}");
        let Some(pick) = pick else {
            break;
        };
        let here = Candidate {
            width,
            height,
            kind,
        };
        if keeps_firmware_mode(here, Some(pick)) {
            failure.get_or_insert(Kept::Larger);
            break;
        }
        // Après un refus, retomber sur le mode du micrologiciel n'est pas
        // un choix : la raison du refus reste dite.
        if failure.is_some() && (pick.width, pick.height) == (width, height) {
            break;
        }
        match apply(gop, pick.rank, pick.why) {
            Ok(()) => return,
            Err(kept) => {
                failure.get_or_insert(kept);
                if let Some(slot) = refused.get_mut(slot) {
                    *slot = pick.rank;
                }
            }
        }
    }
    set_why(Why::Firmware(failure.unwrap_or(Kept::NoMode)));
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
    if wanted == before {
        note_ask(wanted.0, wanted.1, ALREADY_SET);
        // Sur une autre poignée que la première du micrologiciel, rien ne
        // dit que sa console écrit sur cet écran : Galet le tient lui-même,
        // comme un mode qu'il aurait posé (lignes du chargeur dans le
        // tampon d'image, mode remis au besoin), plutôt que d'écrire ses
        // lignes sur un écran et le menu sur un autre.
        if head() != boot::get_handle_for_protocol::<GraphicsOutput>().ok() {
            OWN_MODE.store(true, Ordering::Relaxed);
        }
        set_why(why);
        return Ok(());
    }
    // Curseur éteint tant que la console du micrologiciel est dans son
    // mode : elle n'est plus appelée ensuite.
    console::with_out(|out| {
        let _ = out.enable_cursor(false);
    });
    let call = SET_CALLS.fetch_add(1, Ordering::Relaxed);
    let status = if cfg!(feature = "selftest-setmode-refused")
        || (cfg!(feature = "selftest-setmode-refused-once") && call == 0)
    {
        Status::UNSUPPORTED
    } else {
        gop.set_mode(&asked)
            .map_or_else(|err| err.status(), |()| Status::SUCCESS)
    };
    note_ask(wanted.0, wanted.1, status.0);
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
/// ce qu'il en est ([`screen_note`]).
fn step(gop: &mut GraphicsOutput, forward: bool) {
    // Sans le rang du mode du micrologiciel, le mode sûr ne pourrait plus
    // le remettre : rien n'est changé.
    if !FIRMWARE_KNOWN.load(Ordering::Relaxed) {
        STEP_STATE.store(STEP_IMPOSSIBLE, Ordering::Relaxed);
        return;
    }
    ASK_COUNT.store(0, Ordering::Relaxed);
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

/// Ce que l'habillage du menu dit du mode d'écran : pourquoi il est là,
/// ou ce que le choix manuel (flèches gauche et droite) vient de donner.
fn screen_note() -> ScreenNote {
    match STEP_STATE.load(Ordering::Relaxed) {
        STEP_SET => ScreenNote::Stepped {
            position: STEP_POSITION.load(Ordering::Relaxed),
            total: STEP_TOTAL.load(Ordering::Relaxed),
        },
        STEP_REFUSED => ScreenNote::Refused {
            width: STEP_WIDTH.load(Ordering::Relaxed),
            height: STEP_HEIGHT.load(Ordering::Relaxed),
        },
        STEP_IMPOSSIBLE => ScreenNote::NoOther,
        _ => ScreenNote::Chosen(screen_choice().0),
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
    // La poignée retenue est retrouvée dans la liste lue ici, par sa
    // valeur et non par son rang au choix : `connect_all_controllers` a pu
    // en ajouter depuis.
    let current = head();
    let using = heads
        .handles
        .iter()
        .position(|handle| handle.is_some() && *handle == current);
    // Le plus grand mode offert, tous formats confondus, par les poignées
    // lues ici.
    let mut largest: (usize, usize) = (0, 0);
    match using {
        Some(using) => emit(format_args!(
            "boot: gop: {} handles, using #{using}",
            heads.total
        )),
        None => emit(format_args!(
            "boot: gop: {} handles, using none of them",
            heads.total
        )),
    }
    for (index, handle) in heads.handles.iter().enumerate() {
        let Some(handle) = handle else {
            continue;
        };
        if !full && Some(index) != using {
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
        if let Some((w, h)) = info.survey.largest
            && w.saturating_mul(h) > largest.0.saturating_mul(largest.1)
        {
            largest = (w, h);
        }
        if let Some((width, height)) = info.panel.native.filter(|_| info.panel.borrowed) {
            let _ = write!(
                edid,
                ", panel {width}x{height} read on another handle (a hint, bounds nothing)"
            );
        } else if let Some((width, height)) = info
            .panel
            .native
            .filter(|_| cfg!(feature = "selftest-edid"))
        {
            let _ = write!(edid, ", panel {width}x{height} (selftest)");
        }
        emit(format_args!("boot: gop #{index}: {}", edid.as_str()));
        if full {
            let sizes = Text::<SIZES_BYTES>::of(format_args!("{}", Sizes(info.modes.iter())));
            emit(format_args!(
                "boot: gop #{index}: sizes: {}",
                sizes.as_str()
            ));
        }
        let larger = Text::<256>::of(format_args!(
            "{}",
            Larger {
                modes: info.modes.iter(),
                panel: info.panel.bound(),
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
    // Un écran resté petit parce que rien de plus grand n'est offert : le
    // chargeur n'y peut rien, le réglage du micrologiciel si.
    let now = current_mode().map(|(mode, _)| (mode.width, mode.height));
    let small = |(width, height): (usize, usize)| width.saturating_mul(height) <= 1024 * 768;
    if largest != (0, 0) && small(largest) && now.is_some_and(small) {
        emit(format_args!(
            "boot: gop: nothing above {}x{} is offered: look at the firmware setup \
             (CSM or legacy boot off)",
            largest.0, largest.1
        ));
    }
    let mut mode = Text::<400>::new();
    let asks = ASK_COUNT.load(Ordering::Relaxed);
    if asks == 0 {
        let _ = write!(mode, "none asked");
    }
    for (index, [width, height, status]) in ASKS.iter().take(asks).enumerate() {
        let (width, height) = (
            width.load(Ordering::Relaxed),
            height.load(Ordering::Relaxed),
        );
        if index > 0 {
            let _ = write!(mode, "; ");
        }
        let _ = match status.load(Ordering::Relaxed) {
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
    }
    if let Some((width, height)) = now {
        let _ = write!(mode, ", now {width}x{height}");
    }
    let firmware = (
        FIRMWARE_WIDTH.load(Ordering::Relaxed),
        FIRMWARE_HEIGHT.load(Ordering::Relaxed),
    );
    if firmware != (0, 0) {
        let _ = write!(mode, ", firmware started in {}x{}", firmware.0, firmware.1);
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
/// C'est aussi le mode sûr : Échap dans le menu y ramène. La raison du mode
/// ne devient « menu texte, mode sûr » que si un mode a été remis ; sans
/// mode de Galet, l'écran est resté dans celui du micrologiciel pour la
/// raison déjà retenue (refus de `SetMode`, mode plus grand…). Si `SetMode`
/// refuse le retour, le mode de Galet reste en place, et dit.
pub fn restore_firmware_mode() {
    console::release_screen();
    if !OWN_MODE.load(Ordering::Relaxed) {
        return;
    }
    let restored =
        open_gop().is_some_and(|mut gop| set_rank(&mut gop, FIRMWARE_RANK.load(Ordering::Relaxed)));
    trace!("screen firmware mode set again: {restored}");
    if restored {
        OWN_MODE.store(false, Ordering::Relaxed);
        set_why(Why::Firmware(Kept::Text));
    }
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
        let (base, bytes) = framebuffer(self.gop);
        if base.is_null() || base.align_offset(4) != 0 {
            return Err(());
        }
        let pixels = bytes / 4;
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
