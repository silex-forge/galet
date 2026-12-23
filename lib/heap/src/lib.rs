//! Allocateur de l'arène du menu graphique : l'arène (prise d'un bloc au
//! micrologiciel par `AllocatePages`, dimensionnée d'avance) est découpée
//! en unités de [`UNIT`] octets, dont une table de bits dit lesquelles sont
//! prises. Aucune en-tête dans l'arène : `GlobalAlloc::dealloc` redonne la
//! taille du bloc, et la table seule suffit à le rendre.
//!
//! Pourquoi libérer : le menu de Jaspe rend et reprend un paragraphe à
//! chaque changement de choix ; une arène sans libération grandirait à
//! chaque touche. Ici, l'occupation revient exactement au même niveau
//! (tests), et le pic est mesuré ([`Units::peak_bytes`]).
//!
//! Logique pure, sans `unsafe` : le chargeur ne fait que traduire les
//! décalages rendus en pointeurs dans son arène.
#![no_std]
#![forbid(unsafe_code)]

/// Taille d'une unité d'allocation, en octets (et alignement minimal de
/// tout bloc rendu, l'arène étant alignée sur une page).
pub const UNIT: usize = 64;
/// Alignement maximal pris en charge (une page) : au-delà, refus.
pub const MAX_ALIGN: usize = 4096;

/// Bits par mot de la table.
const WORD_BITS: usize = 64;

/// Mots de table nécessaires pour `units` unités.
#[must_use]
pub const fn words_for(units: usize) -> usize {
    units.div_ceil(WORD_BITS)
}

/// Découpage d'une arène de `total` octets (alignée sur une page) : la
/// table de bits en tête, puis les données à partir de la page suivante.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Split {
    /// Mots de la table, au début de l'arène.
    pub words: usize,
    /// Début des données, en octets depuis le début de l'arène (multiple de
    /// [`MAX_ALIGN`]).
    pub data_offset: usize,
    /// Unités de données.
    pub units: usize,
}

/// Découpage de `total` octets (voir [`Split`]) ; `None` si l'arène ne
/// contient pas au moins une page de données.
#[must_use]
pub fn split(total: usize) -> Option<Split> {
    // Majorant : une table pour toute l'arène.
    let words = words_for(total / UNIT);
    let table = words.checked_mul(8)?;
    let data_offset = table.checked_next_multiple_of(MAX_ALIGN)?.max(MAX_ALIGN);
    let units = total.checked_sub(data_offset)? / UNIT;
    (units * UNIT >= MAX_ALIGN).then_some(Split {
        words,
        data_offset,
        units,
    })
}

/// Octets d'arène (multiple de [`MAX_ALIGN`], soit une page) qu'il faut
/// demander au micrologiciel pour que [`split`] en tire au moins `data`
/// octets de données : les données arrondies à la page, plus la table de
/// bits qui les couvre, elle aussi arrondie à la page. `None` si le total
/// déborde.
#[must_use]
pub fn arena_bytes_for(data: usize) -> Option<usize> {
    // Au moins une page de données (`split` n'en rend pas moins).
    let data = data.max(MAX_ALIGN).checked_next_multiple_of(MAX_ALIGN)?;
    // `split` dimensionne la table pour l'arène entière, table comprise : un
    // mot par 64 unités, soit 8 octets par 4 Kio d'arène. Une première
    // estimation sur les données seules, puis une page de plus tant que la
    // table, grandie avec l'arène, prend sur les données (une fois au plus
    // en pratique : une page de table couvre 2 Mio).
    let mut total = data.checked_add(
        words_for(data / UNIT)
            .checked_mul(8)?
            .checked_next_multiple_of(MAX_ALIGN)?
            .max(MAX_ALIGN),
    )?;
    while split(total)?.units * UNIT < data {
        total = total.checked_add(MAX_ALIGN)?;
    }
    Some(total)
}

/// Table des unités prises d'une arène.
#[derive(Debug)]
pub struct Units<'b> {
    bits: &'b mut [u64],
    units: usize,
    used: usize,
    peak: usize,
    /// Aucune unité libre avant celle-ci.
    first_free: usize,
}

