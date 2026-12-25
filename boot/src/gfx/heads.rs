//! Poignées GOP, modes, EDID et tampon d'image : ce que le micrologiciel
//! offre, lu sans rien changer.

// Les types, statiques et imports du menu graphique, partagés entre ses
// modules.
use super::*;

/// Ouvre le protocole `P` de `handle` sans exclusivité.
pub(super) fn open<P: ProtocolPointer + ?Sized>(handle: Handle) -> Option<ScopedProtocol<P>> {
    crate::shared::open::<P>(handle).ok()
}

/// Poignées GOP lues au plus : un micrologiciel en a d'ordinaire deux ou
/// trois (la console virtuelle, et une par sortie matérielle).
pub(super) const MAX_HEADS: usize = 8;

/// Les poignées qui portent un GOP, dans l'ordre du micrologiciel.
pub(super) struct Heads {
    pub(super) handles: [Option<Handle>; MAX_HEADS],
    /// Nombre de poignées du micrologiciel (peut dépasser [`MAX_HEADS`]).
    pub(super) total: usize,
}

/// Toutes les poignées GOP du micrologiciel.
pub(super) fn heads() -> Heads {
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
pub(super) static HEAD: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());

/// La poignée GOP retenue ; avant le choix, la première du micrologiciel.
pub(super) fn head() -> Option<Handle> {
    // SAFETY: le pointeur, s'il n'est pas nul, est celui d'une poignée
    // rendue par `LocateHandleBuffer` (`choose_head`) ; une poignée
    // détruite depuis est refusée par `OpenProtocol`, qui la cherche dans
    // la base du micrologiciel sans la déréférencer.
    unsafe { Handle::from_ptr(HEAD.load(Ordering::Relaxed)) }
        .or_else(|| boot::get_handle_for_protocol::<GraphicsOutput>().ok())
}

/// Le GOP retenu, ouvert sans exclusivité (la console texte du
/// micrologiciel garde le sien).
pub(super) fn open_gop() -> Option<ScopedProtocol<GraphicsOutput>> {
    open(head()?)
}

/// Ce qu'un protocole EDID d'une poignée donne.
#[derive(Clone, Copy)]
pub(super) enum Edid {
    /// La poignée ne porte pas le protocole.
    Absent,
    /// Protocole présent, bloc de tant d'octets refusé (`edid_native`).
    Unreadable(usize),
    /// Résolution native lue.
    Native(usize, usize),
}

impl Edid {
    pub(super) fn of(bytes: Option<&[u8]>) -> Self {
        let bytes = bytes.unwrap_or_default();
        edid_native(bytes).map_or(Self::Unreadable(bytes.len()), |(w, h)| Self::Native(w, h))
    }

