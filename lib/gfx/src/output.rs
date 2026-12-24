//! Choix de la sortie du menu : tampon d'image du GOP, `Blt`, ou repli en
//! texte ; taille de l'arène à prendre d'avance.

use crate::modes::scale_for;
use jaspe_boot::GopFormat;

/// Plus petit mode graphique accepté (en dessous : menu texte).
pub const MIN_WIDTH: usize = 640;
/// Voir [`MIN_WIDTH`].
pub const MIN_HEIGHT: usize = 400;
/// Plus grand côté du menu tel qu'il est dessiné, avant agrandissement
/// (`crate::scale_for`) : celui de `jaspe-boot` (tampon arrière borné).
pub const MAX_SIDE: usize = jaspe_boot::MAX_SIDE as usize;
/// Mémoire de l'interface (arbre, paragraphes, cache de glyphes, listes
/// d'affichage) prévue dans l'arène en plus des tampons d'image, comme le
/// conseille Jaspe : le pic mesuré est de 20 992 octets avec neuf entrées
/// (`tests/memoire.rs`, de 640 × 400 à 1 920 × 1 080), soit une marge de
/// cinquante fois.
pub const UI_BYTES: usize = 1 << 20;

/// Format de pixels annoncé par le mode du GOP
/// (`EFI_GRAPHICS_PIXEL_FORMAT`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelKind {
    /// `PixelRedGreenBlueReserved8BitPerColor`.
    Rgb,
    /// `PixelBlueGreenRedReserved8BitPerColor`.
    Bgr,
    /// `PixelBitMask`.
    BitMask,
    /// `PixelBltOnly` : aucun tampon d'image accessible.
    BltOnly,
}

impl PixelKind {
    /// Format d'un mode `PixelBitMask` de masques `red`, `green`, `blue` :
    /// huit bits par couleur rangés comme l'un des deux formats directs
    /// (rouge ou bleu dans l'octet de poids faible), c'est ce format ; tout
    /// autre rangement reste [`PixelKind::BitMask`], que ni le menu ni le
    /// noyau ne savent écrire.
    #[must_use]
    pub const fn from_masks(red: u32, green: u32, blue: u32) -> Self {
        match (red, green, blue) {
            (0x0000_00FF, 0x0000_FF00, 0x00FF_0000) => Self::Rgb,
            (0x00FF_0000, 0x0000_FF00, 0x0000_00FF) => Self::Bgr,
            _ => Self::BitMask,
        }
    }
}

/// Pourquoi le noyau ne reçoit aucun tampon d'image ([`kernel_screen`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoKernelScreen {
    /// `PixelBltOnly` : le micrologiciel ne donne aucun tampon d'image.
    BltOnly,
    /// `PixelBitMask` aux masques qui ne sont ni RGB ni BGR sur huit bits.
    BitMask,
    /// Tampon d'image annoncé trop petit pour son mode, ou mode vide.
    TooSmall,
}

impl NoKernelScreen {
    /// La raison, telle que le chargeur l'affiche.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BltOnly => "the firmware gives no framebuffer (Blt only)",
            Self::BitMask => "unsupported pixel masks",
            Self::TooSmall => "framebuffer smaller than its mode",
        }
    }
}

/// Ce que le chargeur dit de l'écran au noyau : le format direct du mode
/// si le noyau peut y écrire (tampon d'image qui contient tout le mode, en
/// RGB ou BGR sur huit bits), sinon la raison pour laquelle il démarre
/// sans écran — à afficher avant le saut, jamais passée sous silence.
///
/// # Errors
/// [`NoKernelScreen`] : le noyau reçoit un tampon d'image vide.
pub fn kernel_screen(mode: &Mode) -> Result<GopFormat, NoKernelScreen> {
    let format = match mode.kind {
        PixelKind::Rgb => GopFormat::Rgbx,
        PixelKind::Bgr => GopFormat::Bgrx,
        PixelKind::BitMask => return Err(NoKernelScreen::BitMask),
        PixelKind::BltOnly => return Err(NoKernelScreen::BltOnly),
    };
    if mode.width == 0 || mode.height == 0 || !framebuffer_fits(mode) {
        return Err(NoKernelScreen::TooSmall);
    }
    Ok(format)
}

