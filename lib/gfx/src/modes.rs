//! Choix du mode d'écran parmi ceux du GOP : la résolution native de la
//! dalle quand le micrologiciel la donne (EDID), sinon le plus grand mode
//! direct de 32 bits, dans les limites de ce que le bureau de Silex sait
//! couvrir ; et l'échelle entière du menu et du texte selon la taille de
//! l'écran. Rien ici ne touche au micrologiciel : le chargeur énumère,
//! cette crate décide.

use crate::output::{MAX_SIDE, MIN_HEIGHT, MIN_WIDTH, PixelKind};

/// Plus grande largeur choisie : celle que le bureau de Silex couvre.
pub const MAX_WIDTH: usize = 3840;
/// Plus grande hauteur choisie : voir [`MAX_WIDTH`].
pub const MAX_HEIGHT: usize = 2400;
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
    /// Le mode du micrologiciel est plus grand que tout mode que le
    /// chargeur peut choisir : il n'est pas réduit.
    Larger,
    /// `SetMode` a accepté le mode choisi sans le poser.
    Ignored,
    /// Rien n'a été essayé : revenir au mode du micrologiciel est
    /// impossible.
    NoReturn,
    /// Le micrologiciel a défait le mode choisi, et refuse de le reprendre.
    Undone,
    /// Le mode choisi a échoué et le micrologiciel n'est pas revenu au
    /// sien : l'écran est ailleurs.
    Stuck,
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
            Self::OverLimit => "over 3840x2400",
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
pub fn survey<I>(modes: I, panel: Option<(usize, usize)>) -> Survey
where
    I: IntoIterator<Item = Candidate, IntoIter: Clone>,
{
    let modes = modes.into_iter().take(MAX_MODES);
    let area = |mode: &Candidate| mode.width.saturating_mul(mode.height);
    let usable = |mode: &Candidate| verdict(*mode, panel) == Verdict::Usable;
    // Une bande (plus de quatre fois plus longue que large) n'est prise que
    // faute de mieux : aucun écran n'a cette forme.
    let strip = |mode: &Candidate| {
        let (short, long) = (mode.width.min(mode.height), mode.width.max(mode.height));
        long / 4 > short || (long / 4 == short && long % 4 > 0)
    };
    let widest = modes
        .clone()
        .filter(|mode| usable(mode) && !strip(mode))
        .map(|mode| area(&mode))
        .max();
    // Couché ou debout, comme la dalle (sans elle, couché) : cette
    // préférence, qui écarte les modes carrés, ne vaut qu'entre des
    // surfaces proches (trois quarts de la plus grande au moins).
    let upright = panel.is_some_and(|(w, h)| h > w);
    let close = |area: usize| widest.is_some_and(|widest| area >= widest - widest / 4);
    let mut seen = Survey::default();
    let mut largest_area = 0;
    // Mérite du meilleur : pas une bande, sens de la dalle, surface,
    // proportions de la dalle, largeur.
    let mut best: Option<(bool, bool, usize, bool, usize)> = None;
    let mut native = false;
    for (rank, mode) in modes.enumerate() {
        seen.modes += 1;
        let area = area(&mode);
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
        let turned = if upright {
            mode.height > mode.width
        } else {
            mode.width > mode.height
        };
        let merit = (
            !strip(&mode),
            turned && close(area),
            area,
            same_shape,
            mode.width,
        );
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

/// Relevé de `modes` quand la dalle `hint` n'est qu'un indice (EDID lu sur
/// une autre poignée, peut-être celui d'un autre écran) : son mode natif
/// est pris s'il est offert, mais elle ne borne rien — sinon le plus grand
/// mode, comme sans EDID.
#[must_use]
pub fn survey_unbound<I>(modes: I, hint: Option<(usize, usize)>) -> Survey
where
    I: IntoIterator<Item = Candidate, IntoIter: Clone>,
{
    let modes = modes.into_iter();
    let mut seen = survey(modes.clone(), None);
    let native = modes.take(MAX_MODES).enumerate().find(|(_, mode)| {
        hint == Some((mode.width, mode.height)) && verdict(*mode, None) == Verdict::Usable
    });
    if let Some((rank, mode)) = native {
        seen.pick = Some(Pick {
            rank,
            width: mode.width,
            height: mode.height,
            why: Why::Panel,
        });
    }
    seen
}

/// Les tailles offertes par `modes`, chacune une fois, dans l'ordre du
/// GOP : `640x480 800x600 1920x1200`. Un mode sans tampon d'image ou aux
/// pixels à masques porte sa raison (`1024x768(blt only)`). Les
/// [`Sizes::MAX`] premières sont écrites, le nombre des autres ensuite.
#[derive(Debug, Clone)]
pub struct Sizes<I>(pub I);

impl<I> Sizes<I> {
    /// Tailles écrites au plus.
    pub const MAX: usize = 40;
}

impl<I: Iterator<Item = Candidate> + Clone> core::fmt::Display for Sizes<I> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let all = || self.0.clone().take(MAX_MODES);
        let same = |a: Candidate, b: Candidate| a.width == b.width && a.height == b.height;
        let direct = |mode: Candidate| matches!(mode.kind, PixelKind::Rgb | PixelKind::Bgr);
        let mut written = 0_usize;
        let mut more = 0_usize;
        for (rank, mode) in all().enumerate() {
            if all().take(rank).any(|earlier| same(earlier, mode)) {
                continue;
            }
            if written == Self::MAX {
                more += 1;
                continue;
            }
            if written > 0 {
                f.write_str(" ")?;
            }
            write!(f, "{}x{}", mode.width, mode.height)?;
            // Une taille offerte dans un format lisible est dite lisible.
            if !all().any(|other| same(other, mode) && direct(other)) {
                write!(f, "({})", verdict(mode, None).as_str())?;
            }
            written += 1;
        }
        if more > 0 {
            write!(f, ", +{more} more")?;
        }
        Ok(())
    }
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
    /// Code d'un octet de la raison, pour un statique atomique du
    /// chargeur ; 0 : le mode du micrologiciel au menu texte. Le `match`
    /// exhaustif oblige à coder toute nouvelle raison.
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::Firmware(Kept::Text) => 0,
            Self::Firmware(Kept::NoMode) => 1,
            Self::Firmware(Kept::Refused) => 2,
            Self::Firmware(Kept::Unusable) => 3,
            Self::Panel => 4,
            Self::Largest => 5,
            Self::Fitting => 6,
            Self::Manual => 7,
            Self::Firmware(Kept::Larger) => 8,
            Self::Firmware(Kept::Ignored) => 9,
            Self::Firmware(Kept::NoReturn) => 10,
            Self::Firmware(Kept::Undone) => 11,
            Self::Firmware(Kept::Stuck) => 12,
        }
    }

    /// Raison de code `code` ([`Self::code`]) ; `None` : aucun.
    #[must_use]
    pub const fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            0 => Self::Firmware(Kept::Text),
            1 => Self::Firmware(Kept::NoMode),
            2 => Self::Firmware(Kept::Refused),
            3 => Self::Firmware(Kept::Unusable),
            4 => Self::Panel,
            5 => Self::Largest,
            6 => Self::Fitting,
            7 => Self::Manual,
            8 => Self::Firmware(Kept::Larger),
            9 => Self::Firmware(Kept::Ignored),
            10 => Self::Firmware(Kept::NoReturn),
            11 => Self::Firmware(Kept::Undone),
            12 => Self::Firmware(Kept::Stuck),
            _ => return None,
        })
    }

    /// Raison écrite sur la ligne `boot: screen:`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Panel => "native mode of the panel (EDID)",
            Self::Largest => "largest mode offered (no EDID)",
            Self::Fitting => "largest mode offered within the panel and 3840x2400",
            Self::Firmware(Kept::Text) => "firmware mode kept (text menu, safe mode)",
            Self::Firmware(Kept::NoMode) => "firmware mode kept (no other usable mode)",
            Self::Firmware(Kept::Refused) => "firmware mode kept (SetMode refused)",
            Self::Firmware(Kept::Unusable) => {
                "firmware mode kept (no framebuffer in the chosen mode)"
            }
            Self::Firmware(Kept::Larger) => {
                "firmware mode kept (larger than any mode the loader may choose)"
            }
            Self::Firmware(Kept::Ignored) => {
                "firmware mode kept (SetMode did not give the chosen mode)"
            }
            Self::Firmware(Kept::NoReturn) => {
                "firmware mode kept (no way back to it, nothing tried)"
            }
            Self::Firmware(Kept::Undone) => "chosen mode undone by the firmware",
            Self::Firmware(Kept::Stuck) => "left there by the firmware, which did not go back",
            Self::Manual => "mode chosen by hand in the menu",
        }
    }
}

