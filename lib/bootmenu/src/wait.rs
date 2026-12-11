//! Attente d'un événement du menu : touche ou fin d'un tick. La boucle de
//! décision est ici ; l'attente, la lecture du clavier et l'état de la
//! minuterie sont injectés (UEFI dans le chargeur, simulés dans les tests).

use crate::menu::Event;
#[cfg(test)]
use crate::menu::Key;

/// Ce qui a réveillé l'attente.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Wake {
    /// L'événement clavier est signalé (une touche, ou rien à lire).
    Keyboard,
    /// La minuterie du tick a sonné.
    Timer,
}

/// Source des événements d'un tick, armée pour un seul tick.
pub trait TickSource {
    type Error;
    /// Touche telle que la source la rend : [`Key`] du menu texte, ou
    /// touche UEFI brute pour le menu graphique (`RawKey`).
    type Key;
    /// Attend que l'événement clavier soit signalé ou que la minuterie du
    /// tick sonne.
    fn wait(&mut self) -> Result<Wake, Self::Error>;
    /// Touche en attente, s'il y en a une.
    fn read_key(&mut self) -> Option<Self::Key>;
    /// Vrai si la minuterie du tick a sonné.
    fn timer_fired(&mut self) -> bool;
}

/// Prochain événement : une touche lisible, ou la fin du tick.
///
/// Un événement clavier sans touche à lire (parasite) ne termine pas le
/// tick : l'attente reprend, sur la même minuterie, jusqu'à son échéance.
/// Si la minuterie a déjà sonné, le tick est fini (sinon l'attente
/// reprendrait sans fin sur un événement clavier resté signalé).
pub fn wait_key_or_tick<S: TickSource>(source: &mut S) -> Result<Event<S::Key>, S::Error> {
    loop {
        match source.wait()? {
            Wake::Keyboard => {
                if let Some(key) = source.read_key() {
                    return Ok(Event::Key(key));
                }
                if source.timer_fired() {
                    return Ok(Event::Tick);
                }
            }
            Wake::Timer => return Ok(source.read_key().map_or(Event::Tick, Event::Key)),
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec::Vec;

    /// Source simulée : réveils et touches rendus dans l'ordre, minuterie
    /// sonnée ou non ; compte les attentes.
    struct Fake {
        wakes: Vec<Result<Wake, &'static str>>,
        keys: Vec<Option<Key>>,
        fired: bool,
        waits: usize,
    }

    impl Fake {
        fn new(wakes: &[Result<Wake, &'static str>], keys: &[Option<Key>], fired: bool) -> Self {
            Self {
                wakes: wakes.iter().rev().copied().collect(),
                keys: keys.iter().rev().copied().collect(),
                fired,
                waits: 0,
            }
        }
    }

    impl TickSource for Fake {
        type Error = &'static str;
        type Key = Key;
        fn wait(&mut self) -> Result<Wake, &'static str> {
            self.waits += 1;
            self.wakes.pop().expect("attente de trop")
        }
        fn read_key(&mut self) -> Option<Key> {
            self.keys.pop().flatten()
        }
        fn timer_fired(&mut self) -> bool {
            self.fired
        }
    }

    #[test]
    fn a_spurious_key_before_the_timer_keeps_waiting_for_the_tick() {
        let mut fake = Fake::new(&[Ok(Wake::Keyboard), Ok(Wake::Timer)], &[None, None], false);
        assert_eq!(wait_key_or_tick(&mut fake), Ok(Event::Tick));
        assert_eq!(fake.waits, 2);
    }

    #[test]
    fn a_spurious_key_then_a_real_key_gives_the_key() {
        let wakes = [Ok(Wake::Keyboard), Ok(Wake::Keyboard)];
        let mut fake = Fake::new(&wakes, &[None, Some(Key::Enter)], false);
        assert_eq!(wait_key_or_tick(&mut fake), Ok(Event::Key(Key::Enter)));
        assert_eq!(fake.waits, 2);
    }

    #[test]
    fn a_spurious_key_after_the_timer_fired_ends_the_tick() {
        let mut fake = Fake::new(&[Ok(Wake::Keyboard)], &[None], true);
        assert_eq!(wait_key_or_tick(&mut fake), Ok(Event::Tick));
        assert_eq!(fake.waits, 1);
    }

    #[test]
    fn a_readable_key_is_returned_at_once() {
        let mut fake = Fake::new(&[Ok(Wake::Keyboard)], &[Some(Key::Digit(2))], false);
        assert_eq!(wait_key_or_tick(&mut fake), Ok(Event::Key(Key::Digit(2))));
        assert_eq!(fake.waits, 1);
    }

    #[test]
    fn the_timer_ends_the_tick_unless_a_key_is_waiting() {
        let mut fake = Fake::new(&[Ok(Wake::Timer)], &[None], true);
        assert_eq!(wait_key_or_tick(&mut fake), Ok(Event::Tick));
        let mut fake = Fake::new(&[Ok(Wake::Timer)], &[Some(Key::Up)], true);
        assert_eq!(wait_key_or_tick(&mut fake), Ok(Event::Key(Key::Up)));
    }

    #[test]
    fn a_failed_wait_is_reported() {
        let mut fake = Fake::new(&[Ok(Wake::Keyboard), Err("panne")], &[None], false);
        assert_eq!(wait_key_or_tick(&mut fake), Err("panne"));
    }
}
