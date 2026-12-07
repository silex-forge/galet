//! Lancement d'un autre système : enchaînement `LoadImage` / `StartImage`
//! / `UnloadImage` décidé ici, services UEFI injectés ; ligne affichée
//! ensuite.

use core::fmt;

/// Issue du lancement d'une entrée du menu.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Launch {
    /// L'image n'a pas été exécutée : chemin introuvable, `LoadImage` refusé
    /// ou options de chargement impossibles à lui donner.
    NotStarted,
    /// `StartImage` a été appelé puis est revenu : l'image s'est exécutée et
    /// a rendu la main, quel que soit le code rendu.
    Returned,
}

impl Launch {
    /// Vrai si la console doit être réinitialisée (couleurs, mode,
    /// curseur, écran effacé) avant de réafficher le menu : seulement après
    /// une image qui a tourné, et qui a pu la laisser dans un autre état.
    pub fn resets_console(self) -> bool {
        self == Self::Returned
    }
}

/// Bit de poids fort d'un `EFI_STATUS` : code d'erreur. Sans lui, le code
/// est un succès (0) ou un avertissement.
const ERROR_BIT: usize = 1 << (usize::BITS - 1);
/// `EFI_SECURITY_VIOLATION` : la politique de sécurité de la plate-forme
/// refuse l'image.
pub const SECURITY_VIOLATION: usize = ERROR_BIT | 26;

/// Délai, en secondes, du chien de garde que le micrologiciel arme avant de
/// lancer une option de démarrage (spécification UEFI : 5 minutes), et que
/// le chargeur réarme avant de lancer un autre système.
pub const FIRMWARE_WATCHDOG_SECS: usize = 300;

/// Issue d'un `LoadImage`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LoadImage {
    /// Image chargée, prête à démarrer : succès ou avertissement (aucun bit
    /// d'erreur), la poignée existe.
    Loaded,
    /// `EFI_SECURITY_VIOLATION` : l'image est chargée et sa poignée créée,
    /// mais la politique de sécurité interdit de la démarrer ; il faut la
    /// décharger (`UnloadImage`).
    Refused,
    /// Toute autre erreur : aucune image chargée, aucune poignée.
    Failed,
}

/// Issue d'un `LoadImage` revenu avec `status`.
pub fn load_image_outcome(status: usize) -> LoadImage {
    if status & ERROR_BIT == 0 {
        LoadImage::Loaded
    } else if status == SECURITY_VIOLATION {
        LoadImage::Refused
    } else {
        LoadImage::Failed
    }
}

/// Services UEFI de lancement d'une image, injectés dans [`launch`].
pub trait ImageServices {
    /// Poignée d'une image chargée.
    type Image: Copy;
    /// `LoadImage` : code rendu et poignée éventuelle. Un échec avant
    /// l'appel (chemin introuvable) rend un code d'erreur sans poignée.
    fn load(&mut self) -> (usize, Option<Self::Image>);
    /// Donne ses options de chargement à `image` (non démarrée) ; faux en
    /// cas d'échec.
    fn set_load_options(&mut self, image: Self::Image) -> bool;
    /// `StartImage` (chien de garde armé pendant l'exécution). Le code
    /// rendu n'est pas transmis : il ne change rien à la suite.
    fn start(&mut self, image: Self::Image);
    /// `UnloadImage`.
    fn unload(&mut self, image: Self::Image);
}

/// Charge puis démarre une image par `services`.
///
/// - `LoadImage` réussi (ou avertissement) : options de chargement, puis
///   `StartImage`. Une fois `StartImage` appelé, l'image n'est jamais
///   déchargée : quel que soit le code rendu, même `SECURITY_VIOLATION`,
///   c'est l'image qui l'a rendu en quittant (EDK2 ne rend lui-même
///   `SECURITY_VIOLATION` que pour une image dont le `LoadImage` l'avait
///   rendu, jamais démarrée ici), et le micrologiciel a alors déjà déchargé
///   l'application. Si les options ne peuvent être données, l'image est
///   déchargée sans être démarrée.
/// - `LoadImage` refusé par la politique de sécurité : l'image chargée est
///   déchargée.
/// - Autre échec : rien à décharger.
pub fn launch<S: ImageServices>(services: &mut S) -> Launch {
    let (status, image) = services.load();
    match (load_image_outcome(status), image) {
        (LoadImage::Loaded, Some(image)) => {
            if !services.set_load_options(image) {
                services.unload(image);
                return Launch::NotStarted;
            }
            services.start(image);
            Launch::Returned
        }
        (LoadImage::Refused, Some(image)) => {
            services.unload(image);
            Launch::NotStarted
        }
        _ => Launch::NotStarted,
    }
}

/// Ligne (sans fin de ligne) que le chargeur écrit après le lancement de
/// l'entrée `label` : `boot: error: cannot start <label>` si elle n'a pas
/// démarré, `boot: <label> returned` si elle a rendu la main. La seule
/// définition de ces textes : le chargeur l'écrit, `xtask` l'attend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaunchOutcome<'a> {
    pub launch: Launch,
    pub label: &'a str,
}

impl fmt::Display for LaunchOutcome<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.launch {
            Launch::NotStarted => write!(f, "boot: error: cannot start {}", self.label),
            Launch::Returned => write!(f, "boot: {} returned", self.label),
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::string::{String, ToString};
    use std::vec::Vec;

