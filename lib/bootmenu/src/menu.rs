//! Machine à états du menu de démarrage.

/// Durée d'un tick, en millisecondes.
pub const TICK_MS: u64 = 100;
/// Délai avant le démarrage automatique : 3 s.
pub const MENU_TIMEOUT_TICKS: u32 = 30;
/// Nombre maximal d'entrées : une touche chiffre par entrée.
pub const MAX_ENTRIES: usize = 9;
/// Nombre maximal d'autres systèmes affichés : la première entrée est
/// réservée à Silex, la dernière à son démarrage de diagnostic.
pub const MAX_OTHER_ENTRIES: usize = MAX_ENTRIES - 2;
/// Libellé de la dernière entrée dans le menu texte (ASCII, comme toute
/// la console) : Silex démarré avec le drapeau de diagnostic.
pub const DIAGNOSTIC_LABEL: &str = "Silex - diagnostic";

/// Ce que désigne une entrée du menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// Silex, démarrage ordinaire.
    Silex,
    /// L'autre système d'indice donné (0 : le premier proposé).
    Other(usize),
    /// Silex, démarrage de diagnostic.
    Diagnostic,
}

/// Nombre d'entrées d'un menu qui propose `others` autres systèmes :
/// Silex, eux, puis le diagnostic.
pub const fn entry_count(others: usize) -> usize {
    others.saturating_add(2)
}

/// Ce que désigne l'entrée `index` d'un menu de `others` autres systèmes :
/// Silex d'abord, les autres systèmes ensuite, le diagnostic en dernier.
/// Un indice hors du menu désigne Silex, démarrage ordinaire.
pub const fn choice(index: usize, others: usize) -> Choice {
    if index == 0 || index > others.saturating_add(1) {
        Choice::Silex
    } else if index <= others {
        Choice::Other(index - 1)
    } else {
        Choice::Diagnostic
    }
}

/// Touche reconnue par le menu.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Up,
    Down,
    Enter,
    /// Touche chiffre `1..=9`.
    Digit(u8),
    Other,
}

/// Touche UEFI brute (`EFI_INPUT_KEY`) : code de balayage et caractère
/// UCS-2, nul pour l'un ou l'autre.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RawKey {
    pub scan_code: u16,
    pub unicode: u16,
}

impl RawKey {
    /// La même touche pour le menu texte ([`key_from_uefi`]).
    pub fn key(self) -> Key {
        key_from_uefi(self.unicode, self.scan_code)
    }
}

impl Event<RawKey> {
    /// Le même événement pour le menu texte.
    pub fn text(self) -> Event {
        match self {
            Self::Key(raw) => Event::Key(raw.key()),
            Self::Tick => Event::Tick,
        }
    }
}

/// Code de balayage UEFI « flèche haut ».
const SCAN_UP: u16 = 0x01;
/// Code de balayage UEFI « flèche bas ».
const SCAN_DOWN: u16 = 0x02;

/// Traduit une touche UEFI (`EFI_INPUT_KEY` : caractère UTF-16 et code de
/// balayage, ce dernier nul pour une touche imprimable) en [`Key`].
pub fn key_from_uefi(unicode: u16, scan_code: u16) -> Key {
    match (scan_code, unicode) {
        (SCAN_UP, _) => Key::Up,
        (SCAN_DOWN, _) => Key::Down,
        (0, 0x0D | 0x0A) => Key::Enter,
        (0, digit) if (u16::from(b'1')..=u16::from(b'9')).contains(&digit) => {
            // `digit - '0'` est dans `1..=9` : la conversion ne peut échouer.
            u8::try_from(digit - u16::from(b'0')).map_or(Key::Other, Key::Digit)
        }
        _ => Key::Other,
    }
}

/// Événement injecté dans le menu : une touche (du menu texte, [`Key`],
/// ou brute, [`RawKey`], pour le menu graphique) ou un tick.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Event<K = Key> {
    Key(K),
    /// Écoulement de [`TICK_MS`] millisecondes.
    Tick,
}