/// Mode courant du GOP, tel que le micrologiciel le décrit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mode {
    /// Pixels par ligne visibles.
    pub width: usize,
    /// Lignes.
    pub height: usize,
    /// Pixels par ligne du tampon (`PixelsPerScanLine`).
    pub stride: usize,
    /// Format.
    pub kind: PixelKind,
    /// Taille du tampon d'image, en octets (`FrameBufferSize`).
    pub framebuffer_bytes: usize,
}

/// Où le menu est recopié.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output {
    /// Directement dans le tampon d'image, au format donné.
    Framebuffer(GopFormat),
    /// Dans un tampon de Galet en [`GopFormat::Bgrx`], posé par
    /// `Blt(EfiBltBufferToVideo)` : mode `PixelBltOnly`, ou tampon d'image
    /// annoncé trop petit pour son mode.
    Blt,
}

/// Pourquoi le menu est en texte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextReason {
    /// Aucun GOP.
    NoGop,
    /// `PixelBitMask` : masques non convertis.
    BitMask,
    /// Mode plus petit que [`MIN_WIDTH`] × [`MIN_HEIGHT`].
    TooSmall,
    /// Mode plus grand que [`MAX_SIDE`] de côté, même réduit par l'échelle
    /// du menu.
    TooLarge,
    /// L'arène n'a pas pu être prise.
    NoArena,
    /// Mémoire refusée au tampon arrière du menu
    /// (`jaspe_boot::BootError::Memory`).
    NoMemory,
    /// Le menu graphique a échoué (erreur de Jaspe, `Blt` refusé).
    Failed,
    /// Échap dans le menu graphique : console de secours.
    Console,
}

impl TextReason {
    /// Code d'un octet de la raison, jamais 0 (0 : aucun repli), pour un
    /// statique atomique du chargeur. Le `match` exhaustif oblige à coder
    /// toute nouvelle raison.
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::NoGop => 1,
            Self::BitMask => 2,
            Self::TooSmall => 3,
            Self::TooLarge => 4,
            Self::NoArena => 5,
            Self::NoMemory => 6,
            Self::Failed => 7,
            Self::Console => 8,
        }
    }

    /// Raison de code `code` ([`Self::code`]) ; `None` : aucune.
    #[must_use]
    pub const fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            1 => Self::NoGop,
            2 => Self::BitMask,
            3 => Self::TooSmall,
            4 => Self::TooLarge,
            5 => Self::NoArena,
            6 => Self::NoMemory,
            7 => Self::Failed,
            8 => Self::Console,
            _ => return None,
        })
    }

    /// Raison du repli quand `jaspe-boot` refuse de construire le menu :
    /// la mémoire du tampon arrière ([`Self::NoMemory`]), ou tout autre
    /// échec ([`Self::Failed`]). Dans les deux cas le menu texte prend la
    /// suite.
    #[must_use]
    pub const fn of_boot_error(error: &jaspe_boot::BootError) -> Self {
        match error {
            jaspe_boot::BootError::Memory => Self::NoMemory,
            _ => Self::Failed,
        }
    }

    /// Nom court, pour la trace des constructions de test.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoGop => "no GOP",
            Self::BitMask => "bit mask pixels",
            Self::TooSmall => "mode too small",
            Self::TooLarge => "mode too large",
            Self::NoArena => "no arena",
            Self::NoMemory => "no memory for the back buffer",
            Self::Failed => "graphics failed",
            Self::Console => "console",
        }
    }
}

/// Pixels qu'un écran de `width` × `height` au pas `stride` occupe dans
/// son tampon : `stride × (height − 1) + width` ; `None` si le pas est plus
/// petit que la largeur ou si le produit déborde. La seule règle de bornes
/// du tampon d'image, du tampon du menu et des surfaces.
#[must_use]
pub fn pixels_needed(stride: usize, width: usize, height: usize) -> Option<usize> {
    if stride < width {
        return None;
    }
    stride
        .checked_mul(height.saturating_sub(1))?
        .checked_add(width)
}

