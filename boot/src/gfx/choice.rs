//! Choix et pose du mode d'écran : au démarrage du menu, à la main
//! (flèches), et retour au mode du micrologiciel.

// Les types, statiques et imports du menu graphique, partagés entre ses
// modules.
use super::*;

/// EDID de la fonctionnalité `selftest-edid` : une dalle de 1 024 × 768,
/// qu'OVMF offre sans jamais la choisir de lui-même ni la donner pour la
/// plus grande ; avec `selftest-console-mode`, de 1 280 × 800, le mode où
/// OVMF démarre.
pub(super) const SELFTEST_EDID: [u8; 128] = {
    let mut edid = [0; 128];
    let mut i = 1;
    while i < 7 {
        edid[i] = 0xFF;
        i += 1;
    }
    // Premier descripteur détaillé : horloge non nulle, 1 024 × 768 ou
    // 1 280 × 800.
    (edid[54], edid[55]) = (0x64, 0x19);
    if cfg!(feature = "selftest-console-mode") {
        (edid[56], edid[58]) = (0x00, 0x50);
        (edid[59], edid[61]) = (0x20, 0x30);
    } else {
        (edid[56], edid[58]) = (0x00, 0x40);
        (edid[59], edid[61]) = (0x00, 0x30);
    }
    let (mut sum, mut i) = (0u8, 0);
    while i < 127 {
        sum = sum.wrapping_add(edid[i]);
        i += 1;
    }
    edid[127] = 0u8.wrapping_sub(sum);
    edid
};

/// Le GOP du micrologiciel et ses modes, tels que `galet_gfx::choose` les
/// demande.
pub(super) struct Firmware<'g> {
    gop: &'g mut GraphicsOutput,
    modes: &'g Modes,
}

impl<'g> Firmware<'g> {
    pub(super) const fn new(gop: &'g mut GraphicsOutput, modes: &'g Modes) -> Self {
        Self { gop, modes }
    }

    /// Vrai si le banc fait refuser ce mode : tout autre que celui du
    /// micrologiciel (`selftest-setmode-refused`), ou le premier d'entre
    /// eux (`selftest-setmode-refused-once`).
    fn faulted(&self, rank: usize) -> bool {
        let always = cfg!(feature = "selftest-setmode-refused");
        let once = cfg!(feature = "selftest-setmode-refused-once");
        (always || once)
            && self
                .modes
                .as_slice()
                .get(rank)
                .is_some_and(|mode| (mode.width, mode.height) != firmware_entry().size)
            && (SET_CALLS.fetch_add(1, Ordering::Relaxed) == 0 || always)
    }
}

impl Gop for Firmware<'_> {
    fn rank(&self) -> Option<usize> {
        self.modes.rank(mode_numbers(self.gop).1)
    }

    fn current(&mut self) -> Mode {
        announced_mode(self.gop).0
    }

    fn set_rank(&mut self, rank: usize) -> Result<(), usize> {
        let number = self.modes.number(rank).ok_or(Status::NOT_FOUND.0)?;
        if self.faulted(rank) {
            return Err(Status::UNSUPPORTED.0);
        }
        set_mode_number(self.gop, number)
    }
}

/// Retient, une fois, le mode du micrologiciel et de quoi y revenir : un
/// système lancé puis revenu a pu en poser un autre, que le mode sûr ne
/// doit pas prendre pour celui du micrologiciel.
fn remember_firmware_mode(gop: &mut GraphicsOutput, modes: &Modes) {
    if FIRMWARE_KNOWN.swap(true, Ordering::Relaxed) {
        return;
    }
    let (count, number) = mode_numbers(gop);
    let listed = listed_alike(gop, modes);
    let Entry { rank, size } = Entry::of(&mut Firmware::new(gop, modes), modes.as_slice());
    FIRMWARE_COUNT.store(count, Ordering::Relaxed);
    FIRMWARE_NUMBER.store(number, Ordering::Relaxed);
    FIRMWARE_RANK.store(rank.unwrap_or(usize::MAX), Ordering::Relaxed);
    FIRMWARE_LISTED.store(listed, Ordering::Relaxed);
    FIRMWARE_WIDTH.store(size.0, Ordering::Relaxed);
    FIRMWARE_HEIGHT.store(size.1, Ordering::Relaxed);
    trace!(
        "screen {}x{} number {number} of {count}, rank {rank:?}, listed {listed}",
        size.0, size.1
    );
}