impl<'b> Units<'b> {
    /// Table de `units` unités, toutes libres, dans `bits` (au moins
    /// [`words_for`]`(units)` mots, remis à zéro) ; `None` si `bits` est trop
    /// court.
    pub fn new(bits: &'b mut [u64], units: usize) -> Option<Self> {
        let bits = bits.get_mut(..words_for(units))?;
        bits.fill(0);
        Some(Self {
            bits,
            units,
            used: 0,
            peak: 0,
            first_free: 0,
        })
    }

    /// Octets pris.
    #[must_use]
    pub const fn used_bytes(&self) -> usize {
        self.used * UNIT
    }

    /// Plus grand nombre d'octets pris à la fois depuis la création.
    #[must_use]
    pub const fn peak_bytes(&self) -> usize {
        self.peak * UNIT
    }

    /// Octets de données de l'arène.
    #[must_use]
    pub const fn capacity_bytes(&self) -> usize {
        self.units * UNIT
    }

    /// Mots de la table qui couvrent les unités `start..end` (non vide,
    /// dans l'arène), chacun avec le masque des bits de l'intervalle.
    fn words(start: usize, end: usize) -> impl DoubleEndedIterator<Item = (usize, u64)> {
        (start / WORD_BITS..end.div_ceil(WORD_BITS)).map(move |word| {
            let first = word * WORD_BITS;
            let lo = start.saturating_sub(first);
            let hi = (end - first).min(WORD_BITS);
            let mask = if hi - lo == WORD_BITS {
                u64::MAX
            } else {
                ((1u64 << (hi - lo)) - 1) << lo
            };
            (word, mask)
        })
    }

    /// Mot `word` de la table ; hors de la table, tout pris.
    fn word(&self, word: usize) -> u64 {
        self.bits.get(word).copied().unwrap_or(u64::MAX)
    }

    /// Dernière unité prise de `start..end`, mot par mot.
    fn last_taken(&self, start: usize, end: usize) -> Option<usize> {
        Self::words(start, end).rev().find_map(|(word, mask)| {
            let hit = self.word(word) & mask;
            (hit != 0).then(|| word * WORD_BITS + (WORD_BITS - 1 - hit.leading_zeros() as usize))
        })
    }

    /// Vrai si toutes les unités de `start..end` sont prises.
    fn all_taken(&self, start: usize, end: usize) -> bool {
        Self::words(start, end).all(|(word, mask)| self.word(word) & mask == mask)
    }

    /// Première unité libre à partir de `from` (`units` s'il n'y en a pas).
    fn next_free(&self, from: usize) -> usize {
        if from >= self.units {
            return self.units;
        }
        Self::words(from, self.units)
            .find_map(|(word, mask)| {
                let free = !self.word(word) & mask;
                (free != 0).then(|| word * WORD_BITS + free.trailing_zeros() as usize)
            })
            .unwrap_or(self.units)
    }

    fn set(&mut self, start: usize, count: usize, taken: bool) {
        if count == 0 {
            return;
        }
        for (word, mask) in Self::words(start, start + count) {
            if let Some(w) = self.bits.get_mut(word) {
                if taken {
                    *w |= mask;
                } else {
                    *w &= !mask;
                }
            }
        }
    }

    /// Unités d'un bloc de `size` octets (au moins une).
    fn count(size: usize) -> usize {
        size.div_ceil(UNIT).max(1)
    }

    /// Unités `start..end` du bloc pris de `size` octets au décalage
    /// `offset` ; `None` si ce n'en est pas un.
    fn block(&self, offset: usize, size: usize) -> Option<(usize, usize)> {
        if !offset.is_multiple_of(UNIT) {
            return None;
        }
        let start = offset / UNIT;
        let end = start
            .checked_add(Self::count(size))
            .filter(|&e| e <= self.units)?;
        self.all_taken(start, end).then_some((start, end))
    }

