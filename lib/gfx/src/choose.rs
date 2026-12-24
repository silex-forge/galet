//! La pose du mode d'écran : essayer le mode retenu, juger ce que le
//! micrologiciel en a vraiment fait, passer au suivant, remettre celui du
//! départ. Le GOP est derrière un petit trait ([`Gop`]) : le chargeur y
//! branche le vrai, les essais de l'hôte un micrologiciel simulé. Rien de
//! ce que le GOP annonce n'est cru sans contrôle.

use crate::modes::{
    Candidate, Kept, MAX_MODES, Survey, Verdict, Why, survey, survey_unbound, verdict,
};
#[cfg(doc)]
use crate::output::buffer_usable;
use crate::output::{MIN_HEIGHT, MIN_WIDTH, Mode, PixelKind, fit_rows, kernel_screen};

/// `SetMode` appelés au plus par un choix, essai du retour et retour
/// compris : sur du matériel chacun peut éteindre l'écran une seconde.
pub const MAX_SETS: usize = 8;
/// Ce que revenir au mode du départ peut coûter : deux essais.
const RETURN_SETS: usize = 2;

/// Ce que la pose d'un mode demande à un GOP.
pub trait Gop {
    /// Rang, parmi les modes lus, de celui dont le numéro est annoncé comme
    /// courant (`Mode->Mode`) ; `None` s'il n'y est pas.
    fn rank(&self) -> Option<usize>;
    /// Mode courant, tel qu'annoncé (`Mode->Info`, `FrameBufferSize`) ; un
    /// tampon d'image inutilisable ([`buffer_usable`]) en fait un mode
    /// [`PixelKind::BltOnly`].
    fn current(&mut self) -> Mode;
    /// Demande le mode de rang `rank` parmi les modes lus.
    ///
    /// # Errors
    /// Le code UEFI du refus.
    fn set_rank(&mut self, rank: usize) -> Result<(), usize>;
}

/// Un GOP dont les `SetMode` sont comptés.
struct Counted<'g, G> {
    gop: &'g mut G,
    sets: usize,
}

impl<G: Gop> Gop for Counted<'_, G> {
    fn rank(&self) -> Option<usize> {
        self.gop.rank()
    }

    fn current(&mut self) -> Mode {
        self.gop.current()
    }

    fn set_rank(&mut self, rank: usize) -> Result<(), usize> {
        self.sets += 1;
        self.gop.set_rank(rank)
    }
}

/// Les modes d'un GOP, dans l'ordre de leurs numéros.
#[derive(Debug, Clone)]
pub struct Modes {
    list: [Candidate; MAX_MODES],
    numbers: [u32; MAX_MODES],
    len: usize,
}

impl Modes {
    /// Lit par `query` les modes de numéro 0 à `count` − 1, [`MAX_MODES`]
    /// numéros au plus ; ceux que le micrologiciel ne décrit pas sont
    /// sautés.
    pub fn read(count: u32, mut query: impl FnMut(u32) -> Option<Candidate>) -> Self {
        let nothing = Candidate {
            width: 0,
            height: 0,
            kind: PixelKind::BltOnly,
        };
        let mut modes = Self {
            list: [nothing; MAX_MODES],
            numbers: [0; MAX_MODES],
            len: 0,
        };
        let found = (0..count)
            .take(MAX_MODES)
            .filter_map(|number| Some((number, query(number)?)));
        for ((slot, kept), (number, mode)) in
            modes.list.iter_mut().zip(&mut modes.numbers).zip(found)
        {
            (*slot, *kept) = (mode, number);
            modes.len += 1;
        }
        modes
    }

    /// Les modes lus.
    #[must_use]
    pub fn as_slice(&self) -> &[Candidate] {
        self.list.get(..self.len).unwrap_or_default()
    }

    /// Le numéro du mode de rang `rank`.
    #[must_use]
    pub fn number(&self, rank: usize) -> Option<u32> {
        self.numbers.get(..self.len)?.get(rank).copied()
    }

    /// Le rang du mode de numéro `number`.
    #[must_use]
    pub fn rank(&self, number: u32) -> Option<usize> {
        self.numbers
            .get(..self.len)?
            .iter()
            .position(|kept| *kept == number)
    }
}

/// Ce que la dalle dit au choix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Panel {
    /// Sa résolution native, si un EDID la donne.
    pub native: Option<(usize, usize)>,
    /// Vrai si l'EDID est celui de la sortie elle-même : rien de plus grand
    /// n'est pris. Sinon il n'est qu'un indice ([`survey_unbound`]).
    pub bounds: bool,
}

impl Panel {
    /// Relevé de `modes` pour cette dalle.
    #[must_use]
    pub fn survey<I>(self, modes: I) -> Survey
    where
        I: IntoIterator<Item = Candidate, IntoIter: Clone>,
    {
        if self.bounds {
            survey(modes, self.native)
        } else {
            survey_unbound(modes, self.native)
        }
    }
}

/// Le mode où l'écran se trouvait, de quoi y revenir.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    /// Son rang parmi les modes lus ; `None` si aucun n'a sa taille : le
    /// retour est impossible.
    pub rank: Option<usize>,
    /// Sa taille.
    pub size: (usize, usize),
}

impl Entry {
    /// Le mode courant de `gop`, dont `modes` sont les modes lus : celui du
    /// numéro annoncé si la liste lui donne la taille de l'écran, sinon le
    /// premier de même taille et de même format, sinon de même taille.
    pub fn of(gop: &mut impl Gop, modes: &[Candidate]) -> Self {
        let current = gop.current();
        let size = size(&current);
        let sized = |mode: &Candidate| (mode.width, mode.height) == size;
        let announced = gop.rank().filter(|r| modes.get(*r).is_some_and(sized));
        let rank = announced
            .or_else(|| modes.iter().position(|mode| same(mode, &current)))
            .or_else(|| modes.iter().position(sized));
        Self { rank, size }
    }

