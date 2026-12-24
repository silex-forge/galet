//! L'habillage du menu graphique : ce que Galet écrit autour du panneau de
//! `jaspe-boot`, dans la police et les couleurs du menu — son nom et sa
//! version en haut, le mode d'écran et l'aide des touches en bas. Rien
//! n'est animé ; rien n'est écrit là où le menu dessine déjà.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::modes::{Kept, Why};
use crate::plain::{Surface, Typeset};
use jaspe_boot::GopFormat;
use jaspe_theme::AppPalette;

/// Le nom du chargeur, en haut à gauche.
pub const BRAND: &str = "Galet \u{b7} Amorceur";
/// L'aide des touches, en bas : une touche et ce qu'elle fait.
pub const KEYS: [&str; 4] = [
    "Haut, bas : choisir",
    "Entr\u{e9}e : d\u{e9}marrer",
    "Gauche, droite : mode d'\u{e9}cran",
    "\u{c9}chap : menu texte (mode s\u{fb}r)",
];
/// Entre deux touches d'une même ligne.
const BETWEEN: &str = "   \u{b7}   ";
/// La version, en haut à droite.
const VERSION: &str = concat!("version ", env!("CARGO_PKG_VERSION"));
/// Marge autour de l'habillage, en pixels.
const MARGIN: usize = 16;
/// Vide gardé entre l'habillage et le menu, en pixels.
const GAP: usize = 8;
/// Faces de l'atlas : le nom en demi-gras, le reste en normal.
const STRONG: (u16, u16) = (14, 600);
const NORMAL: (u16, u16) = (14, 400);

/// Ce que l'habillage dit du mode d'écran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenNote {
    /// Rien : la ligne de l'écran n'est pas écrite.
    Silent,
    /// Le mode est là pour cette raison.
    Chosen(Why),
    /// Choix manuel : la taille posée est la `position`-ième de `total`.
    Stepped {
        /// Place parmi les tailles offertes, à partir de 1.
        position: usize,
        /// Nombre de tailles offertes.
        total: usize,
    },
    /// Choix manuel : le micrologiciel a refusé cette taille, l'écran n'a
    /// pas changé.
    Refused {
        /// Largeur refusée.
        width: usize,
        /// Hauteur refusée.
        height: usize,
    },
    /// Choix manuel : aucun autre mode à proposer.
    NoOther,
}

/// La ligne de l'écran, pour un mode de `width` × `height` ; vide pour
/// [`ScreenNote::Silent`].
#[must_use]
pub fn screen_line(width: usize, height: usize, note: ScreenNote) -> String {
    let what = match note {
        ScreenNote::Silent => return String::new(),
        ScreenNote::Chosen(Why::Panel) => String::from("mode natif de la dalle"),
        ScreenNote::Chosen(Why::Largest) => {
            String::from("plus grand mode offert par le micrologiciel")
        }
        ScreenNote::Chosen(Why::Fitting) => {
            String::from("plus grand mode offert qui tient dans la dalle")
        }
        ScreenNote::Chosen(Why::Manual) => String::from("choisi \u{e0} la main"),
        ScreenNote::Chosen(Why::Firmware(Kept::Larger)) => {
            String::from("mode du micrologiciel, gard\u{e9} : rien de plus grand n'est offert")
        }
        ScreenNote::Chosen(Why::Firmware(Kept::Refused)) => {
            String::from("mode du micrologiciel : il a refus\u{e9} le mode demand\u{e9}")
        }
        ScreenNote::Chosen(Why::Firmware(Kept::NoMode)) => {
            String::from("mode du micrologiciel : aucun mode utilisable n'est offert")
        }
        ScreenNote::Chosen(Why::Firmware(Kept::Unusable)) => String::from(
            "mode du micrologiciel : il n'annonce pas de tampon assez grand pour les autres",
        ),
        ScreenNote::Chosen(Why::Firmware(Kept::Ignored)) => {
            String::from("mode du micrologiciel : il n'a pas pos\u{e9} le mode demand\u{e9}")
        }
        ScreenNote::Chosen(Why::Firmware(Kept::NoReturn)) => {
            String::from("mode du micrologiciel : sans retour possible, rien n'est essay\u{e9}")
        }
        ScreenNote::Chosen(Why::Firmware(Kept::Undone)) => {
            String::from("le micrologiciel a d\u{e9}fait le mode choisi")
        }
        ScreenNote::Chosen(Why::Firmware(Kept::Stuck)) => {
            String::from("le micrologiciel n'est pas revenu \u{e0} son mode")
        }
        ScreenNote::Chosen(Why::Firmware(Kept::Text)) => String::from("mode du micrologiciel"),
        ScreenNote::Stepped { position, total } => {
            format!("choisi \u{e0} la main ({position} sur {total})")
        }
        ScreenNote::Refused {
            width: refused_width,
            height: refused_height,
        } => format!(
            "le micrologiciel a refus\u{e9} {refused_width} \u{d7} {refused_height}, \
             l'\u{e9}cran n'a pas chang\u{e9}"
        ),
        ScreenNote::NoOther => String::from("aucun autre mode \u{e0} proposer"),
    };
    format!("\u{c9}cran : {width} \u{d7} {height} \u{2014} {what}")
}