/// Résolution native de la dalle selon `edid` (bloc de base de l'EDID,
/// 128 octets au moins) : celle de son premier descripteur de synchronisation
/// détaillé, le mode préféré. `None` si le bloc est trop court, n'a pas
/// l'en-tête ou la somme de contrôle d'un EDID, ou ne commence pas par un
/// tel descripteur, ou si ce descripteur est entrelacé (bit 7 de son octet
/// 17 : sa hauteur est celle d'une trame, la moitié de l'image). Octets du
/// micrologiciel, lus sans confiance. Le bit « mode préféré natif » de
/// l'octet 24 n'est pas exigé : obligatoire en EDID 1.3, et en EDID 1.4 le
/// premier descripteur reste le mode préféré quand il est nul.
#[must_use]
pub fn edid_native(edid: &[u8]) -> Option<(usize, usize)> {
    const HEADER: [u8; 8] = [0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0];
    let base = edid.get(..128)?;
    if base.get(..8)? != HEADER || base.iter().fold(0u8, |sum, b| sum.wrapping_add(*b)) != 0 {
        return None;
    }
    let timing = base.get(54..72)?;
    // Horloge de pixels nulle : un descripteur d'un autre genre.
    if (*timing.first()? | *timing.get(1)?) == 0 || *timing.get(17)? & 0x80 != 0 {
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
/// s'il est du nombre ; sinon la plus grande surface, dans le sens de la
/// dalle si une surface proche y est, ses proportions ne départageant que
/// des surfaces égales. `None` : aucun mode ne convient.
#[must_use]
pub fn select<I>(modes: I, panel: Option<(usize, usize)>) -> Option<(usize, Why)>
where
    I: IntoIterator<Item = Candidate, IntoIter: Clone>,
{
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

    /// Audit 6.3 : chaque raison a son code d'un octet, relu à l'identique ;
    /// le code 0 est le mode du micrologiciel au menu texte (valeur des
    /// statiques au démarrage du chargeur).
    #[test]
    fn each_reason_has_its_own_code_read_back_unchanged() {
        let decoded: Vec<Why> = (0..=u8::MAX).filter_map(Why::from_code).collect();
        assert_eq!(decoded.len(), 13);
        for why in &decoded {
            assert_eq!(Why::from_code(why.code()), Some(*why));
        }
        assert_eq!(Why::from_code(0), Some(Why::Firmware(Kept::Text)));
    }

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

    /// Audit 4.2.3 : un descripteur entrelacé (1080i : 540 lignes par
    /// trame) ne donne pas la taille de la dalle ; il n'en borne aucune.
    #[test]
    fn an_interlaced_timing_is_not_the_panel() {
        let mut interlaced = edid(1920, 540);
        interlaced[54 + 17] |= 0x80;
        interlaced[127] = interlaced[127].wrapping_sub(0x80);
        assert_eq!(edid_native(&interlaced), None);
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
            bgr(5120, 3200),
            bgr(3840, 2400),
            bgr(3841, 2400),
            bgr(3840, 2401),
        ];
        assert_eq!(select(modes, None), Some((1, Why::Largest)));
        // Dalle au-delà de la limite : la plus grande surface.
        let modes = [
            bgr(5120, 2880),
            bgr(2560, 1600),
            bgr(2560, 1440),
            bgr(1920, 1080),
        ];
        assert_eq!(select(modes, Some((5120, 2880))), Some((1, Why::Fitting)));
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
            Why::Firmware(Kept::Larger),
            Why::Firmware(Kept::Ignored),
            Why::Firmware(Kept::NoReturn),
            Why::Firmware(Kept::Undone),
            Why::Firmware(Kept::Stuck),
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
            verdict(of(PixelKind::BltOnly, 5120, 3200), None),
            Verdict::BltOnly
        );
        assert_eq!(
            verdict(of(PixelKind::BitMask, 800, 600), None),
            Verdict::BitMask
        );
        assert_eq!(verdict(bgr(639, 480), None), Verdict::TooSmall);
        assert_eq!(verdict(bgr(640, 399), None), Verdict::TooSmall);
        assert_eq!(verdict(bgr(3841, 2400), None), Verdict::OverLimit);
        assert_eq!(verdict(bgr(3840, 2401), None), Verdict::OverLimit);
        // Le plafond avant la dalle : c'est lui qui écarte le mode natif
        // d'une dalle plus grande que lui.
        assert_eq!(
            verdict(bgr(5120, 3200), Some((5120, 3200))),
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
            bgr(5120, 3200),
            bgr(800, 600),
            bgr(640, 480),
            bgr(320, 200),
            of(PixelKind::BltOnly, 1024, 768),
            of(PixelKind::BitMask, 1920, 1200),
        ];
        let seen = survey(modes, Some((5120, 3200)));
        assert_eq!(seen.modes, 6);
        assert_eq!(seen.largest, Some((5120, 3200)));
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
            "6 modes, largest 5120x3200, best usable 800x600, skipped: \
             1 blt only, 1 bit mask, 1 under 640x400, 1 over 3840x2400"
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
            &[bgr(5120, 2880), bgr(2560, 1440), bgr(1920, 1080)],
            &[bgr(320, 200)],
        ];
        for modes in lists {
            for panel in [None, Some((1920, 1200)), Some((5120, 2880))] {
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
            bgr(5120, 3200),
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
            "5120x3200 over 3840x2400, 1920x1200 bit mask, 1920x1200 over the panel"
        );
        // Rien de plus grand que le mode retenu : rien d'écrit.
        assert_eq!(larger(None, 1920 * 1200), "5120x3200 over 3840x2400");
        assert_eq!(larger(None, usize::MAX), "");
        // Les plus grands d'abord, où qu'ils soient dans la liste.
        let mixed = Larger {
            modes: [bgr(5000, 3000), bgr(5120, 3200), bgr(5200, 3000)].into_iter(),
            panel: None,
            kept_area: 0,
        };
        assert_eq!(
            std::format!("{mixed}"),
            "5120x3200 over 3840x2400, 5200x3000 over 3840x2400, 5000x3000 over 3840x2400"
        );
        // Liste longue : les plus grands, puis le nombre des autres.
        let many = Larger {
            modes: (0..10).map(|n| bgr(5000 + n, 3000)),
            panel: None,
            kept_area: 0,
        };
        assert_eq!(
            std::format!("{many}"),
            "5009x3000 over 3840x2400, 5008x3000 over 3840x2400, \
             5007x3000 over 3840x2400, 5006x3000 over 3840x2400, and 6 more"
        );
    }

    #[test]
    fn a_landscape_mode_comes_before_a_larger_square_or_portrait_one() {
        // Sans EDID, la plus grande surface ne suffit pas : un mode carré
        // offert par le micrologiciel n'est pas celui d'un écran.
        let modes = [
            bgr(2048, 2048),
            bgr(2560, 1600),
            bgr(1600, 2560),
            bgr(1280, 800),
        ];
        assert_eq!(select(modes, None), Some((1, Why::Largest)));
        // Avec la dalle aussi, à proportions différentes des siennes.
        let seen = survey([bgr(1200, 1200), bgr(1280, 1024)], Some((1920, 1200)));
        assert_eq!(seen.pick.map(|p| p.rank), Some(1));
        // Un écran en portrait n'offre que des modes en portrait : le plus grand.
        let portrait = [bgr(600, 800), bgr(1200, 1920), bgr(1080, 1920)];
        assert_eq!(select(portrait, None), Some((1, Why::Largest)));
        // Dalle debout : un mode debout d'abord, à surface proche.
        let seen = survey([bgr(1600, 1200), bgr(1200, 1600)], Some((1600, 2560)));
        assert_eq!(seen.pick.map(|p| p.rank), Some(1));
        // Le sens ne fait pas prendre un petit mode.
        assert_eq!(
            select([bgr(800, 600), bgr(1200, 1920)], None),
            Some((1, Why::Largest))
        );
    }

    /// Mode natif absent : la plus grande surface, quelles que soient les
    /// proportions de la dalle ; elles ne départagent que des égaux.
    #[test]
    fn without_the_native_mode_the_largest_area_wins_whatever_the_shape_of_the_panel() {
        for (panel, same_shape, larger) in [
            ((1600, 1200), (1024, 768), (1600, 900)),
            ((1920, 1080), (1280, 720), (1600, 1050)),
            ((1920, 1200), (1280, 800), (1920, 1080)),
            ((2160, 1440), (1200, 800), (1920, 1200)),
        ] {
            let modes = [
                bgr(800, 600),
                bgr(same_shape.0, same_shape.1),
                bgr(larger.0, larger.1),
            ];
            assert_eq!(
                select(modes, Some(panel)),
                Some((2, Why::Fitting)),
                "{panel:?}"
            );
        }
        let equal = [bgr(1500, 800), bgr(1200, 1000), bgr(1600, 750)];
        assert_eq!(select(equal, Some((1800, 1500))), Some((1, Why::Fitting)));
    }

    /// Une bande (plus de 4 pour 1) n'est prise que faute de mieux.
    #[test]
    fn a_strip_is_only_taken_when_nothing_else_is_left() {
        for strip in [
            bgr(3840, 400),
            bgr(3840, 959),
            bgr(480, 2400),
            bgr(1921, 480),
        ] {
            let modes = [strip, bgr(1024, 768), bgr(1440, 900)];
            assert_eq!(select(modes, None), Some((2, Why::Largest)), "{strip:?}");
            assert_eq!(
                select([strip], None).map(|p| p.0),
                (strip.width >= 640).then_some(0)
            );
        }
        let modes = [bgr(3840, 960), bgr(1440, 900)];
        assert_eq!(select(modes, None), Some((0, Why::Largest)));
    }

    #[test]
    fn a_borrowed_panel_is_a_hint_and_bounds_nothing() {
        let modes = [bgr(800, 600), bgr(2560, 1600), bgr(1920, 1200)];
        // Son mode natif est offert : il est pris.
        let seen = survey_unbound(modes, Some((1920, 1200)));
        assert_eq!(seen.pick.map(|p| (p.rank, p.why)), Some((2, Why::Panel)));
        assert_eq!(seen.skipped, [0; 5]);
        // L'EDID d'un autre écran, plus petit : il ne borne pas le choix
        // (lié, il aurait réduit l'écran à 800 × 600).
        let seen = survey_unbound(modes, Some((1024, 768)));
        assert_eq!(seen.pick.map(|p| (p.rank, p.why)), Some((1, Why::Largest)));
        assert_eq!(seen.skipped, [0; 5]);
        assert_eq!(
            survey(modes, Some((1024, 768))).pick.map(|p| p.rank),
            Some(0)
        );
        // Sans indice : comme sans EDID.
        assert_eq!(survey_unbound(modes, None), survey(modes, None));
        // Le plafond vaut toujours.
        let seen = survey_unbound([bgr(5120, 3200), bgr(1280, 800)], Some((5120, 3200)));
        assert_eq!(seen.pick.map(|p| (p.rank, p.why)), Some((1, Why::Largest)));
    }

    #[test]
    fn every_offered_size_is_listed_once() {
        let modes = [
            bgr(640, 480),
            bgr(800, 600),
            of(PixelKind::Rgb, 800, 600),
            of(PixelKind::BltOnly, 1024, 768),
            of(PixelKind::BitMask, 1920, 1200),
            bgr(320, 200),
            bgr(640, 480),
        ];
        assert_eq!(
            std::format!("{}", Sizes(modes.iter().copied())),
            "640x480 800x600 1024x768(blt only) 1920x1200(bit mask) 320x200"
        );
        assert_eq!(std::format!("{}", Sizes([].into_iter())), "");
        // Même taille dans un format lisible et dans un autre : dite lisible.
        let both = [of(PixelKind::BltOnly, 800, 600), bgr(800, 600)];
        assert_eq!(std::format!("{}", Sizes(both.into_iter())), "800x600");
        // Liste longue : bornée, le reste compté ; liste sans fin : bornée.
        let many = std::format!("{}", Sizes((0..50).map(|n| bgr(640 + n, 480))));
        assert!(many.starts_with("640x480 641x480 "));
        assert!(many.ends_with(" 679x480, +10 more"), "{many}");
        // (Trop long sous Miri : la liste bornée ci-dessus y passe.)
        if !cfg!(miri) {
            let endless = std::format!("{}", Sizes((0..).map(|n| bgr(640 + n, 480))));
            assert!(
                endless.ends_with(&std::format!(", +{} more", MAX_MODES - 40)),
                "{endless}"
            );
        }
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
            bgr(5120, 3200),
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