    /// Prend un bloc de `size` octets aligné sur `align` (puissance de
    /// deux, au plus [`MAX_ALIGN`]) ; rend son décalage en octets depuis le
    /// début des données, `None` si l'arène n'a pas de place ou si
    /// l'alignement est refusé. Premier emplacement libre qui convient ; la
    /// table est lue par mots de 64 unités.
    pub fn alloc(&mut self, size: usize, align: usize) -> Option<usize> {
        if !align.is_power_of_two() || align > MAX_ALIGN {
            return None;
        }
        let count = Self::count(size);
        let step = (align / UNIT).max(1);
        let mut start = self.first_free.next_multiple_of(step);
        loop {
            let end = start.checked_add(count)?;
            if end > self.units {
                return None;
            }
            match self.last_taken(start, end) {
                // Le bloc ne peut commencer qu'après l'unité prise.
                Some(blocked) => start = (blocked + 1).next_multiple_of(step),
                None => break,
            }
        }
        self.set(start, count, true);
        self.used += count;
        self.peak = self.peak.max(self.used);
        if start == self.first_free {
            self.first_free = self.next_free(start + count);
        }
        start.checked_mul(UNIT)
    }

    /// Rend le bloc de `size` octets au décalage `offset` ; faux (et rien
    /// n'est changé) si ce n'est pas un bloc pris : décalage hors de
    /// l'arène, non aligné sur une unité, ou unités déjà libres.
    pub fn free(&mut self, offset: usize, size: usize) -> bool {
        let Some((start, end)) = self.block(offset, size) else {
            return false;
        };
        self.set(start, end - start, false);
        self.used -= end - start;
        self.first_free = self.first_free.min(start);
        true
    }

