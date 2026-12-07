//! Logique pure du menu de démarrage : lecture des `EFI_LOAD_OPTION` du
//! micrologiciel, choix des entrées qui sont d'autres systèmes amorçables, et
//! machine à états du menu (sélection, compte à rebours).
//!
//! Aucun accès matériel : tout est testable sur l'hôte. Une entrée malformée
//! produit une [`LoadOptionError`], jamais une panique.
#![no_std]
#![forbid(unsafe_code)]

mod load_option;
mod menu;

pub use load_option::{
    LoadOption, LoadOptionError, description_to_ascii, file_path_of, is_bootable_entry,
    parse_load_option,
};
pub use menu::{Event, Key, MAX_ENTRIES, MENU_TIMEOUT_TICKS, Menu, Outcome, TICK_MS};
