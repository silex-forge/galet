//! Lecture de la variable `BootOrder` : identifiants `Boot####` de 16 bits.

/// Octets de la table des identifiants déjà rendus : un bit pour chacun
/// des 65 536 identifiants possibles.
pub const SEEN_BYTES: usize = 65_536 / 8;

/// Identifiants de `BootOrder`, dans l'ordre, chacun une seule fois.
pub struct BootOrderIds<'a, 's> {
    bytes: &'a [u8],
    /// Rang de la prochaine paire à lire.
    next: usize,
    /// Table des identifiants déjà rendus, à l'appelant ; sans elle, une
    /// paire est comparée à celles qui la précèdent.
    seen: Option<&'s mut [u8; SEEN_BYTES]>,
}

/// Identifiants (petit-boutistes) de la variable `BootOrder` brute ; un octet
/// final isolé est ignoré, un identifiant répété n'est rendu qu'à sa
/// première place. Chaque paire est comparée à celles qui la précèdent :
/// pour une petite variable (le tampon sur la pile du chargeur), sans
/// table ; une grande passe par [`boot_order_ids_marking`].
#[must_use]
pub fn boot_order_ids(bytes: &[u8]) -> BootOrderIds<'_, 'static> {
    BootOrderIds {
        bytes,
        next: 0,
        seen: None,
    }
}

/// Comme [`boot_order_ids`], les identifiants déjà rendus notés dans
/// `seen` (remise à zéro ici) : un parcours linéaire, quelle que soit la
/// taille de la variable.
pub fn boot_order_ids_marking<'a, 's>(
    bytes: &'a [u8],
    seen: &'s mut [u8; SEEN_BYTES],
) -> BootOrderIds<'a, 's> {
    seen.fill(0);
    BootOrderIds {
        bytes,
        next: 0,
        seen: Some(seen),
    }
}

/// Identifiant de la paire de rang `index` de `bytes`.
fn id_at(bytes: &[u8], index: usize) -> Option<u16> {
    let pair = bytes.get(2 * index..2 * index + 2)?;
    Some(u16::from_le_bytes([*pair.first()?, *pair.get(1)?]))
}

impl Iterator for BootOrderIds<'_, '_> {
    type Item = u16;

    fn next(&mut self) -> Option<u16> {
        while let Some(id) = id_at(self.bytes, self.next) {
            let index = self.next;
            self.next += 1;
            let first = match self.seen.as_deref_mut() {
                Some(seen) => {
                    let byte = seen.get_mut(usize::from(id / 8))?;
                    let bit = 1u8 << (id % 8);
                    let first = *byte & bit == 0;
                    *byte |= bit;
                    first
                }
                None => !(0..index).any(|earlier| id_at(self.bytes, earlier) == Some(id)),
            };
            if first {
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
        let mut seen = [0xFF; SEEN_BYTES];
        let marked: Vec<u16> = boot_order_ids_marking(&bytes, &mut seen).collect();
        assert_eq!(marked, [3, 1, 0]);
    }

    /// L'itérateur ne porte plus de table de 8 Kio : il tient sur la pile
    /// en quelques mots, la table (pour une grande variable) est à
    /// l'appelant.
    #[test]
    fn the_iterator_is_small_and_both_ways_agree() {
        assert!(core::mem::size_of::<BootOrderIds<'_, '_>>() <= 64);
        let mut bytes = Vec::new();
        let mut seed = 0x9E37_79B9u32;
        for _ in 0..if cfg!(miri) { 200 } else { 3000 } {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            // Peu d'identifiants distincts : beaucoup de doublons.
            bytes.extend_from_slice(&u16::try_from(seed >> 24 & 0x1FF).unwrap().to_le_bytes());
        }
        let mut seen = [0; SEEN_BYTES];
        let marked: Vec<u16> = boot_order_ids_marking(&bytes, &mut seen).collect();
        assert_eq!(ids(&bytes), marked);
        let mut sorted = marked.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), marked.len());
    }
}