    fn line(launch: Launch) -> String {
        LaunchOutcome {
            launch,
            label: "Silex test OS",
        }
        .to_string()
    }

    #[test]
    fn a_failed_launch_is_an_error() {
        assert_eq!(
            line(Launch::NotStarted),
            "boot: error: cannot start Silex test OS"
        );
    }

    #[test]
    fn an_image_that_returned_is_not_an_error() {
        assert_eq!(line(Launch::Returned), "boot: Silex test OS returned");
    }

    /// Appel enregistré par [`Fake`].
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum Call {
        Load,
        SetOptions(u8),
        Start(u8),
        Unload(u8),
    }

    /// Services simulés : codes rendus imposés, appels enregistrés.
    struct Fake {
        load: (usize, Option<u8>),
        options_ok: bool,
        calls: Vec<Call>,
    }

    impl Fake {
        fn new(load: (usize, Option<u8>)) -> Self {
            Self {
                load,
                options_ok: true,
                calls: Vec::new(),
            }
        }
    }

    impl ImageServices for Fake {
        type Image = u8;
        fn load(&mut self) -> (usize, Option<u8>) {
            self.calls.push(Call::Load);
            self.load
        }
        fn set_load_options(&mut self, image: u8) -> bool {
            self.calls.push(Call::SetOptions(image));
            self.options_ok
        }
        fn start(&mut self, image: u8) {
            self.calls.push(Call::Start(image));
        }
        fn unload(&mut self, image: u8) {
            self.calls.push(Call::Unload(image));
        }
    }

    const STARTED: [Call; 3] = [Call::Load, Call::SetOptions(7), Call::Start(7)];

    #[test]
    fn a_started_image_is_a_return_and_is_never_unloaded() {
        // Quel que soit le code de `StartImage`, même SECURITY_VIOLATION
        // rendu par l'image en quittant : elle a tourné, le micrologiciel
        // l'a déjà déchargée.
        let mut fake = Fake::new((0, Some(7)));
        assert_eq!(launch(&mut fake), Launch::Returned);
        assert_eq!(fake.calls, STARTED);
    }

    #[test]
    fn a_load_warning_is_a_loaded_image_that_is_started() {
        // EFI_WARN_UNKNOWN_GLYPH (1), EFI_WARN_DELETE_FAILURE (2) : pas
        // d'erreur, la poignée existe ; la traiter comme un échec la
        // laisserait chargée.
        for warning in [1, 2, 4] {
            assert_eq!(load_image_outcome(warning), LoadImage::Loaded);
            let mut fake = Fake::new((warning, Some(7)));
            assert_eq!(launch(&mut fake), Launch::Returned, "{warning:#x}");
            assert_eq!(fake.calls, STARTED, "{warning:#x}");
        }
    }

    #[test]
    fn a_load_refused_by_security_policy_is_unloaded_and_never_started() {
        assert_eq!(load_image_outcome(SECURITY_VIOLATION), LoadImage::Refused);
        let mut fake = Fake::new((SECURITY_VIOLATION, Some(7)));
        assert_eq!(launch(&mut fake), Launch::NotStarted);
        assert_eq!(fake.calls, [Call::Load, Call::Unload(7)]);
    }

    #[test]
    fn a_security_refusal_without_a_handle_leaves_nothing_to_unload() {
        // `(Refused, None)` : le code dit « chargée puis refusée » mais le
        // service n'a pas rendu de poignée ; rien à décharger, rien à démarrer.
        let mut fake = Fake::new((SECURITY_VIOLATION, None));
        assert_eq!(launch(&mut fake), Launch::NotStarted);
        assert_eq!(fake.calls, [Call::Load]);
    }

    #[test]
    fn a_failed_load_leaves_nothing_to_unload() {
        // NOT_FOUND, ACCESS_DENIED, LOAD_ERROR, UNSUPPORTED : pas d'image.
        for status in [ERROR_BIT | 14, ERROR_BIT | 15, ERROR_BIT | 1, ERROR_BIT | 3] {
            assert_eq!(load_image_outcome(status), LoadImage::Failed, "{status:#x}");
            let mut fake = Fake::new((status, None));
            assert_eq!(launch(&mut fake), Launch::NotStarted, "{status:#x}");
            assert_eq!(fake.calls, [Call::Load], "{status:#x}");
        }
    }

    #[test]
    fn a_success_without_a_handle_is_not_started() {
        let mut fake = Fake::new((0, None));
        assert_eq!(launch(&mut fake), Launch::NotStarted);
        assert_eq!(fake.calls, [Call::Load]);
    }

    #[test]
    fn an_image_whose_options_cannot_be_set_is_unloaded_without_starting() {
        let mut fake = Fake::new((0, Some(7)));
        fake.options_ok = false;
        assert_eq!(launch(&mut fake), Launch::NotStarted);
        assert_eq!(
            fake.calls,
            [Call::Load, Call::SetOptions(7), Call::Unload(7)]
        );
    }

    #[test]
    fn the_console_is_reset_after_an_image_that_ran() {
        // Une image qui a tourné a pu changer couleurs, mode, curseur ;
        // une image jamais démarrée n'a rien touché (et l'écran garde ce
        // qu'il montrait).
        assert!(Launch::Returned.resets_console());
        assert!(!Launch::NotStarted.resets_console());
    }

    #[test]
    fn security_violation_is_the_uefi_code_26_with_the_error_bit() {
        assert_eq!(SECURITY_VIOLATION as u64, 0x8000_0000_0000_001A);
    }
}
