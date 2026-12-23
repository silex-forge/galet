//! Logique pure du menu de démarrage : lecture des `EFI_LOAD_OPTION` du
//! micrologiciel, choix des entrées qui sont d'autres systèmes amorçables,
//! machine à états du menu (sélection, compte à rebours, touches UEFI) et
//! texte affiché ; conventions de l'application de test `galet-testos`
//! partagées avec le banc de test (module `testos`, présent seulement avec
//! la fonctionnalité `testos` : le chargeur ne le compile pas).
//!
//! Aucun accès matériel : tout est testable sur l'hôte. Une entrée malformée
//! produit une [`LoadOptionError`], jamais une panique.
#![no_std]
#![forbid(unsafe_code)]

mod advice;
mod boot_order;
mod device_path;
mod entries;
mod kernel;
mod launch;
mod load_option;
mod menu;
mod owned;
mod preserved;
mod render;
mod smbios;
// Aide aux tests : hors de la crate compilée pour le chargeur, mais
// toujours présente pour les tests de la crate elle-même.
#[cfg(any(test, feature = "testos"))]
pub mod testos;
mod wait;

pub use advice::{RETURN_PROMPT, Spoken, Trouble, advice};
pub use boot_order::{
    BOOT_ORDER_MAX_BYTES, BootOrderIds, SEEN_BYTES, VARIABLE_READ_ATTEMPTS, VariableRead,
    boot_order_ids, boot_order_ids_marking, read_growing,
};
pub use device_path::{
    MediaKind, PartitionSearch, PathText, expand_file_only, expand_short_form, expand_with_first,
    find_partition, hard_drive_node, in_expansion_order, is_file_only, is_short_form,
    matches_partition, same_partition,
};
pub use entries::{
    EntryCheck, EntryStore, KeptEntries, MAX_ENTRY_BYTES, MAX_SKIPPED_NAMED, MoreEntries,
    MoreSkipped, SkippedEntry, keep_entries,
};
pub use kernel::{KERNEL_SCAN_MAX, KERNEL_VERSION_MAX, kernel_version};
pub use launch::{
    FIRMWARE_WATCHDOG_SECS, ImageServices, Launch, LaunchOutcome, Launched, LoadImage, NOT_FOUND,
    SECURITY_VIOLATION, launch, load_connecting_once, load_from_first, load_image_outcome,
};
pub use load_option::{
    END_NODE, FALLBACK_LOADER_PATH, FILE_PATH_MAX, FilePath, LoadOption, LoadOptionError, OwnImage,
    SUBTYPE_FILE_PATH, TYPE_MEDIA, description_to_ascii, entry_label, file_path_of,
    is_bootable_entry, own_file_path, parse_load_option,
};
pub use menu::{
    Choice, DIAGNOSTIC_LABEL, Event, Key, MAX_ENTRIES, MAX_OTHER_ENTRIES, MENU_TIMEOUT_TICKS, Menu,
    MenuView, Outcome, RawKey, Redraw, TICK_MS, choice, discards_pending_keys, entry_count,
    key_from_uefi, redraw,
};
pub use owned::{Owned, Pieces, split_owned};
pub use preserved::{
    DMESG_OLD_PATH, DMESG_PATH, EFI_CONVENTIONAL_MEMORY, LOG_FLOOR, LogReport, SELFTEST_LOG,
    log_address,
};
pub use render::{
    COUNTDOWN_PREFIX, MENU_TITLE, ascii_to_utf16le, boot_variable_name, render_countdown,
    render_menu,
};
pub use smbios::{Smbios, SmbiosAnchor, SmbiosEntry, SmbiosRefusal, find_smbios};
pub use wait::{TickSource, Wake, wait_key_or_tick};
