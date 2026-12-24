//! La pose du mode d'écran : essayer le mode retenu, juger ce que le
//! micrologiciel en a vraiment fait, passer au suivant, remettre celui du
//! départ. Le GOP est derrière un petit trait ([`Gop`]) : le chargeur y
//! branche le vrai, les essais de l'hôte un micrologiciel simulé. Rien de
//! ce que le GOP annonce n'est cru sans contrôle.

use crate::modes::{
    Candidate, Kept, MAX_MODES, Survey, Verdict, Why, survey, survey_unbound, verdict,
};
use crate::output::{MIN_HEIGHT, MIN_WIDTH, Mode, PixelKind, fit_rows, kernel_screen};

/// Ce que la pose d'un mode demande à un GOP.
pub trait Gop {
    /// Nombre de modes annoncé (`Mode->MaxMode`).
    fn count(&self) -> u32;
    /// Numéro du mode courant annoncé (`Mode->Mode`).
    fn number(&self) -> u32;
    /// Mode courant, tel qu'annoncé (`Mode->Info`, `FrameBufferSize`) ; un
    /// tampon d'image nul ou mal aligné en fait un mode
    /// [`PixelKind::BltOnly`].
    fn current(&mut self) -> Mode;
    /// Demande le mode de rang `rank` parmi les modes lus.
    ///
    /// # Errors
    /// Le code UEFI du refus.
    fn set_rank(&mut self, rank: usize) -> Result<(), usize>;
    /// Demande le mode de numéro `number`.
    ///
    /// # Errors
    /// Le code UEFI du refus.
    fn set_number(&mut self, number: u32) -> Result<(), usize>;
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
    pub fn survey(self, modes: impl IntoIterator<Item = Candidate>) -> Survey {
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
    /// Son numéro ; `None` si celui que le GOP annonce n'existe pas.
    pub number: Option<u32>,
    /// Le premier mode lu de même taille et de même format.
    pub rank: Option<usize>,
    /// Sa taille.
    pub size: (usize, usize),
}

impl Entry {
    /// Le mode courant de `gop`, dont `modes` sont les modes lus.
    pub fn of(gop: &mut impl Gop, modes: &[Candidate]) -> Self {
        let current = gop.current();
        let number = gop.number();
        Self {
            number: (number < gop.count()).then_some(number),
            rank: modes.iter().position(|mode| same(mode, &current)),
            size: size(&current),
        }
    }

