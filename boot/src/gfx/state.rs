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

/// Demandes écrites sur la ligne `boot: mode:` : les premières et la
/// dernière.
pub(super) const TOLD_ASKS: usize = 4;
/// Ces demandes depuis le dernier choix : largeur, hauteur, réponse
/// ([`encode`]).
static ASKS: [[AtomicUsize; 5]; TOLD_ASKS] =
    [const { [const { AtomicUsize::new(0) }; 5] }; TOLD_ASKS];
/// Ce que chaque mode demandé est devenu ([`Fate::code`]), par rang ; 0 :
/// pas demandé.
static FATES: [AtomicU8; MAX_MODES] = [const { AtomicU8::new(0) }; MAX_MODES];
/// Nombre de modes demandés depuis le dernier choix.
pub(super) static ASK_COUNT: AtomicUsize = AtomicUsize::new(0);
/// Appels à `SetMode` (`selftest-setmode-refused-once` refuse le premier).
pub(super) static SET_CALLS: AtomicUsize = AtomicUsize::new(0);

/// Une réponse en trois nombres, relus par [`asked`].
const fn encode(answer: Answer) -> [usize; 3] {
    match answer {
        Answer::Already => [0, 0, 0],
        Answer::Set => [1, 0, 0],
        Answer::Clipped(rows) => [2, rows, 0],
        Answer::Refused(status) => [3, status, 0],
        Answer::NoEffect => [4, 0, 0],
        Answer::NoBuffer => [5, 0, 0],
        Answer::TooSmall { announced, needed } => [6, announced, needed],
        Answer::Elsewhere(width, height) => [7, width, height],
    }
}

/// Oublie les modes demandés : un nouveau choix commence.
pub(super) fn forget_asks() {
    ASK_COUNT.store(0, Ordering::Relaxed);
    for fate in &FATES {
        fate.store(0, Ordering::Relaxed);
    }
}

/// Retient un mode demandé et la réponse.
pub(super) fn note_ask(attempt: Attempt) {
    let count = ASK_COUNT.load(Ordering::Relaxed);
    if let Some(slots) = ASKS.get(count.min(TOLD_ASKS - 1)) {
        let [code, a, b] = encode(attempt.answer);
        let values = [attempt.width, attempt.height, code, a, b];
        for (slot, value) in slots.iter().zip(values) {
            slot.store(value, Ordering::Relaxed);
        }
    }
    ASK_COUNT.store(count.saturating_add(1), Ordering::Relaxed);
    if let Some(fate) = FATES.get(attempt.rank) {
        fate.store(Fate::of(attempt.answer).code(), Ordering::Relaxed);
    }
}

/// La demande retenue à la place `slot` : taille et réponse.
pub(super) fn asked(slot: usize) -> Option<(usize, usize, Answer)> {
    let [width, height, code, a, b] = ASKS
        .get(slot)?
        .each_ref()
        .map(|v| v.load(Ordering::Relaxed));
    let answer = match code {
        0 => Answer::Already,
        1 => Answer::Set,
        2 => Answer::Clipped(a),
        3 => Answer::Refused(a),
        4 => Answer::NoEffect,
        5 => Answer::NoBuffer,
        6 => Answer::TooSmall {
            announced: a,
            needed: b,
        },
        _ => Answer::Elsewhere(a, b),
    };
    Some((width, height, answer))
}

/// Ce que le mode de rang `rank` est devenu ; `None` : pas demandé.
pub(super) fn fate(rank: usize) -> Option<Fate> {
    Fate::from_code(FATES.get(rank)?.load(Ordering::Relaxed))
}

/// Rang du mode choisi à la main dans le menu ; `usize::MAX` : aucun.
pub(super) static MANUAL_RANK: AtomicUsize = AtomicUsize::new(usize::MAX);
/// Vrai quand le mode du micrologiciel est retenu ([`firmware_entry`]).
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
/// Vrai tant que le mode d'écran est celui que Galet a posé : il y a un mode
/// à rendre au micrologiciel.
pub(super) static OWN_MODE: AtomicBool = AtomicBool::new(false);
/// Rang et taille du mode du menu graphique, posé par Galet ou trouvé en
/// place, vérifié avant la transmission.
pub(super) static OWN_RANK: AtomicUsize = AtomicUsize::new(0);
pub(super) static OWN_WIDTH: AtomicUsize = AtomicUsize::new(0);
pub(super) static OWN_HEIGHT: AtomicUsize = AtomicUsize::new(0);
/// Résultat de cette vérification : 0 pas faite, puis mode en place,
/// remis, perdu.
pub(super) static HELD: AtomicU8 = AtomicU8::new(0);

