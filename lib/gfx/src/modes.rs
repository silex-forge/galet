//! Choix du mode d'écran parmi ceux du GOP : la résolution native de la
//! dalle quand le micrologiciel la donne (EDID), sinon le plus grand mode
//! direct de 32 bits, dans les limites de ce que le bureau de Silex sait
//! couvrir ; et l'échelle entière du menu et du texte selon la taille de
//! l'écran. Rien ici ne touche au micrologiciel : le chargeur énumère,
//! cette crate décide.

use crate::output::{MAX_SIDE, MIN_HEIGHT, MIN_WIDTH, PixelKind};

/// Plus grande largeur choisie : celle que le bureau de Silex couvre.
pub const MAX_WIDTH: usize = 2880;
/// Plus grande hauteur choisie : voir [`MAX_WIDTH`].
pub const MAX_HEIGHT: usize = 1800;
/// Modes du GOP examinés au plus (un micrologiciel qui en annonce davantage
/// n'est lu que jusque-là).
pub const MAX_MODES: usize = 256;

/// Un mode offert par le GOP (`QueryMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Candidate {
    /// Pixels par ligne visibles.
    pub width: usize,
    /// Lignes.
    pub height: usize,
    /// Format.
    pub kind: PixelKind,
}

/// Pourquoi le mode du micrologiciel est gardé.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    /// Menu texte (sans menu graphique, ou Échap : mode sûr).
    Text,
    /// Aucun autre mode utilisable n'est offert.
    NoMode,
    /// `SetMode` a refusé le mode choisi.
    Refused,
    /// Le mode choisi n'a pas de tampon d'image où écrire.
    Unusable,
}

/// Pourquoi ce mode d'écran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// La résolution native de la dalle, lue dans l'EDID.
    Panel,
    /// Le plus grand mode offert, faute d'EDID.
    Largest,
    /// Le plus grand mode offert qui tient dans la dalle et dans
    /// [`MAX_WIDTH`] × [`MAX_HEIGHT`] : le mode natif n'est pas offert, ou
    /// dépasse cette limite.
    Fitting,
    /// Le mode du micrologiciel, gardé.
    Firmware(Kept),
    /// Le mode choisi à la main dans le menu (flèches gauche et droite).
    Manual,
}

/// Ce que le choix fait d'un mode offert.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Mode direct de 32 bits, dans les limites : il compte.
    Usable,
    /// `PixelBltOnly` : aucun tampon d'image.
    BltOnly,
    /// `PixelBitMask` aux masques qui ne sont ni RGB ni BGR sur huit bits.
    BitMask,
    /// Sous [`MIN_WIDTH`] × [`MIN_HEIGHT`].
    TooSmall,
    /// Au-delà de [`MAX_WIDTH`] × [`MAX_HEIGHT`].
    OverLimit,
    /// Plus grand que la dalle (EDID).
    OverPanel,
}

impl Verdict {
    /// Les raisons d'écarter un mode, dans l'ordre de [`Survey::skipped`].
    pub const SKIPS: [Self; 5] = [
        Self::BltOnly,
        Self::BitMask,
        Self::TooSmall,
        Self::OverLimit,
        Self::OverPanel,
    ];

    /// Raison écrite sur les lignes `boot: gop`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Usable => "usable",
            Self::BltOnly => "blt only",
            Self::BitMask => "bit mask",
            Self::TooSmall => "under 640x400",
            Self::OverLimit => "over 2880x1800",
            Self::OverPanel => "over the panel",
        }
    }
}

/// Ce que le choix fait de `mode`, la dalle étant `panel` (`None` :
/// inconnue). Le format d'abord, puis la taille.
#[must_use]
pub fn verdict(mode: Candidate, panel: Option<(usize, usize)>) -> Verdict {
    match mode.kind {
        PixelKind::BltOnly => return Verdict::BltOnly,
        PixelKind::BitMask => return Verdict::BitMask,
        PixelKind::Rgb | PixelKind::Bgr => {}
    }
    if mode.width < MIN_WIDTH || mode.height < MIN_HEIGHT {
        Verdict::TooSmall
    } else if mode.width > MAX_WIDTH || mode.height > MAX_HEIGHT {
        Verdict::OverLimit
    } else if panel.is_some_and(|(w, h)| mode.width > w || mode.height > h) {
        Verdict::OverPanel
    } else {
        Verdict::Usable
    }
}