    /// Remet ce mode : par son numéro, que le protocole donne ; si l'écran
    /// n'a alors pas sa taille (numéro faux), par son rang. Vrai si un
    /// `SetMode` a été accepté.
    pub fn restore(self, gop: &mut impl Gop) -> bool {
        let by_number = self.number.is_some_and(|n| gop.set_number(n).is_ok());
        if by_number && size(&gop.current()) == self.size {
            return true;
        }
        self.rank.is_some_and(|rank| gop.set_rank(rank).is_ok()) || by_number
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
    /// `SetMode` accepté, mais l'écran est resté dans le mode d'avant.
    NoEffect,
    /// Posé, sans tampon d'image où écrire : mode d'avant remis.
    NoBuffer,
    /// Posé, mais le tampon annoncé est trop petit pour lui : mode d'avant
    /// remis.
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

/// Pose le mode `rank` de `modes`, et dit à `note` ce qui en est advenu.
/// Un échec laisse ou remet le mode d'avant.
///
/// # Errors
/// Pourquoi le mode d'avant est toujours là.
pub fn apply(
    gop: &mut impl Gop,
    modes: &[Candidate],
    rank: usize,
    note: &mut impl FnMut(Attempt),
) -> Result<Attempt, Kept> {
    let wanted = modes.get(rank).ok_or(Kept::NoMode)?;
    let before = Entry::of(gop, modes);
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
    let current = gop.current();
    if same(wanted, &current) && kernel_screen(&fit_rows(current)).is_ok() {
        return Ok(answered(Answer::Already));
    }
    if let Err(status) = gop.set_rank(rank) {
        answered(Answer::Refused(status));
        // Un mode laissé à moitié posé par le refus : celui d'avant.
        if size(&gop.current()) != before.size {
            before.restore(gop);
        }
        return Err(Kept::Refused);
    }
    let now = gop.current();
    if size(&now) == before.size && before.size != (wanted.width, wanted.height) {
        answered(Answer::NoEffect);
        return Err(Kept::Refused);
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
    before.restore(gop);
    Err(Kept::Unusable)
}

/// Choisit le mode d'écran parmi `modes` (ceux de `gop`, dans son ordre) et
/// le pose : le mode que `panel` fait retenir, puis, tant que le
/// micrologiciel refuse, le meilleur des autres. Tous les modes meilleurs
/// que celui du départ sont essayés avant de garder celui-ci ; l'écran
/// n'est jamais réduit, sauf au mode natif de la dalle. Le mode du départ
/// n'a pas besoin d'être dans la liste.
///
/// # Errors
/// Pourquoi le mode du départ est toujours là.
pub fn choose(
    gop: &mut impl Gop,
    modes: &[Candidate],
    panel: Panel,
    note: &mut impl FnMut(Attempt),
) -> Result<(Attempt, Why), Kept> {
    let start = fit_rows(gop.current());
    // Un écran où le noyau ne saurait pas écrire n'est pas gardé pour sa
    // taille.
    let usable =
        kernel_screen(&start).is_ok() && start.width >= MIN_WIDTH && start.height >= MIN_HEIGHT;
    let floor = if usable {
        start.width.saturating_mul(start.height)
    } else {
        0
    };
    let mut failed = [false; MAX_MODES];
    let mut failure = None;
    for _ in 0..modes.len().min(MAX_MODES) {
        // Écarté avant le choix, et non après : un mode plus petit que
        // celui du départ mais aux proportions de la dalle passerait devant
        // un plus grand.
        let left = modes.iter().zip(failed).map(|(mode, failed)| {
            let area = mode.width.saturating_mul(mode.height);
            let native = panel.native == Some((mode.width, mode.height));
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
        match apply(gop, modes, pick.rank, note) {
            Ok(attempt) => return Ok((attempt, pick.why)),
            Err(kept) => {
                failure.get_or_insert(kept);
                if let Some(failed) = failed.get_mut(pick.rank) {
                    *failed = true;
                }
            }
        }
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
/// `wanted`, et l'y remet une fois sinon.
pub fn hold(gop: &mut impl Gop, rank: usize, wanted: (usize, usize)) -> Held {
    if size(&gop.current()) == wanted {
        return Held::Kept;
    }
    if gop.set_rank(rank).is_ok() && size(&gop.current()) == wanted {
        Held::SetAgain
    } else {
        Held::Lost
    }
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
    /// Sans tampon d'image.
    NoBuffer,
    /// Tampon d'image annoncé trop petit.
    TooSmall,
}

impl Fate {
    const FAILURES: [Self; 4] = [
        Self::Refused,
        Self::NoEffect,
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
            _ => return None,
        })
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Taken => "pris",
            Self::Refused => "SetMode refuse",
            Self::NoEffect => "SetMode sans effet",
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
        /// `SetMode` répond « accepté » et ne fait rien.
        ignored: bool,
    }

    const fn offer(width: usize, height: usize) -> Offered {
        Offered {
            width,
            height,
            stride: width,
            kind: PixelKind::Bgr,
            bytes: width * height * 4,
            status: 0,
            ignored: false,
        }
    }

    /// Micrologiciel simulé.
    struct Fake {
        offers: Vec<Offered>,
        now: Mode,
        number: u32,
        /// `Mode->Mode` toujours à cette valeur, quoi qu'on pose.
        stuck_number: bool,
        asked: Vec<usize>,
    }

    const REFUSED: usize = 0x8000_0000_0000_0003;

    impl Fake {
        /// Démarre dans le mode `start` de `offers`.
        fn new(offers: &[Offered], start: usize) -> Self {
            let mut fake = Self {
                offers: offers.to_vec(),
                now: shown(&offers[start]),
                number: start as u32,
                stuck_number: false,
                asked: Vec::new(),
            };
            fake.asked.clear();
            fake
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
            let result = choose(self, &modes, panel, &mut |attempt| notes.push(attempt));
            (result.map(|(_, why)| why), notes)
        }

        fn size(&self) -> (usize, usize) {
            (self.now.width, self.now.height)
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
        fn count(&self) -> u32 {
            self.offers.len() as u32
        }
        fn number(&self) -> u32 {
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
            if !offer.ignored {
                self.now = shown(&offer);
                if !self.stuck_number {
                    self.number = rank as u32;
                }
            }
            Ok(())
        }
        fn set_number(&mut self, number: u32) -> Result<(), usize> {
            self.set_rank(number as usize)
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

    /// Le mode courant décrit autrement que dans la liste (pas de ligne) :
    /// le mode natif est pris quand même.
    #[test]
    fn a_current_mode_described_otherwise_than_in_the_list_does_not_stop_the_choice() {
        for panel in [DALLE, NO_EDID] {
            let mut gop = Fake::new(&laptop(), 1);
            gop.now.stride = 832;
            gop.now.framebuffer_bytes = 832 * 600 * 4;
            let (result, _) = gop.choose(panel);
            assert!(result.is_ok(), "{result:?}");
            assert_eq!(gop.size(), (1920, 1200));
        }
    }

    /// Le mode courant absent de la liste, et son numéro hors de la liste :
    /// le retour est impossible, le choix non.
    #[test]
    fn a_current_mode_absent_from_the_list_does_not_stop_the_choice() {
        let mut gop = Fake::new(&laptop(), 1);
        gop.now.width = 720;
        gop.number = 77;
        let modes = gop.modes();
        let start = Entry::of(&mut gop, &modes);
        assert_eq!(
            start,
            Entry {
                number: None,
                rank: None,
                size: (720, 600)
            }
        );
        assert_eq!(gop.choose(DALLE).0, Ok(Why::Panel));
        assert_eq!(gop.size(), (1920, 1200));
        assert!(!start.restore(&mut gop));
        assert_eq!(gop.size(), (1920, 1200));
    }

    /// `SetMode` accepté, `FrameBufferSize` resté à celui du premier mode :
    /// aucun grand mode n'est cru, chacun est essayé, le mode du départ
    /// revient et les tailles sont dites.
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
            "tous les modes meilleurs, du meilleur au moins bon"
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
        let mut gop = Fake::new(&offers, 1);
        let (result, notes) = gop.choose(DALLE);
        assert_eq!(result, Ok(Why::Panel));
        assert_eq!(gop.size(), (1920, 1200));
        assert_eq!(notes[0].answer, Answer::Clipped(1125));
        let kept = fit_rows(gop.now);
        assert!(kept.stride * kept.height * 4 <= kept.framebuffer_bytes);
        // Compté avec lui : tout l'écran.
        offers[4].bytes = 2048 * 1200 * 4;
        let mut gop = Fake::new(&offers, 1);
        assert_eq!(gop.choose(DALLE).1[0].answer, Answer::Set);
    }

    /// Mode natif absent de la liste : le plus grand, même quand un petit
    /// mode a les proportions de la dalle.
    #[test]
    fn without_the_native_mode_a_tiny_mode_of_the_right_shape_does_not_win() {
        let offers = [
            offer(640, 400),
            offer(800, 600),
            offer(1024, 768),
            offer(1920, 1080),
        ];
        let mut gop = Fake::new(&offers, 1);
        assert_eq!(gop.choose(DALLE).0, Ok(Why::Fitting));
        assert_eq!(gop.size(), (1920, 1080));
    }

    /// Tous les grands modes refusés sauf le dernier : il est pris, si
    /// longue que soit la liste.
    #[test]
    fn every_better_mode_is_tried_before_the_first_one_is_kept() {
        let mut offers: Vec<_> = (0..12).map(|n| offer(1920 - n * 16, 1200)).collect();
        for refused in &mut offers {
            refused.status = REFUSED;
        }
        offers.push(offer(800, 600));
        offers.push(offer(1024, 768));
        let start = offers.len() - 2;
        let mut gop = Fake::new(&offers, start);
        let (result, notes) = gop.choose(DALLE);
        assert_eq!(result, Ok(Why::Fitting));
        assert_eq!(gop.size(), (1024, 768));
        assert_eq!(notes.len(), 13);
        assert_eq!(notes[0].answer, Answer::Refused(REFUSED));
        // Tous refusés : le mode du départ, et la raison.
        offers[start + 1].status = REFUSED;
        let mut gop = Fake::new(&offers, start);
        assert_eq!(gop.choose(DALLE).0, Err(Kept::Refused));
        assert_eq!(gop.size(), (800, 600));
    }

    /// `SetMode` accepté sans effet : ce n'est pas un succès.
    #[test]
    fn an_accepted_mode_that_changes_nothing_gives_way_to_the_next_one() {
        let mut offers = laptop();
        offers[4].ignored = true;
        let mut gop = Fake::new(&offers, 1);
        let (result, notes) = gop.choose(DALLE);
        assert_eq!(result, Ok(Why::Fitting));
        assert_eq!(gop.size(), (1920, 1080));
        assert_eq!(notes[0].answer, Answer::NoEffect);
    }

    /// Le micrologiciel remet son mode avant la transmission : repris une
    /// fois.
    #[test]
    fn a_mode_undone_behind_our_back_is_set_again() {
        let mut gop = Fake::new(&laptop(), 1);
        assert_eq!(gop.choose(DALLE).0, Ok(Why::Panel));
        assert_eq!(hold(&mut gop, 4, (1920, 1200)), Held::Kept);
        gop.now = shown(&offer(800, 600));
        assert_eq!(hold(&mut gop, 4, (1920, 1200)), Held::SetAgain);
        assert_eq!(gop.size(), (1920, 1200));
        gop.now = shown(&offer(800, 600));
        gop.offers[4].status = REFUSED;
        assert_eq!(hold(&mut gop, 4, (1920, 1200)), Held::Lost);
    }

    /// Le retour passe par le numéro annoncé ; s'il est faux, par le rang.
    #[test]
    fn the_first_mode_comes_back_even_when_its_number_lies() {
        for lies in [false, true] {
            let mut gop = Fake::new(&laptop(), 1);
            if lies {
                (gop.number, gop.stuck_number) = (0, true);
            }
            let modes = gop.modes();
            let start = Entry::of(&mut gop, &modes);
            assert_eq!(gop.choose(DALLE).0, Ok(Why::Panel));
            assert!(start.restore(&mut gop));
            assert_eq!(gop.size(), (800, 600), "{lies}");
        }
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
        // Aucun mode utilisable.
        let mut gop = Fake::new(&[offer(320, 200)], 0);
        assert_eq!(gop.choose(NO_EDID).0, Err(Kept::NoMode));
        let mut gop = Fake::new(&[offer(800, 600)], 0);
        gop.offers.clear();
        assert_eq!(gop.choose(NO_EDID).0, Err(Kept::NoMode));
    }

    /// Valeurs hostiles : ni débordement, ni mode gardé sans tampon.
    #[test]
    fn hostile_values_are_refused_without_overflow() {
        for (stride, bytes) in [
            (usize::MAX, usize::MAX),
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
        gop.number = u32::MAX;
        assert_eq!(gop.choose(DALLE).0, Ok(Why::Panel));
    }

    #[test]
    fn each_fate_has_its_own_nonzero_code() {
        let all = (0..=u8::MAX).filter_map(|code| Fate::from_code(code).map(|f| (code, f)));
        assert!(all.clone().all(|(code, f)| code != 0 && f.code() == code));
        assert_eq!(all.count(), 5);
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