/// L'aide des touches, sur autant de lignes qu'il en faut pour que chacune
/// tienne dans `max_width` pixels ; une touche n'est jamais coupée.
#[must_use]
pub fn key_rows(max_width: usize) -> Vec<String> {
    let mut rows = Vec::new();
    let Some(face) = Typeset::with_face(NORMAL, 1) else {
        return rows;
    };
    let mut row = String::new();
    for key in KEYS {
        if row.is_empty() {
            row.push_str(key);
            continue;
        }
        let longer = format!("{row}{BETWEEN}{key}");
        if face.width(&longer) <= max_width {
            row = longer;
        } else {
            rows.push(core::mem::replace(&mut row, String::from(key)));
        }
    }
    rows.push(row);
    rows
}

/// L'aide des touches mise en lignes pour une surface de `width` pixels de
/// large, marges ôtées : ce que [`dress`] attend.
pub(crate) fn dress_keys(width: usize) -> Vec<String> {
    key_rows(width.saturating_sub(2 * MARGIN))
}

/// Les bandes où l'habillage s'écrit : celles que le menu laisse vides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bands {
    /// Le haut de l'écran (nom et version).
    pub top: bool,
    /// Le bas (mode d'écran, touches).
    pub bottom: bool,
}

/// Écrit l'habillage dans `surface`, où le menu vient d'être dessiné :
/// nom et version en haut, `screen` (la ligne de l'écran, peut-être vide)
/// et les touches `keys` ([`key_rows`] de la largeur de `surface` moins
/// les marges, mises en lignes une fois par l'appelant) en bas, dans la
/// couleur du texte discret de `palette`. `bands` : les bandes retenues au
/// premier dessin (`None` : à décider — une bande que le menu occupe déjà,
/// où tout n'est pas du fond, n'est pas écrite). Seule une bande qui
/// recoupe les lignes `redrawn` (celles que le menu vient de redessiner)
/// est réécrite : les autres ont gardé leur habillage. Rend les bandes
/// retenues. Rien n'est alloué.
pub fn dress(
    surface: &mut Surface<'_>,
    format: GopFormat,
    palette: &AppPalette,
    (screen, keys): (&str, &[String]),
    bands: Option<Bands>,
    redrawn: core::ops::Range<usize>,
) -> Bands {
    let nothing = Bands {
        top: false,
        bottom: false,
    };
    let (width, height) = surface.size();
    let (Some(strong), Some(normal), Some(background)) = (
        Typeset::with_face(STRONG, 1),
        Typeset::with_face(NORMAL, 1),
        surface.get(0, 0),
    ) else {
        return nothing;
    };
    let line = normal.line_height();
    let inner = width.saturating_sub(2 * MARGIN);
    let rows = keys.len() + usize::from(!screen.is_empty());
    let top_band = MARGIN + line + GAP;
    let block = rows * line;
    let bottom_band = GAP + block + MARGIN;
    // Un écran où les deux bandes ne laissent rien au menu : rien.
    if inner == 0 || height < 2 * (top_band + bottom_band) {
        return nothing;
    }
    let bottom_top = height - bottom_band;
    let bands = bands.unwrap_or_else(|| Bands {
        top: blank(surface, 0..top_band, background),
        bottom: blank(surface, bottom_top..height, background),
    });
    let soft = palette.texte_doux;
    let soft = u32::from(soft.r()) << 16 | u32::from(soft.g()) << 8 | u32::from(soft.b());
    let colours = (format.convert(soft), background);
    let touched =
        |rows: core::ops::Range<usize>| rows.start < redrawn.end && redrawn.start < rows.end;
    if bands.top && touched(0..top_band) {
        strong.row(surface, (MARGIN, MARGIN), BRAND, colours);
        let at = (width - MARGIN).saturating_sub(normal.width(VERSION));
        if at >= MARGIN + strong.width(BRAND) + GAP {
            normal.row(surface, (at, MARGIN), VERSION, colours);
        }
    }
    if bands.bottom && touched(bottom_top..height) {
        let mut top = bottom_top + GAP;
        let texts = (!screen.is_empty())
            .then_some(screen)
            .into_iter()
            .chain(keys.iter().map(String::as_str));
        for text in texts {
            // Centrée ; une ligne trop longue part de la marge.
            let x = MARGIN + inner.saturating_sub(normal.width(text)) / 2;
            normal.row(surface, (x, top), text, colours);
            top += line;
        }
    }
    bands
}

