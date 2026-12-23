//! Chemins de périphérique « courts » (`HD(...)/Fichier`), tels que Windows et
//! `efibootmgr` les écrivent : ils commencent par le nœud « Media / Hard
//! Drive » de la partition, sans le chemin matériel qui y mène. `LoadImage`
//! ne les résout pas : il faut les développer à partir du chemin complet de
//! la partition correspondante.

use crate::load_option::{END_NODE, LoadOptionError, SUBTYPE_FILE_PATH, TYPE_MEDIA, next_node};

/// Sous-type « Hard Drive » des nœuds « Media ».
const SUBTYPE_HARD_DRIVE: u8 = 0x01;

/// Octets bruts (en-tête compris) du premier nœud de `list` et le reste ;
/// `None` en fin de liste, au nœud de fin ou sur un nœud malformé.
pub(crate) fn first_node(list: &[u8]) -> Option<(u8, u8, &[u8], &[u8])> {
    let node = next_node(list).ok()??;
    let raw = list.get(..list.len().checked_sub(node.rest.len())?)?;
    Some((node.kind, node.subkind, raw, node.rest))
}

pub(crate) fn is_hard_drive(kind: u8, subkind: u8) -> bool {
    kind == TYPE_MEDIA && subkind == SUBTYPE_HARD_DRIVE
}

/// Un chemin de périphérique, écrit pour être lu par une personne : ses
/// nœuds séparés par `/`. Un nœud « Hard Drive » s'écrit `HD(<numéro de
/// partition>)`, un nœud « File Path » son texte (caractères ASCII
/// affichables, `?` pour les autres), tout autre nœud
/// `Path(<type>,<sous-type>)`. Les octets sont lus sans confiance : la
/// lecture s'arrête à `<malformed>` sur un nœud malformé ; `(empty)` pour
/// une liste sans nœud.
#[derive(Clone, Copy, Debug)]
pub struct PathText<'a>(pub &'a [u8]);

impl core::fmt::Display for PathText<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        use core::fmt::Write;
        let mut list = self.0;
        let mut first = true;
        loop {
            let node = match next_node(list) {
                Ok(Some(node)) => node,
                Ok(None) if first => return f.write_str("(empty)"),
                Ok(None) => return Ok(()),
                Err(_) if first => return f.write_str("<malformed>"),
                Err(_) => return f.write_str("/<malformed>"),
            };
            if !first {
                f.write_char('/')?;
            }
            first = false;
            list = node.rest;
            if is_hard_drive(node.kind, node.subkind) {
                let number = node
                    .data
                    .get(..4)
                    .and_then(|raw| <[u8; 4]>::try_from(raw).ok())
                    .map_or(0, u32::from_le_bytes);
                write!(f, "HD({number})")?;
            } else if node.kind == TYPE_MEDIA && node.subkind == SUBTYPE_FILE_PATH {
                let units = node
                    .data
                    .chunks_exact(2)
                    .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                    .take_while(|&unit| unit != 0);
                for unit in units {
                    let shown = u8::try_from(unit)
                        .ok()
                        .filter(|byte| byte.is_ascii_graphic() || *byte == b' ')
                        .map_or('?', char::from);
                    f.write_char(shown)?;
                }
            } else {
                write!(f, "Path({},{})", node.kind, node.subkind)?;
            }
        }
    }
}

/// Vrai si `device_path` commence par un nœud « Media / Hard Drive ».
pub fn is_short_form(device_path: &[u8]) -> bool {
    first_node(device_path).is_some_and(|(kind, subkind, _, _)| is_hard_drive(kind, subkind))
}

/// Chaque nœud « Hard Drive » de `device_path` (octets bruts, en-tête
/// compris), dans l'ordre, avec le chemin qui va jusqu'à lui inclus ; la
/// suite s'arrête au nœud de fin ou à une anomalie.
fn hard_drive_nodes(device_path: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    let mut list = Some(device_path);
    core::iter::from_fn(move || {
        loop {
            let (kind, subkind, raw, rest) = first_node(list?)?;
            list = Some(rest);
            if is_hard_drive(kind, subkind) {
                let prefix = device_path.get(..device_path.len().checked_sub(rest.len())?)?;
                return Some((prefix, raw));
            }
        }
    })
}

