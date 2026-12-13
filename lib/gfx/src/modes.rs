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
    let (limit_w, limit_h) = panel.map_or((MAX_WIDTH, MAX_HEIGHT), |(w, h)| {
        (w.min(MAX_WIDTH), h.min(MAX_HEIGHT))
    });
    // Rang et mérite du meilleur : proportions de la dalle, surface, largeur.
    let mut best: Option<(usize, (bool, usize, usize))> = None;
    for (rank, mode) in modes.into_iter().take(MAX_MODES).enumerate() {
        let direct = matches!(mode.kind, PixelKind::Rgb | PixelKind::Bgr);
        if !direct
            || mode.width < MIN_WIDTH
            || mode.height < MIN_HEIGHT
            || mode.width > limit_w
            || mode.height > limit_h
        {
            continue;
        }
        if panel == Some((mode.width, mode.height)) {
            return Some((rank, Why::Panel));
        }
        let same_shape =
            panel.is_some_and(|(w, h)| mode.width.checked_mul(h) == mode.height.checked_mul(w));
        let merit = (same_shape, mode.width * mode.height, mode.width);
        if best.is_none_or(|(_, held)| merit > held) {
            best = Some((rank, merit));
        }
    }
    let why = if panel.is_some() {
        Why::Fitting
    } else {
        Why::Largest
    };
    best.map(|(rank, _)| (rank, why))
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
