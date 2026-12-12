//! Le menu graphique : `jaspe-boot` sur l'atlas pré-rendu, au rythme des
//! ticks de Galet ([`TICK_MS`]), libellés pris tels que Galet les a
//! validés.

use galet_bootmenu::{MAX_ENTRIES, MENU_TIMEOUT_TICKS, TICK_MS};
use jaspe_boot::{Action, BootError, BootIcon, BootMenu, GopFormat, Key};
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
    /// Palette d'application du schéma par défaut de Jaspe (Galet, accent
    /// bleu-vert) dans ce thème (constantes générées par `jaspe-theme`).
    #[must_use]
    pub const fn palette(self) -> AppPalette {
        app_palette(
            Scheme::DEFAULT,
            match self {
                Self::Dark => JaspeTheme::Dark,
                Self::Light => JaspeTheme::Light,
            },
        )
    }
}

/// Entrées au plus qui portent une icône : toutes celles du menu.
pub const MAX_ICONS: usize = MAX_ENTRIES;

/// Libellé de la dernière entrée dans le menu graphique : Silex démarré
/// avec le drapeau de diagnostic (texte : `galet_bootmenu::DIAGNOSTIC_LABEL`).
pub const DIAGNOSTIC_LABEL: &str = "Silex \u{2014} diagnostic";

/// Icône de tête de l'entrée `index` d'un menu de `count` entrées : le
/// logo de Silex pour la première (le noyau Basalte) et pour la dernière
/// (le même noyau, en diagnostic), « autre système » pour un chaînage. Les deux sont
/// pré-rendues dans `jaspe-boot` à sa construction (le logo depuis le
/// fichier canonique de Jaspe) : rien de lu au démarrage ne choisit autre
/// chose qu'une de ces deux icônes embarquées.
#[must_use]
pub const fn entry_icon(index: usize, count: usize) -> BootIcon {
    if index == 0 || (count >= 2 && index == count - 1) {
        BootIcon::Silex
    } else {
        BootIcon::OtherSystem
    }
}

/// Icônes des `count` premières entrées (au plus [`MAX_ICONS`]), sans
/// allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntryIcons {
    icons: [Option<BootIcon>; MAX_ICONS],
    len: usize,
}

impl EntryIcons {
    /// Les icônes, dans l'ordre des entrées.
    #[must_use]
    pub fn as_slice(&self) -> &[Option<BootIcon>] {
        self.icons.get(..self.len).unwrap_or_default()
    }

