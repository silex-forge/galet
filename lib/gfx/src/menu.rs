//! Le menu graphique : `jaspe-boot` sur l'atlas pré-rendu, au rythme des
//! ticks de Galet ([`TICK_MS`]), libellés pris tels que Galet les a
//! validés.

use alloc::string::String;
use alloc::vec::Vec;

use crate::dress::{Bands, ScreenNote, dress, dress_keys, screen_line};
use crate::modes::scale_for;
use crate::plain::Surface;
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

/// Libellé de Silex dans `buf` : `Silex (noyau <version>)`, ou `Silex` seul
/// si `version` est vide (inconnue). La version du noyau n'est pas celle du
/// système, que rien ne donne au chargeur : elle est dite pour ce qu'elle
/// est. Le texte est coupé s'il ne tient pas, et tout caractère hors de l'ASCII
/// imprimable devient `?` (comme les descriptions des autres systèmes).
pub fn silex_label<'b>(version: &str, buf: &'b mut [u8; SILEX_LABEL_MAX]) -> &'b str {
    const NAME: &[u8] = b"Silex";
    let (before, after): (&[u8], &[u8]) = if version.is_empty() {
        (b"", b"")
    } else {
        (b" (noyau ", b")")
    };
    let mut len = 0;
    let text = NAME
        .iter()
        .chain(before)
        .chain(version.as_bytes())
        .chain(after);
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

/// Touche du choix manuel du mode d'écran, d'un `EFI_INPUT_KEY` : flèche
/// droite (code de balayage 0x03), le mode suivant (`Some(true)`) ; flèche
/// gauche (0x04), le précédent (`Some(false)`). Ces touches ne dépendent
/// pas de la disposition du clavier, que le micrologiciel ignore.
#[must_use]
pub const fn mode_key(scan_code: u16, _unicode_char: u16) -> Option<bool> {
    match scan_code {
        0x03 => Some(true),
        0x04 => Some(false),
        _ => None,
    }
}

/// Le menu graphique de Galet.
pub struct GfxMenu {
    menu: BootMenu<'static, 'static>,
    /// Ticks écoulés dans la seconde en cours.
    ticks: u32,
    /// Écran, en pixels.
    screen: (usize, usize),
    /// Échelle entière du menu sur cet écran ([`scale_for`]).
    scale: usize,
    /// À une échelle de 2 ou plus : le menu réduit, tel que Jaspe le
    /// recopie, avant agrandissement (vide à l'échelle 1).
    small: Vec<u32>,
    /// Couleurs du thème, pour l'habillage.
    palette: AppPalette,
    /// La ligne de l'écran de l'habillage (vide : aucune).
    screen_line: String,
    /// Bandes de l'habillage, retenues au premier rendu.
    bands: Option<Bands>,
    /// L'aide des touches de l'habillage, mise en lignes une fois pour la
    /// largeur où le menu est dessiné (`dress_keys`).
    keys: Vec<String>,
}

/// Lignes de pixels que couvre `rect`.
fn rows_of(rect: Rect) -> core::ops::Range<usize> {
    let row = |y: i32| usize::try_from(y).unwrap_or(0);
    row(rect.y0())..row(rect.y1())
}

impl core::fmt::Debug for GfxMenu {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.menu.fmt(f)
    }
}

