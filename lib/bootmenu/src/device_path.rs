//! Chemins de périphérique « courts » (`HD(...)/Fichier`), tels que Windows et
//! `efibootmgr` les écrivent : ils commencent par le nœud « Media / Hard
//! Drive » de la partition, sans le chemin matériel qui y mène. `LoadImage`
//! ne les résout pas : il faut les développer à partir du chemin complet de
//! la partition correspondante.

use crate::load_option::{LoadOptionError, TYPE_MEDIA, next_node};

/// Sous-type « Hard Drive » des nœuds « Media ».
const SUBTYPE_HARD_DRIVE: u8 = 0x01;
/// Nœud de fin de chemin complet, écrit sous sa forme canonique.
const END_NODE: [u8; 4] = [0x7F, 0xFF, 0x04, 0x00];

/// Octets bruts (en-tête compris) du premier nœud de `list` et le reste ;
/// `None` en fin de liste, au nœud de fin ou sur un nœud malformé.
fn first_node(list: &[u8]) -> Option<(u8, u8, &[u8], &[u8])> {
    let node = next_node(list).ok()??;
    let raw = list.get(..list.len().checked_sub(node.rest.len())?)?;
    Some((node.kind, node.subkind, raw, node.rest))
}

fn is_hard_drive(kind: u8, subkind: u8) -> bool {
    kind == TYPE_MEDIA && subkind == SUBTYPE_HARD_DRIVE
}

/// Vrai si `device_path` commence par un nœud « Media / Hard Drive ».
pub fn is_short_form(device_path: &[u8]) -> bool {
    first_node(device_path).is_some_and(|(kind, subkind, _, _)| is_hard_drive(kind, subkind))
}

/// Chemin jusqu'au premier nœud « Hard Drive » inclus, et ce nœud seul
/// (octets bruts) ; `None` s'il n'y en a pas avant la fin ou une anomalie.
fn up_to_hard_drive(device_path: &[u8]) -> Option<(&[u8], &[u8])> {
    let mut list = device_path;
    loop {
        let (kind, subkind, raw, rest) = first_node(list)?;
        if is_hard_drive(kind, subkind) {
            let prefix = device_path.get(..device_path.len().checked_sub(rest.len())?)?;
            return Some((prefix, raw));
        }
        list = rest;
    }
}

/// Premier nœud « Hard Drive » de `device_path` (octets bruts, en-tête
/// compris), s'il existe.
pub fn hard_drive_node(device_path: &[u8]) -> Option<&[u8]> {
    up_to_hard_drive(device_path).map(|(_, node)| node)
}

/// Vrai si `short_form` est un chemin court et que le chemin complet
/// `candidate` (celui d'une partition) a un nœud « Hard Drive » identique
/// octet pour octet à son premier nœud.
pub fn matches_partition(short_form: &[u8], candidate: &[u8]) -> bool {
    is_short_form(short_form)
        && hard_drive_node(short_form)
            .zip(hard_drive_node(candidate))
            .is_some_and(|(wanted, found)| wanted == found)
}

/// Nœuds qui suivent le premier nœud de `short_form`, nœud de fin exclu
/// (la liste s'arrête au nœud de fin ou, s'il manque, au bout).
fn nodes_after_first(short_form: &[u8]) -> Result<&[u8], LoadOptionError> {
    let (_, _, _, tail) = first_node(short_form).ok_or(LoadOptionError::NotShortForm)?;
    let mut list = tail;
    while let Some(node) = next_node(list)? {
        list = node.rest;
    }
    let nodes = tail
        .len()
        .checked_sub(list.len())
        .ok_or(LoadOptionError::MalformedDevicePath)?;
    tail.get(..nodes)
        .ok_or(LoadOptionError::MalformedDevicePath)
}