/// Vrai si les lignes `rows` de `surface` sont entièrement de la couleur
/// `background` : le menu n'y a rien dessiné.
fn blank(surface: &Surface<'_>, rows: core::ops::Range<usize>, background: u32) -> bool {
    let (width, _) = surface.size();
    rows.into_iter()
        .all(|y| (0..width).all(|x| surface.get(x, y) == Some(background)))
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::menu::Theme;
    use std::vec;

    const BACKGROUND: u32 = 0x0012_3456;

    fn drawn(
        width: usize,
        height: usize,
        screen: &str,
        spoil: Option<(usize, usize)>,
    ) -> (Vec<u32>, Bands) {
        let mut pixels = vec![BACKGROUND; width * height];
        if let Some((x, y)) = spoil {
            pixels[y * width + x] = 0x00FF_FFFF;
        }
        let mut surface = Surface::new(&mut pixels, width, width, height).unwrap();
        let palette = Theme::Dark.palette();
        let bands = dress_all(&mut surface, GopFormat::Bgrx, &palette, screen, None);
        (pixels, bands)
    }

    /// `dress` comme au premier rendu : touches mises en lignes pour la
    /// surface, toutes ses lignes redessinées.
    fn dress_all(
        surface: &mut Surface<'_>,
        format: GopFormat,
        palette: &AppPalette,
        screen: &str,
        bands: Option<Bands>,
    ) -> Bands {
        let (width, height) = surface.size();
        let keys = key_rows(width.saturating_sub(2 * MARGIN));
        dress(surface, format, palette, (screen, &keys), bands, 0..height)
    }

    /// Lignes de l'image où un pixel au moins n'est pas du fond.
    fn inked(pixels: &[u32], width: usize) -> Vec<usize> {
        pixels
            .chunks(width)
            .enumerate()
            .filter(|(_, row)| row.iter().any(|p| *p != BACKGROUND))
            .map(|(y, _)| y)
            .collect()
    }

    #[test]
    fn the_screen_line_says_the_mode_and_why_in_plain_words() {
        let line = |note| screen_line(2560, 1600, note);
        assert_eq!(line(ScreenNote::Silent), "");
        assert_eq!(
            line(ScreenNote::Chosen(Why::Panel)),
            "\u{c9}cran : 2560 \u{d7} 1600 \u{2014} mode natif de la dalle"
        );
        assert_eq!(
            line(ScreenNote::Chosen(Why::Largest)),
            "\u{c9}cran : 2560 \u{d7} 1600 \u{2014} plus grand mode offert par le micrologiciel"
        );
        assert_eq!(
            line(ScreenNote::Chosen(Why::Fitting)),
            "\u{c9}cran : 2560 \u{d7} 1600 \u{2014} plus grand mode offert qui tient dans la dalle"
        );
        assert_eq!(
            line(ScreenNote::Chosen(Why::Manual)),
            "\u{c9}cran : 2560 \u{d7} 1600 \u{2014} choisi \u{e0} la main"
        );
        assert_eq!(
            line(ScreenNote::Chosen(Why::Firmware(Kept::Larger))),
            "\u{c9}cran : 2560 \u{d7} 1600 \u{2014} mode du micrologiciel, gard\u{e9} : rien de plus grand n'est offert"
        );
        assert_eq!(
            line(ScreenNote::Chosen(Why::Firmware(Kept::Refused))),
            "\u{c9}cran : 2560 \u{d7} 1600 \u{2014} mode du micrologiciel : il a refus\u{e9} le mode demand\u{e9}"
        );
        for (kept, why) in [
            (Kept::Text, ""),
            (Kept::NoMode, " : aucun mode utilisable n'est offert"),
            (
                Kept::Unusable,
                " : il n'annonce pas de tampon assez grand pour les autres",
            ),
        ] {
            assert_eq!(
                line(ScreenNote::Chosen(Why::Firmware(kept))),
                std::format!("\u{c9}cran : 2560 \u{d7} 1600 \u{2014} mode du micrologiciel{why}")
            );
        }
        assert_eq!(
            line(ScreenNote::Stepped {
                position: 3,
                total: 28
            }),
            "\u{c9}cran : 2560 \u{d7} 1600 \u{2014} choisi \u{e0} la main (3 sur 28)"
        );
        assert_eq!(
            line(ScreenNote::Refused {
                width: 1920,
                height: 1200
            }),
            "\u{c9}cran : 2560 \u{d7} 1600 \u{2014} le micrologiciel a refus\u{e9} 1920 \u{d7} 1200, l'\u{e9}cran n'a pas chang\u{e9}"
        );
        assert_eq!(
            line(ScreenNote::NoOther),
            "\u{c9}cran : 2560 \u{d7} 1600 \u{2014} aucun autre mode \u{e0} proposer"
        );
    }

    #[test]
    fn every_character_of_the_dress_has_its_glyph() {
        let mut texts = vec![
            String::from(BRAND),
            String::from(VERSION),
            String::from(BETWEEN),
        ];
        texts.extend(KEYS.iter().map(|key| String::from(*key)));
        for note in [
            ScreenNote::Chosen(Why::Panel),
            ScreenNote::Chosen(Why::Largest),
            ScreenNote::Chosen(Why::Fitting),
            ScreenNote::Chosen(Why::Manual),
            ScreenNote::Chosen(Why::Firmware(Kept::Larger)),
            ScreenNote::Chosen(Why::Firmware(Kept::Refused)),
            ScreenNote::Chosen(Why::Firmware(Kept::Text)),
            ScreenNote::Chosen(Why::Firmware(Kept::NoMode)),
            ScreenNote::Chosen(Why::Firmware(Kept::Unusable)),
            ScreenNote::Chosen(Why::Firmware(Kept::Ignored)),
            ScreenNote::Chosen(Why::Firmware(Kept::NoReturn)),
            ScreenNote::Chosen(Why::Firmware(Kept::Undone)),
            ScreenNote::Chosen(Why::Firmware(Kept::Stuck)),
            ScreenNote::Stepped {
                position: 1,
                total: 2,
            },
            ScreenNote::Refused {
                width: 800,
                height: 600,
            },
            ScreenNote::NoOther,
        ] {
            texts.push(screen_line(3840, 2400, note));
        }
        for text in texts {
            assert!(!text.is_empty());
            for c in text.chars() {
                assert!(jaspe_atlas::BOOT.glyph(c).is_some(), "{c:?} of {text:?}");
            }
        }
    }

    #[test]
    fn the_keys_take_the_rows_they_need_and_none_is_cut() {
        let face = Typeset::with_face(NORMAL, 1).unwrap();
        // Écran large : une ligne, toutes les touches, dans l'ordre.
        let wide = key_rows(1920);
        assert_eq!(wide.len(), 1);
        assert_eq!(wide[0], KEYS.join(BETWEEN));
        // Écran étroit : plusieurs lignes, chacune dans la largeur.
        let narrow = key_rows(640 - 2 * MARGIN);
        assert!(narrow.len() > 1);
        for row in &narrow {
            assert!(face.width(row) <= 640 - 2 * MARGIN, "{row}");
        }
        assert_eq!(narrow.join(BETWEEN), KEYS.join(BETWEEN));
        // Largeur ridicule : une touche par ligne, jamais coupée.
        assert_eq!(key_rows(1), KEYS.map(String::from).to_vec());
    }

    #[test]
    #[cfg_attr(miri, ignore = "dessin trop long sous Miri")]
    fn the_dress_is_written_at_the_top_and_at_the_bottom_only() {
        for (width, height) in [(640, 400), (1280, 800), (1920, 1080)] {
            let (pixels, bands) = drawn(width, height, "\u{c9}cran : 1 \u{d7} 1", None);
            assert_eq!(
                bands,
                Bands {
                    top: true,
                    bottom: true
                }
            );
            let rows = inked(&pixels, width);
            let top: Vec<_> = rows.iter().filter(|y| **y < height / 2).collect();
            let bottom: Vec<_> = rows.iter().filter(|y| **y >= height / 2).collect();
            assert!(!top.is_empty() && !bottom.is_empty());
            // Le milieu de l'écran reste au menu : rien entre 48 lignes du
            // haut et 96 lignes du bas.
            assert!(top.iter().all(|y| (MARGIN..48).contains(*y)), "{top:?}");
            assert!(
                bottom
                    .iter()
                    .all(|y| (height - 96..height - MARGIN + 6).contains(*y)),
                "{bottom:?}"
            );
            // Rien dans les marges gauche et droite.
            for row in pixels.chunks(width) {
                assert!(row[..MARGIN - 2].iter().all(|p| *p == BACKGROUND));
                assert!(row[width - MARGIN + 2..].iter().all(|p| *p == BACKGROUND));
            }
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "dessin trop long sous Miri")]
    fn the_screen_line_is_written_above_the_keys_when_there_is_one() {
        let (with, _) = drawn(1280, 800, "\u{c9}cran : 1280 \u{d7} 800", None);
        let (without, _) = drawn(1280, 800, "", None);
        let (with, without) = (inked(&with, 1280), inked(&without, 1280));
        assert!(with.len() > without.len());
        assert!(
            with.iter().filter(|y| **y > 400).min() < without.iter().filter(|y| **y > 400).min()
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "dessin trop long sous Miri")]
    fn a_band_the_menu_already_uses_is_left_alone() {
        // Un pixel du menu dans la bande du bas : elle n'est pas écrite.
        let (pixels, bands) = drawn(640, 400, "", Some((320, 390)));
        assert_eq!(
            bands,
            Bands {
                top: true,
                bottom: false
            }
        );
        assert_eq!(
            inked(&pixels, 640)
                .into_iter()
                .filter(|y| *y >= 200)
                .collect::<Vec<_>>(),
            [390]
        );
        // Dans celle du haut.
        let (pixels, bands) = drawn(640, 400, "", Some((5, 20)));
        assert_eq!(
            bands,
            Bands {
                top: false,
                bottom: true
            }
        );
        assert_eq!(
            inked(&pixels, 640)
                .into_iter()
                .filter(|y| *y < 200)
                .collect::<Vec<_>>(),
            [20]
        );
    }

    #[test]
    fn the_bands_decided_once_are_kept_and_the_dress_is_drawn_the_same_again() {
        // Sous Miri, une petite image : c'est le seul dessin qui y passe.
        let (width, height) = if cfg!(miri) { (200, 280) } else { (800, 600) };
        let mut pixels = vec![BACKGROUND; width * height];
        let palette = Theme::Dark.palette();
        let first = {
            let mut surface = Surface::new(&mut pixels, width, width, height).unwrap();
            dress_all(&mut surface, GopFormat::Bgrx, &palette, "\u{c9}cran", None)
        };
        let once = pixels.clone();
        // Redessiné par-dessus lui-même : mêmes pixels (les bandes ne sont
        // plus vides, mais elles sont déjà retenues).
        let mut surface = Surface::new(&mut pixels, width, width, height).unwrap();
        let again = dress_all(
            &mut surface,
            GopFormat::Bgrx,
            &palette,
            "\u{c9}cran",
            Some(first),
        );
        assert_eq!(first, again);
        assert!(pixels == once);
    }

    /// Audit 5.2 : une bande que le menu n'a pas redessinée n'est pas
    /// réécrite (elle a gardé son habillage).
    #[test]
    #[cfg_attr(miri, ignore = "dessin trop long sous Miri")]
    fn only_the_bands_the_menu_redrew_are_written_again() {
        let (width, height) = (800, 600);
        let palette = Theme::Dark.palette();
        let keys = key_rows(width - 2 * MARGIN);
        let mut pixels = vec![BACKGROUND; width * height];
        let bands = {
            let mut surface = Surface::new(&mut pixels, width, width, height).unwrap();
            dress(
                &mut surface,
                GopFormat::Bgrx,
                &palette,
                ("", &keys),
                None,
                0..height,
            )
        };
        assert!(bands.top && bands.bottom);
        // Le menu a redessiné le milieu seulement : rien n'est écrit.
        let mut blank = vec![BACKGROUND; width * height];
        let mut surface = Surface::new(&mut blank, width, width, height).unwrap();
        dress(
            &mut surface,
            GopFormat::Bgrx,
            &palette,
            ("", &keys),
            Some(bands),
            height / 2..height / 2 + 1,
        );
        assert!(blank.iter().all(|&p| p == BACKGROUND));
        // Le haut redessiné : le haut seul est réécrit.
        let mut surface = Surface::new(&mut blank, width, width, height).unwrap();
        dress(
            &mut surface,
            GopFormat::Bgrx,
            &palette,
            ("", &keys),
            Some(bands),
            0..1,
        );
        assert!(!inked(&blank, width).is_empty());
        assert!(inked(&blank, width).iter().all(|&y| y < height / 2));
    }

    #[test]
    fn a_tiny_or_odd_surface_is_never_a_panic() {
        let sizes: &[(usize, usize)] = if cfg!(miri) {
            &[(1, 1), (10, 10), (33, 280), (200, 30)]
        } else {
            &[(1, 1), (10, 10), (33, 400), (640, 30), (40, 3000)]
        };
        for &(width, height) in sizes {
            let (_, _) = drawn(width, height, "\u{c9}cran : 640 \u{d7} 400", None);
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "dessin trop long sous Miri")]
    fn the_text_takes_the_colour_of_the_theme_in_the_format_of_the_screen() {
        // Le pixel le plus couvert d'une lettre est la couleur du texte
        // discret, convertie au format de l'écran.
        for (theme, format) in [
            (Theme::Dark, GopFormat::Bgrx),
            (Theme::Light, GopFormat::Rgbx),
        ] {
            let palette = theme.palette();
            let mut pixels = vec![BACKGROUND; 640 * 400];
            let mut surface = Surface::new(&mut pixels, 640, 640, 400).unwrap();
            dress_all(&mut surface, format, &palette, "", None);
            let soft = palette.texte_doux;
            let rgb = u32::from(soft.r()) << 16 | u32::from(soft.g()) << 8 | u32::from(soft.b());
            assert!(pixels.contains(&format.convert(rgb)), "{theme:?}");
        }
    }
}
