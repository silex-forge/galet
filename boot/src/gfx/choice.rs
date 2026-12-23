//! Choix et pose du mode d'écran : au démarrage du menu, à la main
//! (flèches), et retour au mode du micrologiciel.

// Les types, statiques et imports du menu graphique, partagés entre ses
// modules.
use super::*;

/// EDID de la fonctionnalité `selftest-edid` : une dalle de 1 024 × 768,
/// qu'OVMF offre sans jamais la choisir de lui-même ni la donner pour la
/// plus grande.
pub(super) const SELFTEST_EDID: [u8; 128] = {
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
pub(super) fn set_rank(gop: &mut GraphicsOutput, rank: usize) -> bool {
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
pub(super) fn choose_mode(gop: &mut GraphicsOutput) {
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
pub(super) fn apply(gop: &mut GraphicsOutput, rank: usize, why: Why) -> Result<(), Kept> {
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
pub(super) fn step(gop: &mut GraphicsOutput, forward: bool) {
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
