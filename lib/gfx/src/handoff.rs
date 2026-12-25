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

use crate::output::{Mode, kernel_screen};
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

impl ScreenWindow {
    /// La même fenêtre, déjà posée dans les tables, pour un tampon d'image
    /// de `bytes` octets passé à l'adresse `addr` ; `None` s'il en sort ou
    /// ne commence pas dans sa première page.
    #[must_use]
    pub fn follow(self, addr: u64, bytes: u64) -> Option<Self> {
        let now = screen_window(addr, bytes, 52)?;
        (now.phys == self.phys && now.pages <= self.pages).then_some(Self {
            virt: now.virt,
            ..self
        })
    }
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

/// Vrai si l'image de `mode`, à l'adresse physique `addr`, peut être
/// projetée pour le noyau ([`screen_window`]) par un processeur aux adresses
/// de `phys_bits` bits. Sinon l'adresse annoncée est aberrante : personne
/// n'y écrit, ni Galet ni le noyau.
#[must_use]
pub fn screen_reachable(mode: &Mode, addr: u64, phys_bits: u32) -> bool {
    // Ce que l'image occupe, non toute l'ouverture parfois annoncée.
    let image = mode.stride.saturating_mul(mode.height).saturating_mul(4);
    let image = image.min(mode.framebuffer_bytes) as u64;
    screen_window(addr, image, phys_bits).is_some()
}

/// Vrai si l'écran `now` est encore celui où Galet écrit : tampon à `addr`,
/// largeur, hauteur et pas `sides`, pixels `format`.
#[must_use]
pub fn same_screen(
    addr: u64,
    sides: (usize, usize, usize),
    format: GopFormat,
    now: Option<(Mode, u64)>,
) -> bool {
    now.is_some_and(|(mode, at)| {
        at == addr
            && (mode.width, mode.height, mode.stride) == sides
            && kernel_screen(&mode) == Ok(format)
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

/// Tentatives de sortie des services de démarrage qui ont leurs pavés.
pub const EXIT_MARK_ATTEMPTS: usize = 4;

/// Cases d'une tentative dans la rangée de la sortie.
const EXIT_CELLS: usize = 4;

/// Étape d'une tentative de sortie des services de démarrage. Chacune
/// laisse un petit pavé dans une seconde rangée, au-dessus de celle des
/// jalons : quatre cases par tentative, de gauche à droite. Le dernier
/// petit pavé visible dit dans quel appel le micrologiciel n'est pas
/// revenu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitStep {
    /// Juste avant `GetMemoryMap` (case 1, blanc).
    MapAsked,
    /// `GetMemoryMap` a rendu la carte (case 2, bleu).
    MapRead,
    /// `GetMemoryMap` a rendu une erreur (case 2, magenta) ; la tentative
    /// s'arrête là.
    MapFailed,
    /// Juste avant `ExitBootServices` (case 3, jaune).
    ExitAsked,
    /// `ExitBootServices` a refusé (case 4, rouge).
    Refused,
}

impl ExitStep {
    /// Toutes les étapes.
    pub const ALL: [Self; 5] = [
        Self::MapAsked,
        Self::MapRead,
        Self::MapFailed,
        Self::ExitAsked,
        Self::Refused,
    ];

    /// Case de l'étape dans sa tentative (0 à gauche).
    #[must_use]
    pub const fn cell(self) -> usize {
        match self {
            Self::MapAsked => 0,
            Self::MapRead | Self::MapFailed => 1,
            Self::ExitAsked => 2,
            Self::Refused => 3,
        }
    }

    /// Couleur du petit pavé (`0x00RRGGBB`).
    #[must_use]
    pub const fn colour(self) -> u32 {
        match self {
            Self::MapAsked => 0x00FF_FFFF,
            Self::MapRead => 0x0040_80FF,
            Self::MapFailed => 0x00FF_40FF,
            Self::ExitAsked => 0x00FF_E000,
            Self::Refused => 0x00FF_2020,
        }
    }
}

/// Petit pavé de l'étape `step` de la tentative `attempt` (1 pour la
/// première) sur un écran de `width` × `height` pixels : côté moitié de
/// celui d'un jalon, rangée de seize cases de la largeur de la rangée des
/// jalons, un demi-côté au-dessus d'elle. `None` hors des
/// [`EXIT_MARK_ATTEMPTS`] tentatives ou si l'écran est trop petit.
#[must_use]
pub fn exit_mark(width: usize, height: usize, attempt: usize, step: ExitStep) -> Option<Mark> {
    let row = handoff_mark(width, height, 0)?;
    let side = row.side / 2;
    let y = row.y.checked_sub(side + side / 2)?;
    if !(1..=EXIT_MARK_ATTEMPTS).contains(&attempt) {
        return None;
    }
    Some(Mark {
        x: row.x + ((attempt - 1) * EXIT_CELLS + step.cell()) * side,
        y,
        side,
    })
}

/// Peint le petit pavé de `step` pour la tentative `attempt` ; rien s'il
/// n'a pas de place.
pub fn paint_exit_mark(
    surface: &mut Surface<'_>,
    format: GopFormat,
    attempt: usize,
    step: ExitStep,
) {
    let (width, height) = surface.size();
    if let Some(mark) = exit_mark(width, height, attempt, step) {
        surface.fill(
            mark.x,
            mark.y,
            mark.side,
            mark.side,
            format.convert(step.colour()),
        );
    }
}

#[cfg(test)]
mod tests {
    extern crate alloc;

    use alloc::vec;

    use super::*;
    use crate::output::PixelKind;

    #[test]
    fn the_exit_marks_form_a_second_row_above_the_marks_four_cells_an_attempt() {
        // 800 × 600 : jalons de 18, petits pavés de 9, un demi-pavé d'écart.
        let row = handoff_mark(800, 600, 0).unwrap();
        let first = exit_mark(800, 600, 1, ExitStep::MapAsked).unwrap();
        assert_eq!(
            first,
            Mark {
                x: row.x,
                y: row.y - 4 - 9,
                side: 9
            }
        );
        for attempt in 1..=EXIT_MARK_ATTEMPTS {
            for step in ExitStep::ALL {
                let mark = exit_mark(800, 600, attempt, step).unwrap();
                assert_eq!(mark.x, row.x + ((attempt - 1) * 4 + step.cell()) * 9);
                assert_eq!((mark.y, mark.side), (first.y, 9));
                assert!(mark.x + mark.side <= 800);
                // Jamais sur la rangée des jalons.
                assert!(mark.y + mark.side <= row.y);
            }
        }
        assert_eq!(
            exit_mark(2880, 1800, 4, ExitStep::Refused).unwrap().side,
            28
        );
    }

    #[test]
    fn no_exit_mark_beyond_the_attempts_or_without_room() {
        assert_eq!(exit_mark(800, 600, 0, ExitStep::MapAsked), None);
        assert_eq!(exit_mark(800, 600, 5, ExitStep::MapAsked), None);
        assert_eq!(exit_mark(63, 600, 1, ExitStep::MapAsked), None);
        assert_eq!(exit_mark(800, 13, 1, ExitStep::MapAsked), None);
        assert!(exit_mark(64, 14, 1, ExitStep::MapAsked).is_some());
        assert_eq!(exit_mark(0, 0, 1, ExitStep::MapAsked), None);
    }

    #[test]
    fn the_exit_steps_are_told_apart_by_cell_or_by_colour() {
        for (i, a) in ExitStep::ALL.iter().enumerate() {
            assert_ne!(a.colour(), 0);
            for b in &ExitStep::ALL[i + 1..] {
                assert!(a.cell() != b.cell() || a.colour() != b.colour());
            }
        }
        // Lecture réussie et lecture en échec : même case, deux couleurs.
        assert_eq!(ExitStep::MapRead.cell(), ExitStep::MapFailed.cell());
        assert_ne!(ExitStep::MapRead.colour(), ExitStep::MapFailed.colour());
    }

    #[test]
    fn a_painted_exit_mark_fills_its_cell_only() {
        let (width, height, stride) = (100, 64, 104);
        let mut pixels = vec![7u32; stride * height];
        let mut surface = Surface::new(&mut pixels, stride, width, height).unwrap();
        paint_exit_mark(&mut surface, GopFormat::Rgbx, 2, ExitStep::Refused);
        paint_exit_mark(&mut surface, GopFormat::Rgbx, 9, ExitStep::Refused);
        let mark = exit_mark(width, height, 2, ExitStep::Refused).unwrap();
        for y in 0..height {
            for x in 0..stride {
                let inside = (mark.x..mark.x + mark.side).contains(&x)
                    && (mark.y..mark.y + mark.side).contains(&y);
                let want = if inside { 0x0020_20FF } else { 7 };
                assert_eq!(pixels[y * stride + x], want, "{x},{y}");
            }
        }
    }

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

    const NATIVE: Mode = Mode {
        width: 1920,
        height: 1200,
        stride: 1920,
        kind: PixelKind::Bgr,
        framebuffer_bytes: 1920 * 1200 * 4,
    };

    #[test]
    fn a_screen_out_of_the_reach_of_the_processor_is_refused() {
        let end = 1 << 39;
        let image = NATIVE.framebuffer_bytes as u64;
        assert!(screen_reachable(&NATIVE, 0x7080_0000, 39));
        assert!(screen_reachable(&NATIVE, end - image, 39));
        assert!(!screen_reachable(&NATIVE, end - image + 4, 39));
        assert!(!screen_reachable(&NATIVE, end, 39));
        assert!(!screen_reachable(&NATIVE, 0, 39));
        assert!(!screen_reachable(&NATIVE, 0x7080_0002, 39));
        // L'ouverture entière de la carte peut dépasser, pas l'image.
        let aperture = Mode {
            framebuffer_bytes: 1 << 40,
            ..NATIVE
        };
        assert!(screen_reachable(&aperture, 0x7080_0000, 39));
    }

    #[test]
    fn a_screen_changed_in_any_way_is_no_longer_written_to() {
        let same = |now| same_screen(0x7080_0000, (1920, 1200, 1920), GopFormat::Bgrx, now);
        assert!(same(Some((NATIVE, 0x7080_0000))));
        assert!(!same(None));
        assert!(!same(Some((NATIVE, 0x7090_0000))));
        for changed in [
            Mode {
                width: 1900,
                ..NATIVE
            },
            Mode {
                height: 1199,
                ..NATIVE
            },
            Mode {
                stride: 2048,
                framebuffer_bytes: 1 << 24,
                ..NATIVE
            },
            Mode {
                kind: PixelKind::Rgb,
                ..NATIVE
            },
            Mode {
                kind: PixelKind::BltOnly,
                ..NATIVE
            },
            Mode {
                framebuffer_bytes: 800 * 600 * 4,
                ..NATIVE
            },
        ] {
            assert!(!same(Some((changed, 0x7080_0000))), "{changed:?}");
        }
    }

    #[test]
    fn a_window_only_follows_a_screen_it_already_covers() {
        let base = 0x7080_0000;
        let native = screen_window(base, 1920 * 1200 * 4, 39).unwrap();
        // Le même tampon, un mode plus petit : rien à projeter de plus.
        assert_eq!(native.follow(base, 800 * 600 * 4), Some(native));
        let shifted = native.follow(base + 4096, 800 * 600 * 4).unwrap();
        assert_eq!((shifted.phys, shifted.pages), (native.phys, native.pages));
        assert_eq!(shifted.virt, native.virt + 4096);
        // Plus grand que la fenêtre, une autre page, ailleurs, rien.
        assert_eq!(native.follow(base, native.pages * WINDOW_PAGE + 4), None);
        assert_eq!(native.follow(base + WINDOW_PAGE, 4096), None);
        assert_eq!(native.follow(base - 4096, 4096), None);
        assert_eq!(native.follow(0, 0), None);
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
