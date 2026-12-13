//! Jalons du passage de relais : une rangée de pavés de couleur en bas à
//! droite de l'écran, un par étape franchie entre la dernière ligne du
//! chargeur et les premières instructions du noyau. Sur une machine sans
//! port série, le dernier pavé visible dit où le démarrage s'est arrêté.
//!
//! La règle (côté, place, couleur) fait partie du contrat de démarrage :
//! le noyau peint les siens à la suite avec la même (`basalte-boot-info`,
//! `handoff_mark`). Elle est recopiée ici parce que le chargeur se
//! construit aussi contre une révision de Basalte qui ne la porte pas.

use jaspe_boot::GopFormat;

use crate::plain::Surface;

/// Places de la rangée : cinq pour le chargeur, deux pour le noyau, une
/// libre.
pub const MARK_SLOTS: usize = 8;

/// Jalons du chargeur, dans l'ordre où ils sont peints.
pub const MARK_LAST_LINE: usize = 0;
pub const MARK_TIME_READ: usize = 1;
pub const MARK_FIRMWARE_LEFT: usize = 2;
pub const MARK_CONTRACT_WRITTEN: usize = 3;
pub const MARK_KERNEL_TABLES: usize = 4;

/// Couleur de chaque jalon (`0x00RRGGBB`) : blanc, jaune, orange, rouge,
/// magenta pour le chargeur ; cyan et vert pour le noyau.
pub const MARK_COLOURS: [u32; 7] = [
    0x00FF_FFFF,
    0x00FF_E000,
    0x00FF_8000,
    0x00FF_2020,
    0x00FF_40FF,
    0x0000_E0FF,
    0x0020_E020,
];

/// Bit 4 de `BootInfo::flags` : le chargeur a projeté le tampon d'image
/// pour le noyau, à [`SCREEN_WINDOW_BASE`] (voir [`screen_window`]).
pub const BOOT_INFO_SCREEN_MAPPED: u32 = 1 << 4;

/// Adresse virtuelle, dans les tables du noyau, de la page de 2 Mio qui
/// contient le début du tampon d'image : un Gio libre sous les fenêtres
/// que le noyau pose lui-même, hors de sa projection de la mémoire vive.
pub const SCREEN_WINDOW_BASE: u64 = 0xFFFF_FFFE_8000_0000;

const WINDOW_PAGE: u64 = 2 << 20;
const WINDOW_PAGES_MAX: u64 = 512;

/// Fenêtre du tampon d'image dans les tables du noyau.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenWindow {
    /// Adresse physique de la première page de 2 Mio.
    pub phys: u64,
    /// Nombre de pages de 2 Mio.
    pub pages: u64,
    /// Adresse virtuelle du premier pixel.
    pub virt: u64,
}

/// Fenêtre des `bytes` octets du tampon d'image à l'adresse physique
/// `addr`, pour un processeur aux adresses physiques de `phys_bits` bits :
/// des pages de 2 Mio à partir de [`SCREEN_WINDOW_BASE`], le premier pixel
/// à `SCREEN_WINDOW_BASE + addr % 2 Mio`. `None` pour un tampon vide, mal
/// aligné, de plus d'un Gio, ou qui dépasse les adresses du processeur
/// (une entrée porterait des bits réservés).
#[must_use]
pub fn screen_window(addr: u64, bytes: u64, phys_bits: u32) -> Option<ScreenWindow> {
    let end = addr.checked_add(bytes)?;
    if addr == 0 || bytes == 0 || !addr.is_multiple_of(4) || end > 1 << phys_bits.clamp(32, 52) {
        return None;
    }
    let phys = addr & !(WINDOW_PAGE - 1);
    let pages = (end - phys).div_ceil(WINDOW_PAGE);
    (pages <= WINDOW_PAGES_MAX).then_some(ScreenWindow {
        phys,
        pages,
        virt: SCREEN_WINDOW_BASE + (addr - phys),
    })
}

/// Un pavé : son coin haut gauche, son côté en pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mark {
    pub x: usize,
    pub y: usize,
    pub side: usize,
}

/// Pavé du jalon `step` sur un écran de `width` × `height` pixels : côté
/// d'un trente-deuxième de la hauteur, entre 8 et 64 pixels ; rangée de
/// [`MARK_SLOTS`] places collée au coin bas droit, la place 0 à gauche.
/// `None` si l'écran est trop petit pour la rangée ou si `step` n'a pas
/// de couleur.
#[must_use]
pub fn handoff_mark(width: usize, height: usize, step: usize) -> Option<Mark> {
    let side = (height / 32).clamp(8, 64);
    if step >= MARK_COLOURS.len() || height < side || width < MARK_SLOTS * side {
        return None;
    }
    Some(Mark {
        x: width - (MARK_SLOTS - step) * side,
        y: height - side,
        side,
    })
}

/// Peint le pavé du jalon `step` sur `surface` ; rien si l'écran est trop
/// petit.
pub fn paint_mark(surface: &mut Surface<'_>, format: GopFormat, step: usize) {
    let (width, height) = surface.size();
    let (Some(mark), Some(&colour)) = (handoff_mark(width, height, step), MARK_COLOURS.get(step))
    else {
        return;
    };
    surface.fill(mark.x, mark.y, mark.side, mark.side, format.convert(colour));
}

#[cfg(test)]
mod tests {
    extern crate alloc;

