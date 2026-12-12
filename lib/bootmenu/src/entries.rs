//! Choix des entrées du menu parmi celles de `BootOrder` : limite du
//! nombre d'entrées affichées, entrées trop grandes signalées.

use core::fmt;

use crate::menu::MAX_OTHER_ENTRIES;

/// Taille maximale d'une variable `Boot####` lue par le chargeur : 4 Kio.
/// Une entrée plus grande n'est pas lue ; elle est signalée
/// ([`SkippedEntry`]).
pub const MAX_ENTRY_BYTES: usize = 4096;

/// Ce que la lecture d'une entrée `Boot####` en a appris.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EntryCheck {
    /// Un autre système, à proposer.
    Bootable,
    /// Illisible, mal formée, ou pas un autre système : ignorée sans
    /// message.
    Ignored,
    /// Plus grande que [`MAX_ENTRY_BYTES`] : non lue.
    TooLarge,
}

/// Lecture des entrées, injectée dans [`keep_entries`].
pub trait EntryStore {
    /// Lit `Boot<id>`. `Some(slot)` : dans l'emplacement `slot` du menu
    /// (`slot < MAX_OTHER_ENTRIES`), où elle reste si elle est
    /// [`EntryCheck::Bootable`] ; `None` : menu plein, seulement pour
    /// savoir si elle aurait été proposée.
    fn check(&mut self, id: u16, slot: Option<usize>) -> EntryCheck;
}

/// Entrées trop grandes nommées chacune sur sa ligne ; au-delà, elles sont
/// seulement comptées ([`MoreSkipped`]).
pub const MAX_SKIPPED_NAMED: usize = 8;

/// Entrées retenues par [`keep_entries`].
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct KeptEntries {
    /// Entrées proposées, dans les emplacements `0..shown`.
    pub shown: usize,
    /// Autres systèmes au-delà de [`MAX_OTHER_ENTRIES`] : non proposés.
    pub not_shown: usize,
    /// Identifiants des premières entrées trop grandes, dans l'ordre.
    skipped: [u16; MAX_SKIPPED_NAMED],
    /// Entrées trop grandes rencontrées, nommées ou non.
    skipped_count: usize,
}

impl KeptEntries {
    /// Entrées trop grandes à signaler, une ligne chacune, avec le menu :
    /// aucune s'il n'y a pas de menu (aucun autre système proposé), car
    /// une entrée non lue peut tout aussi bien être une application du
    /// micrologiciel ou une entrée inactive, et l'avertissement ne
    /// concernerait aucun menu visible.
    pub fn skipped_reports(&self) -> impl Iterator<Item = SkippedEntry> + '_ {
        let named = if self.shown == 0 {
            0
        } else {
            self.skipped_count.min(MAX_SKIPPED_NAMED)
        };
        self.skipped[..named].iter().map(|&id| SkippedEntry { id })
    }

    /// Entrées trop grandes au-delà des [`MAX_SKIPPED_NAMED`] nommées, à
    /// signaler sur une ligne après elles, avec le menu seulement.
    pub fn more_skipped(&self) -> Option<MoreSkipped> {
        let count = self.skipped_count.saturating_sub(MAX_SKIPPED_NAMED);
        (self.shown != 0 && count != 0).then_some(MoreSkipped { count })
    }

    fn skip(&mut self, id: u16) {
        if let Some(slot) = self.skipped.get_mut(self.skipped_count) {
            *slot = id;
        }
        self.skipped_count = self.skipped_count.saturating_add(1);
    }
}

