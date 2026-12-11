//! Menu graphique de Galet, sur la boîte à outils de Jaspe (profil de
//! démarrage `jaspe-boot`, texte par l'atlas pré-rendu, aucun moteur de
//! polices) : choix de la sortie (tampon d'image du GOP, `Blt` ou repli en
//! texte), taille de l'arène à prendre d'avance, thème, touches UEFI et
//! compte à rebours au rythme des ticks du menu texte.
//!
//! `no_std` + `alloc`, sans `unsafe` : le chargeur fournit l'allocateur
//! (arène de `galet-heap`) et les accès au GOP.
#![no_std]
#![forbid(unsafe_code)]

mod menu;
mod output;

pub use jaspe_boot::{Action, BootError, GopFormat};
pub use jaspe_geom::Rect;
pub use menu::{
    GfxMenu, SILEX_LABEL_MAX, TICKS_PER_SECOND, TIMEOUT_SECONDS, Theme, fingerprint, silex_label,
};
pub use output::{
    MAX_SIDE, MIN_HEIGHT, MIN_WIDTH, Mode, Output, PixelKind, TextReason, UI_BYTES, arena_bytes,
    choose_output, framebuffer_fits,
};
