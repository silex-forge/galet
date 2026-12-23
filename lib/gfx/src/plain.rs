//! Bandeau d'erreur écrit directement dans le tampon d'image, sans
//! allocation, sans interface et sans micrologiciel : ce qui reste au
//! chargeur pour parler quand la console texte n'existe plus (services de
//! démarrage quittés, panique). Les glyphes sont ceux de l'atlas pré-rendu
//! de Jaspe (la police du menu), décompressés à la volée ; rien n'est lu
//! au démarrage. Aucune panique, quelle que soit la géométrie reçue : ce
//! qui ne tient pas n'est pas dessiné.

use crate::modes::scale_for;
use jaspe_atlas::{Atlas, Face};
use jaspe_boot::GopFormat;

/// Fond du bandeau (rouge sombre), en 0x00RRGGBB.
pub const BAND_BACKGROUND: u32 = 0x008E_1B1B;
/// Texte du bandeau (blanc), en 0x00RRGGBB.
pub const BAND_TEXT: u32 = 0x00FF_FFFF;
/// Taille de la face employée (px par em) et sa graisse.
const FACE: (u16, u16) = (16, 600);
/// Marge autour du texte, en pixels de la face (avant agrandissement).
const MARGIN: usize = 8;

/// Un tampon d'image : `width` × `height` pixels de 32 bits, `stride`
/// pixels par ligne.
pub struct Surface<'a> {
    pixels: &'a mut [u32],
    stride: usize,
    width: usize,
    height: usize,
}

impl<'a> Surface<'a> {
    /// `None` si `pixels` ne contient pas tout le mode (pas plus petit que
    /// la largeur, tampon trop court, produit qui déborde).
    #[must_use]
    pub fn new(pixels: &'a mut [u32], stride: usize, width: usize, height: usize) -> Option<Self> {
        if width == 0 || height == 0 || stride < width {
            return None;
        }
        let needed = stride.checked_mul(height - 1)?.checked_add(width)?;
        (pixels.len() >= needed).then_some(Self {
            pixels,
            stride,
            width,
            height,
        })
    }

    /// Pose `value` en (`x`, `y`) ; hors de l'écran : rien.
    fn put(&mut self, x: usize, y: usize, value: u32) {
        if x < self.width
            && y < self.height
            && let Some(slot) = self.pixels.get_mut(y * self.stride + x)
        {
            *slot = value;
        }
    }

    /// Le pixel en (`x`, `y`) ; `None` hors de l'écran.
    pub(crate) fn get(&self, x: usize, y: usize) -> Option<u32> {
        if x < self.width && y < self.height {
            self.pixels.get(y * self.stride + x).copied()
        } else {
            None
        }
    }

    /// Largeur et hauteur visibles, en pixels.
    #[must_use]
    pub fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    /// Remplit de `value` le rectangle de `width` × `height` pixels dont
    /// le coin haut gauche est en (`x`, `y`) ; ce qui sort de l'écran
    /// n'est pas écrit.
    pub fn fill(&mut self, x: usize, y: usize, width: usize, height: usize, value: u32) {
        for row in y..y.saturating_add(height) {
            for column in x..x.saturating_add(width) {
                self.put(column, row, value);
            }
        }
    }
}

/// Mélange `fg` sur `bg` (0x00RRGGBB) selon la couverture `a` (0 à 255).
fn blend(fg: u32, bg: u32, a: u8) -> u32 {
    let a = u32::from(a);
    let channel = |shift: u32| {
        let (f, b) = ((fg >> shift) & 0xFF, (bg >> shift) & 0xFF);
        ((f * a + b * (255 - a) + 127) / 255) << shift
    };
    channel(16) | channel(8) | channel(0)
}

/// Avance du glyphe `g`, en pixels de la face.
fn advance(atlas: &Atlas<'_>, face: &Face<'_>, g: usize) -> usize {
    let units = atlas
        .weights
        .get(face.weight)
        .and_then(|w| w.advances.get(g))
        .copied()
        .unwrap_or(0);
    let upem = usize::from(atlas.upem.max(1));
    (usize::from(units) * usize::from(face.size) + upem / 2) / upem
}

