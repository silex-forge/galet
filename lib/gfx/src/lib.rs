//! Menu graphique de Galet, sur la boîte à outils de Jaspe (profil de
//! démarrage `jaspe-boot`, texte par l'atlas pré-rendu, aucun moteur de
//! polices) : choix de la sortie (tampon d'image du GOP, `Blt` ou repli en
//! texte), taille de l'arène à prendre d'avance, thème, icône de chaque
//! entrée (logo de Silex, autre système), touches UEFI et compte à rebours
//! au rythme des ticks du menu texte.
//!
//! `no_std` + `alloc`, sans `unsafe` : le chargeur fournit l'allocateur
//! (arène de `galet-heap`) et les accès au GOP.
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod choose;
mod dress;
mod handoff;
mod menu;
mod modes;
mod output;
mod plain;

pub use choose::{
    Answer, Attempt, Entry, Fate, Gop, Held, Lines, MAX_SETS, Modes, Panel, Told, apply, choose,
    hold, lines_after,
};
pub use dress::{BRAND, KEYS, ScreenNote, key_rows, screen_line};
pub use handoff::{
    BOOT_INFO_SCREEN_MAPPED, EXIT_MARK_ATTEMPTS, ExitStep, MARK_COLOURS, MARK_CONTRACT_WRITTEN,
    MARK_FIRMWARE_LEFT, MARK_KERNEL_TABLES, MARK_LAST_LINE, MARK_SLOTS, MARK_TIME_READ, Mark,
    SCREEN_WINDOW_BASE, ScreenWindow, exit_mark, handoff_mark, paint_exit_mark, paint_mark,
    same_screen, screen_reachable, screen_window,
};
pub use jaspe_boot::{Action, BootError, BootIcon, GopFormat};
pub use jaspe_geom::Rect;
pub use menu::{
    DIAGNOSTIC_LABEL, EntryIcons, GfxMenu, MAX_ICONS, SILEX_LABEL_MAX, TICKS_PER_SECOND,
    TIMEOUT_SECONDS, Theme, entry_icon, entry_icons, fingerprint, mode_key, silex_label,
};
pub use modes::{
    Candidate, Head, Kept, Larger, MAX_HEIGHT, MAX_MODES, MAX_WIDTH, Pick, Sizes, Step, Survey,
    Verdict, Why, edid_native, pick_head, scale_for, select, step_mode, survey, survey_unbound,
    verdict,
};
pub use output::{
    MAX_SIDE, MIN_HEIGHT, MIN_WIDTH, Mode, NoKernelScreen, Output, PixelKind, TextReason, UI_BYTES,
    arena_bytes, buffer_usable, choose_output, fit_rows, framebuffer_fits, kernel_screen,
};
pub use plain::{
    BAND_BACKGROUND, BAND_TEXT, CONSOLE_TEXT, Surface, console_clear, console_line, error_band,
};