/// Lit, dans l'ordre de `ids`, chaque entrée par `store`, et garde les
/// autres systèmes dans les emplacements du menu, [`MAX_OTHER_ENTRIES`]
/// au plus : les suivants sont seulement comptés. Une entrée trop grande,
/// où qu'elle soit, est retenue pour être signalée avec le menu
/// ([`KeptEntries::skipped_reports`]).
pub fn keep_entries<S: EntryStore>(
    ids: impl IntoIterator<Item = u16>,
    store: &mut S,
) -> KeptEntries {
    let mut kept = KeptEntries::default();
    for id in ids {
        let slot = (kept.shown < MAX_OTHER_ENTRIES).then_some(kept.shown);
        match (store.check(id, slot), slot) {
            (EntryCheck::Bootable, Some(_)) => kept.shown += 1,
            (EntryCheck::Bootable, None) => kept.not_shown += 1,
            (EntryCheck::TooLarge, _) => kept.skip(id),
            (EntryCheck::Ignored, _) => {}
        }
    }
    kept
}

/// Entrée trop grande, signalée sur sa ligne par le chargeur, juste avant
/// le menu : `boot: entry Boot#### skipped (too large)`. La seule
/// définition de ce texte : le chargeur l'écrit, `xtask` l'attend.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SkippedEntry {
    pub id: u16,
}

impl fmt::Display for SkippedEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "boot: entry Boot{:04X} skipped (too large)", self.id)
    }
}

/// Entrées trop grandes au-delà des [`MAX_SKIPPED_NAMED`] nommées :
/// `boot: <n> more entries skipped (too large)`, après leurs lignes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MoreSkipped {
    pub count: usize,
}

impl fmt::Display for MoreSkipped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "boot: {} more entries skipped (too large)", self.count)
    }
}

/// Ligne du menu qui annonce les autres systèmes non proposés :
/// `boot: <n> more entries not shown`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MoreEntries {
    pub count: usize,
}

