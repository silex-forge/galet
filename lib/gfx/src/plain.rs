//! Bandeau d'erreur écrit directement dans le tampon d'image, sans
//! allocation, sans interface et sans micrologiciel : ce qui reste au
//! chargeur pour parler quand la console texte n'existe plus (services de
//! démarrage quittés, panique). Les glyphes sont ceux de l'atlas pré-rendu
//! de Jaspe (la police du menu), décompressés à la volée ; rien n'est lu
//! au démarrage. Aucune panique, quelle que soit la géométrie reçue : ce
//! qui ne tient pas n'est pas dessiné.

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
/// Hauteur d'écran à partir de laquelle le texte est doublé (écrans à
/// haute densité).
const DOUBLE_FROM_HEIGHT: usize = 1200;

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

/// Peint en haut de l'écran un bandeau rouge qui porte `lines`, une ligne
/// de texte par élément, coupée à la largeur de l'écran et continuée sur
/// la ligne suivante ; ce qui dépasse le bas de l'écran n'est pas écrit.
/// Rend la hauteur du bandeau en pixels (0 : rien n'a pu être dessiné).
pub fn error_band(surface: &mut Surface<'_>, format: GopFormat, lines: &[&str]) -> usize {
    let atlas = &jaspe_atlas::BOOT;
    let Some(face) = atlas.face(FACE.0, FACE.1).and_then(|f| atlas.faces.get(f)) else {
        return 0;
    };
    let scale = if surface.height >= DOUBLE_FROM_HEIGHT {
        2
    } else {
        1
    };
    let size = usize::from(face.size);
    let upem = usize::from(atlas.upem.max(1));
    let ascent = usize::try_from(atlas.ascender.max(0)).unwrap_or(0) * size / upem;
    let line_height = (size + size / 2) * scale;
    let margin = MARGIN * scale;
    let (fg, bg) = (format.convert(BAND_TEXT), format.convert(BAND_BACKGROUND));
    let right = surface.width.saturating_sub(margin);

    // Première passe : nombre de lignes après coupure ; seconde : dessin.
    let mut rows = 0;
    for pass in 0..2 {
        if pass == 1 {
            let height = (rows * line_height + 2 * margin).min(surface.height);
            for y in 0..height {
                for x in 0..surface.width {
                    surface.put(x, y, bg);
                }
            }
            rows = 0;
        }
        for text in lines {
            let mut x = margin;
            for c in text.chars() {
                let Some(g) = atlas.glyph(c).or_else(|| atlas.glyph('?')) else {
                    continue;
                };
                let step = advance(atlas, face, g) * scale;
                if x + step > right && x > margin {
                    rows += 1;
                    x = margin;
                }
                if pass == 1 {
                    let baseline = margin + rows * line_height + ascent * scale;
                    if baseline + line_height <= surface.height + ascent * scale {
                        draw_glyph(surface, face, g, (x, baseline), scale, (fg, bg));
                    }
                }
                x += step;
            }
            rows += 1;
        }
    }
    (rows * line_height + 2 * margin).min(surface.height)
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

    #[test]
    fn a_high_screen_doubles_the_text() {
        // Seule la hauteur décide ; écrans étroits, pour Miri.
        let low = band(&mut screen(48, 48, 1080), 48, 48, 1080, &["x"]);
        let high = band(&mut screen(48, 48, 1600), 48, 48, 1600, &["x"]);
        assert_eq!(high, 2 * low);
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
