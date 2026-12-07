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

    #[test]
    fn duplicated_ids_are_kept_once_at_their_first_place() {
        let bytes = [0x03, 0, 0x01, 0, 0x03, 0, 0x00, 0, 0x01, 0, 0x00, 0];
        assert_eq!(ids(&bytes), [3, 1, 0]);
    }
}