    /// Remet ce mode, en deux essais au plus. Vrai seulement si `SetMode`
    /// l'a accepté et que l'écran en a de nouveau la taille.
    pub fn restore(self, gop: &mut impl Gop) -> bool {
        self.rank.is_some_and(|rank| {
            (0..RETURN_SETS)
                .any(|_| gop.set_rank(rank).is_ok() && size(&gop.current()) == self.size)
        })
    }
}

/// Le retour au mode du départ, essayé avant de le quitter.
enum Return {
    /// Il marche.
    Proven,
    /// Il est impossible, et l'écran n'a pas bougé.
    Impossible,
    /// L'essai lui-même a fait perdre le mode du départ.
    Lost,
}

fn try_return(gop: &mut impl Gop, start: Entry) -> Return {
    let before = gop.current();
    if start.restore(gop) && usable_area(&gop.current()) > 0 {
        Return::Proven
    } else if gop.current() == before {
        Return::Impossible
    } else {
        Return::Lost
    }
}

/// Réponse à un mode demandé.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// Déjà en place : `SetMode` n'est pas appelé.
    Already,
    /// Posé, tampon d'image entier.
    Set,
    /// Posé ; le tampon annoncé ne contient que tant de lignes, les
    /// dernières ne seront pas écrites ([`fit_rows`]).
    Clipped(usize),
    /// `SetMode` refusé, avec ce code UEFI.
    Refused(usize),
    /// `SetMode` accepté, mais l'écran se dit resté dans le mode d'avant.
    NoEffect,
    /// `SetMode` accepté, mais l'écran est dans un autre mode, de cette
    /// taille.
    Elsewhere(usize, usize),
    /// Posé, sans tampon d'image où écrire.
    NoBuffer,
    /// Posé, mais le tampon annoncé est trop petit pour lui.
    TooSmall {
        /// `FrameBufferSize`, en octets.
        announced: usize,
        /// Octets qu'il faudrait (saturés).
        needed: usize,
    },
}

/// Un mode demandé et la réponse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attempt {
    /// Rang parmi les modes lus.
    pub rank: usize,
    /// Largeur demandée.
    pub width: usize,
    /// Hauteur demandée.
    pub height: usize,
    /// La réponse.
    pub answer: Answer,
}

const fn size(mode: &Mode) -> (usize, usize) {
    (mode.width, mode.height)
}

fn same(listed: &Candidate, mode: &Mode) -> bool {
    (listed.width, listed.height, listed.kind) == (mode.width, mode.height, mode.kind)
}

/// Surface où le noyau saurait écrire ; 0 : l'écran ne lui sert à rien.
fn usable_area(mode: &Mode) -> usize {
    let mode = fit_rows(*mode);
    if kernel_screen(&mode).is_ok() && mode.width >= MIN_WIDTH && mode.height >= MIN_HEIGHT {
        mode.width.saturating_mul(mode.height)
    } else {
        0
    }
}

/// Vrai si l'écran est déjà, tout entier, dans le mode `wanted`. Un mode
/// coupé par son tampon est posé de nouveau : `SetMode` efface les lignes
/// que personne n'écrira.
fn in_place(wanted: &Candidate, current: &Mode) -> bool {
    same(wanted, current) && kernel_screen(current).is_ok()
}

/// Demande le mode `rank` et juge celui où l'écran se trouve ensuite, relu,
/// non celui qui était demandé. Un échec laisse l'écran où il est.
fn attempt(
    gop: &mut impl Gop,
    modes: &[Candidate],
    rank: usize,
    note: &mut impl FnMut(Attempt),
) -> Result<Attempt, Kept> {
    let wanted = modes.get(rank).ok_or(Kept::NoMode)?;
    let mut answered = |answer| {
        let attempt = Attempt {
            rank,
            width: wanted.width,
            height: wanted.height,
            answer,
        };
        note(attempt);
        attempt
    };
    let before = gop.current();
    if in_place(wanted, &before) {
        return Ok(answered(Answer::Already));
    }
    if let Err(status) = gop.set_rank(rank) {
        answered(Answer::Refused(status));
        return Err(Kept::Refused);
    }
    let now = gop.current();
    if size(&now) != (wanted.width, wanted.height) {
        answered(if size(&now) == size(&before) {
            Answer::NoEffect
        } else {
            Answer::Elsewhere(now.width, now.height)
        });
        return Err(Kept::Ignored);
    }
    let fitted = fit_rows(now);
    if kernel_screen(&fitted).is_ok() {
        return Ok(answered(if fitted.height == now.height {
            Answer::Set
        } else {
            Answer::Clipped(fitted.height)
        }));
    }
    answered(if now.framebuffer_bytes == 0 {
        Answer::NoBuffer
    } else {
        Answer::TooSmall {
            announced: now.framebuffer_bytes,
            needed: now
                .stride
                .max(now.width)
                .saturating_mul(now.height)
                .saturating_mul(4),
        }
    });
    Err(Kept::Unusable)
}

/// Pose le mode `rank` de `modes`, et dit à `note` ce qui en est advenu.
/// `proven` : le retour au mode courant a déjà marché ; sinon il est essayé
/// d'abord, et rien n'est tenté s'il est impossible. Un échec remet le mode
/// d'avant.
///
/// # Errors
/// Pourquoi le mode demandé n'est pas là ; [`Kept::Stuck`] : celui d'avant
/// n'est pas revenu non plus.
pub fn apply(
    gop: &mut impl Gop,
    modes: &[Candidate],
    rank: usize,
    proven: &mut bool,
    note: &mut impl FnMut(Attempt),
) -> Result<Attempt, Kept> {
    let start = Entry::of(gop, modes);
    let first = gop.current();
    let wanted = modes.get(rank).ok_or(Kept::NoMode)?;
    if usable_area(&first) > 0 && !*proven && !in_place(wanted, &first) {
        match try_return(gop, start) {
            Return::Proven => *proven = true,
            Return::Impossible => return Err(Kept::NoReturn),
            Return::Lost => return Err(Kept::Stuck),
        }
    }
    attempt(gop, modes, rank, note).map_err(|kept| {
        let moved = kept != Kept::Refused || gop.current() != first;
        if moved && !start.restore(gop) {
            Kept::Stuck
        } else {
            kept
        }
    })
}

