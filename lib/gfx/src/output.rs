//! Choix de la sortie du menu : tampon d'image du GOP, `Blt`, ou repli en
//! texte ; taille de l'arène à prendre d'avance.

use jaspe_boot::GopFormat;

/// Plus petit mode graphique accepté (en dessous : menu texte).
pub const MIN_WIDTH: usize = 640;
/// Voir [`MIN_WIDTH`].
pub const MIN_HEIGHT: usize = 400;
/// Plus grand côté accepté : celui de `jaspe-boot` (tampon arrière borné).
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
    /// Mode plus grand que [`MAX_SIDE`] de côté.
    TooLarge,
    /// L'arène n'a pas pu être prise.
    NoArena,
    /// Le menu graphique a échoué (erreur de Jaspe, `Blt` refusé).
    Failed,
    /// Échap dans le menu graphique : console de secours.
    Console,
}

impl TextReason {
    /// Nom court, pour la trace des constructions de test.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoGop => "no GOP",
            Self::BitMask => "bit mask pixels",
            Self::TooSmall => "mode too small",
            Self::TooLarge => "mode too large",
            Self::NoArena => "no arena",
            Self::Failed => "graphics failed",
            Self::Console => "console",
        }
    }
}

/// Vrai si le tampon d'image annoncé contient tout le mode : pas d'au
/// moins la largeur, et `FrameBufferSize` d'au moins
/// `(stride × (height − 1) + width) × 4` octets.
#[must_use]
pub fn framebuffer_fits(mode: &Mode) -> bool {
    mode.stride >= mode.width
        && mode
            .stride
            .checked_mul(mode.height.saturating_sub(1))
            .and_then(|n| n.checked_add(mode.width))
            .and_then(|n| n.checked_mul(4))
            .is_some_and(|n| n <= mode.framebuffer_bytes)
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
    if mode.width > MAX_SIDE || mode.height > MAX_SIDE {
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

/// Octets de l'arène, pris d'avance : le tampon arrière de Jaspe (largeur
/// × hauteur × 4), le tampon du `Blt` s'il en faut un, et [`UI_BYTES`].
#[must_use]
pub fn arena_bytes(mode: &Mode, output: Output) -> Option<usize> {
    let screen = mode.width.checked_mul(mode.height)?.checked_mul(4)?;
    let buffers = match output {
        Output::Framebuffer(_) => 1,
        Output::Blt => 2,
    };
    screen.checked_mul(buffers)?.checked_add(UI_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        // Le tout dernier pixel n'a pas besoin du pas entier.
        let exact = Mode {
            stride: 1024,
            framebuffer_bytes: (1024 * 599 + 800) * 4,
            ..mode(800, 600, PixelKind::Bgr)
        };
        assert!(framebuffer_fits(&exact));
    }

    #[test]
    fn other_modes_fall_back_to_text() {
        assert_eq!(choose_output(None), Err(TextReason::NoGop));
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
        assert_eq!(
            choose_output(Some(&mode(2560, 1600, PixelKind::Bgr))),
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
        // Au plus grand mode : 16 Mio par tampon, jamais de débordement.
        let big = mode(MAX_SIDE, MAX_SIDE, PixelKind::BltOnly);
        assert_eq!(
            arena_bytes(&big, Output::Blt),
            Some(32 * 1024 * 1024 + UI_BYTES)
        );
        let absurd = Mode {
            width: usize::MAX,
            ..m
        };
        assert_eq!(arena_bytes(&absurd, Output::Blt), None);
    }
}