/// Dernier nœud « Hard Drive » de `device_path` (octets bruts, en-tête
/// compris), s'il existe : la partition qui porte le système de fichiers,
/// la plus intérieure d'un chemin à partitions imbriquées (celle que
/// [`expand_short_form`] garde aussi). Dans un chemin court, c'est son
/// premier nœud.
pub fn hard_drive_node(device_path: &[u8]) -> Option<&[u8]> {
    hard_drive_nodes(device_path).last().map(|(_, node)| node)
}

/// Taille d'un nœud « Hard Drive » (en-tête compris).
pub(crate) const HARD_DRIVE_NODE_SIZE: usize = 42;
/// Champs d'un nœud « Hard Drive » (décalages depuis l'en-tête) : numéro de
/// partition (4 octets), début et taille en blocs (ignorés ici), signature
/// sur 16 octets, format de partition (1 MBR, 2 GPT), type de signature
/// (0 aucune, 1 MBR, 2 GUID).
const PARTITION_NUMBER: core::ops::Range<usize> = 4..8;
pub(crate) const SIGNATURE_AT: usize = 24;
pub(crate) const PARTITION_FORMAT_AT: usize = 40;
const SIGNATURE_TYPE_AT: usize = 41;
/// Type de signature MBR : seuls les 4 premiers octets sont significatifs.
const SIGNATURE_TYPE_MBR: u8 = 0x01;
/// Type de signature GUID : les 16 octets.
const SIGNATURE_TYPE_GUID: u8 = 0x02;

/// Vrai si les nœuds « Hard Drive » `a` et `b` (octets bruts, en-tête
/// compris) désignent la même partition selon la règle du micrologiciel de
/// référence (EDK2) : mêmes numéro de partition, format de partition et
/// type de signature, puis même signature — ses 4 premiers octets pour une
/// signature MBR, ses 16 octets pour un GUID. Le début et la taille de la
/// partition ne comptent pas : une partition déplacée ou agrandie qui garde
/// sa signature reste la même. Un type de signature autre que MBR ou GUID
/// (0, « aucune », notamment) ne correspond à rien, pas même à lui-même ;
/// un nœud qui n'est pas « Hard Drive » ou qui est tronqué non plus.
pub fn same_partition(a: &[u8], b: &[u8]) -> bool {
    let well_formed = |node: &[u8]| {
        first_node(node).is_some_and(|(kind, subkind, raw, _)| {
            is_hard_drive(kind, subkind) && raw.len() >= HARD_DRIVE_NODE_SIZE
        })
    };
    if !well_formed(a) || !well_formed(b) {
        return false;
    }
    let signature_len = match a.get(SIGNATURE_TYPE_AT) {
        Some(&SIGNATURE_TYPE_MBR) => 4,
        Some(&SIGNATURE_TYPE_GUID) => 16,
        _ => return false,
    };
    let signature = SIGNATURE_AT..SIGNATURE_AT + signature_len;
    let format = PARTITION_FORMAT_AT..PARTITION_FORMAT_AT + 1;
    let signature_type = SIGNATURE_TYPE_AT..SIGNATURE_TYPE_AT + 1;
    [PARTITION_NUMBER, format, signature_type, signature]
        .into_iter()
        .all(|range| {
            a.get(range.clone())
                .is_some_and(|x| b.get(range) == Some(x))
        })
}

/// Vrai si `short_form` est un chemin court et que le chemin complet
/// `candidate` (celui d'un volume) a un nœud « Hard Drive » qui désigne la
/// même partition que son premier nœud ([`same_partition`]). Tous les
/// nœuds « Hard Drive » de `candidate` sont comparés, ceux d'une partition
/// imbriquée compris, comme le fait EDK2 (`BmMatchPartitionDevicePathNode`).
pub fn matches_partition(short_form: &[u8], candidate: &[u8]) -> bool {
    first_node(short_form).is_some_and(|(kind, subkind, wanted, _)| {
        is_hard_drive(kind, subkind)
            && hard_drive_nodes(candidate).any(|(_, found)| same_partition(wanted, found))
    })
}