/// Écrit dans `out` le chemin court `short_form` développé avec la partition
/// `candidate` : les nœuds de `candidate` jusqu'à son nœud « Hard Drive »
/// inclus, puis ceux de `short_form` qui suivent le sien (fichier…), puis un
/// nœud de fin (ajouté s'il manquait). Renvoie la longueur écrite.
pub fn expand_short_form(
    short_form: &[u8],
    candidate: &[u8],
    out: &mut [u8],
) -> Result<usize, LoadOptionError> {
    if !is_short_form(short_form) {
        return Err(LoadOptionError::NotShortForm);
    }
    if !matches_partition(short_form, candidate) {
        return Err(LoadOptionError::NoMatchingPartition);
    }
    let (prefix, _) = up_to_hard_drive(candidate).ok_or(LoadOptionError::NoMatchingPartition)?;
    let tail = nodes_after_first(short_form)?;
    let mut written: usize = 0;
    for part in [prefix, tail, &END_NODE] {
        let stop = written
            .checked_add(part.len())
            .ok_or(LoadOptionError::BufferTooSmall)?;
        out.get_mut(written..stop)
            .ok_or(LoadOptionError::BufferTooSmall)?
            .copy_from_slice(part);
        written = stop;
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec::Vec;

    fn node(kind: u8, subkind: u8, data: &[u8]) -> Vec<u8> {
        let len = u16::try_from(data.len() + 4).unwrap();
        let mut out = vec_of(&[kind, subkind]);
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(data);
        out
    }

    fn vec_of(bytes: &[u8]) -> Vec<u8> {
        bytes.to_vec()
    }

    fn end() -> Vec<u8> {
        vec_of(&[0x7F, 0xFF, 0x04, 0x00])
    }

    /// Nœud « Hard Drive » (42 octets de données) de signature `sig`.
    fn hard_drive(sig: u8) -> Vec<u8> {
        let mut data = vec_of(&[1, 0, 0, 0]);
        data.extend_from_slice(&[0x22; 16]);
        data.extend_from_slice(&[sig; 16]);
        data.extend_from_slice(&[0x02, 0x02]);
        node(0x04, 0x01, &data)
    }

    fn file(path: &str) -> Vec<u8> {
        let mut data: Vec<u8> = path.encode_utf16().flat_map(u16::to_le_bytes).collect();
        data.extend_from_slice(&[0, 0]);
        node(0x04, 0x04, &data)
    }

    fn pci_prefix() -> Vec<u8> {
        let mut out = node(0x02, 0x01, &[0xD0, 0x41, 0x03, 0x0A, 0, 0, 0, 0]);
        out.extend(node(0x01, 0x01, &[0x02, 0x1F]));
        out
    }

    fn join(parts: &[Vec<u8>]) -> Vec<u8> {
        parts.concat()
    }

    fn short(sig: u8) -> Vec<u8> {
        join(&[hard_drive(sig), file("\\EFI\\os\\boot.efi"), end()])
    }

    fn partition(sig: u8) -> Vec<u8> {
        join(&[pci_prefix(), hard_drive(sig), end()])
    }

    #[test]
    fn short_form_starts_with_a_hard_drive_node() {
        assert!(is_short_form(&short(1)));
        assert!(!is_short_form(&join(&[
            pci_prefix(),
            hard_drive(1),
            file("\\a"),
            end()
        ])));
        assert!(!is_short_form(&join(&[file("\\a"), end()])));
        assert!(!is_short_form(&[]));
        assert!(!is_short_form(&[0x04, 0x01, 0x02, 0x00]));
        assert!(!is_short_form(&[0x04, 0x01]));
    }

    #[test]
    fn hard_drive_node_is_found_after_the_hardware_prefix() {
        assert_eq!(hard_drive_node(&partition(7)), Some(&hard_drive(7)[..]));
        assert_eq!(hard_drive_node(&short(7)), Some(&hard_drive(7)[..]));
        assert_eq!(hard_drive_node(&join(&[pci_prefix(), end()])), None);
        assert_eq!(hard_drive_node(&[0xFF, 0xFF, 0x01, 0x00]), None);
    }

    #[test]
    fn a_partition_matches_only_an_identical_hard_drive_node() {
        assert!(matches_partition(&short(3), &partition(3)));
        assert!(!matches_partition(&short(3), &partition(4)));
        assert!(!matches_partition(&short(3), &join(&[pci_prefix(), end()])));
        let full = join(&[pci_prefix(), hard_drive(3), file("\\a"), end()]);
        assert!(!matches_partition(&full, &partition(3)));
    }

    #[test]
    fn expansion_is_partition_prefix_then_the_rest_of_the_short_form() {
        let mut out = [0; 512];
        let len = expand_short_form(&short(5), &partition(5), &mut out).unwrap();
        let expected = join(&[
            pci_prefix(),
            hard_drive(5),
            file("\\EFI\\os\\boot.efi"),
            end(),
        ]);
        assert_eq!(&out[..len], &expected[..]);
    }

    #[test]
    fn expansion_ignores_what_follows_the_partition_node_in_the_candidate() {
        let candidate = join(&[pci_prefix(), hard_drive(5), file("\\other"), end()]);
        let mut out = [0; 512];
        let len = expand_short_form(&short(5), &candidate, &mut out).unwrap();
        let expected = join(&[
            pci_prefix(),
            hard_drive(5),
            file("\\EFI\\os\\boot.efi"),
            end(),
        ]);
        assert_eq!(&out[..len], &expected[..]);
    }

    #[test]
    fn expansion_adds_the_missing_end_node_and_drops_bytes_after_it() {
        let mut out = [0; 512];
        let no_end = join(&[hard_drive(5), file("\\x")]);
        let len = expand_short_form(&no_end, &partition(5), &mut out).unwrap();
        let expected = join(&[pci_prefix(), hard_drive(5), file("\\x"), end()]);
        assert_eq!(&out[..len], &expected[..]);

        let trailing = join(&[hard_drive(5), file("\\x"), end(), vec_of(&[9, 9, 9])]);
        let len = expand_short_form(&trailing, &partition(5), &mut out).unwrap();
        assert_eq!(&out[..len], &expected[..]);
    }

    #[test]
    fn expansion_needs_room_for_the_whole_path() {
        let expected = join(&[
            pci_prefix(),
            hard_drive(5),
            file("\\EFI\\os\\boot.efi"),
            end(),
        ]);
        let mut exact = std::vec![0; expected.len()];
        assert_eq!(
            expand_short_form(&short(5), &partition(5), &mut exact),
            Ok(expected.len())
        );
        let mut small = std::vec![0; expected.len() - 1];
        assert_eq!(
            expand_short_form(&short(5), &partition(5), &mut small),
            Err(LoadOptionError::BufferTooSmall)
        );
    }

    #[test]
    fn expansion_rejects_bad_inputs() {
        let mut out = [0; 512];
        assert_eq!(
            expand_short_form(&short(5), &partition(6), &mut out),
            Err(LoadOptionError::NoMatchingPartition)
        );
        assert_eq!(
            expand_short_form(&partition(5), &partition(5), &mut out),
            Err(LoadOptionError::NotShortForm)
        );
        let broken_tail = join(&[hard_drive(5), vec_of(&[0x04, 0x04, 0x02, 0x00])]);
        assert_eq!(
            expand_short_form(&broken_tail, &partition(5), &mut out),
            Err(LoadOptionError::MalformedDevicePath)
        );
        let overflowing = join(&[hard_drive(5), vec_of(&[0x04, 0x04, 0xFF, 0x00, 1])]);
        assert_eq!(
            expand_short_form(&overflowing, &partition(5), &mut out),
            Err(LoadOptionError::MalformedDevicePath)
        );
    }
}