    pub(super) const fn native(self) -> Option<(usize, usize)> {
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
pub(super) struct Panel {
    pub(super) active: Edid,
    pub(super) discovered: Edid,
    /// EDID actif, sinon EDID découvert, de la poignée ; à défaut ceux de
    /// la première poignée qui en porte un (`borrowed`).
    pub(super) native: Option<(usize, usize)>,
    pub(super) borrowed: bool,
}

impl Panel {
    /// La dalle qui borne le choix : celle que la poignée annonce
    /// elle-même. Un EDID pris ailleurs peut être celui d'un autre écran.
    pub(super) fn bound(&self) -> Option<(usize, usize)> {
        self.native.filter(|_| !self.borrowed)
    }

    /// Ce qu'elle dit au choix : elle le borne si elle est celle de la
    /// poignée ; sinon elle n'est qu'un indice (son mode natif est pris
    /// s'il est offert, rien n'est écarté pour elle).
    pub(super) const fn hint(&self) -> galet_gfx::Panel {
        galet_gfx::Panel {
            native: self.native,
            bounds: !self.borrowed,
        }
    }
}

/// La dalle de la poignée GOP `handle`.
pub(super) fn panel_of(handle: Handle) -> Panel {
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
pub(super) const SIZES_BYTES: usize = 640;
// 32 octets pour le préfixe « boot: gop #N: sizes: ».
const _: () = assert!(SIZES_BYTES + 32 <= console::LINE_BYTES);

/// Taille native du premier EDID lisible (`native`) des poignées qui
/// offrent le protocole `guid`.
pub(super) fn first_native(
    guid: &uefi::Guid,
    native: impl Fn(Handle) -> Option<(usize, usize)>,
) -> Option<(usize, usize)> {
    let handles = boot::locate_handle_buffer(SearchType::ByProtocol(guid)).ok()?;
    handles.iter().find_map(|&handle| native(handle))
}

/// Ce qu'une poignée GOP offre.
pub(super) struct HeadInfo {
    /// Vrai avec un chemin de périphérique : une sortie matérielle.
    pub(super) physical: bool,
    pub(super) panel: Panel,
    /// Taille du mode courant.
    pub(super) now: (usize, usize),
    pub(super) modes: Modes,
    pub(super) survey: Survey,
}

/// Relevé de la poignée GOP `handle` ; `None` si son GOP ne s'ouvre pas.
pub(super) fn inspect(handle: Handle) -> Option<HeadInfo> {
    let gop = open::<GraphicsOutput>(handle)?;
    let (width, height, ..) = current_shape(&gop);
    let modes = read_modes(&gop);
    let panel = panel_of(handle);
    let survey = panel.hint().survey(modes.as_slice().iter().copied());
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
pub(super) fn choose_head() {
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

/// Le protocole brut d'un GOP : la crate `uefi` ne donne ni les numéros des
/// modes, ni leur description sans paniquer devant un format inconnu
/// (`ModeInfo::pixel_format`, `frame_buffer`), et sa liste se rappelle
/// elle-même à chaque `QueryMode` manqué, sans borne.
fn raw(gop: &GraphicsOutput) -> &GraphicsOutputProtocol {
    // SAFETY: `GraphicsOutput` (crate `uefi` 0.42) est `repr(transparent)`
    // sur `GraphicsOutputProtocol` (`uefi_raw` 0.18, la même que la sienne :
    // `Cargo.lock` n'en porte qu'une) ; la référence rendue ne dépasse pas
    // l'emprunt de `gop`.
    unsafe { &*ptr::from_ref(gop).cast::<GraphicsOutputProtocol>() }
}

/// L'état annoncé par le GOP (`Mode`) ; `None` : pointeur nul.
fn raw_state(gop: &GraphicsOutput) -> Option<GraphicsOutputProtocolMode> {
    // SAFETY: `Mode`, s'il n'est pas nul (vérifié par `as_ref`), est tenu
    // valide par le micrologiciel tant que le protocole existe ; ses champs
    // sont des entiers et un pointeur, valides quelle que soit leur valeur ;
    // il est copié, aucune référence n'en reste.
    unsafe { raw(gop).mode.as_ref() }.copied()
}

/// Nombre de modes et numéro du mode courant annoncés par le GOP
/// (`Mode->MaxMode`, `Mode->Mode`).
pub(super) fn mode_numbers(gop: &GraphicsOutput) -> (u32, u32) {
    raw_state(gop).map_or((0, 0), |state| (state.max_mode, state.mode))
}

/// Description du mode courant (`Mode->Info`) ; un mode vide, sans tampon,
/// si le micrologiciel n'en donne pas.
pub(super) fn current_shape(gop: &GraphicsOutput) -> (usize, usize, usize, PixelKind) {
    let info = raw_state(gop).and_then(|state| {
        // SAFETY: `Info`, s'il n'est pas nul (vérifié par `as_ref`), est
        // tenu valide par le micrologiciel tant que le protocole existe ;
        // que des `u32`, valides quelle que soit leur valeur ; copié.
        unsafe { state.info.as_ref() }.copied()
    });
    info.map_or((0, 0, 0, PixelKind::BltOnly), |info| describe(&info))
}

/// Description du mode de numéro `number` (`QueryMode`) ; `None` : refusée,
/// absente ou trop courte.
fn query(gop: &GraphicsOutput, number: u32) -> Option<GraphicsOutputModeInformation> {
    let gop = raw(gop);
    let (mut bytes, mut info) = (0, ptr::null_mut());
    // SAFETY: protocole ouvert ; les deux derniers arguments désignent des
    // variables locales où le micrologiciel écrit.
    let status = unsafe { (gop.query_mode)(gop, number, &raw mut bytes, &raw mut info) };
    let buffer = ptr::NonNull::new(info).filter(|_| status == Status::SUCCESS)?;
    let long_enough = bytes >= size_of::<GraphicsOutputModeInformation>();
    // SAFETY: tampon non nul rendu par `QueryMode`, d'au moins la taille
    // lue (vérifiée) ; lu sans supposer son alignement.
    let info = long_enough.then(|| unsafe { buffer.as_ptr().read_unaligned() });
    // SAFETY: tampon alloué par `QueryMode` avec `AllocatePool`, que la
    // spécification fait rendre par l'appelant ; plus rien ne le désigne.
    let _ = unsafe { boot::free_pool(buffer.cast()) };
    info
}

/// Les modes d'un GOP, dans son ordre ([`MAX_MODES`] au plus).
pub(super) fn read_modes(gop: &GraphicsOutput) -> Modes {
    Modes::read(mode_numbers(gop).0, |number| {
        let (width, height, _, kind) = describe(&query(gop, number)?);
        Some(Candidate {
            width,
            height,
            kind,
        })
    })
}

/// Vrai si le mode courant est décrit à l'identique par la liste.
pub(super) fn listed_alike(gop: &GraphicsOutput, modes: &Modes) -> bool {
    let current = current_shape(gop);
    (0..modes.as_slice().len())
        .filter_map(|rank| query(gop, modes.number(rank)?))
        .any(|info| describe(&info) == current)
}

/// `SetMode` par numéro ; le code UEFI d'un refus.
pub(super) fn set_mode_number(gop: &mut GraphicsOutput, number: u32) -> Result<(), usize> {
    let gop = ptr::from_mut(gop).cast::<GraphicsOutputProtocol>();
    // SAFETY: même disposition que dans `raw` ; le pointeur vient d'une
    // référence exclusive, le protocole est ouvert ; `SetMode` accepte tout
    // numéro et refuse ceux qui n'existent pas.
    let status = unsafe { ((*gop).set_mode)(gop, number) };
    if status == Status::SUCCESS {
        Ok(())
    } else {
        Err(status.0)
    }
}

/// Largeur, hauteur, pas et format d'un mode. Un mode `PixelBitMask` aux
/// masques d'un format direct est ce format ; un format inconnu est pris
/// pour `PixelBltOnly` (aucun tampon d'image n'est demandé).
pub(super) fn describe(info: &GraphicsOutputModeInformation) -> (usize, usize, usize, PixelKind) {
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

/// Mode courant du GOP, borné à ce que son tampon d'image contient
/// (`galet_gfx::fit_rows`), et adresse de ce tampon (0 : aucun).
pub(super) fn mode_of(gop: &GraphicsOutput) -> (Mode, u64) {
    let (mode, addr) = announced_mode(gop);
    (fit_rows(mode), addr)
}

/// Mode courant annoncé et adresse de son tampon d'image (`FrameBufferBase`,
/// `FrameBufferSize` ; 0 : aucun). Un tampon que rien ne peut écrire
/// (`galet_gfx::buffer_usable`, `screen_reachable`) fait du mode un mode `PixelBltOnly` : menu
/// par `Blt`, aucun écran pour le noyau, et le choix passe au mode suivant.
/// Avec `selftest-framebuffer-null`, une adresse nulle, comme l'annoncerait
/// un micrologiciel défaillant.
pub(super) fn announced_mode(gop: &GraphicsOutput) -> (Mode, u64) {
    let (width, height, stride, kind) = current_shape(gop);
    let (base, bytes) = raw_state(gop).map_or((0, 0), |state| {
        (state.frame_buffer_base, state.frame_buffer_size)
    });
    let none = kind == PixelKind::BltOnly
        || cfg!(feature = "selftest-gfx-blt")
        || cfg!(feature = "selftest-framebuffer-null")
        || !buffer_usable(base, bytes)
        || !screen_reachable(
            &Mode {
                width,
                height,
                stride,
                kind,
                framebuffer_bytes: bytes,
            },
            base,
            crate::handoff::physical_address_bits(),
        );
    let (kind, framebuffer_bytes, addr) = if none {
        (PixelKind::BltOnly, 0, 0)
    } else {
        (kind, bytes, base)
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