/// Développe le chemin court `short_form` dans `out` avec le premier
/// chemin de `candidates` qui désigne sa partition ([`matches_partition`]),
/// dans l'ordre donné : le premier gagne, les suivants ne sont pas
/// examinés (sur des disques clonés, c'est donc le premier volume que donne
/// le micrologiciel qui démarre). `None` si aucun ne convient ;
/// `Some(Err(_))` si le développement du premier qui convient échoue.
pub fn expand_with_first<C: AsRef<[u8]>>(
    short_form: &[u8],
    candidates: impl IntoIterator<Item = C>,
    out: &mut [u8],
) -> Option<Result<usize, LoadOptionError>> {
    candidates
        .into_iter()
        .find(|candidate| matches_partition(short_form, candidate.as_ref()))
        .map(|candidate| expand_short_form(short_form, candidate.as_ref(), out))
}

/// Vrai si `device_path` commence par un nœud « File Path » : une entrée
/// qui ne nomme que le fichier, sans support ni partition.
pub fn is_file_only(device_path: &[u8]) -> bool {
    first_node(device_path)
        .is_some_and(|(kind, subkind, _, _)| kind == TYPE_MEDIA && subkind == SUBTYPE_FILE_PATH)
}

/// Écrit dans `out` le chemin du fichier `file_only` sur le volume
/// `volume` : les nœuds de `volume` (nœud de fin exclu), puis ceux de
/// `file_only`, puis un nœud de fin. Renvoie la longueur écrite.
pub fn expand_file_only(
    volume: &[u8],
    file_only: &[u8],
    out: &mut [u8],
) -> Result<usize, LoadOptionError> {
    if !is_file_only(file_only) {
        return Err(LoadOptionError::NotFileOnly);
    }
    write_parts(
        &[
            nodes_before_end(volume)?,
            nodes_before_end(file_only)?,
            &END_NODE,
        ],
        out,
    )
}

/// Support d'un volume, pour l'ordre dans lequel une entrée réduite au
/// fichier est cherchée.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MediaKind {
    /// Volume sur un périphérique bloc amovible (clé USB, CD…).
    Removable,
    /// Volume sur un périphérique bloc fixe (disque interne).
    Fixed,
    /// Volume sans périphérique bloc (système de fichiers fourni autrement).
    NoBlockIo,
}

/// Les volumes de `volumes` (support, volume) dans l'ordre où une entrée
/// réduite au fichier les essaie, celui d'EDK2 (`BmExpandFileDevicePath`) :
/// d'abord les supports amovibles, puis les fixes, puis les volumes sans
/// périphérique bloc ; dans chaque classe, l'ordre donné (celui des
/// poignées du micrologiciel). Trois passes sur `volumes`, sans allocation.
pub fn in_expansion_order<C, I>(volumes: I) -> impl Iterator<Item = C>
where
    I: Iterator<Item = (MediaKind, C)> + Clone,
{
    [MediaKind::Removable, MediaKind::Fixed, MediaKind::NoBlockIo]
        .into_iter()
        .flat_map(move |kind| {
            volumes
                .clone()
                .filter(move |(media, _)| *media == kind)
                .map(|(_, volume)| volume)
        })
}

/// Services de recherche de la partition d'un chemin court, injectés dans
/// [`find_partition`].
pub trait PartitionSearch {
    /// Ce que rend une recherche fructueuse.
    type Found;
    /// Cherche, parmi les volumes présents, la partition voulue ; `None` si
    /// aucun ne convient.
    fn search(&mut self) -> Option<Self::Found>;
    /// Connecte récursivement les pilotes de tous les contrôleurs ; un échec
    /// sur un contrôleur est ignoré.
    fn connect_all(&mut self);
}

/// Cherche la partition ; si elle est introuvable, connecte tous les
/// contrôleurs une fois puis cherche de nouveau, une seule fois. Avec un
/// démarrage « rapide », le micrologiciel ne connecte que le périphérique
/// de démarrage : la partition d'un autre disque n'a pas encore de volume
/// (le micrologiciel de référence, EDK2, fait de même pour ses propres
/// entrées en forme courte).
pub fn find_partition<S: PartitionSearch>(services: &mut S) -> Option<S::Found> {
    services.search().or_else(|| {
        services.connect_all();
        services.search()
    })
}

/// Nœuds qui suivent le premier nœud de `short_form`, nœud de fin exclu
/// (la liste s'arrête au nœud de fin ou, s'il manque, au bout).
fn nodes_after_first(short_form: &[u8]) -> Result<&[u8], LoadOptionError> {
    let (_, _, _, tail) = first_node(short_form).ok_or(LoadOptionError::NotShortForm)?;
    nodes_before_end(tail)
}