/// Le mode retenu d'une liste.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pick {
    /// Rang dans l'ordre du GOP.
    pub rank: usize,
    /// Largeur.
    pub width: usize,
    /// Hauteur.
    pub height: usize,
    /// Pourquoi lui.
    pub why: Why,
}

/// Relevé des modes d'une poignée GOP : ce qui est offert, ce qui est
/// écarté et pourquoi, ce qui est retenu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Survey {
    /// Modes lus ([`MAX_MODES`] au plus).
    pub modes: usize,
    /// Le plus grand mode offert, tous formats et toutes tailles confondus.
    pub largest: Option<(usize, usize)>,
    /// Modes écartés, par raison, dans l'ordre de [`Verdict::SKIPS`].
    pub skipped: [usize; 5],
    /// Le mode retenu, s'il y en a un.
    pub pick: Option<Pick>,
}

impl core::fmt::Display for Survey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{} modes", self.modes)?;
        if let Some((w, h)) = self.largest {
            write!(f, ", largest {w}x{h}")?;
        }
        match self.pick {
            Some(pick) => write!(f, ", best usable {}x{}", pick.width, pick.height)?,
            None => f.write_str(", none usable")?,
        }
        let mut first = true;
        for (reason, count) in Verdict::SKIPS.iter().zip(self.skipped) {
            if count != 0 {
                f.write_str(if first { ", skipped: " } else { ", " })?;
                write!(f, "{count} {}", reason.as_str())?;
                first = false;
            }
        }
        Ok(())
    }
}

/// Relevé de `modes` (dans l'ordre du GOP, [`MAX_MODES`] lus au plus), la
/// dalle étant `panel` : voir [`select`] pour le mode retenu.
#[must_use]
pub fn survey(modes: impl IntoIterator<Item = Candidate>, panel: Option<(usize, usize)>) -> Survey {
    let mut seen = Survey::default();
    let mut largest_area = 0;
    // Mérite du meilleur : proportions de la dalle, surface, largeur.
    let mut best: Option<(bool, usize, usize)> = None;
    let mut native = false;
    for (rank, mode) in modes.into_iter().take(MAX_MODES).enumerate() {
        seen.modes += 1;
        let area = mode.width.saturating_mul(mode.height);
        if seen.largest.is_none() || area > largest_area {
            seen.largest = Some((mode.width, mode.height));
            largest_area = area;
        }
        let verdict = verdict(mode, panel);
        if let Some(reason) = Verdict::SKIPS.iter().position(|skip| *skip == verdict) {
            if let Some(count) = seen.skipped.get_mut(reason) {
                *count += 1;
            }
            continue;
        }
        // Le mode natif de la dalle, une fois trouvé, n'est plus remplacé.
        if native {
            continue;
        }
        let pick = |why| {
            Some(Pick {
                rank,
                width: mode.width,
                height: mode.height,
                why,
            })
        };
        if panel == Some((mode.width, mode.height)) {
            native = true;
            seen.pick = pick(Why::Panel);
            continue;
        }
        let same_shape =
            panel.is_some_and(|(w, h)| mode.width.checked_mul(h) == mode.height.checked_mul(w));
        let merit = (same_shape, area, mode.width);
        if best.is_none_or(|held| merit > held) {
            best = Some(merit);
            seen.pick = pick(if panel.is_some() {
                Why::Fitting
            } else {
                Why::Largest
            });
        }
    }
    seen
}

/// Modes écartés de `modes` plus grands que le mode retenu de surface
/// `kept_area` (0 : aucun retenu), avec la raison de chacun : ceux qui
/// expliquent un écran plus petit que la dalle. Les [`Larger::MAX`] plus
/// grands sont écrits, le nombre des autres ensuite. Rien d'écrit s'il n'y en a pas.
#[derive(Debug, Clone)]
pub struct Larger<I> {
    /// Les modes, dans l'ordre du GOP.
    pub modes: I,
    /// La dalle, si elle est connue.
    pub panel: Option<(usize, usize)>,
    /// Surface du mode retenu.
    pub kept_area: usize,
}

impl<I> Larger<I> {
    /// Modes écrits au plus.
    pub const MAX: usize = 4;
}