/// Choisit le mode d'écran parmi `modes` (ceux de `gop`, dans son ordre) et
/// le pose : le mode que `panel` fait retenir, puis, tant que le
/// micrologiciel refuse ou fait autre chose, le meilleur des autres tailles,
/// [`MAX_SETS`] appels à `SetMode` au plus en tout. Aucun mode plus petit
/// que celui du départ n'est demandé, sauf le mode natif de la dalle.
///
/// Un écran qui marche au départ n'est quitté que si le retour a marché une
/// fois (`proven`, retenu pour l'appelant), et il est remis après un échec.
///
/// # Errors
/// Pourquoi aucun mode n'a été pris ; le mode du départ est là, sauf avec
/// [`Kept::Stuck`].
pub fn choose(
    gop: &mut impl Gop,
    modes: &[Candidate],
    panel: Panel,
    proven: &mut bool,
    note: &mut impl FnMut(Attempt),
) -> Result<(Attempt, Why), Kept> {
    let gop = &mut Counted { gop, sets: 0 };
    let first = gop.current();
    let start = Entry::of(gop, modes);
    // Un écran où le noyau ne saurait pas écrire n'est pas gardé pour sa
    // taille.
    let mut floor = usable_area(&first);
    let (mut moved, mut lost) = (false, false);
    let mut failed = [false; MAX_MODES];
    let mut failure = None;
    let mut unmoved = 0;
    while gop.sets + 1 + RETURN_SETS <= MAX_SETS {
        // Écarté avant le choix, et non après : un mode plus petit que
        // celui du départ ne doit pas passer devant un plus grand.
        let left = modes.iter().zip(failed).map(|(mode, failed)| {
            let area = mode.width.saturating_mul(mode.height);
            let native = panel.bounds && panel.native == Some((mode.width, mode.height));
            // Après un échec, un mode qui ne vaut pas mieux que celui du
            // départ n'est plus un choix.
            let worse = area < floor || (failure.is_some() && area == floor);
            Candidate {
                kind: if failed || (worse && !native) {
                    PixelKind::BltOnly
                } else {
                    mode.kind
                },
                ..*mode
            }
        });
        let Some(pick) = panel.survey(left).pick else {
            break;
        };
        let already = modes
            .get(pick.rank)
            .is_some_and(|wanted| in_place(wanted, &gop.current()));
        if floor > 0 && !*proven && !lost && !already {
            match try_return(gop, start) {
                Return::Proven => *proven = true,
                Return::Impossible => return Err(Kept::NoReturn),
                // Plus rien à préserver : tout mode utilisable vaut mieux.
                Return::Lost => {
                    (moved, lost) = (true, true);
                    floor = usable_area(&gop.current());
                    continue;
                }
            }
        }
        match attempt(gop, modes, pick.rank, note) {
            Ok(attempt) => return Ok((attempt, pick.why)),
            Err(kept) => {
                failure.get_or_insert(kept);
                moved |= kept != Kept::Refused || gop.current() != first;
                // Une taille refusée l'est dans tous ses formats.
                for (failed, mode) in failed.iter_mut().zip(modes) {
                    *failed |= (mode.width, mode.height) == (pick.width, pick.height);
                }
                // Deux modes acceptés sans que la description bouge : elle
                // est figée, plus rien de ce qu'elle dit ne compte.
                unmoved += usize::from(size(&gop.current()) == start.size && kept == Kept::Ignored);
                if unmoved == 2 {
                    break;
                }
            }
        }
    }
    if moved && !(start.restore(gop) && (lost || floor == 0 || usable_area(&gop.current()) > 0)) {
        return Err(Kept::Stuck);
    }
    let offered = || panel.survey(modes.iter().copied()).pick.is_some();
    Err(failure.unwrap_or_else(|| {
        if offered() {
            Kept::Larger
        } else {
            Kept::NoMode
        }
    }))
}

/// Ce qu'est devenu le mode posé, relu juste avant de le transmettre.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    /// Toujours là.
    Kept,
    /// Le micrologiciel en avait changé : posé de nouveau.
    SetAgain,
    /// Le micrologiciel en a changé, et n'a pas voulu le reprendre.
    Lost,
}

/// Vérifie que `gop` est encore dans le mode de rang `rank` et de taille
/// `wanted`, où le noyau sait écrire, et l'y remet une fois sinon. À défaut
/// l'écran reste où il est si le noyau sait y écrire, sinon le mode `start`
/// est remis.
pub fn hold(gop: &mut impl Gop, rank: usize, wanted: (usize, usize), start: Entry) -> Held {
    let good = |mode: Mode| size(&mode) == wanted && usable_area(&mode) > 0;
    if good(gop.current()) {
        return Held::Kept;
    }
    if gop.set_rank(rank).is_ok() && good(gop.current()) {
        return Held::SetAgain;
    }
    if usable_area(&gop.current()) == 0 {
        start.restore(gop);
    }
    Held::Lost
}

/// Ce qu'un mode demandé est devenu, en un octet par mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fate {
    /// Pris.
    Taken,
    /// `SetMode` refusé.
    Refused,
    /// `SetMode` accepté sans effet.
    NoEffect,
    /// `SetMode` accepté, écran dans un autre mode.
    Elsewhere,
    /// Sans tampon d'image.
    NoBuffer,
    /// Tampon d'image annoncé trop petit.
    TooSmall,
}

impl Fate {
    const FAILURES: [Self; 5] = [
        Self::Refused,
        Self::NoEffect,
        Self::Elsewhere,
        Self::NoBuffer,
        Self::TooSmall,
    ];

    /// Ce que devient un mode qui a reçu cette réponse.
    #[must_use]
    pub const fn of(answer: Answer) -> Self {
        match answer {
            Answer::Already | Answer::Set | Answer::Clipped(_) => Self::Taken,
            Answer::Refused(_) => Self::Refused,
            Answer::NoEffect => Self::NoEffect,
            Answer::Elsewhere(..) => Self::Elsewhere,
            Answer::NoBuffer => Self::NoBuffer,
            Answer::TooSmall { .. } => Self::TooSmall,
        }
    }