impl fmt::Display for MoreEntries {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "boot: {} more entries not shown", self.count)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::string::ToString;
    use std::vec::Vec;

    /// Lectures simulées : verdict par identifiant, appels enregistrés.
    struct Fake {
        verdicts: Vec<(u16, EntryCheck)>,
        checks: Vec<(u16, Option<usize>)>,
    }

    impl Fake {
        fn new(verdicts: &[(u16, EntryCheck)]) -> Self {
            Self {
                verdicts: verdicts.to_vec(),
                checks: Vec::new(),
            }
        }

        fn run(&mut self) -> KeptEntries {
            let ids: Vec<u16> = self.verdicts.iter().map(|(id, _)| *id).collect();
            keep_entries(ids, self)
        }
    }

    impl EntryStore for Fake {
        fn check(&mut self, id: u16, slot: Option<usize>) -> EntryCheck {
            self.checks.push((id, slot));
            self.verdicts
                .iter()
                .find(|(known, _)| *known == id)
                .unwrap()
                .1
        }
    }

    use EntryCheck::{Bootable, Ignored, TooLarge};

    /// Identifiants des entrées trop grandes signalées avec le menu.
    fn reported(kept: &KeptEntries) -> Vec<u16> {
        kept.skipped_reports().map(|entry| entry.id).collect()
    }

    #[test]
    fn bootable_entries_fill_the_slots_in_order_ignored_ones_reuse_them() {
        let mut fake = Fake::new(&[(1, Bootable), (2, Ignored), (3, Bootable)]);
        let kept = fake.run();
        assert_eq!((kept.shown, kept.not_shown), (2, 0));
        assert_eq!(fake.checks, [(1, Some(0)), (2, Some(1)), (3, Some(1))]);
        assert!(reported(&kept).is_empty());
        assert_eq!(kept.more_skipped(), None);
    }

    #[test]
    fn entries_past_the_cap_are_counted_not_kept() {
        let ten: Vec<(u16, EntryCheck)> = (0..10).map(|id| (id, Bootable)).collect();
        let mut fake = Fake::new(&ten);
        let mut with_ignored = ten.clone();
        with_ignored.push((10, Ignored));
        let kept = fake.run();
        assert_eq!(
            (kept.shown, kept.not_shown),
            (MAX_OTHER_ENTRIES, 10 - MAX_OTHER_ENTRIES)
        );
        // Les huit premières dans leur emplacement, les autres sans.
        for (index, (id, slot)) in fake.checks.iter().enumerate() {
            assert_eq!(usize::from(*id), index);
            assert_eq!(*slot, (index < MAX_OTHER_ENTRIES).then_some(index));
        }
        // Une entrée ignorée au-delà ne compte pas.
        let mut fake = Fake::new(&with_ignored);
        assert_eq!(fake.run().not_shown, 10 - MAX_OTHER_ENTRIES);
    }

    #[test]
    fn too_large_entries_are_reported_with_the_menu_and_take_no_slot() {
        let mut verdicts: Vec<(u16, EntryCheck)> = (0..MAX_OTHER_ENTRIES as u16)
            .map(|id| (id, Bootable))
            .collect();
        verdicts.insert(1, (0x100, TooLarge));
        verdicts.push((0x101, TooLarge));
        verdicts.push((0x102, Bootable));
        let mut fake = Fake::new(&verdicts);
        let kept = fake.run();
        assert_eq!((kept.shown, kept.not_shown), (MAX_OTHER_ENTRIES, 1));
        assert_eq!(reported(&kept), [0x100, 0x101]);
        assert_eq!(kept.more_skipped(), None);
        assert_eq!(fake.checks[2], (1, Some(1)));
    }

    #[test]
    fn too_large_entries_are_not_reported_without_a_menu() {
        // Aucun autre système : pas de menu, donc aucune ligne sur une
        // entrée trop grande (peut-être une application du micrologiciel
        // ou une entrée inactive, que nul ne peut savoir sans la lire).
        let mut fake = Fake::new(&[(0x100, TooLarge), (2, Ignored), (0x101, TooLarge)]);
        let kept = fake.run();
        assert_eq!(kept.shown, 0);
        assert!(reported(&kept).is_empty());
        assert_eq!(kept.more_skipped(), None);
    }

    #[test]
    fn too_large_entries_beyond_the_named_ones_are_counted() {
        let mut verdicts: Vec<(u16, EntryCheck)> =
            (0..11).map(|id| (0x200 + id, TooLarge)).collect();
        verdicts.push((1, Bootable));
        let kept = Fake::new(&verdicts).run();
        let named: Vec<u16> = (0..MAX_SKIPPED_NAMED as u16).map(|id| 0x200 + id).collect();
        assert_eq!(reported(&kept), named);
        assert_eq!(
            kept.more_skipped(),
            Some(MoreSkipped {
                count: 11 - MAX_SKIPPED_NAMED
            })
        );
    }

    #[test]
    fn exactly_the_cap_leaves_nothing_unshown() {
        let full: Vec<(u16, EntryCheck)> = (0..MAX_OTHER_ENTRIES as u16)
            .map(|id| (id, Bootable))
            .collect();
        let kept = Fake::new(&full).run();
        assert_eq!((kept.shown, kept.not_shown), (MAX_OTHER_ENTRIES, 0));
    }

    #[test]
    fn the_skipped_line_names_the_variable_in_upper_case_hex() {
        assert_eq!(
            SkippedEntry { id: 0x010c }.to_string(),
            "boot: entry Boot010C skipped (too large)"
        );
        assert_eq!(
            SkippedEntry { id: 0xabcd }.to_string(),
            "boot: entry BootABCD skipped (too large)"
        );
        assert_eq!(
            MoreSkipped { count: 3 }.to_string(),
            "boot: 3 more entries skipped (too large)"
        );
    }

    #[test]
    fn the_more_entries_line_gives_the_count() {
        assert_eq!(
            MoreEntries { count: 2 }.to_string(),
            "boot: 2 more entries not shown"
        );
    }

    #[test]
    fn the_entry_limit_is_four_kibibytes() {
        assert_eq!(MAX_ENTRY_BYTES, 4096);
    }
}
