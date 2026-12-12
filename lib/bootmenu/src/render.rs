//! Texte du menu et noms des variables `Boot####`.

use core::fmt;

use crate::entries::MoreEntries;
use crate::menu::{DIAGNOSTIC_LABEL, Menu};

/// Titre affiché en tête du menu.
pub const MENU_TITLE: &str = "Silex boot menu";
/// Début de la ligne du compte à rebours, quelle que soit l'entrée
/// sélectionnée.
pub const COUNTDOWN_PREFIX: &str = "Booting ";

/// Écrit le menu complet, une ligne par entrée (`Silex <version>`, la
/// version du noyau, ou `Silex` seul si `version` est vide, puis
/// `others`, puis `Silex - diagnostic`, l'entrée sélectionnée précédée de
/// `> `, les autres de deux espaces), puis, si `not_shown` autres systèmes n'ont pas trouvé de
/// place, la ligne [`MoreEntries`], suivie de la ligne du compte à rebours
/// tant qu'il court. Lignes
/// simples terminées par `\n`, sans séquence d'échappement.
pub fn render_menu(
    out: &mut impl fmt::Write,
    menu: &Menu,
    version: &str,
    others: &[&str],
    not_shown: usize,
) -> fmt::Result {
    writeln!(out, "{MENU_TITLE}")?;
    let marker = |index: usize| if index == menu.selected() { ">" } else { " " };
    if version.is_empty() {
        writeln!(out, "{} 1. Silex", marker(0))?;
    } else {
        writeln!(out, "{} 1. Silex {version}", marker(0))?;
    }
    for (index, label) in (1..).zip(others) {
        writeln!(out, "{} {}. {label}", marker(index), index + 1)?;
    }
    let last = others.len() + 1;
    writeln!(out, "{} {}. {DIAGNOSTIC_LABEL}", marker(last), last + 1)?;
    if not_shown > 0 {
        writeln!(out, "{}", MoreEntries { count: not_shown })?;
    }
    render_countdown(out, menu)
}

/// Écrit la ligne du compte à rebours tant qu'il court, rien sinon.
pub fn render_countdown(out: &mut impl fmt::Write, menu: &Menu) -> fmt::Result {
    match menu.seconds_left() {
        Some(seconds) => writeln!(
            out,
            "{COUNTDOWN_PREFIX}{} in {seconds} s - press a number",
            menu.selected() + 1
        ),
        None => Ok(()),
    }
}

/// Écrit `text` (ASCII) en UTF-16LE, sans zéro final, au début de `out` ;
/// renvoie le nombre d'octets écrits, `None` si `out` est trop petit ou si
/// `text` n'est pas ASCII.
pub fn ascii_to_utf16le(text: &str, out: &mut [u8]) -> Option<usize> {
    if !text.is_ascii() {
        return None;
    }
    let len = text.len().checked_mul(2)?;
    for (unit, byte) in out.get_mut(..len)?.chunks_exact_mut(2).zip(text.bytes()) {
        unit.copy_from_slice(&u16::from(byte).to_le_bytes());
    }
    Some(len)
}

