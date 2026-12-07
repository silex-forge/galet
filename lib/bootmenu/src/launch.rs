//! Issue du lancement d'un autre système et ligne affichée ensuite.

use core::fmt;

/// Issue du lancement d'une entrée du menu.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Launch {
    /// L'image n'a pas été exécutée : chemin introuvable, `LoadImage` ou
    /// `StartImage` refusé.
    NotStarted,
    /// L'image s'est exécutée puis a rendu la main.
    Returned,
}

/// Bit de poids fort d'un `EFI_STATUS` : code d'erreur.
const ERROR_BIT: usize = 1 << (usize::BITS - 1);
/// `EFI_SECURITY_VIOLATION` : la politique de sécurité de la plate-forme
/// refuse l'image.
pub const SECURITY_VIOLATION: usize = ERROR_BIT | 26;

/// Issue d'un `LoadImage`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LoadImage {
    /// Image chargée, prête à démarrer.
    Loaded,
    /// `EFI_SECURITY_VIOLATION` : l'image est chargée et sa poignée créée,
    /// mais la politique de sécurité interdit de la démarrer ; il faut la
    /// décharger (`UnloadImage`).
    Refused,
    /// Aucune image chargée, aucune poignée.
    Failed,
}

/// Issue d'un `LoadImage` revenu avec `status`.
pub fn load_image_outcome(status: usize) -> LoadImage {
    match status {
        0 => LoadImage::Loaded,
        SECURITY_VIOLATION => LoadImage::Refused,
        _ => LoadImage::Failed,
    }
}

/// Issue d'un `StartImage` revenu avec `status`. Seul
/// `EFI_SECURITY_VIOLATION` vient du micrologiciel avant toute exécution
/// (politique de sécurité) ; `EFI_INVALID_PARAMETER` (poignée invalide ou
/// déjà démarrée) ne peut pas venir de `StartImage` pour une image tout
/// juste chargée. Tout autre code est donc celui que l'image a rendu.
pub fn start_image_outcome(status: usize) -> Launch {
    if status == SECURITY_VIOLATION {
        Launch::NotStarted
    } else {
        Launch::Returned
    }
}

/// Écrit la ligne qui suit le lancement de `label` :
/// `boot: error: cannot start <label>` s'il n'a pas démarré,
/// `boot: <label> returned` s'il a rendu la main.
pub fn write_launch_outcome(out: &mut impl fmt::Write, launch: Launch, label: &str) -> fmt::Result {
    match launch {
        Launch::NotStarted => writeln!(out, "boot: error: cannot start {label}"),
        Launch::Returned => writeln!(out, "boot: {label} returned"),
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::string::String;

    fn line(launch: Launch) -> String {
        let mut out = String::new();
        write_launch_outcome(&mut out, launch, "Silex test OS").unwrap();
        out
    }

    #[test]
    fn a_failed_launch_is_an_error() {
        assert_eq!(
            line(Launch::NotStarted),
            "boot: error: cannot start Silex test OS\n"
        );
    }

    #[test]
    fn an_image_that_returned_is_not_an_error() {
        assert_eq!(line(Launch::Returned), "boot: Silex test OS returned\n");
    }

    #[test]
    fn only_a_security_violation_means_start_image_did_not_run_the_image() {
        assert_eq!(start_image_outcome(SECURITY_VIOLATION), Launch::NotStarted);
        // Succès, ou erreur rendue par l'image elle-même.
        for status in [0, ERROR_BIT | 1, ERROR_BIT | 2, ERROR_BIT | 14, 3] {
            assert_eq!(start_image_outcome(status), Launch::Returned, "{status:#x}");
        }
    }

    #[test]
    fn a_load_refused_by_security_policy_leaves_an_image_to_unload() {
        assert_eq!(load_image_outcome(0), LoadImage::Loaded);
        assert_eq!(load_image_outcome(SECURITY_VIOLATION), LoadImage::Refused);
        // NOT_FOUND, ACCESS_DENIED, LOAD_ERROR, UNSUPPORTED : pas d'image.
        for status in [ERROR_BIT | 14, ERROR_BIT | 15, ERROR_BIT | 1, ERROR_BIT | 3] {
            assert_eq!(load_image_outcome(status), LoadImage::Failed, "{status:#x}");
        }
    }

    #[test]
    fn security_violation_is_the_uefi_code_26_with_the_error_bit() {
        assert_eq!(SECURITY_VIOLATION as u64, 0x8000_0000_0000_001A);
    }
}