/// Dessine le glyphe `g`, origine en (`x`, `baseline`), agrandi `scale`
/// fois ; une donnée incohérente arrête le glyphe.
fn draw_glyph(
    surface: &mut Surface<'_>,
    face: &Face<'_>,
    g: usize,
    (x, baseline): (usize, usize),
    scale: usize,
    (fg, bg): (u32, u32),
) {
    let Some(mask) = face.glyphs.get(g) else {
        return;
    };
    let (w, h) = (usize::from(mask.width), usize::from(mask.height));
    let data = usize::try_from(mask.offset).ok().and_then(|from| {
        face.masks
            .get(from..from.checked_add(usize::from(mask.len))?)
    });
    let Some(mut data) = data else {
        return;
    };
    if w == 0 || h == 0 {
        return;
    }
    // Origine du masque ; au-dessus ou à gauche de l'écran : pas dessiné.
    let origin = |at: usize, offset: i16| {
        let moved = i64::try_from(at).ok()? + i64::from(offset) * i64::try_from(scale).ok()?;
        usize::try_from(moved).ok()
    };
    let (Some(x0), Some(y0)) = (origin(x, mask.left), origin(baseline, mask.top)) else {
        return;
    };
    // Plages : `n < 128`, `n + 1` octets littéraux ; sinon `n − 126` fois
    // l'octet suivant.
    let (mut literal, mut repeat, mut value) = (0usize, 0usize, 0u8);
    for index in 0..w * h {
        let coverage = if literal > 0 {
            let Some((&first, rest)) = data.split_first() else {
                return;
            };
            data = rest;
            literal -= 1;
            first
        } else if repeat > 0 {
            repeat -= 1;
            value
        } else {
            let Some((&n, rest)) = data.split_first() else {
                return;
            };
            let Some((&first, after)) = rest.split_first() else {
                return;
            };
            data = after;
            if n < 128 {
                literal = usize::from(n);
            } else {
                repeat = usize::from(n) - 127;
                value = first;
            }
            first
        };
        if coverage == 0 {
            continue;
        }
        let pixel = blend(fg, bg, coverage);
        let (col, row) = (index % w, index / w);
        for dy in 0..scale {
            for dx in 0..scale {
                surface.put(x0 + col * scale + dx, y0 + row * scale + dy, pixel);
            }
        }
    }
}

/// Mise en page d'un texte dans la face du chargeur, à une échelle.
pub(crate) struct Typeset<'a> {
    atlas: &'a Atlas<'a>,
    face: &'a Face<'a>,
    scale: usize,
}

impl<'a> Typeset<'a> {
    /// `None` si l'atlas n'a pas la face du chargeur.
    fn new(scale: usize) -> Option<Self> {
        Self::with_face(FACE, scale)
    }

    /// La face de `size` px par em et de graisse `weight` de l'atlas du
    /// menu, agrandie `scale` fois ; `None` si l'atlas ne l'a pas.
    pub(crate) fn with_face((size, weight): (u16, u16), scale: usize) -> Option<Self> {
        let atlas = &jaspe_atlas::BOOT;
        let face = atlas.face(size, weight).and_then(|f| atlas.faces.get(f))?;
        Some(Self { atlas, face, scale })
    }

    /// Le glyphe de `c`, sinon celui de `?`.
    fn glyph(&self, c: char) -> Option<usize> {
        self.atlas.glyph(c).or_else(|| self.atlas.glyph('?'))
    }

    /// Largeur de `text` sur une ligne, en pixels.
    pub(crate) fn width(&self, text: &str) -> usize {
        text.chars()
            .filter_map(|c| self.glyph(c))
            .map(|g| advance(self.atlas, self.face, g) * self.scale)
            .sum()
    }

    /// Écrit `text` sur une ligne dont le haut est en `top`, à partir de
    /// `x`, sans retour à la ligne : ce qui dépasse le bord droit n'est
    /// pas dessiné.
    pub(crate) fn row(
        &self,
        surface: &mut Surface<'_>,
        (x, top): (usize, usize),
        text: &str,
        colours: (u32, u32),
    ) {
        let size = usize::from(self.face.size);
        let upem = usize::from(self.atlas.upem.max(1));
        let ascent = usize::try_from(self.atlas.ascender.max(0)).unwrap_or(0) * size / upem;
        let baseline = top.saturating_add(ascent * self.scale);
        let mut x = x;
        for c in text.chars() {
            let Some(g) = self.glyph(c) else {
                continue;
            };
            let step = advance(self.atlas, self.face, g) * self.scale;
            if x.saturating_add(step) > surface.width {
                break;
            }
            draw_glyph(surface, self.face, g, (x, baseline), self.scale, colours);
            x += step;
        }
    }

    /// Hauteur d'une ligne, en pixels de l'écran.
    pub(crate) fn line_height(&self) -> usize {
        let size = usize::from(self.face.size);
        (size + size / 2) * self.scale
    }

    /// Marge à gauche et à droite du texte, en pixels de l'écran.
    const fn margin(&self) -> usize {
        MARGIN * self.scale
    }

