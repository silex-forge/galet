//! Régions que le chargeur a allouées lui-même, reconnues par leur
//! ADRESSE dans la carte mémoire du micrologiciel, jamais par un type de
//! mémoire qui lui serait propre : le chargeur n'alloue qu'avec des types
//! standard (`EfiLoaderData`), parce que des micrologiciels du commerce se
//! figent dans `ExitBootServices` quand la carte porte un type de la plage
//! réservée aux chargeurs (`0x8000_0000` et au-delà, comparé comme un
//! nombre signé). Le micrologiciel fusionne alors ces pages avec leurs
//! voisines de même type : chaque descripteur est redécoupé ici.

/// Octets d'une page UEFI.
const PAGE: u64 = 4096;

/// Une région allouée par le chargeur : début, pages, et ce qu'elle est.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Owned<K> {
    pub start: u64,
    pub pages: u64,
    pub kind: K,
}

impl<K> Owned<K> {
    /// Début, ramené au début de sa page.
    const fn first(&self) -> u64 {
        self.start & !(PAGE - 1)
    }

    /// Fin, portée à la fin de sa page (saturée).
    fn end(&self) -> u64 {
        let end = self.start.saturating_add(self.pages.saturating_mul(PAGE));
        end.checked_next_multiple_of(PAGE).unwrap_or(end)
    }

    /// Vrai si la région a au moins une page.
    const fn is_empty(&self) -> bool {
        self.pages == 0
    }
}

/// Morceaux d'un descripteur (voir [`split_owned`]).
#[derive(Debug, Clone)]
pub struct Pieces<'a, K> {
    cursor: u64,
    end: u64,
    owned: &'a [Owned<K>],
}

/// Découpe le descripteur `[start, start + pages)` selon `owned` : chaque
/// morceau est rendu avec son début, ses pages et `Some(kind)` s'il est
/// dans une région du chargeur, `None` sinon (il garde alors le type du
/// descripteur). Les morceaux se suivent sans trou ni chevauchement et
/// couvrent tout le descripteur ; un descripteur qui ne touche aucune
/// région du chargeur est rendu entier. Sans allocation ; arithmétique
/// saturée, la carte étant lue sans confiance : une région sans page ne
/// compte pas, une région hors de la grille des pages couvre ses pages
/// entières, et deux régions qui se chevauchent (le chargeur n'en pose
/// pas) sont lues dans l'ordre de `owned`, la première qui couvre une
/// adresse l'emportant. Aucun morceau n'est sans page.
#[must_use]
pub fn split_owned<K: Copy>(start: u64, pages: u64, owned: &[Owned<K>]) -> Pieces<'_, K> {
    Pieces {
        cursor: start,
        end: start.saturating_add(pages.saturating_mul(PAGE)),
        owned,
    }
}

