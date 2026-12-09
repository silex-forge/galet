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
/// `EFI_NOT_FOUND`.
pub const NOT_FOUND: usize = ERROR_BIT | 14;

/// `LoadImage` essayé sur chaque candidat de `candidates`, dans l'ordre,
/// par `load` (code rendu, poignée éventuelle) : le premier dont le
/// chargement n'est pas un échec ([`LoadImage::Failed`]) gagne, et les
/// suivants ne sont pas essayés ; une image refusée par la politique de
/// sécurité arrête aussi la recherche (elle est à décharger). Aucun : le
/// code du dernier échec, ou [`NOT_FOUND`] sans candidat.
pub fn load_from_first<C, I>(
    candidates: impl IntoIterator<Item = C>,
    mut load: impl FnMut(C) -> (usize, Option<I>),
) -> (usize, Option<I>) {
    let mut last = NOT_FOUND;
    for candidate in candidates {
        let (status, image) = load(candidate);
        if load_image_outcome(status) != LoadImage::Failed {
            return (status, image);
        }
        last = status;
    }
    (last, None)
}

/// `LoadImage` par `load` ; en cas d'échec ([`LoadImage::Failed`]), tous
/// les contrôleurs sont connectés une fois (`connect_all`) et `load` est
/// essayé une seconde fois, dont le résultat est rendu. Avec un démarrage
/// « rapide », le micrologiciel ne connecte que le périphérique de
/// démarrage : le disque d'une entrée au chemin complet, ou le volume du
/// fichier d'une entrée réduite au fichier, n'a peut-être pas encore de
/// pilote (EDK2 connecte, lui, avant de charger ses propres entrées). Une
/// image chargée, ou refusée par la politique de sécurité (poignée à
/// décharger), est rendue aussitôt.
pub fn load_connecting_once<I>(
    mut load: impl FnMut() -> (usize, Option<I>),
    connect_all: impl FnOnce(),
) -> (usize, Option<I>) {
    let first = load();
    if load_image_outcome(first.0) != LoadImage::Failed {
        return first;
    }
    connect_all();
    load()
}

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
    /// Donne à `image` (non démarrée) les options de chargement `options`,
    /// jamais vides ; faux en cas d'échec. Elles restent empruntées jusqu'au
    /// retour de [`launch`], donc pendant toute l'exécution de l'image.
    fn set_load_options(&mut self, image: Self::Image, options: &[u8]) -> bool;
    /// `StartImage` (chien de garde armé pendant l'exécution). Le code
    /// rendu n'est pas transmis : il ne change rien à la suite.
    fn start(&mut self, image: Self::Image);
    /// `UnloadImage`.
    fn unload(&mut self, image: Self::Image);
}

