//! Le menu graphique : `jaspe-boot` sur l'atlas pré-rendu, au rythme des
//! ticks de Galet ([`TICK_MS`]), libellés pris tels que Galet les a
//! validés.

use galet_bootmenu::{MENU_TIMEOUT_TICKS, TICK_MS};
use jaspe_boot::{Action, BootError, BootMenu, GopFormat, Key};
use jaspe_geom::{Rect, Size};
use jaspe_theme::{AppPalette, Scheme, Theme as JaspeTheme, app_palette};
use jaspe_ui::Fonts;

/// Ticks de Galet par seconde du compte à rebours de Jaspe.
pub const TICKS_PER_SECOND: u32 = (1000 / TICK_MS) as u32;
/// Délai du compte à rebours, en secondes : celui du menu texte.
pub const TIMEOUT_SECONDS: u32 = MENU_TIMEOUT_TICKS / TICKS_PER_SECOND;
/// Octets au plus du libellé de Silex (`Silex <version>`).
pub const SILEX_LABEL_MAX: usize = 32;

/// Thème du menu : choisi à la construction (fonctionnalité
/// `theme-light` du chargeur), jamais lu au démarrage — aucune entrée de
/// plus que le menu texte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Theme {
    /// Thème sombre de la charte (par défaut).
    Dark,
    /// Thème clair.
    Light,
}

impl Theme {
    /// Palette d'application du schéma Étincelle dans ce thème (constantes
    /// générées par `jaspe-theme`).
    #[must_use]
    pub const fn palette(self) -> AppPalette {
        app_palette(
            Scheme::Etincelle,
            match self {
                Self::Dark => JaspeTheme::Dark,
                Self::Light => JaspeTheme::Light,
            },
        )
    }
}

/// `Silex <version>` dans `buf` ; la version est coupée si elle ne tient
/// pas, et tout caractère hors de l'ASCII imprimable devient `?` (comme
/// les descriptions des autres systèmes).
pub fn silex_label<'b>(version: &str, buf: &'b mut [u8; SILEX_LABEL_MAX]) -> &'b str {
    const PREFIX: &[u8] = b"Silex ";
    let mut len = 0;
    for (slot, byte) in buf.iter_mut().zip(PREFIX.iter().chain(version.as_bytes())) {
        *slot = if (0x20..=0x7E).contains(byte) {
            *byte
        } else {
            b'?'
        };
        len += 1;
    }
    // Que de l'ASCII : toujours de l'UTF-8 valide.
    buf.get(..len)
        .and_then(|b| core::str::from_utf8(b).ok())
        .unwrap_or("Silex")
}

/// Le menu graphique de Galet.
pub struct GfxMenu {
    menu: BootMenu<'static, 'static>,
    /// Ticks écoulés dans la seconde en cours.
    ticks: u32,
}

impl core::fmt::Debug for GfxMenu {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.menu.fmt(f)
    }
}

impl GfxMenu {
    /// Menu des `labels` (Silex d'abord), `default` choisie, démarrée au
    /// bout de `seconds` secondes sans touche (0 : pas de compte à
    /// rebours), sur un écran de `width` × `height`.
    ///
    /// # Errors
    /// Celles de `jaspe-boot` (écran vide ou trop grand, cœur
    /// d'interface).
    pub fn new(
        labels: &[&str],
        default: usize,
        seconds: u32,
        width: usize,
        height: usize,
        theme: Theme,
    ) -> Result<Self, BootError> {
        let side = |v: usize| u32::try_from(v).map_err(|_| BootError::Size);
        let menu = BootMenu::new(
            Fonts {
                atlas: &jaspe_atlas::BOOT,
            },
            labels,
            default,
            seconds,
            Size::new(side(width)?, side(height)?),
            theme.palette(),
        )?;
        Ok(Self { menu, ticks: 0 })
    }

    /// Une touche d'`EFI_INPUT_KEY` (code de balayage, caractère UCS-2).
    ///
    /// # Errors
    /// Celles du cœur d'interface.
    pub fn key(&mut self, scan_code: u16, unicode_char: u16) -> Result<Option<Action>, BootError> {
        self.menu.key(Key::from_uefi(scan_code, unicode_char))
    }

    /// Un tick de [`TICK_MS`] millisecondes ; toutes les
    /// [`TICKS_PER_SECOND`], une seconde du compte à rebours.
    ///
    /// # Errors
    /// Celles du cœur d'interface.
    pub fn tick(&mut self) -> Result<Option<Action>, BootError> {
        self.ticks += 1;
        if self.ticks < TICKS_PER_SECOND {
            return Ok(None);
        }
        self.ticks = 0;
        self.menu.tick()
    }