impl<I: Iterator<Item = Candidate> + Clone> core::fmt::Display for Larger<I> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let larger = self.modes.clone().take(MAX_MODES).filter_map(|mode| {
            let verdict = verdict(mode, self.panel);
            let larger = mode.width.saturating_mul(mode.height) > self.kept_area;
            (larger && verdict != Verdict::Usable).then_some((mode, verdict))
        });
        // Les plus grands d'abord (à surface égale, dans l'ordre du GOP) :
        // le suivant est le plus grand de ceux qui viennent après le
        // dernier écrit.
        let keyed = larger.clone().enumerate().map(|(rank, (mode, verdict))| {
            let area = mode.width.saturating_mul(mode.height);
            ((area, core::cmp::Reverse(rank)), mode, verdict)
        });
        let mut last = None;
        for n in 0..Self::MAX {
            let next = keyed
                .clone()
                .filter(|(key, ..)| last.is_none_or(|last| *key < last))
                .max_by_key(|(key, ..)| *key);
            let Some((key, mode, verdict)) = next else {
                break;
            };
            last = Some(key);
            let comma = if n == 0 { "" } else { ", " };
            write!(
                f,
                "{comma}{}x{} {}",
                mode.width,
                mode.height,
                verdict.as_str()
            )?;
        }
        match larger.count().saturating_sub(Self::MAX) {
            0 => Ok(()),
            more => write!(f, ", and {more} more"),
        }
    }
}

/// Une poignée GOP, pour le choix entre plusieurs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Head {
    /// Son mode retenu ([`survey`]), s'il y en a un.
    pub pick: Option<Pick>,
    /// Vrai si elle porte un chemin de périphérique : une sortie
    /// matérielle, non la console virtuelle du micrologiciel.
    pub physical: bool,
}

/// Rang de la poignée à prendre parmi `heads` : celle dont le mode retenu
/// est le mode natif de la dalle, sinon le plus grand mode retenu (surface,
/// puis largeur) ; à égalité une sortie matérielle, puis la première.
/// `None` : aucune n'a de mode utilisable.
#[must_use]
pub fn pick_head(heads: impl IntoIterator<Item = Head>) -> Option<usize> {
    let mut best: Option<(usize, (bool, usize, usize, bool))> = None;
    for (index, head) in heads.into_iter().enumerate() {
        let Some(pick) = head.pick else {
            continue;
        };
        let merit = (
            pick.why == Why::Panel,
            pick.width.saturating_mul(pick.height),
            pick.width,
            head.physical,
        );
        if best.is_none_or(|(_, held)| merit > held) {
            best = Some((index, merit));
        }
    }
    best.map(|(index, _)| index)
}

/// Un pas du choix manuel : le mode à poser et sa place parmi les modes
/// proposés.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    /// Rang dans l'ordre du GOP.
    pub rank: usize,
    /// Largeur.
    pub width: usize,
    /// Hauteur.
    pub height: usize,
    /// Place parmi les tailles proposées, à partir de 1.
    pub position: usize,
    /// Nombre de tailles proposées.
    pub total: usize,
}

/// Mode suivant (`forward`) ou précédent du choix manuel après celui de
/// taille `current` : les tailles proposées sont celles des modes directs
/// de 32 bits entre [`MIN_WIDTH`] × [`MIN_HEIGHT`] et [`MAX_WIDTH`] ×
/// [`MAX_HEIGHT`] (la dalle ne borne pas le choix manuel : son EDID peut
/// être faux), chacune une fois, dans l'ordre du GOP ; après la dernière
/// vient la première. `None` : aucune.
#[must_use]
pub fn step_mode(
    modes: impl Iterator<Item = Candidate> + Clone,
    current: (usize, usize),
    forward: bool,
) -> Option<Step> {
    let offered = |mode: &Candidate| verdict(*mode, None) == Verdict::Usable;
    let listed = modes.take(MAX_MODES);
    // Chaque taille une fois : la première de la liste qui la porte.
    let sizes = listed.clone().enumerate().filter(|(rank, mode)| {
        offered(mode)
            && !listed
                .clone()
                .take(*rank)
                .any(|e| offered(&e) && (e.width, e.height) == (mode.width, mode.height))
    });
    let total = sizes.clone().count();
    if total == 0 {
        return None;
    }
    let held = sizes
        .clone()
        .position(|(_, mode)| (mode.width, mode.height) == current);
    let place = match (held, forward) {
        (Some(at), true) => (at + 1) % total,
        (Some(at), false) => (at + total - 1) % total,
        (None, true) => 0,
        (None, false) => total - 1,
    };
    let (rank, mode) = sizes.clone().nth(place)?;
    Some(Step {
        rank,
        width: mode.width,
        height: mode.height,
        position: place + 1,
        total,
    })
}