/// Résultat du traitement d'un événement.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Outcome {
    Pending,
    /// Démarrer l'entrée d'indice donné (0 = Silex).
    Boot(usize),
}

/// Ce que le menu affiche : entrée sélectionnée et secondes restantes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MenuView {
    pub selected: usize,
    /// `None` une fois le compte à rebours arrêté.
    pub seconds_left: Option<u32>,
}

/// Ce qu'il faut réécrire pour que l'écran montre la nouvelle vue.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Redraw {
    /// Rien n'a changé.
    Nothing,
    /// Seule la seconde a changé : la ligne du compte à rebours suffit.
    Countdown,
    /// Premier affichage, autre sélection ou compte à rebours arrêté : le
    /// menu entier (lignes simples, sans séquence d'échappement).
    Full,
}

/// Réaffichage nécessaire pour passer de `shown` (`None` : rien d'affiché)
/// à `now`.
pub fn redraw(shown: Option<MenuView>, now: MenuView) -> Redraw {
    match shown {
        None => Redraw::Full,
        Some(shown) if shown == now => Redraw::Nothing,
        Some(shown) if shown.selected == now.selected && now.seconds_left.is_some() => {
            Redraw::Countdown
        }
        Some(_) => Redraw::Full,
    }
}

/// Vrai si les touches en attente doivent être jetées avant d'afficher le
/// menu, `shown` étant ce qui en est déjà affiché (`None` : rien) : avant
/// le premier affichage d'un menu, neuf ou revenu après un lancement. Une
/// touche frappée avant que le menu ne soit visible (pendant le démarrage
/// du micrologiciel, ou dans l'autre système) ne doit rien lancer ni
/// arrêter le compte à rebours.
pub fn discards_pending_keys(shown: Option<MenuView>) -> bool {
    shown.is_none()
}

/// État du menu : entrée sélectionnée et compte à rebours éventuel.
#[derive(Clone, Copy, Debug)]
pub struct Menu {
    entries: usize,
    selected: usize,
    ticks_left: Option<u32>,
}

impl Menu {
    /// Menu de `entries` entrées (bornées à `1..=MAX_ENTRIES`), l'entrée 0
    /// (Silex) étant sélectionnée, avec un compte à rebours de
    /// `timeout_ticks` ticks.
    pub fn new(entries: usize, timeout_ticks: u32) -> Self {
        Self {
            entries: entries.clamp(1, MAX_ENTRIES),
            selected: 0,
            ticks_left: Some(timeout_ticks),
        }
    }

    /// Menu de `entries` entrées affiché à nouveau après le lancement de
    /// l'entrée `tried` (échoué, ou revenu) : sans compte à rebours, il
    /// n'attend plus qu'une touche, et la sélection reste sur `tried`
    /// (bornée aux entrées) ; `Entrée` relance donc cette entrée.
    pub fn after_launch(entries: usize, tried: usize) -> Self {
        let menu = Self::new(entries, 0);
        Self {
            selected: tried.min(menu.entries - 1),
            ticks_left: None,
            ..menu
        }
    }

    /// Indice de l'entrée sélectionnée.
    pub fn selected(&self) -> usize {
        self.selected
    }

    /// Secondes restantes, arrondies au supérieur ; `None` une fois le compte
    /// à rebours arrêté.
    pub fn seconds_left(&self) -> Option<u32> {
        self.ticks_left.map(|ticks| {
            let seconds = (u64::from(ticks) * TICK_MS).div_ceil(1000);
            u32::try_from(seconds).unwrap_or(u32::MAX)
        })
    }

    /// Ce que le menu affiche maintenant.
    pub fn view(&self) -> MenuView {
        MenuView {
            selected: self.selected,
            seconds_left: self.seconds_left(),
        }
    }