/// Charge puis démarre une image par `services`.
///
/// - `LoadImage` réussi (ou avertissement) : options de chargement
///   `options` (les données optionnelles de l'entrée ; vides, aucune n'est
///   donnée), puis `StartImage`. Une fois `StartImage` appelé, l'image n'est jamais
///   déchargée : quel que soit le code rendu, même `SECURITY_VIOLATION`,
///   c'est l'image qui l'a rendu en quittant (EDK2 ne rend lui-même
///   `SECURITY_VIOLATION` que pour une image dont le `LoadImage` l'avait
///   rendu, jamais démarrée ici), et le micrologiciel a alors déjà déchargé
///   l'application. Si les options ne peuvent être données, l'image est
///   déchargée sans être démarrée.
/// - `LoadImage` refusé par la politique de sécurité : l'image chargée est
///   déchargée.
/// - Autre échec : rien à décharger.
pub fn launch<S: ImageServices>(services: &mut S, options: &[u8]) -> Launch {
    let (status, image) = services.load();
    match (load_image_outcome(status), image) {
        (LoadImage::Loaded, Some(image)) => {
            // Sans données optionnelles, aucune option à donner : l'image
            // garde celles du micrologiciel.
            if !options.is_empty() && !services.set_load_options(image, options) {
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
        options: Vec<u8>,
        calls: Vec<Call>,
    }

    impl Fake {
        fn new(load: (usize, Option<u8>)) -> Self {
            Self {
                load,
                options_ok: true,
                options: Vec::new(),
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
        fn set_load_options(&mut self, image: u8, options: &[u8]) -> bool {
            self.calls.push(Call::SetOptions(image));
            self.options = options.to_vec();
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
    /// Données optionnelles d'une entrée : les options de chargement.
    const OPTIONS: &[u8] = b"basalte-testos";

    #[test]
    fn the_first_volume_whose_load_does_not_fail_wins() {
        // Volumes 1 et 2 sans le fichier, 3 l'a ; 4 n'est pas essayé.
        let mut tried = Vec::new();
        let found = load_from_first([1u8, 2, 3, 4], |volume| {
            tried.push(volume);
            if volume == 3 {
                (0, Some(volume))
            } else {
                (NOT_FOUND, None)
            }
        });
        assert_eq!(found, (0, Some(3)));
        assert_eq!(tried, [1, 2, 3]);
    }

    #[test]
    fn a_security_refusal_stops_the_search_and_keeps_its_handle() {
        let mut tried = Vec::new();
        let found = load_from_first([1u8, 2], |volume| {
            tried.push(volume);
            (SECURITY_VIOLATION, Some(volume))
        });
        assert_eq!(found, (SECURITY_VIOLATION, Some(1)));
        assert_eq!(tried, [1]);
    }

    #[test]
    fn without_a_loadable_volume_the_last_failure_is_returned() {
        const LOAD_ERROR: usize = ERROR_BIT | 1;
        let codes = [NOT_FOUND, LOAD_ERROR];
        assert_eq!(
            load_from_first(0..2, |volume: usize| (codes[volume], None::<u8>)),
            (LOAD_ERROR, None)
        );
        assert_eq!(
            load_from_first(0..0, |_: usize| (0, Some(1u8))),
            (NOT_FOUND, None)
        );
    }

    /// Appels enregistrés par `load_connecting_once` : chargement (avec le
    /// code rendu) ou connexion de tous les contrôleurs.
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum Step {
        Load(usize),
        ConnectAll,
    }

    /// Lance `load_connecting_once` avec des chargements aux résultats
    /// imposés, dans l'ordre ; rend son résultat et les appels.
    fn connecting(results: &[(usize, Option<u8>)]) -> ((usize, Option<u8>), Vec<Step>) {
        let steps = core::cell::RefCell::new(Vec::new());
        let mut next = results.iter().copied();
        let found = load_connecting_once(
            || {
                let result = next.next().expect("chargement de trop");
                steps.borrow_mut().push(Step::Load(result.0));
                result
            },
            || steps.borrow_mut().push(Step::ConnectAll),
        );
        (found, steps.into_inner())
    }

    #[test]
    fn an_image_loaded_at_once_connects_nothing() {
        assert_eq!(
            connecting(&[(0, Some(7))]),
            ((0, Some(7)), std::vec![Step::Load(0)])
        );
        // Refusée par la politique de sécurité : chargée, rien à chercher.
        assert_eq!(
            connecting(&[(SECURITY_VIOLATION, Some(7))]),
            (
                (SECURITY_VIOLATION, Some(7)),
                std::vec![Step::Load(SECURITY_VIOLATION)]
            )
        );
    }

    #[test]
    fn a_failed_load_connects_every_controller_once_then_loads_again() {
        // Démarrage rapide : le contrôleur du disque n'était pas connecté.
        assert_eq!(
            connecting(&[(NOT_FOUND, None), (0, Some(7))]),
            (
                (0, Some(7)),
                std::vec![Step::Load(NOT_FOUND), Step::ConnectAll, Step::Load(0)]
            )
        );
        // Toujours introuvable : un seul nouvel essai, son code est rendu.
        const LOAD_ERROR: usize = ERROR_BIT | 1;
        assert_eq!(
            connecting(&[(NOT_FOUND, None), (LOAD_ERROR, None)]),
            (
                (LOAD_ERROR, None),
                std::vec![
                    Step::Load(NOT_FOUND),
                    Step::ConnectAll,
                    Step::Load(LOAD_ERROR)
                ]
            )
        );
    }

    #[test]
    fn the_optional_data_become_the_load_options() {
        let mut fake = Fake::new((0, Some(7)));
        assert_eq!(launch(&mut fake, OPTIONS), Launch::Returned);
        assert_eq!(fake.options, OPTIONS);
    }

    #[test]
    fn an_entry_without_optional_data_sets_no_load_options() {
        // Rien à donner : les options restent celles du micrologiciel
        // (aucune), et l'image est démarrée.
        let mut fake = Fake::new((0, Some(7)));
        fake.options_ok = false;
        assert_eq!(launch(&mut fake, &[]), Launch::Returned);
        assert_eq!(fake.calls, [Call::Load, Call::Start(7)]);
    }

    #[test]
    fn a_started_image_is_a_return_and_is_never_unloaded() {
        // Quel que soit le code de `StartImage`, même SECURITY_VIOLATION
        // rendu par l'image en quittant : elle a tourné, le micrologiciel
        // l'a déjà déchargée.
        let mut fake = Fake::new((0, Some(7)));
        assert_eq!(launch(&mut fake, OPTIONS), Launch::Returned);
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
            assert_eq!(launch(&mut fake, OPTIONS), Launch::Returned, "{warning:#x}");
            assert_eq!(fake.calls, STARTED, "{warning:#x}");
        }
    }

    #[test]
    fn a_load_refused_by_security_policy_is_unloaded_and_never_started() {
        assert_eq!(load_image_outcome(SECURITY_VIOLATION), LoadImage::Refused);
        let mut fake = Fake::new((SECURITY_VIOLATION, Some(7)));
        assert_eq!(launch(&mut fake, OPTIONS), Launch::NotStarted);
        assert_eq!(fake.calls, [Call::Load, Call::Unload(7)]);
    }

    #[test]
    fn a_security_refusal_without_a_handle_leaves_nothing_to_unload() {
        // `(Refused, None)` : le code dit « chargée puis refusée » mais le
        // service n'a pas rendu de poignée ; rien à décharger, rien à démarrer.
        let mut fake = Fake::new((SECURITY_VIOLATION, None));
        assert_eq!(launch(&mut fake, OPTIONS), Launch::NotStarted);
        assert_eq!(fake.calls, [Call::Load]);
    }

    #[test]
    fn a_failed_load_leaves_nothing_to_unload() {
        // NOT_FOUND, ACCESS_DENIED, LOAD_ERROR, UNSUPPORTED : pas d'image.
        for status in [ERROR_BIT | 14, ERROR_BIT | 15, ERROR_BIT | 1, ERROR_BIT | 3] {
            assert_eq!(load_image_outcome(status), LoadImage::Failed, "{status:#x}");
            let mut fake = Fake::new((status, None));
            assert_eq!(
                launch(&mut fake, OPTIONS),
                Launch::NotStarted,
                "{status:#x}"
            );
            assert_eq!(fake.calls, [Call::Load], "{status:#x}");
        }
    }

    #[test]
    fn a_success_without_a_handle_is_not_started() {
        let mut fake = Fake::new((0, None));
        assert_eq!(launch(&mut fake, OPTIONS), Launch::NotStarted);
        assert_eq!(fake.calls, [Call::Load]);
    }

    #[test]
    fn an_image_whose_options_cannot_be_set_is_unloaded_without_starting() {
        let mut fake = Fake::new((0, Some(7)));
        fake.options_ok = false;
        assert_eq!(launch(&mut fake, OPTIONS), Launch::NotStarted);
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