    /// Code d'un octet, jamais 0 (0 : pas demandé).
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::Taken => 1,
            Self::Refused => 2,
            Self::NoEffect => 3,
            Self::NoBuffer => 4,
            Self::TooSmall => 5,
            Self::Elsewhere => 6,
        }
    }

    /// Ce qui a le code `code` ([`Self::code`]) ; `None` : rien.
    #[must_use]
    pub const fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            1 => Self::Taken,
            2 => Self::Refused,
            3 => Self::NoEffect,
            4 => Self::NoBuffer,
            5 => Self::TooSmall,
            6 => Self::Elsewhere,
            _ => return None,
        })
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Taken => "pris",
            Self::Refused => "SetMode refuse",
            Self::NoEffect => "SetMode sans effet",
            Self::Elsewhere => "SetMode ailleurs",
            Self::NoBuffer => "sans tampon",
            Self::TooSmall => "tampon trop court",
        }
    }
}

/// La ligne `boot: choix:` du démarrage de diagnostic : le mode du départ,
/// le nombre de modes, le mode pris, et pourquoi chacun des autres ne l'est
/// pas. En français sans accents : la console du micrologiciel ne les a pas
/// toujours.
#[derive(Debug, Clone, Copy)]
pub struct Told<'a, F> {
    /// Taille du mode du départ.
    pub start: (usize, usize),
    /// Son numéro annoncé.
    pub number: u32,
    /// Nombre de modes annoncé.
    pub count: u32,
    /// Vrai si sa description est, à l'identique, celle d'un mode lu.
    pub listed: bool,
    /// Taille de l'écran maintenant.
    pub now: (usize, usize),
    /// Relecture avant Silex, si elle a eu lieu.
    pub held: Option<Held>,
    /// Les modes lus.
    pub modes: &'a [Candidate],
    /// La dalle, si elle borne le choix.
    pub panel: Option<(usize, usize)>,
    /// Ce que le mode de ce rang est devenu ; `None` : pas demandé.
    pub fate: F,
}

/// Tailles écrites au plus pour une raison.
const TOLD_SIZES: usize = 6;