    /// Applique un événement.
    pub fn handle(&mut self, event: Event) -> Outcome {
        match event {
            Event::Tick => self.tick(),
            Event::Key(key) => {
                self.ticks_left = None;
                self.key(key)
            }
        }
    }

    fn tick(&mut self) -> Outcome {
        let Some(ticks) = self.ticks_left else {
            return Outcome::Pending;
        };
        let remaining = ticks.saturating_sub(1);
        self.ticks_left = Some(remaining);
        if remaining == 0 {
            Outcome::Boot(self.selected)
        } else {
            Outcome::Pending
        }
    }

    fn key(&mut self, key: Key) -> Outcome {
        match key {
            Key::Enter => return Outcome::Boot(self.selected),
            Key::Digit(d) if (1..=self.entries).contains(&usize::from(d)) => {
                return Outcome::Boot(usize::from(d) - 1);
            }
            Key::Up => self.selected = self.selected.saturating_sub(1),
            Key::Down if self.selected + 1 < self.entries => self.selected += 1,
            _ => {}
        }
        Outcome::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Audit 4.1.8 : aucun nombre d'entrées ne fait déborder le compte.
    #[test]
    fn counts_never_overflow() {
        assert_eq!(entry_count(usize::MAX), usize::MAX);
        assert_eq!(
            choice(usize::MAX, usize::MAX),
            Choice::Other(usize::MAX - 1)
        );
        assert_eq!(
            choice(usize::MAX - 1, usize::MAX - 1),
            Choice::Other(usize::MAX - 2)
        );
    }

    #[test]
    fn the_first_entry_is_silex_the_last_its_diagnostic_the_others_between() {
        assert_eq!(entry_count(0), 2);
        assert_eq!(choice(0, 0), Choice::Silex);
        assert_eq!(choice(1, 0), Choice::Diagnostic);
        assert_eq!(choice(2, 0), Choice::Silex);
        assert_eq!(entry_count(3), 5);
        assert_eq!(choice(0, 3), Choice::Silex);
        assert_eq!(choice(1, 3), Choice::Other(0));
        assert_eq!(choice(3, 3), Choice::Other(2));
        assert_eq!(choice(4, 3), Choice::Diagnostic);
        assert_eq!(choice(5, 3), Choice::Silex);
        // Tout tient sur les touches 1 à 9.
        assert_eq!(entry_count(MAX_OTHER_ENTRIES), MAX_ENTRIES);
    }

    fn key(k: Key) -> Event {
        Event::Key(k)
    }

    #[test]
    fn a_raw_key_is_the_same_key_for_the_text_menu() {
        let raw = |scan_code, unicode| RawKey { scan_code, unicode };
        assert_eq!(raw(0x01, 0).key(), Key::Up);
        assert_eq!(raw(0, u16::from(b'3')).key(), Key::Digit(3));
        assert_eq!(Event::Key(raw(0x02, 0)).text(), Event::Key(Key::Down));
        assert_eq!(Event::<RawKey>::Tick.text(), Event::Tick);
    }

    #[test]
    fn timeout_boots_the_default_entry() {
        let mut m = Menu::new(3, 30);
        for _ in 0..29 {
            assert_eq!(m.handle(Event::Tick), Outcome::Pending);
        }
        assert_eq!(m.handle(Event::Tick), Outcome::Boot(0));
    }

    #[test]
    fn zero_timeout_boots_on_the_first_tick() {
        let mut m = Menu::new(3, 0);
        assert_eq!(m.handle(Event::Tick), Outcome::Boot(0));
    }

    #[test]
    fn seconds_left_rounds_up() {
        let mut m = Menu::new(3, MENU_TIMEOUT_TICKS);
        assert_eq!(m.seconds_left(), Some(3));
        m.handle(Event::Tick);
        assert_eq!(m.seconds_left(), Some(3));
        for _ in 0..9 {
            m.handle(Event::Tick);
        }
        assert_eq!(m.seconds_left(), Some(2));
        for _ in 0..19 {
            m.handle(Event::Tick);
        }
        assert_eq!(m.seconds_left(), Some(1));
    }

    #[test]
    fn any_key_stops_the_countdown() {
        let mut m = Menu::new(3, 30);
        assert_eq!(m.handle(key(Key::Other)), Outcome::Pending);
        for _ in 0..100 {
            assert_eq!(m.handle(Event::Tick), Outcome::Pending);
        }
        assert_eq!(m.seconds_left(), None);
    }

    #[test]
    fn digit_boots_that_entry() {
        let mut m = Menu::new(3, 30);
        assert_eq!(m.handle(key(Key::Digit(2))), Outcome::Boot(1));
    }

    #[test]
    fn digit_out_of_range_is_ignored() {
        let mut m = Menu::new(3, 30);
        assert_eq!(m.handle(key(Key::Digit(0))), Outcome::Pending);
        assert_eq!(m.handle(key(Key::Digit(4))), Outcome::Pending);
        assert_eq!(m.selected(), 0);
    }

    #[test]
    fn arrows_move_within_bounds_then_enter_boots() {
        let mut m = Menu::new(3, 30);
        m.handle(key(Key::Up));
        assert_eq!(m.selected(), 0);
        m.handle(key(Key::Down));
        m.handle(key(Key::Down));
        m.handle(key(Key::Down));
        assert_eq!(m.selected(), 2);
        m.handle(key(Key::Up));
        assert_eq!(m.selected(), 1);
        assert_eq!(m.handle(key(Key::Enter)), Outcome::Boot(1));
    }

    #[test]
    fn an_ignored_key_still_stops_the_countdown() {
        for ignored in [Key::Digit(0), Key::Digit(4), Key::Digit(200)] {
            let mut m = Menu::new(3, 30);
            assert_eq!(m.handle(key(ignored)), Outcome::Pending);
            assert_eq!(m.seconds_left(), None);
            for _ in 0..100 {
                assert_eq!(m.handle(Event::Tick), Outcome::Pending);
            }
        }
    }

    #[test]
    fn a_menu_after_a_launch_never_boots_by_itself() {
        let mut m = Menu::after_launch(2, 1);
        assert_eq!(m.seconds_left(), None);
        for _ in 0..1000 {
            assert_eq!(m.handle(Event::Tick), Outcome::Pending);
        }
        assert_eq!(m.handle(key(Key::Digit(2))), Outcome::Boot(1));
    }

    #[test]
    fn after_a_launch_the_tried_entry_stays_selected_and_enter_retries_it() {
        let mut m = Menu::after_launch(3, 2);
        assert_eq!(m.selected(), 2);
        assert_eq!(m.seconds_left(), None);
        for _ in 0..1000 {
            assert_eq!(m.handle(Event::Tick), Outcome::Pending);
        }
        assert_eq!(m.handle(key(Key::Enter)), Outcome::Boot(2));
    }

    #[test]
    fn after_a_launch_the_selection_stays_within_the_entries() {
        let m = Menu::after_launch(3, 7);
        assert_eq!(m.selected(), 2);
        let m = Menu::after_launch(50, 20);
        assert_eq!(m.selected(), MAX_ENTRIES - 1);
    }

    #[test]
    fn uefi_digits_become_digit_keys() {
        for d in 1..=9u8 {
            assert_eq!(key_from_uefi(u16::from(b'0' + d), 0), Key::Digit(d));
        }
        assert_eq!(key_from_uefi(u16::from(b'0'), 0), Key::Other);
    }

    #[test]
    fn uefi_carriage_return_and_line_feed_are_enter() {
        assert_eq!(key_from_uefi(0x0D, 0), Key::Enter);
        assert_eq!(key_from_uefi(0x0A, 0), Key::Enter);
    }

    #[test]
    fn uefi_arrow_scan_codes_move_the_selection() {
        assert_eq!(key_from_uefi(0, 0x01), Key::Up);
        assert_eq!(key_from_uefi(0, 0x02), Key::Down);
    }

    #[test]
    fn other_uefi_keys_are_other() {
        for (unicode, scan) in [(u16::from(b'a'), 0), (0, 0x17), (0, 0), (0x00E9, 0)] {
            assert_eq!(key_from_uefi(unicode, scan), Key::Other);
        }
    }

    #[test]
    fn other_entries_leave_a_digit_for_silex_and_one_for_its_diagnostic() {
        assert_eq!(MAX_OTHER_ENTRIES, MAX_ENTRIES - 2);
        let mut m = Menu::new(entry_count(MAX_OTHER_ENTRIES), 30);
        assert_eq!(
            m.handle(key(Key::Digit(MAX_ENTRIES as u8))),
            Outcome::Boot(MAX_OTHER_ENTRIES + 1)
        );
        assert_eq!(
            choice(MAX_OTHER_ENTRIES + 1, MAX_OTHER_ENTRIES),
            Choice::Diagnostic
        );
    }

    #[test]
    fn view_is_the_selection_and_the_seconds_left() {
        let mut m = Menu::new(3, 30);
        assert_eq!(
            m.view(),
            MenuView {
                selected: 0,
                seconds_left: Some(3)
            }
        );
        m.handle(key(Key::Down));
        assert_eq!(
            m.view(),
            MenuView {
                selected: 1,
                seconds_left: None
            }
        );
    }

    fn view(selected: usize, seconds_left: Option<u32>) -> MenuView {
        MenuView {
            selected,
            seconds_left,
        }
    }

    #[test]
    fn the_first_draw_is_the_whole_menu() {
        assert_eq!(redraw(None, view(0, Some(3))), Redraw::Full);
    }

    #[test]
    fn an_unchanged_view_draws_nothing() {
        assert_eq!(
            redraw(Some(view(0, Some(3))), view(0, Some(3))),
            Redraw::Nothing
        );
        assert_eq!(redraw(Some(view(1, None)), view(1, None)), Redraw::Nothing);
    }

    #[test]
    fn a_new_second_redraws_only_the_countdown_line() {
        assert_eq!(
            redraw(Some(view(0, Some(3))), view(0, Some(2))),
            Redraw::Countdown
        );
    }

    #[test]
    fn a_new_selection_redraws_the_whole_menu() {
        assert_eq!(redraw(Some(view(0, None)), view(1, None)), Redraw::Full);
        assert_eq!(redraw(Some(view(0, Some(3))), view(1, None)), Redraw::Full);
    }

    #[test]
    fn a_stopped_countdown_redraws_the_menu_without_its_line() {
        assert_eq!(redraw(Some(view(0, Some(2))), view(0, None)), Redraw::Full);
    }

    #[test]
    fn pending_keys_are_discarded_before_each_first_draw_of_a_menu() {
        // Premier affichage d'un menu neuf, ou du menu revenu après un
        // lancement : rien d'affiché encore. Une touche frappée avant (au
        // démarrage du micrologiciel, pendant l'autre système) ne compte
        // pas.
        assert!(discards_pending_keys(None));
        // Menu déjà affiché : chaque touche lue est une réponse au menu.
        for shown in [view(0, Some(3)), view(1, None)] {
            assert!(!discards_pending_keys(Some(shown)));
        }
    }

    #[test]
    fn entries_are_clamped_to_one_through_max() {
        let mut m = Menu::new(0, 30);
        m.handle(key(Key::Down));
        assert_eq!(m.selected(), 0);
        let mut m = Menu::new(50, 30);
        for _ in 0..20 {
            m.handle(key(Key::Down));
        }
        assert_eq!(m.selected(), MAX_ENTRIES - 1);
        assert_eq!(m.handle(key(Key::Digit(9))), Outcome::Boot(8));
    }
}