/// Vrai si un tampon d'image de `bytes` octets à l'adresse `base` peut être
/// écrit : adresse non nulle, alignée sur un pixel, fin dans l'espace
/// d'adressage.
#[must_use]
pub fn buffer_usable(base: u64, bytes: usize) -> bool {
    base != 0
        && base.is_multiple_of(4)
        && u64::try_from(bytes).is_ok_and(|bytes| base.checked_add(bytes).is_some())
}

/// Vrai si le tampon d'image annoncé contient tout le mode, bord de la
/// dernière ligne compris : pas × hauteur × 4 octets au plus. Le noyau ne
/// reçoit pas la taille du tampon et la déduit par ce produit : un mode qui
/// ne la vérifie pas ne lui est jamais transmis. Le produit tient aussi
/// dans un `isize`, la plus longue tranche permise.
#[must_use]
pub fn framebuffer_fits(mode: &Mode) -> bool {
    mode.stride >= mode.width
        && mode
            .stride
            .checked_mul(mode.height)
            .and_then(|pixels| pixels.checked_mul(4))
            .is_some_and(|bytes| bytes <= mode.framebuffer_bytes && isize::try_from(bytes).is_ok())
}

/// `mode`, borné aux lignes entières que son tampon annoncé contient, quand
/// il n'en manque qu'un huitième au plus : un micrologiciel qui compte
/// `FrameBufferSize` sans le bord de ses lignes (pas plus large que la
/// largeur) annonce un peu moins que son mode. Rien n'est jamais écrit
/// au-delà du tampon annoncé : les dernières lignes de l'écran ne servent
/// pas. Tout autre mode est rendu tel quel : [`framebuffer_fits`] le juge.
#[must_use]
pub fn fit_rows(mode: Mode) -> Mode {
    if framebuffer_fits(&mode) || mode.stride < mode.width {
        return mode;
    }
    let rows = (mode.framebuffer_bytes / 4)
        .checked_div(mode.stride)
        .unwrap_or(0);
    if rows < mode.height - mode.height / 8 {
        return mode;
    }
    Mode {
        height: rows.min(mode.height),
        ..mode
    }
}

/// Sortie du menu pour `mode` (`None` : pas de GOP), ou la raison du menu
/// texte. Un tampon d'image qui ne contient pas son mode n'est jamais
/// écrit : `Blt` le remplace.
///
/// # Errors
/// La raison du repli en texte.
pub fn choose_output(mode: Option<&Mode>) -> Result<Output, TextReason> {
    let mode = mode.ok_or(TextReason::NoGop)?;
    if mode.width < MIN_WIDTH || mode.height < MIN_HEIGHT {
        return Err(TextReason::TooSmall);
    }
    let scale = scale_for(mode.width, mode.height);
    if mode.width / scale > MAX_SIDE || mode.height / scale > MAX_SIDE {
        return Err(TextReason::TooLarge);
    }
    let format = match mode.kind {
        PixelKind::BitMask => return Err(TextReason::BitMask),
        PixelKind::BltOnly => return Ok(Output::Blt),
        PixelKind::Rgb => GopFormat::Rgbx,
        PixelKind::Bgr => GopFormat::Bgrx,
    };
    Ok(if framebuffer_fits(mode) {
        Output::Framebuffer(format)
    } else {
        Output::Blt
    })
}