    /// Met en page `lines` (une ligne par élément, coupée à la largeur de
    /// l'écran et continuée dessous) à partir de l'ordonnée `top`, et rend
    /// le nombre de lignes occupées ; avec `colours` (texte, fond), les
    /// dessine, sauf ce qui dépasserait le bas de l'écran.
    fn lines(
        &self,
        surface: &mut Surface<'_>,
        lines: &[&str],
        top: usize,
        colours: Option<(u32, u32)>,
    ) -> usize {
        let (scale, margin, line_height) = (self.scale, self.margin(), self.line_height());
        let size = usize::from(self.face.size);
        let upem = usize::from(self.atlas.upem.max(1));
        let ascent = usize::try_from(self.atlas.ascender.max(0)).unwrap_or(0) * size / upem;
        let right = surface.width.saturating_sub(margin);
        let mut rows = 0usize;
        for text in lines {
            let mut x = margin;
            for c in text.chars() {
                let Some(g) = self.atlas.glyph(c).or_else(|| self.atlas.glyph('?')) else {
                    continue;
                };
                let step = advance(self.atlas, self.face, g) * scale;
                if x.saturating_add(step) > right && x > margin {
                    rows += 1;
                    x = margin;
                }
                if let Some(colours) = colours {
                    let baseline = top
                        .saturating_add(rows.saturating_mul(line_height))
                        .saturating_add(ascent * scale);
                    if baseline.saturating_add(line_height) <= surface.height + ascent * scale {
                        draw_glyph(surface, self.face, g, (x, baseline), scale, colours);
                    }
                }
                x = x.saturating_add(step);
            }
            rows = rows.saturating_add(1);
        }
        rows
    }
}

/// Peint en haut de l'écran un bandeau rouge qui porte `lines`, une ligne
/// de texte par élément, coupée à la largeur de l'écran et continuée sur
/// la ligne suivante ; ce qui dépasse le bas de l'écran n'est pas écrit.
/// Rend la hauteur du bandeau en pixels (0 : rien n'a pu être dessiné).
pub fn error_band(surface: &mut Surface<'_>, format: GopFormat, lines: &[&str]) -> usize {
    // L'échelle des lignes du chargeur : bandeau et lignes ont la même
    // taille de texte.
    let Some(typeset) = Typeset::new(scale_for(surface.width, surface.height)) else {
        return 0;
    };
    let margin = typeset.margin();
    let (fg, bg) = (format.convert(BAND_TEXT), format.convert(BAND_BACKGROUND));
    let rows = typeset.lines(surface, lines, margin, None);
    let height = (rows * typeset.line_height() + 2 * margin).min(surface.height);
    surface.fill(0, 0, surface.width, height, bg);
    typeset.lines(surface, lines, margin, Some((fg, bg)));
    height
}

/// Texte des lignes du chargeur (gris clair, celui de la console du
/// micrologiciel), en 0x00RRGGBB ; le fond est noir.
pub const CONSOLE_TEXT: u32 = 0x00AA_AAAA;

/// Efface l'écran : tout en noir.
pub fn console_clear(surface: &mut Surface<'_>) {
    surface.fill(0, 0, surface.width, surface.height, 0);
}