impl<K: Copy> Iterator for Pieces<'_, K> {
    type Item = (u64, u64, Option<K>);

    fn next(&mut self) -> Option<Self::Item> {
        while self.cursor < self.end {
            let at = self.cursor;
            let regions = self.owned.iter().filter(|region| !region.is_empty());
            let inside = regions
                .clone()
                .find(|region| region.first() <= at && at < region.end());
            let (piece_end, kind) = match inside {
                Some(region) => (region.end().min(self.end), Some(region.kind)),
                // Jusqu'à la prochaine région du chargeur, ou la fin.
                None => (
                    regions
                        .map(Owned::first)
                        .filter(|&start| start > at && start < self.end)
                        .min()
                        .unwrap_or(self.end),
                    None,
                ),
            };
            // `piece_end > at` dans les deux cas : le parcours avance toujours.
            self.cursor = piece_end;
            // Sur la grille des pages (descripteurs et régions alignés),
            // chaque morceau a au moins une page ; hors d'elle (descripteur
            // hostile, fin saturée à `u64::MAX`), un reste de moins d'une
            // page n'est pas rendu.
            let pages = (piece_end - at) / PAGE;
            if pages > 0 {
                return Some((at, pages, kind));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    extern crate alloc;

    use alloc::vec::Vec;

    use super::*;

    const LOG: Owned<char> = Owned {
        start: 0x10_0000,
        pages: 16,
        kind: 'L',
    };
    const KERNEL: Owned<char> = Owned {
        start: 0x20_0000,
        pages: 4,
        kind: 'K',
    };

    fn pieces(start: u64, pages: u64, owned: &[Owned<char>]) -> Vec<(u64, u64, Option<char>)> {
        split_owned(start, pages, owned).collect()
    }

    #[test]
    fn a_descriptor_away_from_owned_regions_is_kept_whole() {
        assert_eq!(pieces(0, 0x9F, &[LOG, KERNEL]), [(0, 0x9F, None)]);
        assert_eq!(pieces(0x30_0000, 8, &[LOG, KERNEL]), [(0x30_0000, 8, None)]);
        assert_eq!(pieces(0x30_0000, 8, &[]), [(0x30_0000, 8, None)]);
        // Juste avant, juste après : aucune page commune.
        assert_eq!(pieces(0xF_F000, 1, &[LOG]), [(0xF_F000, 1, None)]);
        assert_eq!(pieces(0x11_0000, 1, &[LOG]), [(0x11_0000, 1, None)]);
    }

    #[test]
    fn an_owned_region_alone_in_its_descriptor_takes_its_kind() {
        assert_eq!(
            pieces(0x10_0000, 16, &[KERNEL, LOG]),
            [(0x10_0000, 16, Some('L'))]
        );
    }

    #[test]
    fn a_descriptor_merged_around_owned_regions_is_cut_at_their_bounds() {
        // Le micrologiciel a fusionné le journal, des tables de pages, le
        // noyau et d'autres pages `EfiLoaderData` en un seul descripteur.
        assert_eq!(
            pieces(0xF_0000, 0x200, &[KERNEL, LOG]),
            [
                (0xF_0000, 16, None),
                (0x10_0000, 16, Some('L')),
                (0x11_0000, 0xF0, None),
                (0x20_0000, 4, Some('K')),
                (0x20_4000, 0x200 - 16 - 16 - 0xF0 - 4, None),
            ]
        );
        // Deux régions du chargeur qui se touchent.
        let stack = Owned {
            start: 0x20_4000,
            pages: 2,
            kind: 'S',
        };
        assert_eq!(
            pieces(0x20_0000, 8, &[stack, KERNEL]),
            [
                (0x20_0000, 4, Some('K')),
                (0x20_4000, 2, Some('S')),
                (0x20_6000, 2, None),
            ]
        );
    }

    #[test]
    fn an_owned_region_across_two_descriptors_is_marked_in_both() {
        assert_eq!(
            pieces(0xF_0000, 20, &[LOG]),
            [(0xF_0000, 16, None), (0x10_0000, 4, Some('L'))]
        );
        assert_eq!(
            pieces(0x10_4000, 20, &[LOG]),
            [(0x10_4000, 12, Some('L')), (0x11_0000, 8, None)]
        );
    }

    #[test]
    fn the_pieces_cover_the_descriptor_exactly_whatever_the_table() {
        let owned = [
            KERNEL,
            LOG,
            Owned {
                start: 0x20_2000,
                pages: 0,
                kind: 'Z',
            },
            Owned {
                start: u64::MAX - 0xFFF,
                pages: u64::MAX,
                kind: 'H',
            },
        ];
        for (start, pages) in [(0, 0x400), (0x10_1000, 3), (0x1F_F000, 9), (0x20_3000, 1)] {
            let mut at = start;
            let mut total = 0;
            for (piece, count, _) in split_owned(start, pages, &owned) {
                assert_eq!(piece, at);
                assert_ne!(count, 0);
                at += count * PAGE;
                total += count;
            }
            assert_eq!(total, pages, "{start:#x}");
        }
        // Descripteur vide ou qui déborde : jamais de boucle sans fin.
        assert_eq!(pieces(0x10_0000, 0, &owned), []);
        assert!(split_owned(u64::MAX - 0xFFF, u64::MAX, &owned).count() <= 2);
    }

    /// Audit 4.1.6 : une région sans page ne coupe pas le descripteur.
    #[test]
    fn a_region_without_pages_splits_nothing() {
        let empty = Owned {
            start: 0x30_2000,
            pages: 0,
            kind: 'Z',
        };
        assert_eq!(pieces(0x30_0000, 8, &[empty]), [(0x30_0000, 8, None)]);
    }

    /// Audit 4.1.6 : une région au début hors page (impossible pour une
    /// allocation du chargeur, mais la table est lue sans confiance) est
    /// étendue à ses pages entières : jamais de morceau sans page, et le
    /// descripteur reste couvert en entier.
    #[test]
    fn a_region_off_the_page_grid_covers_its_whole_pages() {
        let off = Owned {
            start: 0x30_0800,
            pages: 1,
            kind: 'O',
        };
        assert_eq!(
            pieces(0x30_0000, 8, &[off]),
            [(0x30_0000, 2, Some('O')), (0x30_2000, 6, None)]
        );
    }
}