impl<F: Fn(usize) -> Option<Fate>> core::fmt::Display for Told<'_, F> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let (width, height) = self.start;
        write!(
            f,
            "{} modes, au depart {width}x{height} (no {}",
            self.count, self.number
        )?;
        if self.number >= self.count {
            f.write_str(", hors liste")?;
        } else if !self.listed {
            f.write_str(", decrit autrement dans la liste")?;
        }
        let (width, height) = self.now;
        write!(f, "), pris {width}x{height}")?;
        match self.held {
            Some(Held::SetAgain) => f.write_str(" (change par le micrologiciel, remis)")?,
            Some(Held::Lost) => f.write_str(" (change par le micrologiciel, non repris)")?,
            Some(Held::Kept) | None => {}
        }
        let kept = width.saturating_mul(height);
        let larger = |mode: &Candidate| mode.width.saturating_mul(mode.height) > kept;
        let left = || {
            self.modes
                .iter()
                .enumerate()
                .filter(|(_, mode)| (mode.width, mode.height) != self.now)
                .map(|(rank, mode)| (mode, (self.fate)(rank), verdict(*mode, self.panel)))
        };
        let group =
            |f: &mut core::fmt::Formatter<'_>,
             why: &str,
             wanted: &dyn Fn(&Candidate, Option<Fate>, Verdict) -> bool| {
                let mut count = 0_usize;
                for (mode, ..) in
                    left().filter(|(mode, fate, verdict)| wanted(mode, *fate, *verdict))
                {
                    if count == 0 {
                        write!(f, " ; {why} :")?;
                    }
                    if count < TOLD_SIZES {
                        write!(f, " {}x{}", mode.width, mode.height)?;
                    }
                    count += 1;
                }
                match count.saturating_sub(TOLD_SIZES) {
                    0 => Ok(()),
                    more => write!(f, " +{more}"),
                }
            };
        for failure in Fate::FAILURES {
            group(f, failure.as_str(), &|_, fate, _| fate == Some(failure))?;
        }
        for (skip, why) in [
            (Verdict::OverPanel, "plus grands que la dalle"),
            (Verdict::OverLimit, "au-dela de 3840x2400"),
            (Verdict::BltOnly, "sans tampon direct"),
            (Verdict::BitMask, "pixels inconnus"),
            (Verdict::TooSmall, "trop etroits"),
            (Verdict::Usable, "non essayes"),
        ] {
            group(f, why, &|mode, fate, verdict| {
                fate.is_none() && verdict == skip && larger(mode)
            })?;
        }
        let smaller = left()
            .filter(|(mode, fate, _)| fate.is_none() && !larger(mode))
            .count();
        if smaller > 0 {
            write!(f, " ; pas plus grands : {smaller}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::string::String;
    use std::vec::Vec;

    /// Un mode du micrologiciel simulé.
    #[derive(Clone, Copy)]
    struct Offered {
        width: usize,
        height: usize,
        stride: usize,
        kind: PixelKind,
        /// `FrameBufferSize` une fois posé.
        bytes: usize,
        /// Réponse de `SetMode` (0 : accepté).
        status: usize,
        /// Rang du mode où l'écran va vraiment ; `None` : celui-ci.
        lands: Option<usize>,
    }

    const fn offer(width: usize, height: usize) -> Offered {
        Offered {
            width,
            height,
            stride: width,
            kind: PixelKind::Bgr,
            bytes: width * height * 4,
            status: 0,
            lands: None,
        }
    }

    /// Micrologiciel simulé.
    struct Fake {
        offers: Vec<Offered>,
        /// Mode annoncé.
        now: Mode,
        /// Mode du matériel, quoi que `now` en dise.
        hardware: Mode,
        /// Rang du mode au numéro annoncé.
        number: Option<usize>,
        /// Le numéro annoncé ne suit pas `SetMode`.
        stuck_number: bool,
        /// La description annoncée ne suit pas `SetMode`.
        frozen: bool,
        /// Modes demandés, dans l'ordre.
        asked: Vec<usize>,
    }

    const REFUSED: usize = 0x8000_0000_0000_0003;

    impl Fake {
        /// Démarre dans le mode `start` de `offers`.
        fn new(offers: &[Offered], start: usize) -> Self {
            Self {
                offers: offers.to_vec(),
                now: shown(&offers[start]),
                hardware: shown(&offers[start]),
                number: Some(start),
                stuck_number: false,
                frozen: false,
                asked: Vec::new(),
            }
        }

        fn modes(&self) -> Vec<Candidate> {
            self.offers
                .iter()
                .map(|o| Candidate {
                    width: o.width,
                    height: o.height,
                    kind: o.kind,
                })
                .collect()
        }

        /// Le choix tel que le chargeur le fait, avec ce qui a été noté.
        fn choose(&mut self, panel: Panel) -> (Result<Why, Kept>, Vec<Attempt>) {
            let modes = self.modes();
            let mut notes = Vec::new();
            let result = choose(self, &modes, panel, &mut false, &mut |attempt| {
                notes.push(attempt);
            });
            assert!(self.asked.len() <= MAX_SETS, "{:?}", self.asked);
            (result.map(|(_, why)| why), notes)
        }

        /// Le choix manuel du mode `rank`.
        fn apply(&mut self, rank: usize) -> Result<Answer, Kept> {
            let modes = self.modes();
            apply(self, &modes, rank, &mut false, &mut |_| ()).map(|attempt| attempt.answer)
        }

        fn size(&self) -> (usize, usize) {
            size(&self.hardware)
        }
    }

    fn shown(offer: &Offered) -> Mode {
        Mode {
            width: offer.width,
            height: offer.height,
            stride: offer.stride,
            kind: offer.kind,
            framebuffer_bytes: offer.bytes,
        }
    }

    impl Gop for Fake {
        fn rank(&self) -> Option<usize> {
            self.number
        }
        fn current(&mut self) -> Mode {
            self.now
        }
        fn set_rank(&mut self, rank: usize) -> Result<(), usize> {
            self.asked.push(rank);
            let offer = self.offers.get(rank).copied().ok_or(REFUSED)?;
            if offer.status != 0 {
                return Err(offer.status);
            }
            let rank = offer.lands.unwrap_or(rank);
            self.hardware = shown(&self.offers[rank]);
            if !self.frozen {
                self.now = self.hardware;
            }
            if !self.stuck_number {
                self.number = Some(rank);
            }
            Ok(())
        }
    }

    const NO_EDID: Panel = Panel {
        native: None,
        bounds: false,
    };
    const DALLE: Panel = Panel {
        native: Some((1920, 1200)),
        bounds: true,
    };

    /// Ce qu'un portable offre sur une dalle de 1 920 × 1 200.
    fn laptop() -> [Offered; 5] {
        [
            offer(640, 480),
            offer(800, 600),
            offer(1024, 768),
            offer(1920, 1080),
            offer(1920, 1200),
        ]
    }

    /// Le mode courant décrit autrement que dans la liste (pas de ligne,
    /// format) : le mode natif est pris quand même.
    #[test]
    fn a_current_mode_described_otherwise_than_in_the_list_does_not_stop_the_choice() {
        for panel in [DALLE, NO_EDID] {
            for kind in [PixelKind::Bgr, PixelKind::Rgb] {
                let mut gop = Fake::new(&laptop(), 1);
                gop.now.stride = 832;
                gop.now.framebuffer_bytes = 832 * 600 * 4;
                gop.now.kind = kind;
                let (result, _) = gop.choose(panel);
                assert!(result.is_ok(), "{result:?}");
                assert_eq!(gop.size(), (1920, 1200));
            }
        }
    }

    /// Le numéro annoncé est faux : le mode du départ est retrouvé à sa
    /// taille.
    #[test]
    fn the_first_mode_comes_back_even_when_its_number_lies() {
        for number in [Some(1), Some(0), None] {
            let mut gop = Fake::new(&laptop(), 1);
            (gop.number, gop.stuck_number) = (number, true);
            let modes = gop.modes();
            let start = Entry::of(&mut gop, &modes);
            assert_eq!(start.rank, Some(1));
            assert_eq!(gop.choose(DALLE).0, Ok(Why::Panel));
            assert!(start.restore(&mut gop));
            assert_eq!(gop.size(), (800, 600));
        }
    }

    /// Un retour n'est dit réussi que si l'écran est revenu.
    #[test]
    fn a_return_that_lands_elsewhere_is_not_a_return() {
        let mut offers = laptop();
        offers[1].lands = Some(0);
        let mut gop = Fake::new(&offers, 1);
        let modes = gop.modes();
        let start = Entry::of(&mut gop, &modes);
        assert!(!start.restore(&mut gop));
        offers[1] = Offered {
            status: REFUSED,
            ..offer(800, 600)
        };
        assert!(!start.restore(&mut Fake::new(&offers, 1)));
    }

    /// Aucun moyen de revenir (mode courant hors de la liste, ou refusé) :
    /// l'écran marche, il n'est pas quitté, ni au choix ni à la main.
    #[test]
    fn a_working_screen_is_not_left_without_a_proven_way_back() {
        let stale = laptop().map(|o| Offered {
            bytes: 800 * 600 * 4,
            ..o
        });
        for offers in [laptop(), stale] {
            let mut unlisted = Fake::new(&offers, 1);
            unlisted.now.width = 720;
            unlisted.hardware.width = 720;
            unlisted.number = None;
            let mut refused = Fake::new(&offers, 1);
            refused.offers[1].status = REFUSED;
            for mut gop in [unlisted, refused] {
                let first = gop.hardware;
                assert_eq!(gop.choose(DALLE).0, Err(Kept::NoReturn));
                assert_eq!(gop.hardware, first);
                assert_eq!(gop.apply(4), Err(Kept::NoReturn));
                assert_eq!(gop.hardware, first);
                assert!(kernel_screen(&gop.hardware).is_ok());
            }
        }
    }

    /// L'essai du retour fait lui-même perdre le mode : tout mode
    /// utilisable est alors bon à prendre.
    #[test]
    fn a_way_back_that_leads_elsewhere_still_ends_on_a_usable_screen() {
        let mut offers = laptop();
        offers[1].lands = Some(0);
        offers[0].bytes = 16;
        let mut gop = Fake::new(&offers, 1);
        assert_eq!(gop.choose(DALLE).0, Ok(Why::Panel));
        assert_eq!(gop.size(), (1920, 1200));
        assert_eq!(Fake::new(&offers, 1).apply(4), Err(Kept::Stuck));
    }

    /// `SetMode` accepté, `FrameBufferSize` resté à celui du premier mode :
    /// aucun grand mode n'est cru, le mode du départ revient et les tailles
    /// sont dites.
    #[test]
    fn a_framebuffer_size_that_never_follows_the_mode_is_not_trusted() {
        let stale = 800 * 600 * 4;
        let offers = laptop().map(|o| Offered { bytes: stale, ..o });
        let mut gop = Fake::new(&offers, 1);
        let (result, notes) = gop.choose(DALLE);
        assert_eq!(result, Err(Kept::Unusable));
        assert_eq!(gop.size(), (800, 600));
        assert_eq!(
            notes.iter().map(|n| n.rank).collect::<Vec<_>>(),
            [4, 3, 2],
            "du meilleur au moins bon"
        );
        assert_eq!(
            notes[0].answer,
            Answer::TooSmall {
                announced: stale,
                needed: 1920 * 1200 * 4
            }
        );
    }

    /// Même défaut sur le seul mode natif : le suivant, pas 800 × 600.
    #[test]
    fn a_mode_whose_framebuffer_is_too_small_gives_way_to_the_next_one() {
        let mut offers = laptop();
        offers[4].bytes = 800 * 600 * 4;
        let mut gop = Fake::new(&offers, 1);
        assert_eq!(gop.choose(DALLE).0, Ok(Why::Fitting));
        assert_eq!(gop.size(), (1920, 1080));
    }

    /// Pas de ligne plus large que la largeur, taille annoncée comptée sans
    /// lui : le mode natif est gardé, borné aux lignes qui tiennent.
    #[test]
    fn a_wider_stride_left_out_of_the_size_keeps_the_mode_within_the_buffer() {
        let mut offers = laptop();
        offers[4].stride = 2048;
        for (bytes, answer) in [
            (1920 * 1200 * 4, Answer::Clipped(1125)),
            // La dernière ligne sans son bord : elle est retirée, le noyau
            // compterait le bord.
            (9_829_888, Answer::Clipped(1199)),
            (2048 * 1200 * 4, Answer::Set),
        ] {
            offers[4].bytes = bytes;
            let mut gop = Fake::new(&offers, 1);
            let (result, notes) = gop.choose(DALLE);
            assert_eq!((result, notes[0].answer), (Ok(Why::Panel), answer));
            assert_eq!(gop.size(), (1920, 1200));
            let kept = fit_rows(gop.now);
            assert!(kept.stride * kept.height * 4 <= bytes);
        }
    }

    /// Déjà dans le mode voulu, mais coupé : posé de nouveau, pour que
    /// `SetMode` efface le bas de l'écran que personne n'écrira.
    #[test]
    fn a_clipped_mode_already_in_place_is_set_again_to_clear_it() {
        let mut offers = laptop();
        offers[4].stride = 2048;
        let mut gop = Fake::new(&offers, 4);
        let (result, notes) = gop.choose(DALLE);
        assert_eq!(result, Ok(Why::Panel));
        assert_eq!(notes[0].answer, Answer::Clipped(1125));
        assert!(!gop.asked.is_empty());
    }

    /// Mode natif absent ou refusé : le plus grand des autres, même quand un
    /// plus petit a les proportions de la dalle.
    #[test]
    fn without_the_native_mode_a_smaller_mode_of_the_right_shape_does_not_win() {
        for shaped in [offer(640, 400), offer(1280, 800)] {
            let offers = [shaped, offer(800, 600), offer(1920, 1080)];
            let mut gop = Fake::new(&offers, 1);
            assert_eq!(gop.choose(DALLE).0, Ok(Why::Fitting));
            assert_eq!(gop.size(), (1920, 1080));
            let refused = Offered {
                status: REFUSED,
                ..offer(1920, 1200)
            };
            let mut gop = Fake::new(&[shaped, offer(800, 600), offer(1920, 1080), refused], 1);
            assert_eq!(gop.choose(DALLE).0, Ok(Why::Fitting));
            assert_eq!(gop.size(), (1920, 1080));
        }
    }

    /// Le cinquième meilleur mode est encore essayé.
    #[test]
    fn five_modes_are_tried_before_the_first_one_is_kept() {
        let mut offers: Vec<_> = (0..12).map(|n| offer(1920 - n * 16, 1200)).collect();
        for refused in offers.iter_mut().take(4) {
            refused.status = REFUSED;
        }
        offers.push(offer(800, 600));
        let mut gop = Fake::new(&offers, 12);
        let (result, notes) = gop.choose(DALLE);
        assert_eq!(result, Ok(Why::Fitting));
        assert_eq!(gop.size(), (1920 - 4 * 16, 1200));
        assert_eq!(notes.len(), 5);
        assert_eq!(notes[0].answer, Answer::Refused(REFUSED));
    }

    /// `SetMode` est appelé [`MAX_SETS`] fois au plus, retour compris, si
    /// longue que soit la liste et quoi qu'il réponde.
    #[test]
    fn a_long_list_of_bad_modes_costs_a_bounded_number_of_calls() {
        let good = offer(800, 600);
        for bad in [
            Offered { bytes: 64, ..good },
            Offered {
                status: REFUSED,
                ..good
            },
            Offered {
                lands: Some(1),
                ..good
            },
        ] {
            let mut offers = std::vec![
                good,
                Offered {
                    bytes: 64,
                    ..offer(700, 500)
                }
            ];
            offers.extend((0..MAX_MODES - 2).map(|n| Offered {
                width: 900 + n,
                ..bad
            }));
            let mut gop = Fake::new(&offers, 0);
            assert!(gop.choose(NO_EDID).0.is_err());
            assert_eq!(gop.size(), (800, 600));
            assert!(gop.asked.len() <= MAX_SETS);
            // Les meilleurs d'abord.
            assert_eq!(gop.asked[1], MAX_MODES - 1);
        }
    }

    /// Une taille qui a échoué n'est pas redemandée dans un autre mode.
    #[test]
    fn a_size_that_failed_is_not_asked_again() {
        let short = Offered {
            bytes: 64,
            ..offer(1920, 1200)
        };
        let twin = Offered {
            kind: PixelKind::Rgb,
            ..short
        };
        let mut gop = Fake::new(&[offer(800, 600), short, twin, short, offer(1920, 1080)], 0);
        let (result, notes) = gop.choose(DALLE);
        assert_eq!((result, notes.len()), (Ok(Why::Fitting), 2));
        assert_eq!(gop.size(), (1920, 1080));
    }

    /// `SetMode` accepté sans effet : ce n'est pas un succès, le suivant
    /// est essayé.
    #[test]
    fn an_accepted_mode_that_changes_nothing_gives_way_to_the_next_one() {
        let mut offers = laptop();
        offers[4].lands = Some(1);
        let mut gop = Fake::new(&offers, 1);
        let (result, notes) = gop.choose(DALLE);
        assert_eq!(result, Ok(Why::Fitting));
        assert_eq!(gop.size(), (1920, 1080));
        assert_eq!(notes[0].answer, Answer::NoEffect);
    }

    /// La description ne suit jamais `SetMode`, le matériel si : rien n'est
    /// cru, et le mode du départ est posé de nouveau.
    #[test]
    fn a_frozen_description_brings_the_hardware_back_to_the_first_mode() {
        let mut gop = Fake::new(&laptop(), 1);
        gop.frozen = true;
        let (result, notes) = gop.choose(DALLE);
        assert_eq!(result, Err(Kept::Ignored));
        assert_eq!(gop.size(), (800, 600));
        assert_eq!(notes.len(), 2);
        assert_eq!(gop.apply(3), Err(Kept::Ignored));
        assert_eq!(gop.size(), (800, 600));
    }

    /// `SetMode` accepté, l'écran part dans un autre mode : ni pris ni dit
    /// natif, et jamais laissé là.
    #[test]
    fn a_mode_that_lands_elsewhere_is_judged_for_what_it_is() {
        let mut offers = laptop();
        offers[4].lands = Some(0);
        let mut gop = Fake::new(&offers, 1);
        let (result, notes) = gop.choose(DALLE);
        assert_eq!(result, Ok(Why::Fitting));
        assert_eq!(gop.size(), (1920, 1080));
        assert_eq!(notes[0].answer, Answer::Elsewhere(640, 480));
        for offer in &mut offers[2..] {
            offer.lands = Some(0);
        }
        let mut gop = Fake::new(&offers, 1);
        assert_eq!(gop.choose(DALLE).0, Err(Kept::Ignored));
        assert_eq!(gop.size(), (800, 600));
        assert_eq!(gop.apply(4), Err(Kept::Ignored));
        assert_eq!(gop.size(), (800, 600));
    }

    /// Un refus qui dérègle le mode sans changer sa taille : remis.
    #[test]
    fn a_refusal_that_changes_only_the_format_is_undone() {
        struct Rude(Fake);
        impl Gop for Rude {
            fn rank(&self) -> Option<usize> {
                self.0.rank()
            }
            fn current(&mut self) -> Mode {
                self.0.current()
            }
            fn set_rank(&mut self, rank: usize) -> Result<(), usize> {
                self.0.set_rank(rank).inspect_err(|_| {
                    self.0.now.kind = PixelKind::BitMask;
                })
            }
        }
        let mut offers = laptop();
        offers[4].status = REFUSED;
        let mut gop = Rude(Fake::new(&offers, 1));
        let modes = gop.0.modes();
        let result = apply(&mut gop, &modes, 4, &mut false, &mut |_| ());
        assert_eq!(result, Err(Kept::Refused));
        assert_eq!(gop.current(), shown(&offer(800, 600)));
    }

    /// Le micrologiciel remet son mode avant la transmission : repris une
    /// fois ; sinon l'écran reste où le noyau sait écrire.
    #[test]
    fn a_mode_undone_behind_our_back_is_set_again() {
        let mut gop = Fake::new(&laptop(), 1);
        let modes = gop.modes();
        let start = Entry::of(&mut gop, &modes);
        let wanted = (1920, 1200);
        assert_eq!(gop.choose(DALLE).0, Ok(Why::Panel));
        assert_eq!(hold(&mut gop, 4, wanted, start), Held::Kept);
        gop.now = shown(&offer(800, 600));
        assert_eq!(hold(&mut gop, 4, wanted, start), Held::SetAgain);
        assert_eq!(gop.size(), wanted);
        // Même taille, tampon perdu.
        gop.now.framebuffer_bytes = 0;
        assert_eq!(hold(&mut gop, 4, wanted, start), Held::SetAgain);
        gop.now = shown(&offer(800, 600));
        gop.offers[4].status = REFUSED;
        assert_eq!(hold(&mut gop, 4, wanted, start), Held::Lost);
        assert_eq!(size(&gop.now), (800, 600));
        // Perdu dans un mode sans écran pour le noyau : celui du départ.
        gop.now.framebuffer_bytes = 0;
        assert_eq!(hold(&mut gop, 4, wanted, start), Held::Lost);
        assert!(kernel_screen(&gop.now).is_ok());
    }

    /// L'écran n'est pas réduit ; déjà au bon mode, rien n'est demandé.
    #[test]
    fn the_screen_is_never_reduced_and_a_mode_in_place_is_not_asked_again() {
        let mut gop = Fake::new(&laptop(), 4);
        let (result, notes) = gop.choose(DALLE);
        assert_eq!((result, notes[0].answer), (Ok(Why::Panel), Answer::Already));
        assert!(gop.asked.is_empty());
        // Un mode au-delà de ce que le chargeur choisit reste.
        let mut gop = Fake::new(&[offer(5120, 3200), offer(1920, 1200)], 0);
        assert_eq!(gop.choose(NO_EDID).0, Err(Kept::Larger));
        assert!(gop.asked.is_empty());
        // La dalle d'une autre sortie ne réduit rien non plus.
        let other = Panel {
            native: Some((1024, 768)),
            bounds: false,
        };
        let mut gop = Fake::new(&laptop(), 3);
        assert_eq!(gop.choose(other).0, Ok(Why::Largest));
        assert_eq!(gop.size(), (1920, 1200));
        // Le mode natif passe avant un mode en place plus grand que la dalle.
        let mut gop = Fake::new(&[offer(2560, 1600), offer(1920, 1200)], 0);
        assert_eq!(gop.choose(DALLE).0, Ok(Why::Panel));
        assert_eq!(gop.size(), (1920, 1200));
        // Aucun mode utilisable.
        let mut gop = Fake::new(&[offer(320, 200)], 0);
        assert_eq!(gop.choose(NO_EDID).0, Err(Kept::NoMode));
        let mut gop = Fake::new(&[offer(800, 600)], 0);
        gop.offers.clear();
        assert_eq!(gop.choose(NO_EDID).0, Err(Kept::NoMode));
    }

    /// Un mode en place où le noyau ne sait pas écrire n'est pas gardé pour
    /// sa taille, et le quitter ne demande pas de retour.
    #[test]
    fn a_large_mode_the_kernel_cannot_write_is_left() {
        for kind in [PixelKind::BltOnly, PixelKind::BitMask] {
            let blind = Offered {
                kind,
                ..offer(5120, 3200)
            };
            let mut gop = Fake::new(&[blind, offer(800, 600)], 0);
            gop.offers[0].status = REFUSED;
            assert_eq!(gop.choose(NO_EDID).0, Ok(Why::Largest));
            assert_eq!(gop.size(), (800, 600));
        }
    }

    /// Valeurs hostiles : ni débordement, ni mode gardé sans tampon.
    #[test]
    fn hostile_values_are_refused_without_overflow() {
        for (stride, bytes) in [
            (usize::MAX, usize::MAX),
            (usize::MAX / 4 / 1200, usize::MAX),
            (0, usize::MAX),
            (1919, usize::MAX),
            (usize::MAX, 1),
            (1920, 0),
            (1920, 3),
        ] {
            let mut offers = laptop();
            (offers[4].stride, offers[4].bytes) = (stride, bytes);
            let mut gop = Fake::new(&offers, 1);
            assert_eq!(gop.choose(DALLE).0, Ok(Why::Fitting), "{stride} {bytes}");
            assert_eq!(gop.size(), (1920, 1080));
        }
        let mut gop = Fake::new(&laptop(), 1);
        (gop.now.width, gop.now.height) = (usize::MAX, usize::MAX);
        gop.number = Some(usize::MAX);
        assert_eq!(gop.choose(DALLE).0, Ok(Why::Panel));
    }

    /// Des modes que `QueryMode` ne décrit pas, au milieu de la liste ou
    /// sans fin : sautés, numéros gardés, lectures bornées.
    #[test]
    fn modes_the_firmware_does_not_describe_are_skipped_and_keep_their_numbers() {
        let mode = |number: u32| Candidate {
            width: 640 + number as usize,
            height: 480,
            kind: PixelKind::Bgr,
        };
        let modes = Modes::read(5, |n| (n != 1 && n != 2).then(|| mode(n)));
        assert_eq!(modes.as_slice(), [mode(0), mode(3), mode(4)]);
        assert_eq!(modes.number(1), Some(3));
        assert_eq!((modes.rank(3), modes.rank(1)), (Some(1), None));
        assert_eq!(modes.number(3), None);
        let mut calls = 0;
        let none = Modes::read(u32::MAX, |_| {
            calls += 1;
            None
        });
        assert_eq!((none.as_slice().len(), calls), (0, MAX_MODES));
        assert_eq!(
            Modes::read(u32::MAX, |n| Some(mode(n))).as_slice().len(),
            MAX_MODES
        );
    }

    #[test]
    fn each_fate_has_its_own_nonzero_code() {
        let all = (0..=u8::MAX).filter_map(|code| Fate::from_code(code).map(|f| (code, f)));
        assert!(all.clone().all(|(code, f)| code != 0 && f.code() == code));
        assert_eq!(all.count(), 6);
    }

    /// La ligne du diagnostic : le départ, le mode pris, chaque raison.
    #[test]
    fn the_diagnostic_line_tells_the_start_the_choice_and_every_reason() {
        let mut offers = laptop().to_vec();
        offers[4].status = REFUSED;
        offers.push(offer(2560, 1600));
        offers.push(Offered {
            kind: PixelKind::BltOnly,
            ..offer(2048, 1152)
        });
        let mut gop = Fake::new(&offers, 1);
        let modes = gop.modes();
        let (_, notes) = gop.choose(DALLE);
        let told = Told {
            start: (800, 600),
            number: 1,
            count: 7,
            listed: true,
            now: gop.size(),
            held: None,
            modes: &modes,
            panel: DALLE.native,
            fate: |rank| {
                notes
                    .iter()
                    .find(|n| n.rank == rank)
                    .map(|n| Fate::of(n.answer))
            },
        };
        assert_eq!(
            std::format!("{told}"),
            "7 modes, au depart 800x600 (no 1), pris 1920x1080 ; \
             SetMode refuse : 1920x1200 ; plus grands que la dalle : 2560x1600 ; \
             sans tampon direct : 2048x1152 ; pas plus grands : 3"
        );
        let other = Told {
            number: 9,
            held: Some(Held::SetAgain),
            ..told
        };
        let text: String = std::format!("{other}");
        assert!(text.starts_with(
            "7 modes, au depart 800x600 (no 9, hors liste), pris 1920x1080 \
             (change par le micrologiciel, remis) ; "
        ));
        let unlike = Told {
            listed: false,
            ..told
        };
        assert!(std::format!("{unlike}").contains("(no 1, decrit autrement dans la liste)"));
        // Lisible par toute console de micrologiciel.
        assert!(text.is_ascii());
    }
}