/// Octets de l'arène, pris d'avance : le tampon arrière de Jaspe (le menu
/// tel qu'il est dessiné : l'écran divisé par l'échelle, 4 octets par
/// pixel), à une échelle de 2 ou plus le tampon du menu réduit (autant),
/// le tampon du `Blt` s'il en faut un (l'écran entier), et [`UI_BYTES`].
#[must_use]
pub fn arena_bytes(mode: &Mode, output: Output) -> Option<usize> {
    let screen = mode.width.checked_mul(mode.height)?.checked_mul(4)?;
    let scale = scale_for(mode.width, mode.height);
    let small = (mode.width / scale)
        .checked_mul(mode.height / scale)?
        .checked_mul(4)?;
    let drawn = if scale > 1 {
        small.checked_mul(2)?
    } else {
        small
    };
    let blt = match output {
        Output::Framebuffer(_) => 0,
        Output::Blt => screen,
    };
    drawn.checked_add(blt)?.checked_add(UI_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Audit 6.3 : une seule règle de bornes pour le tampon d'image, le
    /// tampon du menu et la surface du bandeau.
    #[test]
    fn the_pixels_a_mode_needs_are_counted_once_and_never_overflow() {
        assert_eq!(pixels_needed(1024, 800, 600), Some(1024 * 599 + 800));
        assert_eq!(pixels_needed(800, 800, 1), Some(800));
        assert_eq!(pixels_needed(799, 800, 600), None);
        assert_eq!(pixels_needed(usize::MAX, 1, 3), None);
    }

    /// Audit 6.3 : chaque raison du menu texte a son code, jamais 0 (0 :
    /// aucun repli), relu à l'identique.
    #[test]
    fn each_text_reason_has_its_own_nonzero_code() {
        let mut count = 0;
        for code in 0..=u8::MAX {
            if let Some(reason) = TextReason::from_code(code) {
                assert_ne!(code, 0);
                assert_eq!(reason.code(), code);
                count += 1;
            }
        }
        assert_eq!(count, 8);
    }

    /// Les lignes gardées tiennent toujours dans le tampon annoncé.
    #[test]
    fn a_mode_is_cut_to_the_rows_its_framebuffer_holds() {
        let padded = |stride, framebuffer_bytes| {
            fit_rows(Mode {
                stride,
                framebuffer_bytes,
                ..mode(1920, 1200, PixelKind::Bgr)
            })
        };
        let whole = 1920 * 1200 * 4;
        assert_eq!(padded(1920, whole).height, 1200);
        assert_eq!(padded(2048, whole).height, 1125);
        // Un huitième au plus ; au-delà, le mode n'est pas utilisable.
        assert_eq!(padded(1920, 1920 * 1050 * 4).height, 1050);
        let short = padded(1920, 1920 * 1050 * 4 - 4);
        assert_eq!(short.height, 1200);
        assert!(!framebuffer_fits(&short));
        // Valeurs hostiles : rendues telles quelles, jamais acceptées.
        for (stride, bytes) in [(0, usize::MAX), (usize::MAX, usize::MAX), (1919, whole)] {
            let hostile = padded(stride, bytes);
            assert_eq!(hostile.height, 1200);
            assert!(kernel_screen(&hostile).is_err());
        }
        // Plus long que toute tranche permise : refusé, même annoncé.
        let endless = Mode {
            stride: usize::MAX / 4 / 1200,
            framebuffer_bytes: usize::MAX,
            ..mode(1920, 1200, PixelKind::Bgr)
        };
        assert!(kernel_screen(&fit_rows(endless)).is_err());
        let empty = Mode {
            width: 0,
            height: 0,
            stride: 0,
            kind: PixelKind::Bgr,
            framebuffer_bytes: 0,
        };
        assert_eq!(fit_rows(empty), empty);
    }

    /// Le noyau déduit la plage de l'écran de pas × hauteur × 4 : elle ne
    /// dépasse jamais ce que le micrologiciel annonce.
    #[test]
    fn the_range_the_kernel_derives_stays_within_the_announced_framebuffer() {
        // 1 920 × 1 200 au pas de 2 048, dernière ligne sans son bord.
        let short = fit_rows(Mode {
            stride: 2048,
            framebuffer_bytes: 9_829_888,
            ..mode(1920, 1200, PixelKind::Bgr)
        });
        assert_eq!(short.height, 1199);
        assert!(kernel_screen(&short).is_ok());
        let most = if cfg!(miri) { 40 } else { 400 };
        for width in 0..5 {
            for height in 0..12 {
                for stride in 0..8 {
                    for framebuffer_bytes in 0..most {
                        let given = fit_rows(Mode {
                            width,
                            height,
                            stride,
                            kind: PixelKind::Bgr,
                            framebuffer_bytes,
                        });
                        if kernel_screen(&given).is_ok() {
                            assert!(given.stride * given.height * 4 <= framebuffer_bytes);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_framebuffer_that_leaves_the_address_space_is_refused() {
        assert!(buffer_usable(0x7080_0000, 9_216_000));
        assert!(!buffer_usable(0, 9_216_000));
        assert!(!buffer_usable(0x7080_0002, 9_216_000));
        assert!(!buffer_usable(u64::MAX - 3, 4));
        assert!(!buffer_usable(0x7080_0000, usize::MAX));
    }

    const fn mode(width: usize, height: usize, kind: PixelKind) -> Mode {
        Mode {
            width,
            height,
            stride: width,
            kind,
            framebuffer_bytes: width * height * 4,
        }
    }

    #[test]
    fn rgb_and_bgr_modes_are_drawn_in_the_framebuffer() {
        assert_eq!(
            choose_output(Some(&mode(1280, 800, PixelKind::Bgr))),
            Ok(Output::Framebuffer(GopFormat::Bgrx))
        );
        assert_eq!(
            choose_output(Some(&mode(1024, 768, PixelKind::Rgb))),
            Ok(Output::Framebuffer(GopFormat::Rgbx))
        );
        let padded = Mode {
            stride: 1088,
            framebuffer_bytes: 1088 * 768 * 4,
            ..mode(1024, 768, PixelKind::Bgr)
        };
        assert_eq!(
            choose_output(Some(&padded)),
            Ok(Output::Framebuffer(GopFormat::Bgrx))
        );
    }

    #[test]
    fn blt_only_and_an_invalid_framebuffer_go_through_blt() {
        assert_eq!(
            choose_output(Some(&mode(800, 600, PixelKind::BltOnly))),
            Ok(Output::Blt)
        );
        let short = Mode {
            framebuffer_bytes: 800 * 600 * 4 - 1,
            ..mode(800, 600, PixelKind::Bgr)
        };
        assert_eq!(choose_output(Some(&short)), Ok(Output::Blt));
        let narrow = Mode {
            stride: 799,
            ..mode(800, 600, PixelKind::Rgb)
        };
        assert_eq!(choose_output(Some(&narrow)), Ok(Output::Blt));
        let huge = Mode {
            stride: usize::MAX,
            ..mode(800, 600, PixelKind::Rgb)
        };
        assert_eq!(choose_output(Some(&huge)), Ok(Output::Blt));
        // La dernière ligne compte avec son bord.
        let short_edge = Mode {
            stride: 1024,
            framebuffer_bytes: (1024 * 599 + 800) * 4,
            ..mode(800, 600, PixelKind::Bgr)
        };
        assert!(!framebuffer_fits(&short_edge));
    }

    #[test]
    fn other_modes_fall_back_to_text() {
        assert_eq!(choose_output(None), Err(TextReason::NoGop));
        // Refus de `jaspe-boot` : la mémoire est dite, le reste est un échec.
        assert_eq!(
            TextReason::of_boot_error(&jaspe_boot::BootError::Memory),
            TextReason::NoMemory
        );
        for other in [jaspe_boot::BootError::Size, jaspe_boot::BootError::Buffer] {
            assert_eq!(TextReason::of_boot_error(&other), TextReason::Failed);
        }
        assert_ne!(TextReason::NoMemory.as_str(), TextReason::Failed.as_str());
        assert_eq!(
            choose_output(Some(&mode(1024, 768, PixelKind::BitMask))),
            Err(TextReason::BitMask)
        );
        assert_eq!(
            choose_output(Some(&mode(639, 480, PixelKind::Bgr))),
            Err(TextReason::TooSmall)
        );
        assert_eq!(
            choose_output(Some(&mode(640, 399, PixelKind::Bgr))),
            Err(TextReason::TooSmall)
        );
        // Un grand écran est réduit par l'échelle du menu ; trop large et
        // trop bas pour l'être : refusé.
        assert_eq!(
            choose_output(Some(&mode(2560, 1600, PixelKind::Bgr))),
            Ok(Output::Framebuffer(GopFormat::Bgrx))
        );
        assert_eq!(
            choose_output(Some(&mode(4096, 700, PixelKind::Bgr))),
            Err(TextReason::TooLarge)
        );
        assert!(choose_output(Some(&mode(640, 400, PixelKind::Bgr))).is_ok());
        assert!(choose_output(Some(&mode(2048, 2048, PixelKind::Bgr))).is_ok());
    }

    #[test]
    fn the_arena_holds_the_back_buffer_the_blt_buffer_and_the_interface() {
        let m = mode(1280, 800, PixelKind::Bgr);
        let screen = 1280 * 800 * 4;
        assert_eq!(
            arena_bytes(&m, Output::Framebuffer(GopFormat::Bgrx)),
            Some(screen + UI_BYTES)
        );
        assert_eq!(arena_bytes(&m, Output::Blt), Some(2 * screen + UI_BYTES));
        // Écran à l'échelle 2 : le tampon arrière et le tampon du menu
        // réduit (un quart d'écran chacun), le tampon du `Blt` entier.
        let high = mode(2560, 1600, PixelKind::Bgr);
        let small = 1280 * 800 * 4;
        assert_eq!(
            arena_bytes(&high, Output::Framebuffer(GopFormat::Bgrx)),
            Some(2 * small + UI_BYTES)
        );
        assert_eq!(
            arena_bytes(&high, Output::Blt),
            Some(2 * small + 4 * small + UI_BYTES)
        );
        let big = mode(MAX_SIDE, MAX_SIDE, PixelKind::BltOnly);
        assert_eq!(
            arena_bytes(&big, Output::Blt),
            Some(24 * 1024 * 1024 + UI_BYTES)
        );
        let absurd = Mode {
            width: usize::MAX,
            ..m
        };
        assert_eq!(arena_bytes(&absurd, Output::Blt), None);
    }

    #[test]
    fn bit_masks_laid_out_as_a_direct_format_are_that_format() {
        assert_eq!(
            PixelKind::from_masks(0xFF, 0xFF00, 0xFF_0000),
            PixelKind::Rgb
        );
        assert_eq!(
            PixelKind::from_masks(0xFF_0000, 0xFF00, 0xFF),
            PixelKind::Bgr
        );
        for masks in [
            (0, 0, 0),
            (0xF800, 0x07E0, 0x001F),
            (0x3FF0_0000, 0x000F_FC00, 0x3FF),
            (0xFF, 0xFF00, 0xFF00_0000),
            (0xFF_0000, 0xFF00, 0xFE),
            (0xFF, 0xFF, 0xFF),
        ] {
            assert_eq!(
                PixelKind::from_masks(masks.0, masks.1, masks.2),
                PixelKind::BitMask,
                "{masks:x?}"
            );
        }
    }

    #[test]
    fn the_kernel_gets_a_screen_only_when_it_can_write_to_it() {
        let mode = |kind, framebuffer_bytes| Mode {
            width: 1280,
            height: 800,
            stride: 1280,
            kind,
            framebuffer_bytes,
        };
        let full = 1280 * 800 * 4;
        assert_eq!(
            kernel_screen(&mode(PixelKind::Rgb, full)),
            Ok(GopFormat::Rgbx)
        );
        assert_eq!(
            kernel_screen(&mode(PixelKind::Bgr, full)),
            Ok(GopFormat::Bgrx)
        );
        assert_eq!(
            kernel_screen(&mode(PixelKind::BltOnly, 0)),
            Err(NoKernelScreen::BltOnly)
        );
        assert_eq!(
            kernel_screen(&mode(PixelKind::BitMask, full)),
            Err(NoKernelScreen::BitMask)
        );
        assert_eq!(
            kernel_screen(&mode(PixelKind::Bgr, full - 4)),
            Err(NoKernelScreen::TooSmall)
        );
        let empty = Mode {
            width: 0,
            ..mode(PixelKind::Bgr, full)
        };
        assert_eq!(kernel_screen(&empty), Err(NoKernelScreen::TooSmall));
        for reason in [
            NoKernelScreen::BltOnly,
            NoKernelScreen::BitMask,
            NoKernelScreen::TooSmall,
        ] {
            assert!(reason.as_str().is_ascii() && !reason.as_str().is_empty());
        }
    }
}