    /// Porte sur place le bloc de `size` octets au décalage `offset` à
    /// `new_size` octets : réduit, il rend ses dernières unités ; agrandi,
    /// il prend les unités libres qui le suivent. Faux (et rien n'est
    /// changé) si ce n'est pas un bloc pris, ou si les unités qui suivent
    /// sont prises ou hors de l'arène : l'appelant déplace alors le bloc.
    pub fn resize(&mut self, offset: usize, size: usize, new_size: usize) -> bool {
        let Some((start, end)) = self.block(offset, size) else {
            return false;
        };
        let Some(new_end) = start
            .checked_add(Self::count(new_size))
            .filter(|&e| e <= self.units)
        else {
            return false;
        };
        if new_end <= end {
            self.set(new_end, end - new_end, false);
            self.used -= end - new_end;
            self.first_free = self.first_free.min(new_end);
            return true;
        }
        if self.last_taken(end, new_end).is_some() {
            return false;
        }
        self.set(end, new_end - end, true);
        self.used += new_end - end;
        self.peak = self.peak.max(self.used);
        if self.first_free >= end && self.first_free < new_end {
            self.first_free = self.next_free(new_end);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec;
    use std::vec::Vec;

    fn table(units: usize) -> Vec<u64> {
        vec![u64::MAX; words_for(units)]
    }

    #[test]
    fn blocks_are_unit_aligned_disjoint_and_counted() {
        let mut bits = table(100);
        let mut t = Units::new(&mut bits, 100).unwrap();
        assert_eq!(t.capacity_bytes(), 6400);
        let a = t.alloc(1, 1).unwrap();
        let b = t.alloc(65, 8).unwrap();
        let c = t.alloc(0, 1).unwrap();
        assert_eq!((a, b, c), (0, 64, 192));
        assert_eq!(t.used_bytes(), 4 * UNIT);
        assert!(t.free(b, 65));
        assert_eq!(t.used_bytes(), 2 * UNIT);
        // Le trou laissé par `b` est repris en premier.
        assert_eq!(t.alloc(128, 64), Some(64));
        assert_eq!(t.peak_bytes(), 4 * UNIT);
    }

    #[test]
    fn alignment_up_to_a_page_is_honoured_and_beyond_refused() {
        let mut bits = table(256);
        let mut t = Units::new(&mut bits, 256).unwrap();
        assert_eq!(t.alloc(64, 64), Some(0));
        assert_eq!(t.alloc(64, 4096), Some(4096));
        assert_eq!(t.alloc(64, 256), Some(256));
        assert_eq!(t.alloc(64, 8192), None);
        assert_eq!(t.alloc(64, 3), None);
    }

    #[test]
    fn a_full_arena_refuses_without_changing_anything() {
        let mut bits = table(4);
        let mut t = Units::new(&mut bits, 4).unwrap();
        assert_eq!(t.alloc(4 * UNIT, 1), Some(0));
        assert_eq!(t.alloc(1, 1), None);
        assert_eq!(t.alloc(usize::MAX, 1), None);
        assert_eq!(t.used_bytes(), 4 * UNIT);
        assert!(t.free(0, 4 * UNIT));
        assert_eq!(t.alloc(usize::MAX, 1), None);
        assert_eq!(t.used_bytes(), 0);
    }

    #[test]
    fn a_bad_free_is_refused_and_changes_nothing() {
        let mut bits = table(16);
        let mut t = Units::new(&mut bits, 16).unwrap();
        let a = t.alloc(128, 1).unwrap();
        assert!(!t.free(a + 1, 64), "non aligné");
        assert!(!t.free(a + 2 * UNIT, 64), "unité libre");
        assert!(!t.free(16 * UNIT, 64), "hors de l'arène");
        assert!(!t.free(usize::MAX - 63, 64), "débordement");
        assert_eq!(t.used_bytes(), 128);
        assert!(t.free(a, 128));
        assert!(!t.free(a, 128), "double libération");
        assert_eq!(t.used_bytes(), 0);
    }

    #[test]
    fn a_short_table_is_refused_and_a_dirty_one_cleared() {
        let mut bits = table(64);
        assert!(Units::new(&mut bits[..0], 64).is_none());
        let mut t = Units::new(&mut bits, 64).unwrap();
        assert_eq!(t.alloc(64 * UNIT, 1), Some(0));
    }

    /// Même suite d'allocations que le menu à chaque touche : un bloc rendu
    /// puis repris, autour de blocs qui restent. L'occupation revient au
    /// même niveau, le pic ne grandit pas.
    #[test]
    fn freeing_and_taking_again_keeps_usage_and_peak_stable() {
        let mut bits = table(1024);
        let mut t = Units::new(&mut bits, 1024).unwrap();
        let _kept = t.alloc(10_000, 16).unwrap();
        let mut row = t.alloc(700, 8).unwrap();
        let _other = t.alloc(300, 8).unwrap();
        let (used, peak) = (t.used_bytes(), t.peak_bytes());
        // Moins de tours sous Miri, qui interprète chaque accès.
        let rounds = if cfg!(miri) { 300 } else { 10_000 };
        for i in 0..rounds {
            assert!(t.free(row, 700));
            row = t.alloc(650 + i % 50, 8).unwrap();
            assert_eq!(t.used_bytes(), used);
        }
        assert_eq!(t.peak_bytes(), peak);
    }

    /// Le contrat de l'arène : au moins `n` octets de données, de 64 o à
    /// 64 Mio, dont les tailles des tampons arrière du menu (1080p et 4K,
    /// où l'ancienne marge d'une page de table ne suffisait plus) ; et pas
    /// une page de trop.
    #[test]
    fn the_arena_holds_at_least_the_data_asked_for() {
        let mut sizes = vec![
            64,
            4096,
            1920 * 1080 * 4,
            2560 * 1600 * 4,
            3840 * 2160 * 4,
            3840 * 2400 * 4,
        ];
        let mut n = 64;
        while n <= 64 << 20 {
            sizes.extend([n - 1, n, n + 1]);
            n *= 2;
        }
        for n in sizes.into_iter().filter(|&n| (64..=64 << 20).contains(&n)) {
            let total = arena_bytes_for(n).unwrap();
            assert_eq!(total % MAX_ALIGN, 0, "{n}");
            let s = split(total).unwrap();
            assert!(
                s.units * UNIT >= n,
                "{n} : {} octets seulement",
                s.units * UNIT
            );
            let less = split(total - MAX_ALIGN).map_or(0, |s| s.units * UNIT);
            assert!(less < n, "{n} : une page de trop");
        }
        assert_eq!(arena_bytes_for(usize::MAX), None);
    }

    #[test]
    fn a_block_grows_and_shrinks_in_place_when_it_can() {
        let mut bits = table(8);
        let mut t = Units::new(&mut bits, 8).unwrap();
        let a = t.alloc(2 * UNIT, 1).unwrap();
        let b = t.alloc(UNIT, 1).unwrap();
        assert_eq!((a, b), (0, 2 * UNIT));
        // Réduit : l'unité rendue est libre aussitôt.
        assert!(t.resize(a, 2 * UNIT, 10));
        assert_eq!(t.used_bytes(), 2 * UNIT);
        assert_eq!(t.alloc(1, 1), Some(UNIT));
        assert!(t.free(UNIT, 1));
        // Agrandi sur l'unité libre qui suit, pas au-delà de `b`.
        assert!(t.resize(a, 10, 2 * UNIT));
        assert!(!t.resize(a, 2 * UNIT, 3 * UNIT));
        assert_eq!(t.used_bytes(), 3 * UNIT);
        // `b` va jusqu'au bout de l'arène, pas plus loin.
        assert!(t.resize(b, UNIT, 6 * UNIT));
        assert!(!t.resize(b, 6 * UNIT, 7 * UNIT));
        assert_eq!(t.peak_bytes(), 8 * UNIT);
        // Ce qui n'est pas un bloc pris est refusé, et rien ne change.
        assert!(!t.resize(a + 1, 2 * UNIT, UNIT));
        assert!(!t.resize(8 * UNIT, UNIT, UNIT));
        assert!(!t.resize(usize::MAX - 63, UNIT, UNIT));
        assert!(t.free(b, 6 * UNIT));
        assert!(!t.resize(b, UNIT, UNIT));
        assert!(t.free(a, 2 * UNIT));
        assert_eq!(t.used_bytes(), 0);
    }

    /// Premier emplacement libre, unité par unité : la référence que le
    /// parcours par mots doit rendre à l'identique.
    struct Model {
        taken: Vec<bool>,
    }

    impl Model {
        fn alloc(&mut self, size: usize, align: usize) -> Option<usize> {
            let count = size.div_ceil(UNIT).max(1);
            let step = (align / UNIT).max(1);
            (0..self.taken.len())
                .step_by(step)
                .find(|&s| {
                    s + count <= self.taken.len() && !self.taken[s..s + count].contains(&true)
                })
                .map(|s| {
                    self.taken[s..s + count].fill(true);
                    s * UNIT
                })
        }
    }

    #[test]
    fn the_word_scan_finds_the_same_blocks_as_a_unit_scan() {
        let units = 1000;
        let mut bits = table(units);
        let mut t = Units::new(&mut bits, units).unwrap();
        let mut model = Model {
            taken: vec![false; units],
        };
        let mut live: Vec<(usize, usize)> = Vec::new();
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        // Sous Miri, chaque accès est interprété : peu de tours, l'occupation
        // vérifiée tous les dix.
        let (rounds, every) = if cfg!(miri) { (150, 10) } else { (20_000, 1) };
        for round in 0..rounds {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let pick = usize::try_from(seed % 1000).unwrap();
            if pick < 450 && !live.is_empty() {
                let (offset, size) = live.swap_remove(pick % live.len());
                assert!(t.free(offset, size));
                let start = offset / UNIT;
                model.taken[start..start + size.div_ceil(UNIT).max(1)].fill(false);
            } else {
                let size = [1, 64, 65, 500, 4096, 4097, 9000][pick % 7];
                let align = [1, 64, 256, 4096][pick / 7 % 4];
                let got = t.alloc(size, align);
                assert_eq!(got, model.alloc(size, align), "{size} aligné sur {align}");
                if let Some(offset) = got {
                    live.push((offset, size));
                }
            }
            if round % every == 0 {
                let used = model.taken.iter().filter(|&&b| b).count();
                assert_eq!(t.used_bytes(), used * UNIT);
            }
        }
    }

    #[test]
    fn the_split_puts_the_table_first_and_data_on_a_page() {
        let s = split(4 << 20).unwrap();
        assert_eq!(s.data_offset % MAX_ALIGN, 0);
        assert!(s.words * 8 <= s.data_offset);
        assert!(words_for(s.units) <= s.words);
        assert!(s.data_offset + s.units * UNIT <= 4 << 20);
        assert_eq!(split(4096), None);
        assert_eq!(split(0), None);
        let two = split(8192).unwrap();
        assert_eq!((two.data_offset, two.units), (4096, 64));
        assert!(split(usize::MAX).is_some_and(|s| s.data_offset % MAX_ALIGN == 0));
    }
}