    /// Nombre d'icônes.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Vrai sans aucune icône.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Icônes des `count` premières entrées ([`entry_icon`]), bornées à
/// [`MAX_ICONS`].
#[must_use]
pub fn entry_icons(count: usize) -> EntryIcons {
    let len = count.min(MAX_ICONS);
    EntryIcons {
        icons: core::array::from_fn(|i| (i < len).then_some(entry_icon(i, len))),
        len,
    }
}

/// Libellé de Silex dans `buf` : `Silex <version>`, où `version` est celle
/// du noyau, ou `Silex` seul si elle est vide (inconnue). La version est
/// coupée si elle ne tient pas, et tout caractère hors de l'ASCII
/// imprimable devient `?` (comme les descriptions des autres systèmes).
pub fn silex_label<'b>(version: &str, buf: &'b mut [u8; SILEX_LABEL_MAX]) -> &'b str {
    const NAME: &[u8] = b"Silex";
    let space: &[u8] = if version.is_empty() { b"" } else { b" " };
    let mut len = 0;
    let text = NAME.iter().chain(space).chain(version.as_bytes());
    for (slot, byte) in buf.iter_mut().zip(text) {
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
        let icons = entry_icons(labels.len());
        let mut menu = BootMenu::with_icons(
            Fonts {
                atlas: &jaspe_atlas::BOOT,
            },
            labels,
            icons.as_slice(),
            default,
            seconds,
            Size::new(side(width)?, side(height)?),
            theme.palette(),
        )?;
        // Les flèches bouclent, comme dans le menu texte.
        menu.set_wrap(true);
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
        // Version du noyau inconnue : le nom du système, seul.
        assert_eq!(silex_label("", &mut buf), "Silex");
        let long = "1".repeat(100);
        assert_eq!(silex_label(&long, &mut buf).len(), SILEX_LABEL_MAX);
        assert_eq!(silex_label("1.é", &mut buf), "Silex 1.??");
    }

    #[test]
    fn the_palettes_differ_between_themes() {
        assert_ne!(Theme::Dark.palette(), Theme::Light.palette());
    }

    #[test]
    fn the_palette_is_the_default_scheme_of_jaspe() {
        assert_eq!(
            Theme::Dark.palette(),
            app_palette(Scheme::DEFAULT, JaspeTheme::Dark)
        );
        assert_eq!(
            Theme::Light.palette(),
            app_palette(Scheme::DEFAULT, JaspeTheme::Light)
        );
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
    fn the_icons_are_drawn_beside_the_entries() {
        let (_, with_icons) = small(Theme::Dark);
        let mut plain = BootMenu::new(
            Fonts {
                atlas: &jaspe_atlas::BOOT,
            },
            &["Silex 0.2.0", "autre"],
            0,
            3,
            Size::new(640, 400),
            Theme::Dark.palette(),
        )
        .unwrap();
        let mut without = vec![0; 640 * 400];
        plain.render(&mut without, 640, GopFormat::Bgrx).unwrap();
        assert_ne!(with_icons, without);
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
    fn silex_carries_its_logo_first_and_last_every_other_entry_the_other_system_icon() {
        assert_eq!(entry_icon(0, 1), BootIcon::Silex);
        assert_eq!(entry_icon(0, 5), BootIcon::Silex);
        for index in [1, 2, 3, 5, MAX_ICONS, usize::MAX] {
            assert_eq!(entry_icon(index, 5), BootIcon::OtherSystem);
        }
        // La dernière entrée : Silex en diagnostic.
        assert_eq!(entry_icon(4, 5), BootIcon::Silex);
        assert_eq!(entry_icon(1, 2), BootIcon::Silex);
        let icons = entry_icons(3);
        assert_eq!(
            icons.as_slice(),
            &[
                Some(BootIcon::Silex),
                Some(BootIcon::OtherSystem),
                Some(BootIcon::Silex)
            ]
        );
        assert_eq!(entry_icons(usize::MAX).len(), MAX_ICONS);
        assert!(entry_icons(0).is_empty());
    }

    #[test]
    #[cfg_attr(miri, ignore = "rendu trop long sous Miri")]
    fn arrows_wrap_enter_boots_escape_asks_for_the_console() {
        let (mut menu, _) = small(Theme::Dark);
        // Flèche haut sur la première ligne : la dernière (la liste boucle,
        // comme l'ancien menu texte), le compte à rebours s'arrête.
        assert_eq!(menu.key(0x01, 0), Ok(None));
        assert_eq!((menu.selected(), menu.countdown()), (Some(1), None));
        // Bas sur la dernière : la première.
        assert_eq!(menu.key(0x02, 0), Ok(None));
        assert_eq!(menu.selected(), Some(0));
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

    /// Empreinte du menu neuf de trois entrées en 1 280 × 800 (la taille
    /// d'OVMF sous QEMU), après `keys`.
    fn reference(theme: Theme, keys: &[(u16, u16)]) -> u64 {
        let labels = ["Silex 0.0.0", "Silex test OS", DIAGNOSTIC_LABEL];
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
        // Les trois d'un coup : un changement voulu se relit en une fois
        // (sombre en attente, clair en attente, sombre après bas).
        let actual = [
            reference(Theme::Dark, &[]),
            reference(Theme::Light, &[]),
            reference(Theme::Dark, &[(0x02, 0)]),
        ];
        assert_eq!(
            actual,
            [REF_DARK, REF_LIGHT, REF_DARK_KEY],
            "empreintes : {actual:#018x?}"
        );
    }

    const REF_DARK: u64 = 0xdaba_7cbc_b60a_e46b;
    const REF_LIGHT: u64 = 0xb896_00f7_4967_5ae8;
    const REF_DARK_KEY: u64 = 0x6fbb_853f_cecd_ec31;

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