    /// Redessine ce qui a changé et le recopie dans `out` (`stride` pixels
    /// par ligne, au format `format`) ; rend le rectangle recopié (vide :
    /// rien n'a changé).
    ///
    /// # Errors
    /// [`BootError::Buffer`] si `out` est trop court ; celles du cœur
    /// d'interface.
    pub fn render(
        &mut self,
        out: &mut [u32],
        stride: usize,
        format: GopFormat,
    ) -> Result<Rect, BootError> {
        self.menu.render(out, stride, format)
    }

    /// Entrée choisie.
    #[must_use]
    pub fn selected(&self) -> Option<usize> {
        self.menu.selected()
    }

    /// Secondes restantes du compte à rebours, s'il court.
    #[must_use]
    pub const fn countdown(&self) -> Option<u32> {
        self.menu.countdown()
    }
}

/// Empreinte FNV-1a sur 64 bits des pixels `pixels` (octets de chaque
/// pixel en petit-boutiste) : images de référence du banc de test.
#[must_use]
pub fn fingerprint(pixels: impl IntoIterator<Item = u32>) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for p in pixels {
        for byte in p.to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    hash
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec;

    #[test]
    fn the_countdown_lasts_as_long_as_the_text_menu() {
        assert_eq!(TICKS_PER_SECOND, 10);
        assert_eq!(TIMEOUT_SECONDS, 3);
    }

    #[test]
    fn the_silex_label_is_bounded_and_printable() {
        let mut buf = [0; SILEX_LABEL_MAX];
        assert_eq!(silex_label("0.2.0", &mut buf), "Silex 0.2.0");
        let long = "1".repeat(100);
        assert_eq!(silex_label(&long, &mut buf).len(), SILEX_LABEL_MAX);
        assert_eq!(silex_label("1.é", &mut buf), "Silex 1.??");
    }

    #[test]
    fn the_palettes_differ_between_themes() {
        assert_ne!(Theme::Dark.palette(), Theme::Light.palette());
    }

    #[test]
    fn the_fingerprint_is_fnv1a_over_little_endian_pixels() {
        assert_eq!(fingerprint([]), 0xcbf2_9ce4_8422_2325);
        // FNV-1a 64 de « a\0\0\0 ».
        assert_eq!(fingerprint([u32::from(b'a')]), 0xac80_4b82_0e4f_e984);
    }

    /// Menu de 640 × 400 (le plus petit accepté), rendu entier.
    fn small(theme: Theme) -> (GfxMenu, std::vec::Vec<u32>) {
        let mut menu = GfxMenu::new(&["Silex 0.2.0", "autre"], 0, 3, 640, 400, theme).unwrap();
        let mut out = vec![0; 640 * 400];
        let r = menu.render(&mut out, 640, GopFormat::Bgrx).unwrap();
        assert_eq!((r.width(), r.height()), (640, 400));
        (menu, out)
    }

    #[test]
    #[cfg_attr(miri, ignore = "rendu trop long sous Miri")]
    fn ticks_count_seconds_then_boot_the_choice() {
        let (mut menu, _) = small(Theme::Dark);
        for _ in 0..TICKS_PER_SECOND - 1 {
            assert_eq!(menu.tick(), Ok(None));
        }
        assert_eq!(menu.countdown(), Some(3));
        assert_eq!(menu.tick(), Ok(None));
        assert_eq!(menu.countdown(), Some(2));
        for _ in 0..2 * TICKS_PER_SECOND - 1 {
            assert_eq!(menu.tick(), Ok(None));
        }
        assert_eq!(menu.tick(), Ok(Some(Action::Boot(0))));
    }

    #[test]
    #[cfg_attr(miri, ignore = "rendu trop long sous Miri")]
    fn arrows_do_not_wrap_enter_boots_escape_asks_for_the_console() {
        let (mut menu, _) = small(Theme::Dark);
        // Flèche haut sur la première ligne : rien ne bouge (la liste de
        // Jaspe ne boucle pas), le compte à rebours s'arrête.
        assert_eq!(menu.key(0x01, 0), Ok(None));
        assert_eq!((menu.selected(), menu.countdown()), (Some(0), None));
        assert_eq!(menu.key(0x02, 0), Ok(None));
        assert_eq!(menu.key(0x02, 0), Ok(None));
        assert_eq!(menu.selected(), Some(1));
        // Une touche ordinaire (un chiffre) ne fait rien d'autre.
        assert_eq!(menu.key(0, u16::from(b'1')), Ok(None));
        assert_eq!(menu.selected(), Some(1));
        assert_eq!(menu.key(0, 0x0D), Ok(Some(Action::Boot(1))));
        assert_eq!(menu.key(0x17, 0), Ok(Some(Action::Console)));
        // Plus de compte à rebours : les ticks ne démarrent plus rien.
        for _ in 0..10 * TICKS_PER_SECOND {
            assert_eq!(menu.tick(), Ok(None));
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "rendu trop long sous Miri")]
    fn the_formats_only_swap_red_and_blue_and_the_themes_differ() {
        let (_, dark) = small(Theme::Dark);
        let (_, light) = small(Theme::Light);
        assert_ne!(dark, light);
        let mut rgb = vec![0; 640 * 400];
        // Rendu entier d'un menu neuf, au format RGB.
        let mut fresh =
            GfxMenu::new(&["Silex 0.2.0", "autre"], 0, 3, 640, 400, Theme::Light).unwrap();
        fresh.render(&mut rgb, 640, GopFormat::Rgbx).unwrap();
        for (b, r) in light.iter().zip(&rgb) {
            assert_eq!(GopFormat::Rgbx.convert(*b), *r);
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "rendu trop long sous Miri")]
    fn a_short_or_narrow_buffer_is_refused_never_written_out_of_bounds() {
        let mut menu = GfxMenu::new(&["Silex"], 0, 0, 640, 400, Theme::Dark).unwrap();
        let mut out = vec![0; 640 * 400 - 1];
        assert_eq!(
            menu.render(&mut out, 640, GopFormat::Bgrx),
            Err(BootError::Buffer)
        );
        let mut out = vec![0; 640 * 400];
        assert_eq!(
            menu.render(&mut out, 639, GopFormat::Bgrx),
            Err(BootError::Buffer)
        );
        assert!(GfxMenu::new(&["Silex"], 0, 0, 0, 400, Theme::Dark).is_err());
        assert!(GfxMenu::new(&["Silex"], 0, 0, 4096, 400, Theme::Dark).is_err());
        assert!(GfxMenu::new(&["Silex"], 0, 0, usize::MAX, 400, Theme::Dark).is_err());
    }

    /// Empreinte du menu neuf de deux entrées en 1 280 × 800 (la taille
    /// d'OVMF sous QEMU), après `keys`.
    fn reference(theme: Theme, keys: &[(u16, u16)]) -> u64 {
        let labels = ["Silex 0.0.0", "Silex test OS"];
        let mut menu = GfxMenu::new(&labels, 0, TIMEOUT_SECONDS, 1280, 800, theme).unwrap();
        for &(scan, unicode) in keys {
            menu.key(scan, unicode).unwrap();
        }
        let mut out = vec![0; 1280 * 800];
        menu.render(&mut out, 1280, GopFormat::Bgrx).unwrap();
        fingerprint(out)
    }

    /// Images de référence figées : un changement de Jaspe (révision
    /// épinglée), de la palette ou de l'atlas qui change l'image du menu
    /// doit être vu et accepté ici, empreintes et captures du README
    /// refaites. Les scénarios QEMU comparent l'écran au même rendu.
    #[test]
    #[cfg_attr(miri, ignore = "rendu trop long sous Miri")]
    fn the_reference_images_are_unchanged() {
        assert_eq!(reference(Theme::Dark, &[]), REF_DARK, "sombre, en attente");
        assert_eq!(reference(Theme::Light, &[]), REF_LIGHT, "clair, en attente");
        assert_eq!(
            reference(Theme::Dark, &[(0x02, 0)]),
            REF_DARK_KEY,
            "sombre, après bas"
        );
    }

    const REF_DARK: u64 = 0x541a_f896_114e_7e78;
    const REF_LIGHT: u64 = 0x1229_2eb4_c67d_b74f;
    const REF_DARK_KEY: u64 = 0x040b_3e18_de64_590d;

    #[test]
    #[cfg_attr(miri, ignore = "rendu trop long sous Miri")]
    fn hostile_labels_are_drawn_without_failure() {
        // Galet ne passe que de l'ASCII imprimable de 64 octets au plus ;
        // le menu tient aussi des libellés plus longs que les siens, et
        // ce que l'atlas ne couvre pas.
        let long = "W".repeat(500);
        let labels = ["Silex", long.as_str(), "\u{1F600}\u{0}\u{202E}", ""];
        let mut menu = GfxMenu::new(&labels, 7, 3, 640, 400, Theme::Dark).unwrap();
        let mut out = vec![0; 640 * 400];
        assert!(menu.render(&mut out, 640, GopFormat::Bgrx).is_ok());
        assert_eq!(menu.selected(), Some(0), "défaut hors liste : la première");
    }
}