impl GfxMenu {
    /// Menu des `labels` (Silex d'abord), `default` choisie, démarrée au
    /// bout de `seconds` secondes sans touche (0 : pas de compte à
    /// rebours), sur un écran de `width` × `height`. Sur un écran à haute
    /// densité, le menu est dessiné réduit puis agrandi un nombre entier
    /// de fois ([`scale_for`]) : police et icônes gardent leur taille à
    /// l'œil.
    ///
    /// # Errors
    /// Celles de `jaspe-boot` (écran vide ou trop grand, cœur
    /// d'interface) ; [`BootError::Memory`] si le tampon du menu réduit
    /// est refusé.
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
        let scale = scale_for(width, height);
        let (small_width, small_height) = (width / scale, height / scale);
        let mut small = Vec::new();
        if scale > 1 {
            let pixels = small_width
                .checked_mul(small_height)
                .ok_or(BootError::Size)?;
            small
                .try_reserve_exact(pixels)
                .map_err(|_| BootError::Memory)?;
            small.resize(pixels, 0);
        }
        let mut menu = BootMenu::with_icons(
            Fonts {
                atlas: &jaspe_atlas::BOOT,
            },
            labels,
            icons.as_slice(),
            default,
            seconds,
            Size::new(side(small_width)?, side(small_height)?),
            theme.palette(),
        )?;
        // Les flèches bouclent, comme dans le menu texte.
        menu.set_wrap(true);
        Ok(Self {
            menu,
            ticks: 0,
            screen: (width, height),
            scale,
            small,
            palette: theme.palette(),
            screen_line: String::new(),
            bands: None,
            keys: dress_keys(small_width),
        })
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
        if self.scale == 1 {
            let rect = self.menu.render(out, stride, format)?;
            let (width, height) = self.screen;
            if !rect.is_empty()
                && let Some(mut surface) = Surface::new(out, stride, width, height)
            {
                self.bands = Some(dress(
                    &mut surface,
                    format,
                    &self.palette,
                    (&self.screen_line, &self.keys),
                    self.bands,
                    rows_of(rect),
                ));
            }
            return Ok(rect);
        }
        let (width, height) = self.screen;
        if crate::output::pixels_needed(stride, width, height).is_none_or(|n| out.len() < n) {
            return Err(BootError::Buffer);
        }
        let small = (width / self.scale, height / self.scale);
        let rect = self.menu.render(&mut self.small, small.0, format)?;
        // L'habillage est écrit dans le menu réduit : il est agrandi avec.
        if !rect.is_empty()
            && let Some(mut surface) = Surface::new(&mut self.small, small.0, small.0, small.1)
        {
            self.bands = Some(dress(
                &mut surface,
                format,
                &self.palette,
                (&self.screen_line, &self.keys),
                self.bands,
                rows_of(rect),
            ));
        }
        Ok(enlarge(
            &self.small,
            small,
            rect,
            self.scale,
            out,
            stride,
            self.screen,
        ))
    }

    /// Ce que l'habillage dit du mode d'écran, sous le menu
    /// ([`screen_line`]) ; à poser avant le premier rendu.
    pub fn set_screen_note(&mut self, note: ScreenNote) {
        let (width, height) = self.screen;
        self.screen_line = screen_line(width, height, note);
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

/// Recopie dans `dst` (écran de `width` × `height`, `stride` pixels par
/// ligne) le rectangle `rect` de `src` (image de `small_width` ×
/// `small_height`), chaque pixel agrandi `scale` fois ; ce qui touche le
/// bord droit ou le bas de l'image est prolongé jusqu'au bord de l'écran
/// (le reste de la division). Rend le rectangle écrit.
fn enlarge(
    src: &[u32],
    (small_width, small_height): (usize, usize),
    rect: Rect,
    scale: usize,
    dst: &mut [u32],
    stride: usize,
    (width, height): (usize, usize),
) -> Rect {
    let empty = Rect::from_ltrb(0, 0, 0, 0);
    let clamp = |v: i32, max: usize| usize::try_from(v).unwrap_or(0).min(max);
    let (x0, x1) = (clamp(rect.x0(), small_width), clamp(rect.x1(), small_width));
    let (y0, y1) = (
        clamp(rect.y0(), small_height),
        clamp(rect.y1(), small_height),
    );
    if x0 >= x1 || y0 >= y1 || scale == 0 {
        return empty;
    }
    // Jusqu'au bord de l'écran quand le rectangle touche celui de l'image.
    let end = |small_end: usize, small_side: usize, side: usize| {
        if small_end == small_side {
            side
        } else {
            small_end.saturating_mul(scale).min(side)
        }
    };
    let (left, right) = (
        x0.saturating_mul(scale).min(width),
        end(x1, small_width, width),
    );
    let (top, bottom) = (
        y0.saturating_mul(scale).min(height),
        end(y1, small_height, height),
    );
    for y in top..bottom {
        let from = (y / scale)
            .min(small_height - 1)
            .saturating_mul(small_width);
        let row = src.get(from..).unwrap_or_default();
        let line = dst.get_mut(y.saturating_mul(stride)..).unwrap_or_default();
        for x in left..right {
            if let (Some(to), Some(pixel)) =
                (line.get_mut(x), row.get((x / scale).min(small_width - 1)))
            {
                *to = *pixel;
            }
        }
    }
    let side = |v: usize| i32::try_from(v).unwrap_or(i32::MAX);
    Rect::from_ltrb(side(left), side(top), side(right), side(bottom))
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
    #[cfg_attr(miri, ignore = "rendu trop long sous Miri")]
    fn the_first_frame_carries_the_dress_at_every_scale() {
        use crate::modes::Why;
        let frame = |w: usize, h: usize, note| {
            let mut menu =
                GfxMenu::new(&["Silex 0.2.0", "autre"], 0, 3, w, h, Theme::Dark).unwrap();
            menu.set_screen_note(note);
            let mut out = vec![0; w * h];
            let rect = menu.render(&mut out, w, GopFormat::Bgrx).unwrap();
            // Tout l'écran est recopié : l'habillage part avec, par `Blt`
            // comme par le tampon d'image.
            let side = |v| usize::try_from(v).unwrap();
            assert_eq!((rect.x0(), rect.y0()), (0, 0));
            assert_eq!((side(rect.width()), side(rect.height())), (w, h));
            out
        };
        for (w, h) in [(640, 400), (1280, 800), (2560, 1600), (3840, 2400)] {
            let out = frame(w, h, ScreenNote::Chosen(Why::Largest));
            let scale = scale_for(w, h);
            let ink = |rows: core::ops::Range<usize>| {
                rows.flat_map(|y| out[y * w..(y + 1) * w].iter())
                    .filter(|p| **p != out[0])
                    .count()
            };
            assert!(ink(0..45 * scale) > 0, "{w}x{h}: nothing at the top");
            assert!(ink(h - 45 * scale..h) > 0, "{w}x{h}: nothing at the bottom");
            // La ligne de l'écran est en plus des touches.
            let silent = frame(w, h, ScreenNote::Silent);
            assert!(silent != out, "{w}x{h}: the screen line is missing");
        }
    }

    #[test]
    fn left_and_right_arrows_change_the_screen_mode() {
        assert_eq!(mode_key(0x03, 0), Some(true));
        assert_eq!(mode_key(0x04, 0), Some(false));
        // Ni les autres flèches, ni Échap, ni Entrée, ni une lettre.
        for scan in [0x00, 0x01, 0x02, 0x05, 0x06, 0x17] {
            assert_eq!(mode_key(scan, 0), None);
        }
        assert_eq!(mode_key(0, 0x0D), None);
        assert_eq!(mode_key(0, u16::from(b'm')), None);
    }

    #[test]
    fn the_countdown_lasts_as_long_as_the_text_menu() {
        assert_eq!(TICKS_PER_SECOND, 10);
        assert_eq!(TIMEOUT_SECONDS, 3);
    }

    #[test]
    fn the_silex_label_is_bounded_and_printable() {
        let mut buf = [0; SILEX_LABEL_MAX];
        assert_eq!(silex_label("0.2.0", &mut buf), "Silex (noyau 0.2.0)");
        // La plus longue version que le chargeur rend tient en entier.
        assert_eq!(
            silex_label("99999.99999.99999", &mut buf),
            "Silex (noyau 99999.99999.99999)"
        );
        // Version du noyau inconnue : le nom du système, seul.
        assert_eq!(silex_label("", &mut buf), "Silex");
        let long = "1".repeat(100);
        assert_eq!(silex_label(&long, &mut buf).len(), SILEX_LABEL_MAX);
        assert_eq!(silex_label("1.é", &mut buf), "Silex (noyau 1.??)");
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

    #[test]
    fn a_rectangle_is_enlarged_pixel_by_pixel_up_to_the_edges_of_the_screen() {
        // Écran de 7 × 5 (pas de 9) : 3 × 2 à l'échelle 2, une colonne et
        // une ligne de reste, qui répètent le bord.
        let src = [1, 2, 3, 4, 5, 6];
        let mut dst = [0; 9 * 5];
        let all = Rect::from_ltrb(0, 0, 3, 2);
        let done = enlarge(&src, (3, 2), all, 2, &mut dst, 9, (7, 5));
        assert_eq!(done, Rect::from_ltrb(0, 0, 7, 5));
        let rows: std::vec::Vec<&[u32]> = dst.chunks(9).collect();
        assert_eq!(rows[0], [1, 1, 2, 2, 3, 3, 3, 0, 0]);
        assert_eq!(rows[1], rows[0]);
        assert_eq!(rows[2], [4, 4, 5, 5, 6, 6, 6, 0, 0]);
        assert_eq!(rows[3], rows[2]);
        assert_eq!(rows[4], rows[2]);
        // Un rectangle intérieur : lui seul, agrandi.
        let mut dst = [0; 9 * 5];
        let inner = Rect::from_ltrb(1, 0, 2, 1);
        let done = enlarge(&src, (3, 2), inner, 2, &mut dst, 9, (7, 5));
        assert_eq!(done, Rect::from_ltrb(2, 0, 4, 2));
        assert_eq!(dst.iter().filter(|&&p| p == 2).count(), 4);
        assert_eq!(dst.iter().filter(|&&p| p != 0).count(), 4);
        // Rien à recopier, rectangle hors de l'image, tampons trop courts :
        // rien n'est écrit hors des bornes, jamais de panique.
        let nothing = Rect::from_ltrb(0, 0, 0, 0);
        assert!(enlarge(&src, (3, 2), nothing, 2, &mut dst, 9, (7, 5)).is_empty());
        let outside = Rect::from_ltrb(-5, -5, 40, 40);
        assert_eq!(
            enlarge(&src, (3, 2), outside, 2, &mut dst, 9, (7, 5)),
            Rect::from_ltrb(0, 0, 7, 5)
        );
        enlarge(&src[..2], (3, 2), all, 2, &mut dst[..11], 9, (7, 5));
        assert!(enlarge(&src, (0, 0), all, 2, &mut dst, 9, (7, 5)).is_empty());
    }

    #[test]
    #[cfg_attr(miri, ignore = "rendu trop long sous Miri")]
    fn a_high_screen_shows_the_small_menu_enlarged() {
        // 1 281 × 1 201 : échelle 2, menu de 640 × 600, un pixel de reste.
        let (w, h) = (1281, 1201);
        let labels = ["Silex 0.2.0", "autre"];
        let mut big = GfxMenu::new(&labels, 0, 3, w, h, Theme::Dark).unwrap();
        let mut small = GfxMenu::new(&labels, 0, 3, 640, 600, Theme::Dark).unwrap();
        let (mut out, mut reference) = (vec![0; (w + 3) * h], vec![0; 640 * 600]);
        let check = |out: &[u32], reference: &[u32]| {
            for y in 0..h {
                for x in 0..w {
                    let want = reference[(y / 2).min(599) * 640 + (x / 2).min(639)];
                    assert_eq!(out[y * (w + 3) + x], want, "({x}, {y})");
                }
            }
        };
        let whole = big.render(&mut out, w + 3, GopFormat::Bgrx).unwrap();
        small.render(&mut reference, 640, GopFormat::Bgrx).unwrap();
        assert_eq!(whole, Rect::from_ltrb(0, 0, 1281, 1201));
        check(&out, &reference);
        assert!(out.chunks(w + 3).all(|row| row[w..] == [0, 0, 0]));
        // Une touche : seul le rectangle changé est recopié, agrandi.
        big.key(0x02, 0).unwrap();
        small.key(0x02, 0).unwrap();
        let part = big.render(&mut out, w + 3, GopFormat::Bgrx).unwrap();
        let small_part = small.render(&mut reference, 640, GopFormat::Bgrx).unwrap();
        assert!(!part.is_empty() && part.area() < whole.area());
        assert_eq!(part.x0(), 2 * small_part.x0());
        assert_eq!(part.y0(), 2 * small_part.y0());
        check(&out, &reference);
        // Tampon trop court ou pas trop étroit : refusé.
        let mut short = vec![0; (w + 3) * (h - 1) + w - 1];
        assert_eq!(
            big.render(&mut short, w + 3, GopFormat::Bgrx),
            Err(BootError::Buffer)
        );
        assert_eq!(
            big.render(&mut out, w - 1, GopFormat::Bgrx),
            Err(BootError::Buffer)
        );
    }

    /// Empreinte du menu neuf de trois entrées en 1 280 × 800 (la taille
    /// d'OVMF sous QEMU), après `keys`, habillage du bas compris.
    fn reference(theme: Theme, keys: &[(u16, u16)]) -> u64 {
        let labels = ["Silex 0.0.0", "Silex test OS", DIAGNOSTIC_LABEL];
        let mut menu = GfxMenu::new(&labels, 0, TIMEOUT_SECONDS, 1280, 800, theme).unwrap();
        for &(scan, unicode) in keys {
            menu.key(scan, unicode).unwrap();
        }
        let mut out = vec![0; 1280 * 800];
        menu.render(&mut out, 1280, GopFormat::Bgrx).unwrap();
        // Sans la bande du haut : elle porte la version de Galet, qui
        // change à chaque version (l'habillage a ses propres essais).
        fingerprint(out.split_off(1280 * 48))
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

    const REF_DARK: u64 = 0xc826_fcb7_e96b_b856;
    const REF_LIGHT: u64 = 0xc678_f942_3c80_2e71;
    const REF_DARK_KEY: u64 = 0x96f3_0b9b_e29d_5d2c;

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