/// Écrit `text` en gris clair sur noir à partir de la ligne de pixels `y`,
/// coupé à la largeur de l'écran et continué dessous, à l'échelle de
/// l'écran ([`scale_for`]) ; rend l'ordonnée de la ligne suivante. Sans
/// place jusqu'au bas de l'écran, celui-ci est effacé et le texte reprend
/// en haut. Ce que le chargeur écrit lui-même quand il a changé le mode
/// d'écran : la console du micrologiciel ne suit pas ce mode.
pub fn console_line(surface: &mut Surface<'_>, format: GopFormat, y: usize, text: &str) -> usize {
    let Some(typeset) = Typeset::new(scale_for(surface.width, surface.height)) else {
        return y;
    };
    let rows = typeset.lines(surface, &[text], 0, None);
    let height = rows.saturating_mul(typeset.line_height());
    let top = if y.saturating_add(height) > surface.height {
        console_clear(surface);
        0
    } else {
        y
    };
    surface.fill(0, top, surface.width, height, 0);
    typeset.lines(
        surface,
        &[text],
        top,
        Some((format.convert(CONSOLE_TEXT), 0)),
    );
    top.saturating_add(height)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec;
    use std::vec::Vec;

    use super::*;

    const PAD: u32 = 0xDEAD_BEEF;
    const OLD: u32 = 0x0012_3456;

    /// Écran de `width` × `height`, `stride` pixels par ligne : pixels
    /// visibles à `OLD`, colonnes de remplissage à `PAD`.
    fn screen(stride: usize, width: usize, height: usize) -> Vec<u32> {
        let mut pixels = vec![PAD; stride * height];
        for row in pixels.chunks_mut(stride) {
            row[..width].fill(OLD);
        }
        pixels
    }

    fn band(
        pixels: &mut [u32],
        stride: usize,
        width: usize,
        height: usize,
        lines: &[&str],
    ) -> usize {
        let mut surface = Surface::new(pixels, stride, width, height).unwrap();
        error_band(&mut surface, GopFormat::Bgrx, lines)
    }

    /// Audit 5.5 : le bandeau d'erreur suit l'échelle des lignes du
    /// chargeur (`scale_for`), et non un seuil à lui : en 3 840 × 2 400, ou
    /// sur un écran haut et étroit, les deux avaient des tailles différentes.
    #[test]
    #[cfg_attr(miri, ignore = "écrans trop grands sous Miri")]
    fn the_band_uses_the_scale_of_the_loader_lines() {
        for (width, height) in [(1920, 1200), (960, 2400), (3840, 2400)] {
            let mut pixels = screen(width, width, height);
            let rows = band(&mut pixels, width, width, height, &["x"]);
            let typeset = Typeset::new(scale_for(width, height)).unwrap();
            assert_eq!(
                rows,
                typeset.line_height() + 2 * typeset.margin(),
                "{width}x{height}"
            );
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "rendu trop long sous Miri")]
    fn the_band_covers_the_top_rows_and_leaves_the_rest_and_the_padding_alone() {
        let (stride, width, height) = (330, 320, 200);
        let mut pixels = screen(stride, width, height);
        let rows = band(
            &mut pixels,
            stride,
            width,
            height,
            &["Galet : erreur", "seconde ligne"],
        );
        assert!((2 * 16..120).contains(&rows), "{rows}");
        for (y, row) in pixels.chunks(stride).enumerate() {
            assert!(
                row[width..].iter().all(|&p| p == PAD),
                "remplissage, ligne {y}"
            );
            if y < rows {
                assert!(row[..width].iter().all(|&p| p != OLD), "bandeau, ligne {y}");
                assert_eq!(row[0], BAND_BACKGROUND);
            } else {
                assert!(
                    row[..width].iter().all(|&p| p == OLD),
                    "sous le bandeau, ligne {y}"
                );
            }
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "rendu trop long sous Miri")]
    fn the_text_is_written_in_the_band_and_depends_on_its_characters() {
        let draw = |text: &str| {
            let mut pixels = screen(320, 320, 200);
            band(&mut pixels, 320, 320, 200, &[text]);
            pixels
        };
        let (a, b, blank) = (draw("panique : é"), draw("panique : e"), draw(""));
        assert!(a.contains(&BAND_TEXT), "du blanc plein dans le texte");
        assert_ne!(a, b, "l'accent est dessiné");
        assert!(blank.iter().all(|&p| p == BAND_BACKGROUND || p == OLD));
        // Un caractère hors de l'atlas est dessiné comme « ? ».
        assert_eq!(draw("a\u{4e2d}b"), draw("a?b"));
    }

    #[test]
    #[cfg_attr(miri, ignore = "rendu trop long sous Miri")]
    fn a_long_line_continues_on_the_next_one() {
        let short = band(&mut screen(320, 320, 200), 320, 320, 200, &["court"]);
        let long = "0123456789 ".repeat(20);
        let wrapped = band(&mut screen(320, 320, 200), 320, 320, 200, &[&long]);
        assert!(wrapped > short, "{wrapped} > {short}");
    }

    /// La hauteur seule ne double plus le texte : un écran étroit garde
    /// l'échelle 1, comme ses lignes (`scale_for`) ; écrans étroits, pour
    /// Miri. Le doublement est éprouvé par
    /// `the_band_uses_the_scale_of_the_loader_lines`.
    #[test]
    fn a_high_narrow_screen_keeps_the_text_at_scale_one() {
        let low = band(&mut screen(48, 48, 1080), 48, 48, 1080, &["x"]);
        let high = band(&mut screen(48, 48, 1600), 48, 48, 1600, &["x"]);
        assert_eq!(high, low);
    }

    fn line(pixels: &mut [u32], side: (usize, usize, usize), y: usize, text: &str) -> usize {
        let (stride, width, height) = side;
        let mut surface = Surface::new(pixels, stride, width, height).unwrap();
        console_line(&mut surface, GopFormat::Bgrx, y, text)
    }

    #[test]
    #[cfg_attr(miri, ignore = "rendu trop long sous Miri")]
    fn console_lines_follow_one_another_light_on_black() {
        let side = (330, 320, 200);
        let mut pixels = screen(330, 320, 200);
        let first = line(&mut pixels, side, 0, "boot: reading \\silex\\kernel.elf");
        assert!((16..40).contains(&first), "{first}");
        let second = line(&mut pixels, side, first, "boot: é");
        assert_eq!(second, 2 * first);
        for (y, row) in pixels.chunks(330).enumerate() {
            assert!(row[320..].iter().all(|&p| p == PAD), "remplissage, {y}");
            if y < second {
                assert!(row[..320].iter().all(|&p| p != OLD), "ligne {y} effacée");
            } else {
                assert!(row[..320].iter().all(|&p| p == OLD), "sous le texte, {y}");
            }
        }
        assert!(pixels.contains(&CONSOLE_TEXT));
        assert!(pixels.contains(&0), "fond noir");
        // Une ligne longue continue sur la suivante.
        let long = "0123456789 ".repeat(20);
        let after = line(&mut pixels, side, second, &long);
        assert!(after > second + first, "{after}");
    }

    #[test]
    #[cfg_attr(miri, ignore = "rendu trop long sous Miri")]
    fn a_full_screen_is_cleared_and_the_text_starts_again_at_the_top() {
        let side = (64, 64, 50);
        let mut pixels = screen(64, 64, 50);
        let first = line(&mut pixels, side, 0, "a");
        let second = line(&mut pixels, side, first, "b");
        assert_eq!(second, 2 * first);
        // Plus de place pour une troisième ligne : écran effacé, reprise en
        // haut ; rien de l'ancien texte ne reste.
        let third = line(&mut pixels, side, second, "");
        assert_eq!(third, first);
        assert!(pixels.iter().all(|&p| p == 0));
        // Ordonnée absurde : pareil, jamais de panique.
        assert_eq!(line(&mut pixels, side, usize::MAX, "c"), first);
    }

    #[test]
    #[cfg_attr(miri, ignore = "écrans trop grands pour Miri")]
    fn a_high_screen_doubles_the_console_text() {
        // L'échelle du menu : il faut aussi la largeur de deux menus.
        let low = line(&mut screen(1280, 1280, 1080), (1280, 1280, 1080), 0, "x");
        let high = line(&mut screen(1280, 1280, 1600), (1280, 1280, 1600), 0, "x");
        assert_eq!(high, 2 * low);
    }

    #[test]
    fn clearing_blackens_the_screen_and_a_tiny_one_is_never_overrun() {
        let mut pixels = screen(10, 8, 4);
        console_clear(&mut Surface::new(&mut pixels, 10, 8, 4).unwrap());
        for row in pixels.chunks(10) {
            assert!(row[..8].iter().all(|&p| p == 0));
            assert!(row[8..].iter().all(|&p| p == PAD));
        }
        // Écran minuscule : rien n'est écrit dehors.
        let mut tiny = screen(3, 1, 1);
        line(&mut tiny, (3, 1, 1), 0, "Wy@ é");
        assert_eq!(tiny[1..], [PAD, PAD]);
    }

    #[test]
    fn the_colours_follow_the_pixel_format() {
        let mut pixels = screen(64, 64, 64);
        let mut surface = Surface::new(&mut pixels, 64, 64, 64).unwrap();
        error_band(&mut surface, GopFormat::Rgbx, &[""]);
        assert_eq!(pixels[0], 0x001B_1B8E, "rouge dans l'octet de poids faible");
    }

    #[test]
    fn no_geometry_makes_it_panic_or_write_outside() {
        assert!(Surface::new(&mut [], 0, 0, 0).is_none());
        assert!(
            Surface::new(&mut [0; 16], 3, 4, 4).is_none(),
            "pas < largeur"
        );
        assert!(
            Surface::new(&mut [0; 19], 5, 4, 4).is_some(),
            "dernière ligne sans remplissage"
        );
        assert!(Surface::new(&mut [0; 18], 5, 4, 4).is_none());
        assert!(Surface::new(&mut [0; 4], usize::MAX, 1, 2).is_none());
        let long = "Wy@ ".repeat(12);
        for (width, height) in [(1, 1), (3, 40), (40, 3), (17, 17), (64, 20)] {
            let stride = width + 2;
            let mut pixels = screen(stride, width, height);
            let rows = band(&mut pixels, stride, width, height, &[&long, "é—…"]);
            assert!(rows <= height);
            for row in pixels.chunks(stride) {
                assert!(row[width..].iter().all(|&p| p == PAD));
            }
        }
    }
}