    use alloc::vec;

    use super::*;

    #[test]
    fn the_marks_form_a_row_at_the_bottom_right() {
        // 800 × 600 : côté 18, rangée de 8 places finissant au bord droit.
        let first = handoff_mark(800, 600, 0).unwrap();
        assert_eq!(
            first,
            Mark {
                x: 800 - 8 * 18,
                y: 600 - 18,
                side: 18
            }
        );
        for step in 1..MARK_COLOURS.len() {
            let mark = handoff_mark(800, 600, step).unwrap();
            assert_eq!(mark.x, first.x + step * 18);
            assert_eq!((mark.y, mark.side), (first.y, first.side));
            assert!(mark.x + mark.side <= 800);
        }
    }

    #[test]
    fn the_side_follows_the_height_within_bounds() {
        assert_eq!(handoff_mark(1280, 800, 0).unwrap().side, 25);
        assert_eq!(handoff_mark(2880, 1800, 0).unwrap().side, 56);
        assert_eq!(handoff_mark(7680, 4320, 0).unwrap().side, 64);
        assert_eq!(handoff_mark(640, 200, 0).unwrap().side, 8);
    }

    #[test]
    fn no_mark_without_room_or_without_a_colour() {
        assert_eq!(handoff_mark(63, 600, 0), None);
        assert_eq!(handoff_mark(800, 7, 0), None);
        assert_eq!(handoff_mark(0, 0, 0), None);
        assert_eq!(handoff_mark(800, 600, MARK_COLOURS.len()), None);
        assert!(handoff_mark(64, 8, 6).is_some());
    }

    #[test]
    fn the_screen_window_keeps_the_offset_in_its_first_large_page() {
        // Tampon d'un processeur graphique intégré, au-dessus de 4 Gio.
        assert_eq!(
            screen_window(0x40_0000_0000, 800 * 600 * 4, 39),
            Some(ScreenWindow {
                phys: 0x40_0000_0000,
                pages: 1,
                virt: SCREEN_WINDOW_BASE
            })
        );
        // Tampon de `ramfb`, non aligné sur 2 Mio, qui déborde sur trois pages.
        assert_eq!(
            screen_window(0x7E8A_7000, 4 << 20, 40),
            Some(ScreenWindow {
                phys: 0x7E80_0000,
                pages: 3,
                virt: SCREEN_WINDOW_BASE + 0xA_7000
            })
        );
        assert_eq!(screen_window(0x8000_0000, 1 << 30, 36).unwrap().pages, 512);
    }

    #[test]
    fn no_screen_window_for_a_buffer_the_kernel_tables_cannot_hold() {
        assert_eq!(screen_window(0, 4096, 40), None);
        assert_eq!(screen_window(0x8000_0000, 0, 40), None);
        assert_eq!(screen_window(0x8000_0002, 4096, 40), None);
        assert_eq!(screen_window(0x8000_0000, (1 << 30) + 1, 40), None);
        assert_eq!(screen_window(0x8020_0000 - 4096, 1 << 30, 40), None);
        assert_eq!(screen_window(u64::MAX - 4095, 8192, 52), None);
        // Au-delà des adresses physiques du processeur : bits réservés.
        assert_eq!(screen_window(0x40_0000_0000, 4096, 38), None);
        assert_eq!(screen_window((1 << 39) - 4096, 4096, 39).unwrap().pages, 1);
        assert_eq!(screen_window((1 << 39) - 4096, 8192, 39), None);
        assert_eq!(SCREEN_WINDOW_BASE % (1 << 30), 0);
        assert_eq!(BOOT_INFO_SCREEN_MAPPED, 0x10);
    }

    #[test]
    fn the_colours_are_all_different_and_never_black() {
        for (i, a) in MARK_COLOURS.iter().enumerate() {
            assert_ne!(*a, 0);
            for b in &MARK_COLOURS[i + 1..] {
                assert_ne!(a, b);
            }
        }
        assert_eq!(MARK_KERNEL_TABLES + 3, MARK_COLOURS.len());
    }

    #[test]
    fn a_painted_mark_fills_its_square_only_in_the_format_of_the_screen() {
        let (width, height, stride) = (100, 64, 104);
        for (format, yellow) in [
            (GopFormat::Bgrx, 0x00FF_E000),
            (GopFormat::Rgbx, 0x0000_E0FF),
        ] {
            let mut pixels = vec![7u32; stride * height];
            let mut surface = Surface::new(&mut pixels, stride, width, height).unwrap();
            paint_mark(&mut surface, format, MARK_TIME_READ);
            let mark = handoff_mark(width, height, MARK_TIME_READ).unwrap();
            for y in 0..height {
                for x in 0..stride {
                    let inside = (mark.x..mark.x + mark.side).contains(&x)
                        && (mark.y..mark.y + mark.side).contains(&y);
                    let want = if inside { yellow } else { 7 };
                    assert_eq!(pixels[y * stride + x], want, "{x},{y}");
                }
            }
        }
        // Écran trop petit, jalon inconnu : rien n'est écrit.
        let mut pixels = vec![7u32; 16 * 4];
        let mut surface = Surface::new(&mut pixels, 16, 16, 4).unwrap();
        paint_mark(&mut surface, GopFormat::Bgrx, 0);
        assert!(pixels.iter().all(|&p| p == 7));
    }
}