/// Nœuds de `list`, nœud de fin exclu (la liste s'arrête au nœud de fin
/// ou, s'il manque, au bout).
fn nodes_before_end(list: &[u8]) -> Result<&[u8], LoadOptionError> {
    let mut rest = list;
    while let Some(node) = next_node(rest)? {
        rest = node.rest;
    }
    let nodes = list
        .len()
        .checked_sub(rest.len())
        .ok_or(LoadOptionError::MalformedDevicePath)?;
    list.get(..nodes)
        .ok_or(LoadOptionError::MalformedDevicePath)
}

/// Écrit dans `out` le chemin court `short_form` développé avec le volume
/// `candidate` : les nœuds de `candidate` jusqu'à son dernier nœud « Hard
/// Drive » inclus (la partition la plus intérieure, celle qui porte le
/// volume, même quand la partition voulue est une partition qui la
/// contient), puis ceux de `short_form` qui suivent le sien (fichier…),
/// puis un nœud de fin (ajouté s'il manquait). Renvoie la longueur écrite.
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
    let (prefix, _) = hard_drive_nodes(candidate)
        .last()
        .ok_or(LoadOptionError::NoMatchingPartition)?;
    let tail = nodes_after_first(short_form)?;
    write_parts(&[prefix, tail, &END_NODE], out)
}