impl Why {
    /// Raison écrite sur la ligne `boot: screen:`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Panel => "native mode of the panel (EDID)",
            Self::Largest => "largest mode offered (no EDID)",
            Self::Fitting => "largest mode offered within the panel and 2880x1800",
            Self::Firmware(Kept::Text) => "firmware mode kept (text menu, safe mode)",
            Self::Firmware(Kept::NoMode) => "firmware mode kept (no other usable mode)",
            Self::Firmware(Kept::Refused) => "firmware mode kept (SetMode refused)",
            Self::Firmware(Kept::Unusable) => {
                "firmware mode kept (no framebuffer in the chosen mode)"
            }
            Self::Manual => "mode chosen by hand in the menu",
        }
    }
}

/// Résolution native de la dalle selon `edid` (bloc de base de l'EDID,
/// 128 octets au moins) : celle de son premier descripteur de synchronisation
/// détaillé, le mode préféré. `None` si le bloc est trop court, n'a pas
/// l'en-tête ou la somme de contrôle d'un EDID, ou ne commence pas par un
/// tel descripteur. Octets du micrologiciel, lus sans confiance.
#[must_use]
pub fn edid_native(edid: &[u8]) -> Option<(usize, usize)> {
    const HEADER: [u8; 8] = [0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0];
    let base = edid.get(..128)?;
    if base.get(..8)? != HEADER || base.iter().fold(0u8, |sum, b| sum.wrapping_add(*b)) != 0 {
        return None;
    }
    let timing = base.get(54..72)?;
    // Horloge de pixels nulle : un descripteur d'un autre genre.
    if (*timing.first()? | *timing.get(1)?) == 0 {
        return None;
    }
    let side = |low: usize, high: usize| {
        Some(usize::from(*timing.get(low)?) | (usize::from(*timing.get(high)? & 0xF0) << 4))
    };
    let (width, height) = (side(2, 4)?, side(5, 7)?);
    (width != 0 && height != 0).then_some((width, height))
}

/// Mode à prendre parmi `modes` (dans l'ordre du GOP, [`MAX_MODES`] lus au
/// plus) : son rang dans cet ordre et la raison. Seuls comptent les modes
/// directs de 32 bits (RGB ou BGR) d'au moins [`MIN_WIDTH`] ×
/// [`MIN_HEIGHT`], d'au plus [`MAX_WIDTH`] × [`MAX_HEIGHT`] et, si la dalle
/// est connue (`panel`), pas plus grands qu'elle. Le mode natif de la dalle
/// s'il est du nombre ; sinon le plus grand, de préférence aux proportions
/// de la dalle. `None` : aucun mode ne convient.
#[must_use]
pub fn select(
    modes: impl IntoIterator<Item = Candidate>,
    panel: Option<(usize, usize)>,
) -> Option<(usize, Why)> {
    survey(modes, panel).pick.map(|pick| (pick.rank, pick.why))
}

/// Hauteur d'écran par cran d'échelle : à 1 200 lignes le menu et le texte
/// sont doublés, à 2 400 triplés.
const SCALE_STEP: usize = 1200;