/// Choisit le mode d'écran et le pose (`galet_gfx::choose` : les meilleurs
/// modes d'abord, `galet_gfx::MAX_SETS` appels à `SetMode` au plus, retour
/// compris). La raison est retenue pour la ligne `boot: screen:`
/// ([`screen_choice`]). Un mode choisi à la main dans le menu passe avant.
pub(super) fn choose_mode(gop: &mut GraphicsOutput) {
    // Retour au menu après une erreur du chargement : le mode est posé.
    if OWN_MODE.load(Ordering::Relaxed) {
        return;
    }
    // Dernier appel à la console du micrologiciel avant le menu, et avant de
    // lire le mode courant : elle peut en changer.
    console::with_out(|out| {
        let _ = out.enable_cursor(false);
    });
    let modes = read_modes(gop);
    remember_firmware_mode(gop, &modes);
    forget_asks();
    let mut proven = way_back();
    let manual = MANUAL_RANK.load(Ordering::Relaxed);
    let mut screen = Firmware::new(gop, &modes);
    let set = if manual == usize::MAX {
        let panel = head().map_or(
            galet_gfx::Panel {
                native: None,
                bounds: false,
            },
            |handle| panel_of(handle).hint(),
        );
        choose(&mut screen, modes.as_slice(), panel, &mut proven, &mut note)
    } else {
        galet_gfx::apply(
            &mut screen,
            modes.as_slice(),
            manual,
            &mut proven,
            &mut note,
        )
        .map(|attempt| (attempt, Why::Manual))
    };
    set_way_back(proven);
    match set {
        Ok((attempt, why)) => landed(attempt, why),
        Err(Kept::Stuck) => stuck(gop),
        Err(kept) => {
            placed_here(gop, &modes);
            set_why(Why::Firmware(kept));
        }
    }
}

/// Retient le mode où Galet veut trouver l'écran jusqu'au noyau.
fn placed(rank: usize, (width, height): (usize, usize)) {
    OWN_RANK.store(rank, Ordering::Relaxed);
    OWN_WIDTH.store(width, Ordering::Relaxed);
    OWN_HEIGHT.store(height, Ordering::Relaxed);
}

/// [`placed`], pour le mode où l'écran se trouve.
fn placed_here(gop: &mut GraphicsOutput, modes: &Modes) {
    let Entry { rank, size } = Entry::of(&mut Firmware::new(gop, modes), modes.as_slice());
    placed(rank.unwrap_or(usize::MAX), size);
}

/// L'écran n'est ni dans un mode choisi ni dans celui du micrologiciel : sa
/// console ne connaît pas ce mode, Galet tient l'écran lui-même.
fn stuck(gop: &GraphicsOutput) {
    trace!("screen stuck");
    let (width, height, ..) = current_shape(gop);
    OWN_MODE.store(true, Ordering::Relaxed);
    placed(usize::MAX, (width, height));
    set_why(Why::Firmware(Kept::Stuck));
}

/// Retient une demande, et la trace si elle a échoué.
fn note(attempt: Attempt) {
    match attempt.answer {
        Answer::Refused(_) => trace!("screen SetMode refused"),
        Answer::NoEffect | Answer::Elsewhere(..) | Answer::NoBuffer | Answer::TooSmall { .. } => {
            trace!("screen mode unusable, {:?}", attempt.answer);
        }
        Answer::Already | Answer::Set | Answer::Clipped(_) => {}
    }
    note_ask(attempt);
}

/// L'écran est dans le mode demandé, pour la raison `why`.
fn landed(attempt: Attempt, why: Why) {
    // Déjà en place sur la première poignée du micrologiciel : il n'y aura
    // pas de mode à lui rendre. Sur une autre, rien ne dit que sa console
    // écrit sur cet écran : le mode compte comme posé par Galet.
    if attempt.answer != Answer::Already
        || head() != boot::get_handle_for_protocol::<GraphicsOutput>().ok()
    {
        OWN_MODE.store(true, Ordering::Relaxed);
    }
    placed(attempt.rank, (attempt.width, attempt.height));
    set_why(why);
}