/// Écrit `parts` bout à bout au début de `out` ; renvoie la longueur écrite.
fn write_parts(parts: &[&[u8]], out: &mut [u8]) -> Result<usize, LoadOptionError> {
    let mut written: usize = 0;
    for part in parts {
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

    #[test]
    fn a_path_is_written_node_by_node_for_a_person_to_read() {
        use std::string::ToString;
        assert_eq!(PathText(&short(9)).to_string(), "HD(1)/\\EFI\\os\\boot.efi");
        let full = join(&[pci_prefix(), hard_drive(9), file("\\vmlinuz-linux"), end()]);
        assert_eq!(
            PathText(&full).to_string(),
            "Path(2,1)/Path(1,1)/HD(1)/\\vmlinuz-linux"
        );
        // Caractères non affichables d'un nom de fichier, jamais écrits bruts.
        assert_eq!(
            PathText(&join(&[file("a\u{e9}\u{7}b"), end()])).to_string(),
            "a??b"
        );
        assert_eq!(PathText(&end()).to_string(), "(empty)");
        assert_eq!(PathText(&[]).to_string(), "(empty)");
        // Nœud coupé : ce qui a été lu, puis l'anomalie.
        let mut cut = short(9);
        cut.truncate(cut.len() - 6);
        assert_eq!(PathText(&cut).to_string(), "HD(1)/<malformed>");
        assert_eq!(
            PathText(&[0x04, 0x01, 0x02, 0x00]).to_string(),
            "<malformed>"
        );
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

    /// Données d'un nœud « Hard Drive » : numéro, début, taille, signature,
    /// format de partition, type de signature.
    fn hard_drive_with(
        number: u32,
        start: u64,
        size: u64,
        sig: [u8; 16],
        format: u8,
        kind: u8,
    ) -> Vec<u8> {
        let mut data = number.to_le_bytes().to_vec();
        data.extend_from_slice(&start.to_le_bytes());
        data.extend_from_slice(&size.to_le_bytes());
        data.extend_from_slice(&sig);
        data.extend_from_slice(&[format, kind]);
        node(0x04, 0x01, &data)
    }

    const MBR: (u8, u8) = (1, 1);
    const GPT: (u8, u8) = (2, 2);

    fn mbr(sig: [u8; 16]) -> Vec<u8> {
        hard_drive_with(1, 2048, 4096, sig, MBR.0, MBR.1)
    }

    fn gpt(sig: [u8; 16]) -> Vec<u8> {
        hard_drive_with(1, 2048, 4096, sig, GPT.0, GPT.1)
    }

    #[test]
    fn a_node_with_another_signature_names_another_partition() {
        let mut sig = [0u8; 16];
        sig[..4].copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
        for node in [mbr(sig), gpt(sig), gpt([0; 16])] {
            let mut out = [0u8; 64];
            let len = crate::testos::other_partition(&node, &mut out).unwrap();
            assert_eq!(len, node.len());
            let other = &out[..len];
            assert!(same_partition(&node, &node));
            assert!(!same_partition(&node, other));
            // Seule la signature change : mêmes numéro, début, taille, format.
            assert_eq!(other[..24], node[..24]);
            assert_eq!(other[40..], node[40..]);
        }
    }

    #[test]
    fn another_partition_needs_a_hard_drive_node_and_room() {
        let node = gpt([7; 16]);
        assert_eq!(crate::testos::other_partition(&node, &mut [0u8; 41]), None);
        assert_eq!(
            crate::testos::other_partition(&node[..41], &mut [0u8; 64]),
            None
        );
        let file = file("\\EFI\\BOOT\\BOOTX64.EFI");
        assert_eq!(crate::testos::other_partition(&file, &mut [0u8; 64]), None);
    }

    #[test]
    fn mbr_partitions_compare_only_the_four_byte_disk_signature() {
        let mut a = [0u8; 16];
        a[..4].copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
        let mut b = a;
        b[4..].fill(0x5A);
        assert!(same_partition(&mbr(a), &mbr(b)));
        for byte in 0..4 {
            let mut c = a;
            c[byte] ^= 1;
            assert!(!same_partition(&mbr(a), &mbr(c)), "octet {byte}");
        }
    }

    #[test]
    fn gpt_partitions_compare_the_whole_guid() {
        let a = [0x11; 16];
        assert!(same_partition(&gpt(a), &gpt(a)));
        for byte in 0..16 {
            let mut b = a;
            b[byte] ^= 1;
            assert!(!same_partition(&gpt(a), &gpt(b)), "octet {byte}");
        }
    }

    #[test]
    fn partitions_differing_in_number_format_or_signature_type_differ() {
        let sig = [0x11; 16];
        let base = hard_drive_with(1, 2048, 4096, sig, 2, 2);
        for other in [
            hard_drive_with(2, 2048, 4096, sig, 2, 2),
            hard_drive_with(1, 2048, 4096, sig, 1, 2),
            hard_drive_with(1, 2048, 4096, sig, 2, 1),
        ] {
            assert!(!same_partition(&base, &other));
        }
    }

    #[test]
    fn a_partition_moved_or_resized_with_its_signature_kept_still_matches() {
        // Règle du micrologiciel (EDK2) : ni le début ni la taille ne
        // comptent. Une partition déplacée ou agrandie qui garde son GUID
        // (ou sa signature MBR et son numéro) est toujours la même.
        let sig = [0x11; 16];
        for (format, kind) in [GPT, MBR] {
            let base = hard_drive_with(1, 2048, 4096, sig, format, kind);
            for other in [
                hard_drive_with(1, 4096, 4096, sig, format, kind),
                hard_drive_with(1, 2048, 8192, sig, format, kind),
                hard_drive_with(1, 1, 1, sig, format, kind),
            ] {
                assert!(same_partition(&base, &other), "{format}/{kind}");
            }
        }
        let short_form = join(&[gpt(sig), file("\\EFI\\os\\boot.efi"), end()]);
        let moved = join(&[
            pci_prefix(),
            hard_drive_with(1, 999_999, 12, sig, GPT.0, GPT.1),
            end(),
        ]);
        assert!(matches_partition(&short_form, &moved));
    }

    #[test]
    fn a_node_without_a_known_signature_type_never_matches() {
        // Type de signature 0 (aucune) : pas même un nœud identique.
        for kind in [0, 3, 0xFF] {
            let node = hard_drive_with(1, 2048, 4096, [0x11; 16], 2, kind);
            assert!(!same_partition(&node, &node), "type {kind}");
        }
    }

    #[test]
    fn truncated_or_foreign_nodes_never_match() {
        let full = gpt([0x11; 16]);
        assert!(!same_partition(&full[..41], &full[..41]));
        assert!(!same_partition(&full, &file("\\a")));
        assert!(!same_partition(&[], &[]));
    }

    #[test]
    fn an_mbr_short_form_matches_a_partition_differing_only_in_unused_signature_bytes() {
        let mut sig = [0; 16];
        sig[..4].copy_from_slice(&[1, 2, 3, 4]);
        let mut noisy = sig;
        noisy[4..].fill(0xFF);
        let short_form = join(&[mbr(sig), file("\\EFI\\os\\boot.efi"), end()]);
        let candidate = join(&[pci_prefix(), mbr(noisy), end()]);
        assert!(matches_partition(&short_form, &candidate));
        let mut out = [0; 512];
        assert!(expand_short_form(&short_form, &candidate, &mut out).is_ok());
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
    fn every_partition_node_of_the_volume_is_compared_nested_ones_included() {
        // Volume d'une partition imbriquée : deux nœuds « Hard Drive »
        // (EDK2, `BmMatchPartitionDevicePathNode`, les compare tous).
        let nested = join(&[pci_prefix(), hard_drive(1), hard_drive(5), end()]);
        assert!(matches_partition(&short(5), &nested));
        assert!(matches_partition(&short(1), &nested));
        assert!(!matches_partition(&short(6), &nested));
        // Le fichier est placé sur le volume entier, jusqu'à sa partition
        // la plus intérieure : c'est elle qui porte le système de fichiers.
        let expected = join(&[
            pci_prefix(),
            hard_drive(1),
            hard_drive(5),
            file("\\EFI\\os\\boot.efi"),
            end(),
        ]);
        for wanted in [5, 1] {
            let mut out = [0; 512];
            let len = expand_short_form(&short(wanted), &nested, &mut out).unwrap();
            assert_eq!(&out[..len], &expected[..], "partition {wanted}");
            let first = expand_with_first(&short(wanted), [&nested], &mut out);
            assert_eq!(first, Some(Ok(expected.len())), "partition {wanted}");
        }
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

    /// Appel enregistré par [`FakeSearch`].
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum SearchCall {
        Search,
        ConnectAll,
    }

    /// Recherche simulée : résultats successifs imposés, appels enregistrés.
    struct FakeSearch {
        results: Vec<Option<u8>>,
        calls: Vec<SearchCall>,
    }

    impl FakeSearch {
        fn new(results: &[Option<u8>]) -> Self {
            Self {
                results: results.iter().rev().copied().collect(),
                calls: Vec::new(),
            }
        }
    }

    impl PartitionSearch for FakeSearch {
        type Found = u8;
        fn search(&mut self) -> Option<u8> {
            self.calls.push(SearchCall::Search);
            self.results.pop().expect("recherche de trop")
        }
        fn connect_all(&mut self) {
            self.calls.push(SearchCall::ConnectAll);
        }
    }

    #[test]
    fn a_partition_found_at_once_connects_nothing() {
        let mut fake = FakeSearch::new(&[Some(4)]);
        assert_eq!(find_partition(&mut fake), Some(4));
        assert_eq!(fake.calls, [SearchCall::Search]);
    }

    #[test]
    fn a_partition_not_found_connects_every_controller_then_searches_again() {
        // Démarrage rapide : le micrologiciel n'a connecté que le disque de
        // démarrage ; la partition d'un autre disque n'apparaît qu'une fois
        // ses pilotes connectés.
        let mut fake = FakeSearch::new(&[None, Some(9)]);
        assert_eq!(find_partition(&mut fake), Some(9));
        assert_eq!(
            fake.calls,
            [
                SearchCall::Search,
                SearchCall::ConnectAll,
                SearchCall::Search
            ]
        );
    }

    #[test]
    fn controllers_are_connected_at_most_once() {
        let mut fake = FakeSearch::new(&[None, None]);
        assert_eq!(find_partition(&mut fake), None);
        assert_eq!(
            fake.calls,
            [
                SearchCall::Search,
                SearchCall::ConnectAll,
                SearchCall::Search
            ]
        );
    }

    fn file_only() -> Vec<u8> {
        join(&[file("\\EFI\\os\\boot.efi"), end()])
    }

    #[test]
    fn a_path_starting_with_a_file_node_is_file_only() {
        assert!(is_file_only(&file_only()));
        // Plusieurs nœuds « fichier » de suite : toujours le fichier seul.
        assert!(is_file_only(&join(&[
            file("\\EFI"),
            file("os\\boot.efi"),
            end()
        ])));
        assert!(!is_file_only(&short(1)));
        assert!(!is_file_only(&join(&[
            pci_prefix(),
            hard_drive(1),
            file("\\a"),
            end()
        ])));
        assert!(!is_file_only(&end()));
        assert!(!is_file_only(&[]));
        assert!(!is_file_only(&[0x04, 0x04]));
    }

    #[test]
    fn a_file_only_path_is_placed_on_the_volume() {
        let mut out = [0; 512];
        let len = expand_file_only(&partition(5), &file_only(), &mut out).unwrap();
        let expected = join(&[
            pci_prefix(),
            hard_drive(5),
            file("\\EFI\\os\\boot.efi"),
            end(),
        ]);
        assert_eq!(&out[..len], &expected[..]);
        // Sans nœud de fin à la fin du fichier : ajouté.
        let unterminated = file("\\EFI\\os\\boot.efi");
        let len = expand_file_only(&partition(5), &unterminated, &mut out).unwrap();
        assert_eq!(&out[..len], &expected[..]);
    }

    #[test]
    fn a_file_only_expansion_rejects_bad_inputs() {
        let mut out = [0; 512];
        assert_eq!(
            expand_file_only(&partition(5), &short(5), &mut out),
            Err(LoadOptionError::NotFileOnly)
        );
        assert_eq!(
            expand_file_only(&[0x02, 0x01, 0xFF, 0x00], &file_only(), &mut out),
            Err(LoadOptionError::MalformedDevicePath)
        );
        let mut small = [0; 16];
        assert_eq!(
            expand_file_only(&partition(5), &file_only(), &mut small),
            Err(LoadOptionError::BufferTooSmall)
        );
    }

    #[test]
    fn file_only_volumes_are_tried_removable_then_fixed_then_without_block_io() {
        use MediaKind::{Fixed, NoBlockIo, Removable};
        let volumes = [
            (NoBlockIo, 1),
            (Fixed, 2),
            (Removable, 3),
            (Fixed, 4),
            (NoBlockIo, 5),
            (Removable, 6),
        ];
        let order: Vec<i32> = in_expansion_order(volumes.iter().copied()).collect();
        // Ordre d'EDK2 (`BmExpandFileDevicePath`), stable dans chaque classe.
        assert_eq!(order, [3, 6, 2, 4, 1, 5]);
        assert_eq!(
            in_expansion_order(core::iter::empty::<(MediaKind, i32)>()).count(),
            0
        );
        // Chaque volume une fois, quelle que soit sa classe.
        let one: Vec<i32> = in_expansion_order([(Fixed, 9)].into_iter()).collect();
        assert_eq!(one, [9]);
    }

    #[test]
    fn the_first_matching_candidate_wins() {
        // Disques clonés : deux partitions aux nœuds identiques ; la
        // première rencontrée, dans l'ordre donné, est retenue.
        let other_disk = join(&[node(0x01, 0x01, &[0x03, 0x00]), hard_drive(5), end()]);
        let candidates = [partition(4), partition(5), other_disk.clone()];
        let mut out = [0; 512];
        let len = expand_with_first(&short(5), &candidates, &mut out)
            .unwrap()
            .unwrap();
        let expected = join(&[
            pci_prefix(),
            hard_drive(5),
            file("\\EFI\\os\\boot.efi"),
            end(),
        ]);
        assert_eq!(&out[..len], &expected[..]);
        // Dans l'autre ordre, l'autre disque.
        let reversed = [other_disk, partition(5)];
        let len = expand_with_first(&short(5), &reversed, &mut out)
            .unwrap()
            .unwrap();
        assert!(out[..len].starts_with(&[0x01, 0x01]));
    }

    #[test]
    fn candidates_after_the_first_match_are_not_examined() {
        let mut seen = Vec::new();
        let candidates = [partition(5), partition(5), partition(6)];
        let mut out = [0; 512];
        let found = expand_with_first(
            &short(5),
            candidates.iter().inspect(|c| seen.push((*c).clone())),
            &mut out,
        );
        assert!(matches!(found, Some(Ok(_))));
        assert_eq!(seen.len(), 1);
    }

    #[test]
    fn no_matching_candidate_is_none_and_a_failed_expansion_is_an_error() {
        let mut out = [0; 512];
        assert_eq!(
            expand_with_first(&short(5), [partition(4), partition(6)], &mut out),
            None
        );
        assert_eq!(
            expand_with_first(&short(5), Vec::<Vec<u8>>::new(), &mut out),
            None
        );
        let mut small = [0; 8];
        assert_eq!(
            expand_with_first(&short(5), [partition(5)], &mut small),
            Some(Err(LoadOptionError::BufferTooSmall))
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
