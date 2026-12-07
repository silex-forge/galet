//! Texte du menu et noms des variables `Boot####`.

use core::fmt;

use crate::menu::Menu;

/// Titre affiché en tête du menu.
pub const MENU_TITLE: &str = "Silex boot menu";

/// Écrit le menu complet, une ligne par entrée (`Silex <version>` puis
/// `others`, l'entrée sélectionnée précédée de `> `, les autres de deux
/// espaces), suivi de la ligne du compte à rebours tant qu'il court. Lignes
/// simples terminées par `\n`, sans séquence d'échappement.
pub fn render_menu(
    out: &mut impl fmt::Write,
    menu: &Menu,
    version: &str,
    others: &[&str],
) -> fmt::Result {
    writeln!(out, "{MENU_TITLE}")?;
    let marker = |index: usize| if index == menu.selected() { ">" } else { " " };
    writeln!(out, "{} 1. Silex {version}", marker(0))?;
    for (index, label) in (1..).zip(others) {
        writeln!(out, "{} {}. {label}", marker(index), index + 1)?;
    }
    if let Some(seconds) = menu.seconds_left() {
        writeln!(
            out,
            "Booting {} in {seconds} s - press a number",
            menu.selected() + 1
        )?;
    }
    Ok(())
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
        let mut out = String::new();
        render_menu(&mut out, menu, "1.2.3", others).unwrap();
        out
    }

    #[test]
    fn menu_lists_silex_then_the_other_entries_with_the_countdown() {
        let menu = Menu::new(2, 30);
        assert_eq!(
            rendered(&menu, &["Silex test OS"]),
            "Silex boot menu\n> 1. Silex 1.2.3\n  2. Silex test OS\n\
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
            "Silex boot menu\n  1. Silex 1.2.3\n> 2. a\n  3. b\n"
        );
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