/// Choix manuel : pose le mode suivant (`forward`) ou précédent parmi les
/// tailles offertes (`galet_gfx::step_mode`), à partir du dernier essayé.
/// Un mode refusé laisse l'écran comme il était ; le bandeau du menu dit
/// ce qu'il en est ([`screen_note`]).
pub(super) fn step(gop: &mut GraphicsOutput, forward: bool) {
    forget_asks();
    let (width, height, ..) = current_shape(gop);
    let from = match STEP_STATE.load(Ordering::Relaxed) {
        STEP_SET | STEP_REFUSED => (
            STEP_WIDTH.load(Ordering::Relaxed),
            STEP_HEIGHT.load(Ordering::Relaxed),
        ),
        _ => (width, height),
    };
    let modes = read_modes(gop);
    let Some(next) = step_mode(modes.as_slice().iter().copied(), from, forward) else {
        STEP_STATE.store(STEP_IMPOSSIBLE, Ordering::Relaxed);
        return;
    };
    STEP_WIDTH.store(next.width, Ordering::Relaxed);
    STEP_HEIGHT.store(next.height, Ordering::Relaxed);
    STEP_POSITION.store(next.position, Ordering::Relaxed);
    STEP_TOTAL.store(next.total, Ordering::Relaxed);
    // Un mode que `SetMode` a posé peut l'être de nouveau ; tout autre
    // (déjà en place, ou laissé là par le micrologiciel) est à prouver.
    let mut proven = way_back();
    let set = galet_gfx::apply(
        &mut Firmware::new(gop, &modes),
        modes.as_slice(),
        next.rank,
        &mut proven,
        &mut note,
    );
    set_way_back(proven);
    trace!(
        "step to {}x{} ({} of {}): {}",
        next.width,
        next.height,
        next.position,
        next.total,
        set.is_ok()
    );
    let state = match set {
        Ok(attempt) => {
            landed(attempt, Why::Manual);
            MANUAL_RANK.store(next.rank, Ordering::Relaxed);
            STEP_SET
        }
        // La raison du mode le dit mieux que le choix manuel.
        Err(Kept::NoReturn) => {
            set_why(Why::Firmware(Kept::NoReturn));
            STEP_NONE
        }
        Err(Kept::Stuck) => {
            stuck(gop);
            STEP_NONE
        }
        Err(_) => STEP_REFUSED,
    };
    STEP_STATE.store(state, Ordering::Relaxed);
}

/// Ce que l'habillage du menu dit du mode d'écran : pourquoi il est là,
/// ou ce que le choix manuel (flèches gauche et droite) vient de donner.
pub(super) fn screen_note() -> ScreenNote {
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

/// Remet le mode d'écran du micrologiciel, si Galet en avait posé un
/// autre : le menu texte, la console de secours et un autre système
/// passent par la console du micrologiciel, qui ne connaît que celui-là.
/// C'est aussi le mode sûr : Échap dans le menu y ramène. La raison du mode
/// ne devient « menu texte, mode sûr » que si un mode a été remis ; sans
/// mode de Galet, l'écran est resté dans celui du micrologiciel pour la
/// raison déjà retenue (refus de `SetMode`, mode plus grand…). Si `SetMode`
/// refuse le retour, le mode de Galet reste en place, et dit.
pub fn restore_firmware_mode() {
    if OWN_MODE.load(Ordering::Relaxed) {
        set_firmware_mode_again();
    }
    console::release_screen();
    // Le mode laissé à la console du micrologiciel : si elle en change, la
    // ligne `boot: mode` le dira.
    HELD.store(0, Ordering::Relaxed);
    let (width, height) = shape_now().unwrap_or_default();
    LENT_WIDTH.store(width, Ordering::Relaxed);
    LENT_HEIGHT.store(height, Ordering::Relaxed);
}

fn set_firmware_mode_again() {
    let restored = open_gop().is_some_and(|mut gop| {
        let modes = read_modes(&gop);
        firmware_entry().restore(&mut Firmware::new(&mut gop, &modes))
    });
    trace!("screen firmware mode set again: {restored}");
    if restored {
        OWN_MODE.store(false, Ordering::Relaxed);
        set_way_back(Some(firmware_entry().size));
        set_why(Why::Firmware(Kept::Text));
    }
}

/// Silex va démarrer dans le mode du menu graphique, que Galet l'ait posé ou
/// trouvé en place (`galet_gfx::lines_after`) : les lignes du chargeur
/// s'écrivent désormais par Galet, dans le tampon d'image, et la console du
/// micrologiciel n'est plus appelée : elle remettrait son mode. Sans tampon
/// où écrire, il ne reste que le port série. Après le menu texte, l'écran
/// est à elle.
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
    let own = OWN_MODE.load(Ordering::Relaxed);
    if lines_after(menu_text()) == Lines::Firmware {
        return;
    }
    HELD.store(0, Ordering::Relaxed);
    // Un mode du micrologiciel où le noyau ne sait pas écrire n'est pas à
    // tenir : le choix a déjà essayé tous les autres.
    let writable =
        || current_mode().is_some_and(|(mode, addr)| addr != 0 && kernel_screen(&mode).is_ok());
    if own || writable() {
        hold_mode();
    }
    let screen = current_mode().filter(|(_, addr)| *addr != 0);
    match screen.map(|(mode, addr)| (mode, addr, kernel_screen(&mode))) {
        Some((mode, addr, Ok(format))) => console::own_screen(
            addr,
            mode.framebuffer_bytes,
            (mode.width, mode.height, mode.stride),
            format,
        ),
        _ => console::own_serial(),
    }
}