/// Échelle entière du menu et du texte sur un écran de `width` × `height` :
/// un cran par [`SCALE_STEP`] lignes (haute densité), davantage s'il le faut
/// pour que l'écran réduit tienne dans [`MAX_SIDE`], jamais au point de le
/// réduire sous [`MIN_WIDTH`] × [`MIN_HEIGHT`]. Toujours 1 au moins.
#[must_use]
pub const fn scale_for(width: usize, height: usize) -> usize {
    let by_density = height / SCALE_STEP + 1;
    let longest = if width > height { width } else { height };
    let by_side = longest.div_ceil(MAX_SIDE);
    let wanted = if by_density > by_side {
        by_density
    } else {
        by_side
    };
    let (by_width, by_height) = (width / MIN_WIDTH, height / MIN_HEIGHT);
    let allowed = if by_width < by_height {
        by_width
    } else {
        by_height
    };
    let scale = if wanted < allowed { wanted } else { allowed };
    if scale == 0 { 1 } else { scale }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec::Vec;

    const fn bgr(width: usize, height: usize) -> Candidate {
        Candidate {
            width,
            height,
            kind: PixelKind::Bgr,
        }
    }

    /// EDID dont le mode préféré est `width` × `height`.
    fn edid(width: usize, height: usize) -> Vec<u8> {
        let mut e = std::vec![0u8; 128];
        e[..8].copy_from_slice(&[0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0]);
        e[54] = 0x01;
        e[55] = 0x1D;
        e[56] = (width & 0xFF) as u8;
        e[58] = ((width >> 8) << 4) as u8 | 0x01;
        e[59] = (height & 0xFF) as u8;
        e[61] = ((height >> 8) << 4) as u8 | 0x02;
        e[127] = 0u8.wrapping_sub(e.iter().fold(0u8, |s, b| s.wrapping_add(*b)));
        e
    }

    #[test]
    fn the_edid_gives_the_preferred_mode_of_the_panel() {
        assert_eq!(edid_native(&edid(2880, 1800)), Some((2880, 1800)));
        assert_eq!(edid_native(&edid(1024, 768)), Some((1024, 768)));
        // Un bloc d'extension après le bloc de base ne change rien.
        let mut long = edid(1920, 1200);
        long.extend([0xAB; 128]);
        assert_eq!(edid_native(&long), Some((1920, 1200)));
    }

    #[test]
    fn a_hostile_edid_is_refused() {
        let good = edid(1920, 1080);
        assert_eq!(edid_native(&[]), None);
        assert_eq!(edid_native(&good[..127]), None);
        let mut bad_header = good.clone();
        bad_header[1] = 0;
        bad_header[127] = bad_header[127].wrapping_add(0xFF);
        assert_eq!(edid_native(&bad_header), None);
        let mut bad_sum = good.clone();
        bad_sum[100] ^= 1;
        assert_eq!(edid_native(&bad_sum), None);
        // Premier descripteur d'un autre genre (horloge nulle), dalle vide.
        let fix = |mut e: Vec<u8>| {
            e[127] = 0;
            e[127] = 0u8.wrapping_sub(e.iter().fold(0u8, |s, b| s.wrapping_add(*b)));
            e
        };
        let mut no_clock = good.clone();
        (no_clock[54], no_clock[55]) = (0, 0);
        assert_eq!(edid_native(&fix(no_clock)), None);
        assert_eq!(edid_native(&edid(0, 1080)), None);
        assert_eq!(edid_native(&edid(1920, 0)), None);
        assert_eq!(edid_native(&[0xFF; 256]), None);
    }

    #[test]
    fn the_native_mode_of_the_panel_wins_when_it_is_offered() {
        let modes = [
            bgr(800, 600),
            bgr(2560, 1600),
            bgr(1920, 1200),
            bgr(1280, 800),
        ];
        assert_eq!(select(modes, Some((1920, 1200))), Some((2, Why::Panel)));
        // Jamais plus grand que la dalle, même offert.
        assert_eq!(select(modes, Some((1280, 800))), Some((3, Why::Panel)));
    }

    #[test]
    fn without_edid_the_largest_direct_mode_wins() {
        let modes = [
            bgr(1280, 800),
            bgr(1920, 1080),
            Candidate {
                kind: PixelKind::BltOnly,
                ..bgr(2560, 1600)
            },
            Candidate {
                kind: PixelKind::BitMask,
                ..bgr(2560, 1440)
            },
            Candidate {
                kind: PixelKind::Rgb,
                ..bgr(1920, 1200)
            },
            bgr(1920, 1200),
        ];
        // À surface égale, le premier de la liste.
        assert_eq!(select(modes, None), Some((4, Why::Largest)));
        // À surface égale encore, le plus large.
        assert_eq!(
            select([bgr(1000, 1200), bgr(1200, 1000)], None),
            Some((1, Why::Largest))
        );
    }

    #[test]
    fn the_choice_stays_within_what_the_desktop_covers() {
        let modes = [
            bgr(3840, 2400),
            bgr(2880, 1800),
            bgr(2881, 1800),
            bgr(2880, 1801),
        ];
        assert_eq!(select(modes, None), Some((1, Why::Largest)));
        // Dalle au-delà de la limite : le plus grand mode à ses proportions.
        let modes = [
            bgr(3840, 2160),
            bgr(2560, 1600),
            bgr(2560, 1440),
            bgr(1920, 1080),
        ];
        assert_eq!(select(modes, Some((3840, 2160))), Some((2, Why::Fitting)));
        // Mode natif non offert, aucun à ses proportions : le plus grand.
        let modes = [bgr(1024, 768), bgr(1280, 1024), bgr(1600, 1200)];
        assert_eq!(select(modes, Some((1920, 1080))), Some((1, Why::Fitting)));
    }

    #[test]
    fn no_usable_mode_selects_nothing() {
        assert_eq!(select([], None), None);
        assert_eq!(
            select([bgr(639, 480), bgr(640, 399), bgr(4096, 2160)], None),
            None
        );
        assert_eq!(select([bgr(1024, 768)], Some((800, 600))), None);
        assert_eq!(
            select([bgr(usize::MAX, usize::MAX)], Some((usize::MAX, 1))),
            None
        );
    }

    #[test]
    fn only_the_first_modes_of_an_endless_list_are_read() {
        let endless = (0..).map(|n| bgr(640 + n, 400));
        assert_eq!(select(endless, None), Some((MAX_MODES - 1, Why::Largest)));
    }

    #[test]
    fn every_reason_has_its_own_words() {
        let all = [
            Why::Panel,
            Why::Largest,
            Why::Fitting,
            Why::Firmware(Kept::Text),
            Why::Firmware(Kept::NoMode),
            Why::Firmware(Kept::Refused),
            Why::Firmware(Kept::Unusable),
            Why::Manual,
        ];
        for (i, a) in all.iter().enumerate() {
            assert!(!a.as_str().is_empty());
            for b in &all[i + 1..] {
                assert_ne!(a.as_str(), b.as_str());
            }
        }
        assert!(
            Why::Firmware(Kept::Refused)
                .as_str()
                .contains("SetMode refused")
        );
    }

    const fn of(kind: PixelKind, width: usize, height: usize) -> Candidate {
        Candidate {
            width,
            height,
            kind,
        }
    }

    #[test]
    fn every_discarded_mode_has_its_reason() {
        assert_eq!(verdict(bgr(1920, 1200), None), Verdict::Usable);
        assert_eq!(
            verdict(of(PixelKind::Rgb, 640, 400), Some((640, 400))),
            Verdict::Usable
        );
        // Le format d'abord : un mode sans tampon n'est pas « trop grand ».
        assert_eq!(
            verdict(of(PixelKind::BltOnly, 3840, 2400), None),
            Verdict::BltOnly
        );
        assert_eq!(
            verdict(of(PixelKind::BitMask, 800, 600), None),
            Verdict::BitMask
        );
        assert_eq!(verdict(bgr(639, 480), None), Verdict::TooSmall);
        assert_eq!(verdict(bgr(640, 399), None), Verdict::TooSmall);
        assert_eq!(verdict(bgr(2881, 1800), None), Verdict::OverLimit);
        assert_eq!(verdict(bgr(2880, 1801), None), Verdict::OverLimit);
        // Le plafond avant la dalle : c'est lui qui écarte le mode natif
        // d'une dalle plus grande que lui.
        assert_eq!(
            verdict(bgr(3840, 2400), Some((3840, 2400))),
            Verdict::OverLimit
        );
        assert_eq!(
            verdict(bgr(1920, 1200), Some((1920, 1080))),
            Verdict::OverPanel
        );
        for (i, a) in Verdict::SKIPS.iter().enumerate() {
            assert_ne!(a.as_str(), Verdict::Usable.as_str());
            for b in &Verdict::SKIPS[i + 1..] {
                assert_ne!(a.as_str(), b.as_str());
            }
        }
    }

    #[test]
    fn the_survey_counts_what_is_offered_and_what_is_discarded() {
        // Ce qu'un micrologiciel du commerce peut offrir sur une dalle de
        // 3 840 × 2 400 : le mode natif et de petits modes, rien entre.
        let modes = [
            bgr(3840, 2400),
            bgr(800, 600),
            bgr(640, 480),
            bgr(320, 200),
            of(PixelKind::BltOnly, 1024, 768),
            of(PixelKind::BitMask, 1920, 1200),
        ];
        let seen = survey(modes, Some((3840, 2400)));
        assert_eq!(seen.modes, 6);
        assert_eq!(seen.largest, Some((3840, 2400)));
        assert_eq!(seen.skipped, [1, 1, 1, 1, 0]);
        assert_eq!(
            seen.pick,
            Some(Pick {
                rank: 1,
                width: 800,
                height: 600,
                why: Why::Fitting
            })
        );
        assert_eq!(
            std::format!("{seen}"),
            "6 modes, largest 3840x2400, best usable 800x600, skipped: \
             1 blt only, 1 bit mask, 1 under 640x400, 1 over 2880x1800"
        );
        // Le mode natif retenu n'arrête pas le compte des suivants.
        let seen = survey(
            [bgr(1024, 768), bgr(1920, 1080), bgr(2560, 1600)],
            Some((1024, 768)),
        );
        assert_eq!((seen.modes, seen.skipped), (3, [0, 0, 0, 0, 2]));
        assert_eq!(seen.pick.map(|p| (p.rank, p.why)), Some((0, Why::Panel)));
        assert_eq!(seen.largest, Some((2560, 1600)));
        // Rien d'offert, rien d'utilisable.
        assert_eq!(std::format!("{}", survey([], None)), "0 modes, none usable");
        assert_eq!(
            std::format!("{}", survey([bgr(320, 200)], None)),
            "1 modes, largest 320x200, none usable, skipped: 1 under 640x400"
        );
        // Tailles hostiles : pas de débordement.
        let seen = survey([bgr(usize::MAX, usize::MAX), bgr(800, 600)], None);
        assert_eq!(seen.largest, Some((usize::MAX, usize::MAX)));
        assert_eq!(seen.pick.map(|p| p.rank), Some(1));
        // Le relevé s'arrête où le choix s'arrête.
        assert_eq!(
            survey((0..).map(|n| bgr(640 + n, 400)), None).modes,
            MAX_MODES
        );
    }

    #[test]
    fn the_survey_and_the_selection_agree() {
        let lists: [&[Candidate]; 3] = [
            &[bgr(800, 600), bgr(2560, 1600), bgr(1920, 1200)],
            &[bgr(3840, 2160), bgr(2560, 1440), bgr(1920, 1080)],
            &[bgr(320, 200)],
        ];
        for modes in lists {
            for panel in [None, Some((1920, 1200)), Some((3840, 2160))] {
                let pick = survey(modes.iter().copied(), panel).pick;
                assert_eq!(
                    pick.map(|p| (p.rank, p.why)),
                    select(modes.iter().copied(), panel)
                );
                if let Some(p) = pick {
                    assert_eq!(
                        (p.width, p.height),
                        (modes[p.rank].width, modes[p.rank].height)
                    );
                }
            }
        }
    }

    #[test]
    fn the_larger_discarded_modes_are_named_with_their_reason() {
        let modes = [
            bgr(3840, 2400),
            bgr(800, 600),
            bgr(640, 480),
            of(PixelKind::BitMask, 1920, 1200),
            of(PixelKind::BltOnly, 700, 500),
            bgr(1920, 1200),
        ];
        let larger = |panel, kept_area| {
            std::format!(
                "{}",
                Larger {
                    modes: modes.iter().copied(),
                    panel,
                    kept_area
                }
            )
        };
        // Retenu : 800 × 600 ; ce qui est plus grand et écarté est dit, pas
        // le reste (le mode de 700 × 500 est plus petit).
        assert_eq!(
            larger(Some((1280, 800)), 800 * 600),
            "3840x2400 over 2880x1800, 1920x1200 bit mask, 1920x1200 over the panel"
        );
        // Rien de plus grand que le mode retenu : rien d'écrit.
        assert_eq!(larger(None, 1920 * 1200), "3840x2400 over 2880x1800");
        assert_eq!(larger(None, usize::MAX), "");
        // Les plus grands d'abord, où qu'ils soient dans la liste.
        let mixed = Larger {
            modes: [bgr(3000, 2000), bgr(3840, 2400), bgr(3200, 2000)].into_iter(),
            panel: None,
            kept_area: 0,
        };
        assert_eq!(
            std::format!("{mixed}"),
            "3840x2400 over 2880x1800, 3200x2000 over 2880x1800, 3000x2000 over 2880x1800"
        );
        // Liste longue : les plus grands, puis le nombre des autres.
        let many = Larger {
            modes: (0..10).map(|n| bgr(3000 + n, 2000)),
            panel: None,
            kept_area: 0,
        };
        assert_eq!(
            std::format!("{many}"),
            "3009x2000 over 2880x1800, 3008x2000 over 2880x1800, \
             3007x2000 over 2880x1800, 3006x2000 over 2880x1800, and 6 more"
        );
    }

    const fn head(pick: Option<(usize, usize, Why)>, physical: bool) -> Head {
        Head {
            pick: match pick {
                Some((width, height, why)) => Some(Pick {
                    rank: 0,
                    width,
                    height,
                    why,
                }),
                None => None,
            },
            physical,
        }
    }

    #[test]
    fn the_best_gop_handle_is_chosen_among_several() {
        assert_eq!(pick_head([]), None);
        assert_eq!(pick_head([head(None, false), head(None, true)]), None);
        // La console virtuelle n'offre que 800 × 600, la sortie matérielle
        // va plus haut : c'est elle, où qu'elle soit dans la liste.
        let console = head(Some((800, 600, Why::Largest)), false);
        let panel = head(Some((2560, 1600, Why::Largest)), true);
        assert_eq!(pick_head([console, panel]), Some(1));
        assert_eq!(pick_head([panel, console]), Some(0));
        assert_eq!(pick_head([head(None, true), console]), Some(1));
        // Le mode natif de la dalle passe avant un mode plus grand ailleurs.
        let native = head(Some((1920, 1080, Why::Panel)), true);
        let other = head(Some((2560, 1600, Why::Largest)), true);
        assert_eq!(pick_head([other, native]), Some(1));
        // Même mode des deux côtés : la sortie matérielle, puis la première.
        let same = head(Some((1920, 1080, Why::Largest)), false);
        let real = head(Some((1920, 1080, Why::Largest)), true);
        assert_eq!(pick_head([same, real]), Some(1));
        assert_eq!(pick_head([real, real]), Some(0));
        assert_eq!(pick_head([same, same, same]), Some(0));
        // À surface égale, le plus large.
        let tall = head(Some((1000, 1200, Why::Largest)), true);
        let wide = head(Some((1200, 1000, Why::Largest)), false);
        assert_eq!(pick_head([tall, wide]), Some(1));
    }

    #[test]
    fn the_manual_choice_walks_the_offered_sizes_and_wraps() {
        let modes = [
            bgr(800, 600),
            of(PixelKind::Rgb, 800, 600),
            bgr(320, 200),
            bgr(1920, 1200),
            of(PixelKind::BltOnly, 1280, 800),
            bgr(3840, 2400),
            bgr(2560, 1600),
        ];
        let step = |current, forward| {
            step_mode(modes.iter().copied(), current, forward)
                .map(|s| (s.rank, (s.width, s.height), s.position, s.total))
        };
        // Trois tailles proposées : 800 × 600 (une fois), 1 920 × 1 200,
        // 2 560 × 1 600.
        assert_eq!(step((800, 600), true), Some((3, (1920, 1200), 2, 3)));
        assert_eq!(step((1920, 1200), true), Some((6, (2560, 1600), 3, 3)));
        assert_eq!(step((2560, 1600), true), Some((0, (800, 600), 1, 3)));
        assert_eq!(step((800, 600), false), Some((6, (2560, 1600), 3, 3)));
        assert_eq!(step((2560, 1600), false), Some((3, (1920, 1200), 2, 3)));
        // Mode courant hors de la liste (BltOnly du micrologiciel) : la
        // première en avant, la dernière en arrière.
        assert_eq!(step((1280, 800), true), Some((0, (800, 600), 1, 3)));
        assert_eq!(step((1280, 800), false), Some((6, (2560, 1600), 3, 3)));
        // Une seule taille : elle-même ; aucune : rien.
        assert_eq!(
            step_mode([bgr(1024, 768)].into_iter(), (1024, 768), true).map(|s| (s.rank, s.total)),
            Some((0, 1))
        );
        assert_eq!(
            step_mode([bgr(320, 200)].into_iter(), (320, 200), true),
            None
        );
        assert_eq!(step_mode([].into_iter(), (0, 0), false), None);
        // Liste sans fin : bornée.
        let endless = (0..).map(|n| bgr(640 + n, 400));
        assert_eq!(
            step_mode(endless, (640, 400), false).map(|s| (s.rank, s.total)),
            Some((MAX_MODES - 1, MAX_MODES))
        );
    }

    #[test]
    fn the_scale_follows_the_height_and_keeps_the_menu_within_its_bounds() {
        assert_eq!(scale_for(640, 400), 1);
        assert_eq!(scale_for(1280, 800), 1);
        assert_eq!(scale_for(1920, 1199), 1);
        assert_eq!(scale_for(1920, 1200), 2);
        assert_eq!(scale_for(2560, 1440), 2);
        assert_eq!(scale_for(2880, 1800), 2);
        assert_eq!(scale_for(3840, 2400), 3);
        // Écran large et bas : réduit pour tenir dans le plus grand côté.
        assert_eq!(scale_for(2560, 1080), 2);
        // Jamais sous le plus petit menu : écran en hauteur, ou trop bas.
        assert_eq!(scale_for(1080, 1920), 1);
        assert_eq!(scale_for(4096, 700), 1);
        assert_eq!(scale_for(0, 0), 1);
        assert_eq!(
            scale_for(usize::MAX, usize::MAX),
            usize::MAX / SCALE_STEP + 1
        );
    }
}
