//! État du choix du mode d'écran, gardé dans des statiques atomiques
//! entre le menu, le rapport et le démarrage.

// Les types, statiques et imports du menu graphique, partagés entre ses
// modules.
use super::*;

/// Raison du dernier repli du menu graphique en texte
/// ([`TextReason::code`]) ; 0 : aucun repli.
pub(super) static MENU_TEXT: AtomicU8 = AtomicU8::new(0);

/// Raison du dernier repli du menu graphique en texte.
pub(super) fn menu_text() -> Option<TextReason> {
    TextReason::from_code(MENU_TEXT.load(Ordering::Relaxed))
}

/// Réponse retenue pour un mode demandé déjà en place : `SetMode` n'est
/// pas appelé.
pub(super) const ALREADY_SET: usize = usize::MAX - 1;
/// Modes essayés au plus avant de garder celui du micrologiciel : le
/// meilleur, puis les suivants si `SetMode` refuse.
pub(super) const TRIES: usize = 4;
/// Les modes demandés au micrologiciel depuis le dernier choix, dans
/// l'ordre : largeur, hauteur, et ce que `SetMode` en a dit (son code UEFI
/// brut, 0 : accepté, ou [`ALREADY_SET`]).
pub(super) static ASKS: [[AtomicUsize; 3]; TRIES] =
    [const { [const { AtomicUsize::new(0) }; 3] }; TRIES];
/// Nombre de modes demandés retenus dans [`ASKS`].
pub(super) static ASK_COUNT: AtomicUsize = AtomicUsize::new(0);
/// Appels à `SetMode` (`selftest-setmode-refused-once` refuse le premier).
pub(super) static SET_CALLS: AtomicUsize = AtomicUsize::new(0);

/// Retient un mode demandé et la réponse (les [`TRIES`] premiers).
pub(super) fn note_ask(width: usize, height: usize, status: usize) {
    let count = ASK_COUNT.load(Ordering::Relaxed);
    if let Some([w, h, s]) = ASKS.get(count) {
        w.store(width, Ordering::Relaxed);
        h.store(height, Ordering::Relaxed);
        s.store(status, Ordering::Relaxed);
        ASK_COUNT.store(count + 1, Ordering::Relaxed);
    }
}

/// Rang du mode choisi à la main dans le menu ; `usize::MAX` : aucun.
pub(super) static MANUAL_RANK: AtomicUsize = AtomicUsize::new(usize::MAX);
/// Vrai quand le rang du mode du micrologiciel est connu ([`FIRMWARE_RANK`]).
pub(super) static FIRMWARE_KNOWN: AtomicBool = AtomicBool::new(false);
/// Choix manuel : rien encore, mode posé, mode refusé, choix impossible.
pub(super) static STEP_STATE: AtomicU8 = AtomicU8::new(STEP_NONE);
pub(super) const STEP_NONE: u8 = 0;
pub(super) const STEP_SET: u8 = 1;
pub(super) const STEP_REFUSED: u8 = 2;
pub(super) const STEP_IMPOSSIBLE: u8 = 3;
/// Dernier mode essayé à la main : taille, place et nombre de tailles.
pub(super) static STEP_WIDTH: AtomicUsize = AtomicUsize::new(0);
pub(super) static STEP_HEIGHT: AtomicUsize = AtomicUsize::new(0);
pub(super) static STEP_POSITION: AtomicUsize = AtomicUsize::new(0);
pub(super) static STEP_TOTAL: AtomicUsize = AtomicUsize::new(0);

/// Raison du mode d'écran courant ([`Why::code`]) : celui du
/// micrologiciel tant que Galet n'en a pas choisi d'autre.
pub(super) static WHY: AtomicU8 = AtomicU8::new(0);
/// Vrai tant que le mode d'écran est celui que Galet a posé.
pub(super) static OWN_MODE: AtomicBool = AtomicBool::new(false);
/// Mode du micrologiciel à l'arrivée de Galet : son rang parmi les modes
/// du GOP, sa largeur et sa hauteur (retenus quand Galet en pose un autre).
pub(super) static FIRMWARE_RANK: AtomicUsize = AtomicUsize::new(0);
pub(super) static FIRMWARE_WIDTH: AtomicUsize = AtomicUsize::new(0);
pub(super) static FIRMWARE_HEIGHT: AtomicUsize = AtomicUsize::new(0);

pub(super) fn set_why(why: Why) {
    WHY.store(why.code(), Ordering::Relaxed);
}

/// Pourquoi l'écran est dans son mode courant, et, si Galet l'a changé, la
/// taille du mode que le micrologiciel avait choisi.
pub fn screen_choice() -> (Why, Option<(usize, usize)>) {
    let why = Why::from_code(WHY.load(Ordering::Relaxed)).unwrap_or(Why::Firmware(Kept::Text));
    let firmware = OWN_MODE.load(Ordering::Relaxed).then(|| {
        (
            FIRMWARE_WIDTH.load(Ordering::Relaxed),
            FIRMWARE_HEIGHT.load(Ordering::Relaxed),
        )
    });
    (why, firmware)
}