/// Relit le mode quand Galet tient l'écran, et le repose s'il a été défait :
/// avant de décrire l'écran au noyau, puis avant de quitter le
/// micrologiciel.
pub fn hold_screen() {
    if console::owns_screen() && console::screen_buffer().is_some() {
        hold_mode();
    }
}

/// Vérifie que l'écran est encore dans le mode du menu graphique
/// ([`placed`]), et l'y remet une fois sinon. S'il n'y revient pas, le mode
/// où il se trouve est dit, et tenu à son tour.
fn hold_mode() {
    let Some(mut gop) = open_gop() else {
        return;
    };
    let size =
        |w: &AtomicUsize, h: &AtomicUsize| (w.load(Ordering::Relaxed), h.load(Ordering::Relaxed));
    let modes = read_modes(&gop);
    let held = hold(
        &mut Firmware::new(&mut gop, &modes),
        modes.as_slice(),
        OWN_RANK.load(Ordering::Relaxed),
        size(&OWN_WIDTH, &OWN_HEIGHT),
        firmware_entry(),
    );
    let code = match held {
        Held::Kept => 1,
        Held::SetAgain => 2,
        Held::Lost => 3,
    };
    // Un mode déjà défait une fois reste dit.
    if held != Held::Kept || HELD.load(Ordering::Relaxed) == 0 {
        HELD.store(code, Ordering::Relaxed);
    }
    if held == Held::Lost {
        trace!("screen mode lost");
        set_why(Why::Firmware(Kept::Undone));
        placed_here(&mut gop, &modes);
        if size(&OWN_WIDTH, &OWN_HEIGHT) == size(&FIRMWARE_WIDTH, &FIRMWARE_HEIGHT) {
            OWN_MODE.store(false, Ordering::Relaxed);
        }
    }
}

/// Fonctionnalité `selftest-console-mode` : le micrologiciel met l'écran en
/// 800 × 600 dans le dos de Galet, à l'occasion de `by` (sa console texte
/// réinitialisée, ou un appel pendant le chargement).
pub fn selftest_screen_taken(by: &str) {
    if !cfg!(feature = "selftest-console-mode") {
        return;
    }
    let Some(mut gop) = open_gop() else {
        return;
    };
    let modes = read_modes(&gop);
    let small = modes
        .as_slice()
        .iter()
        .position(|mode| (mode.width, mode.height) == (800, 600));
    if let Some(number) = small.and_then(|rank| modes.number(rank)) {
        let _ = set_mode_number(&mut gop, number);
        trace!("screen taken by the {by}");
    }
}

/// Taille du mode courant, sans la borner à son tampon.
pub(super) fn shape_now() -> Option<(usize, usize)> {
    let (width, height, ..) = current_shape(&*open_gop()?);
    Some((width, height))
}

/// Mode courant du GOP et adresse de son tampon d'image, pour ce que le
/// noyau reçoit de l'écran ; `None` sans GOP.
pub fn current_mode() -> Option<(Mode, u64)> {
    Some(mode_of(&*open_gop()?))
}
