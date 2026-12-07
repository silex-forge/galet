//! Logique pure du menu de démarrage : lecture des `EFI_LOAD_OPTION` du
//! micrologiciel, choix des entrées qui sont d'autres systèmes amorçables,
//! machine à états du menu (sélection, compte à rebours, touches UEFI) et
//! texte affiché.
//!
//! Aucun accès matériel : tout est testable sur l'hôte. Une entrée malformée
//! produit une [`LoadOptionError`], jamais une panique.
#![no_std]
#![forbid(unsafe_code)]

mod load_option;
mod menu;
mod render;

pub use load_option::{
    LoadOption, LoadOptionError, description_to_ascii, file_path_of, is_bootable_entry,
    parse_load_option,
};
pub use menu::{
    Event, Key, MAX_ENTRIES, MENU_TIMEOUT_TICKS, Menu, Outcome, TICK_MS, key_from_uefi,
};
pub use render::{MENU_TITLE, boot_variable_name, render_menu};