/// Mode où l'écran était quand il a été laissé à la console du
/// micrologiciel ; 0 : il ne l'a pas été.
pub(super) static LENT_WIDTH: AtomicUsize = AtomicUsize::new(0);
pub(super) static LENT_HEIGHT: AtomicUsize = AtomicUsize::new(0);

/// Le résultat de la vérification avant la transmission.
pub(super) fn held() -> Option<Held> {
    match HELD.load(Ordering::Relaxed) {
        1 => Some(Held::Kept),
        2 => Some(Held::SetAgain),
        3 => Some(Held::Lost),
        _ => None,
    }
}

/// Mode du micrologiciel à l'arrivée de Galet : numéro et nombre de modes
/// annoncés, rang parmi les modes lus (`usize::MAX` : aucun), décrit à
/// l'identique ou non dans la liste, largeur et hauteur.
pub(super) static FIRMWARE_NUMBER: AtomicU32 = AtomicU32::new(0);
pub(super) static FIRMWARE_COUNT: AtomicU32 = AtomicU32::new(0);
pub(super) static FIRMWARE_RANK: AtomicUsize = AtomicUsize::new(usize::MAX);
pub(super) static FIRMWARE_LISTED: AtomicBool = AtomicBool::new(false);
/// Taille du dernier mode que `SetMode` a posé pour de bon sur la poignée
/// retenue ; 0 : aucun ([`way_back`]).
static PROVEN_WIDTH: AtomicUsize = AtomicUsize::new(0);
static PROVEN_HEIGHT: AtomicUsize = AtomicUsize::new(0);

/// Le mode vers lequel le retour est tenu pour acquis (`proven` de
/// `galet_gfx::choose`).
pub(super) fn way_back() -> Option<(usize, usize)> {
    let width = PROVEN_WIDTH.load(Ordering::Relaxed);
    (width != 0).then(|| (width, PROVEN_HEIGHT.load(Ordering::Relaxed)))
}

pub(super) fn set_way_back(proven: Option<(usize, usize)>) {
    let (width, height) = proven.unwrap_or_default();
    PROVEN_WIDTH.store(width, Ordering::Relaxed);
    PROVEN_HEIGHT.store(height, Ordering::Relaxed);
}
pub(super) static FIRMWARE_WIDTH: AtomicUsize = AtomicUsize::new(0);
pub(super) static FIRMWARE_HEIGHT: AtomicUsize = AtomicUsize::new(0);

/// De quoi revenir au mode du micrologiciel.
pub(super) fn firmware_entry() -> Entry {
    let rank = FIRMWARE_RANK.load(Ordering::Relaxed);
    Entry {
        rank: (rank != usize::MAX).then_some(rank),
        size: (
            FIRMWARE_WIDTH.load(Ordering::Relaxed),
            FIRMWARE_HEIGHT.load(Ordering::Relaxed),
        ),
    }
}

pub(super) fn set_why(why: Why) {
    WHY.store(why.code(), Ordering::Relaxed);
}

/// Pourquoi l'écran est dans son mode courant, et, si Galet l'a changé, la
/// taille du mode que le micrologiciel avait choisi. La raison retenue ne
/// vaut que pour le mode dont elle parle : si l'écran n'y est plus, c'est le
/// micrologiciel (sa console, avec le menu texte) qui l'en a sorti.
pub fn screen_choice() -> (Why, Option<(usize, usize)>) {
    let chosen = (
        OWN_WIDTH.load(Ordering::Relaxed),
        OWN_HEIGHT.load(Ordering::Relaxed),
    );
    let moved = chosen != (0, 0) && shape_now().is_some_and(|now| now != chosen);
    let why = match Why::from_code(WHY.load(Ordering::Relaxed)) {
        Some(why) if !moved => why,
        Some(_) if menu_text().is_none() => Why::Firmware(Kept::Undone),
        _ => Why::Firmware(Kept::Text),
    };
    let firmware = OWN_MODE.load(Ordering::Relaxed).then(|| {
        (
            FIRMWARE_WIDTH.load(Ordering::Relaxed),
            FIRMWARE_HEIGHT.load(Ordering::Relaxed),
        )
    });
    (why, firmware)
}