/// Nom UTF-16 (zéro final compris) de la variable `Boot####` d'identifiant
/// `id`, en hexadécimal majuscule comme l'exige la spécification UEFI.
pub fn boot_variable_name(id: u16) -> [u16; 9] {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut name = [0u16; 9];
    for (slot, byte) in name.iter_mut().zip(b"Boot") {
        *slot = u16::from(*byte);
    }
    for (index, slot) in name[4..8].iter_mut().enumerate() {
        let nibble = (id >> (12 - 4 * index)) & 0xF;
        *slot = u16::from(HEX[usize::from(nibble)]);
    }
    name
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::menu::{Event, Key};
    use std::string::String;

    fn rendered(menu: &Menu, others: &[&str]) -> String {
        rendered_with(menu, others, 0)
    }

    fn rendered_with(menu: &Menu, others: &[&str], not_shown: usize) -> String {
        let mut out = String::new();
        render_menu(&mut out, menu, "1.2.3", others, not_shown).unwrap();
        out
    }

    #[test]
    fn the_diagnostic_entry_closes_the_list() {
        let alone = rendered(&Menu::new(2, 30), &[]);
        assert!(
            alone.contains("> 1. Silex 1.2.3\n  2. Silex - diagnostic\n"),
            "{alone:?}"
        );
        let mut menu = Menu::new(4, 30);
        menu.handle(crate::Event::Key(crate::Key::Digit(4)));
        let out = rendered(&Menu::after_launch(4, 3), &["A", "B"]);
        assert!(out.contains("  3. B\n> 4. Silex - diagnostic\n"), "{out:?}");
    }

    #[test]
    fn silex_is_named_alone_when_the_kernel_version_is_unknown() {
        let menu = Menu::new(2, 30);
        let mut out = String::new();
        render_menu(&mut out, &menu, "", &["Other"], 0).unwrap();
        assert!(out.contains("> 1. Silex\n"), "{out:?}");
        assert!(rendered(&menu, &["Other"]).contains("> 1. Silex 1.2.3\n"));
    }

    #[test]
    fn entries_not_shown_are_announced_after_the_list() {
        let menu = Menu::new(3, 30);
        assert_eq!(
            rendered_with(&menu, &["a", "b"], 2),
            "Silex boot menu\n> 1. Silex 1.2.3\n  2. a\n  3. b\n  4. Silex - diagnostic\n\
             boot: 2 more entries not shown\n\
             Booting 1 in 3 s - press a number\n"
        );
        assert!(!rendered_with(&menu, &["a", "b"], 0).contains("more entries"));
    }

    #[test]
    fn menu_lists_silex_then_the_other_entries_with_the_countdown() {
        let menu = Menu::new(2, 30);
        assert_eq!(
            rendered(&menu, &["Silex test OS"]),
            "Silex boot menu\n> 1. Silex 1.2.3\n  2. Silex test OS\n  3. Silex - diagnostic\n\
             Booting 1 in 3 s - press a number\n"
        );
    }

    #[test]
    fn countdown_line_follows_the_remaining_seconds() {
        let mut menu = Menu::new(2, 30);
        for _ in 0..10 {
            menu.handle(Event::Tick);
        }
        assert!(rendered(&menu, &["x"]).ends_with("Booting 1 in 2 s - press a number\n"));
    }

    #[test]
    fn countdown_line_disappears_once_stopped() {
        let mut menu = Menu::new(3, 30);
        menu.handle(Event::Key(Key::Down));
        assert_eq!(
            rendered(&menu, &["a", "b"]),
            "Silex boot menu\n  1. Silex 1.2.3\n> 2. a\n  3. b\n  4. Silex - diagnostic\n"
        );
    }

    #[test]
    fn countdown_line_alone() {
        let mut menu = Menu::new(2, 30);
        for _ in 0..10 {
            menu.handle(Event::Tick);
        }
        let mut out = String::new();
        render_countdown(&mut out, &menu).unwrap();
        assert_eq!(out, "Booting 1 in 2 s - press a number\n");
        menu.handle(Event::Key(Key::Other));
        let mut out = String::new();
        render_countdown(&mut out, &menu).unwrap();
        assert_eq!(out, "");
    }

    fn encoded(text: &str, capacity: usize) -> Option<std::vec::Vec<u8>> {
        let mut out = std::vec![0xEE; capacity];
        ascii_to_utf16le(text, &mut out).map(|len| out[..len].to_vec())
    }

    #[test]
    fn ascii_is_encoded_as_utf16le_without_terminator() {
        assert_eq!(
            encoded("\\A.b", 16),
            Some(std::vec![b'\\', 0, b'A', 0, b'.', 0, b'b', 0])
        );
        assert_eq!(encoded("", 0), Some(std::vec![]));
        let path = "\\EFI\\BOOT\\BOOTX64.EFI";
        let expected: std::vec::Vec<u8> = path.encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(encoded(path, 64), Some(expected));
    }

    #[test]
    fn ascii_encoding_needs_room_and_ascii_text() {
        assert_eq!(encoded("abc", 5), None);
        assert_eq!(encoded("abc", 6).map(|v| v.len()), Some(6));
        assert_eq!(encoded("é", 16), None);
    }

    #[test]
    fn boot_variable_name_is_boot_and_four_upper_hex_digits() {
        let expected: [u16; 9] = [
            u16::from(b'B'),
            u16::from(b'o'),
            u16::from(b'o'),
            u16::from(b't'),
            u16::from(b'0'),
            u16::from(b'1'),
            u16::from(b'A'),
            u16::from(b'F'),
            0,
        ];
        assert_eq!(boot_variable_name(0x01AF), expected);
        let f = u16::from(b'F');
        assert_eq!(boot_variable_name(0xFFFF)[4..], [f, f, f, f, 0]);
    }
}
