//! Lecture de la variable `BootOrder` : identifiants `Boot####` de 16 bits.

/// Identifiants de `BootOrder`, dans l'ordre, chacun une seule fois.
pub struct BootOrderIds<'a> {
    pairs: core::slice::ChunksExact<'a, u8>,
    /// Un bit par identifiant possible (65 536 bits) : déjà rendu ?
    seen: [u64; 1024],
}

/// Identifiants (petit-boutistes) de la variable `BootOrder` brute ; un octet
/// final isolé est ignoré, un identifiant répété n'est rendu qu'à sa
/// première place.
pub fn boot_order_ids(bytes: &[u8]) -> BootOrderIds<'_> {
    BootOrderIds {
        pairs: bytes.chunks_exact(2),
        seen: [0; 1024],
    }
}

impl Iterator for BootOrderIds<'_> {
    type Item = u16;

    fn next(&mut self) -> Option<u16> {
        for pair in self.pairs.by_ref() {
            let id = u16::from_le_bytes([*pair.first()?, *pair.get(1)?]);
            let word = self.seen.get_mut(usize::from(id / 64))?;
            let bit = 1u64 << (id % 64);
            if *word & bit == 0 {
                *word |= bit;
                return Some(id);
            }
        }
        None
    }
}

/// Taille maximale admise de `BootOrder` : un exemplaire de chacun des
/// 65 536 identifiants possibles. Au-delà, la variable est incohérente.
pub const BOOT_ORDER_MAX_BYTES: usize = 2 * 65_536;

/// Nombre maximal de lectures d'une variable dont la taille change entre
/// l'annonce et la lecture.
pub const VARIABLE_READ_ATTEMPTS: usize = 4;

/// Résultat d'une lecture de variable dans un tampon de taille donnée.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VariableRead {
    /// Lue (et traitée) en entier.
    Done,
    /// Tampon trop petit : la variable a grandi et fait maintenant tant
    /// d'octets.
    TooSmall(usize),
    /// Échec sans rapport avec la taille (variable disparue, allocation…).
    Failed,
}

/// Lit une variable annoncée à `size` octets : `read` reçoit la taille du
/// tampon à préparer. Si la variable a grandi entre l'annonce et la
/// lecture, elle est relue à sa nouvelle taille, au plus
/// [`VARIABLE_READ_ATTEMPTS`] fois en tout ; une taille nulle ou supérieure
/// à `cap` n'est jamais demandée. Vrai si une lecture a abouti.
pub fn read_growing(
    mut size: usize,
    cap: usize,
    mut read: impl FnMut(usize) -> VariableRead,
) -> bool {
    for _ in 0..VARIABLE_READ_ATTEMPTS {
        if size == 0 || size > cap {
            return false;
        }
        match read(size) {
            VariableRead::Done => return true,
            VariableRead::TooSmall(needed) => size = needed,
            VariableRead::Failed => return false,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec::Vec;

    fn ids(bytes: &[u8]) -> Vec<u16> {
        boot_order_ids(bytes).collect()
    }

    #[test]
    fn ids_are_little_endian_in_order() {
        assert_eq!(
            ids(&[0x01, 0x00, 0x00, 0x01, 0xFF, 0xFF]),
            [1, 0x0100, 0xFFFF]
        );
        assert_eq!(ids(&[]), []);
    }

    #[test]
    fn a_trailing_odd_byte_is_ignored() {
        assert_eq!(ids(&[0x02, 0x00, 0x07]), [2]);
    }

    /// Lecteur simulé : la variable a successivement les tailles `sizes`
    /// (une par lecture, la dernière ensuite) ; renvoie les tailles de
    /// tampon demandées et le résultat.
    fn simulate(first: usize, cap: usize, sizes: &[usize]) -> (Vec<usize>, bool) {
        let mut asked = Vec::new();
        let read = read_growing(first, cap, |buffer| {
            let size = sizes[asked.len().min(sizes.len() - 1)];
            asked.push(buffer);
            if buffer >= size {
                VariableRead::Done
            } else {
                VariableRead::TooSmall(size)
            }
        });
        (asked, read)
    }

    #[test]
    fn a_stable_variable_is_read_once_with_the_announced_size() {
        assert_eq!(simulate(300, 1000, &[300]), (std::vec![300], true));
    }

    #[test]
    fn a_variable_that_grew_is_read_again_with_its_new_size() {
        assert_eq!(
            simulate(300, 1000, &[302, 304]),
            (std::vec![300, 302, 304], true)
        );
    }

    #[test]
    fn a_variable_that_keeps_growing_is_given_up_after_the_last_attempt() {
        let sizes: Vec<usize> = (1..=10).map(|i| 300 + 2 * i).collect();
        let (asked, read) = simulate(300, 1000, &sizes);
        assert!(!read);
        assert_eq!(asked.len(), VARIABLE_READ_ATTEMPTS);
    }

    #[test]
    fn sizes_beyond_the_cap_or_null_are_never_requested() {
        assert_eq!(simulate(1001, 1000, &[1001]), (std::vec![], false));
        assert_eq!(simulate(300, 1000, &[2000]), (std::vec![300], false));
        assert_eq!(simulate(0, 1000, &[0]), (std::vec![], false));
    }

    #[test]
    fn a_failed_read_is_not_retried() {
        let mut calls = 0;
        assert!(!read_growing(300, 1000, |_| {
            calls += 1;
            VariableRead::Failed
        }));
        assert_eq!(calls, 1);
    }

    #[test]
    fn the_boot_order_cap_holds_every_possible_id_once() {
        assert_eq!(BOOT_ORDER_MAX_BYTES, 2 * 65_536);
    }

    #[test]
    fn duplicated_ids_are_kept_once_at_their_first_place() {
        let bytes = [0x03, 0, 0x01, 0, 0x03, 0, 0x00, 0, 0x01, 0, 0x00, 0];
        assert_eq!(ids(&bytes), [3, 1, 0]);
    }
}
