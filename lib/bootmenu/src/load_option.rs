//! Lecture de la structure `EFI_LOAD_OPTION` (variables `Boot####`).

use crate::device_path::{hard_drive_node, same_partition};

/// Bit 0 des attributs : l'entrée est active.
const ATTR_ACTIVE: u32 = 1;
/// Bit 3 des attributs : l'entrée est cachée du menu.
const ATTR_HIDDEN: u32 = 1 << 3;
/// Bits 8 à 12 des attributs : catégorie de l'entrée. 0 (`BOOT`) : un
/// système à démarrer ; `0x100` (`APP`) : une application du micrologiciel
/// (shell, diagnostic…) ; les autres valeurs sont réservées.
const ATTR_CATEGORY: u32 = 0x1F00;
/// Taille de l'en-tête : attributs (4 octets) + longueur de la liste (2 octets).
const HEADER_SIZE: usize = 6;
/// Taille de l'en-tête d'un nœud de chemin de périphérique.
const NODE_HEADER_SIZE: usize = 4;
/// Type des nœuds « Media » d'un chemin de périphérique.
pub const TYPE_MEDIA: u8 = 0x04;
/// Sous-type « File Path » des nœuds « Media ».
pub const SUBTYPE_FILE_PATH: u8 = 0x04;
const TYPE_END: u8 = 0x7F;
const SUBTYPE_END: u8 = 0xFF;
/// Nœud de fin de chemin complet, sous sa forme canonique (type `0x7F`,
/// sous-type `0xFF`, longueur 4).
pub const END_NODE: [u8; 4] = [TYPE_END, SUBTYPE_END, 0x04, 0x00];

/// Une entrée de démarrage du micrologiciel, empruntant le tampon lu.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct LoadOption<'a> {
    /// Entrée active (attribut `LOAD_OPTION_ACTIVE`).
    pub active: bool,
    /// Entrée cachée (attribut `LOAD_OPTION_HIDDEN`).
    pub hidden: bool,
    /// Catégorie `BOOT` (bits 8 à 12 des attributs nuls) : un système, pas
    /// une application du micrologiciel (`LOAD_OPTION_CATEGORY_APP`).
    pub boot_category: bool,
    /// Description en UTF-16LE, sans le zéro final.
    pub description: &'a [u8],
    /// Liste de nœuds de chemin de périphérique, telle que stockée.
    pub device_path: &'a [u8],
    /// Données optionnelles restantes (possiblement vides).
    pub optional_data: &'a [u8],
}

/// Erreurs de lecture d'une `EFI_LOAD_OPTION`.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum LoadOptionError {
    /// Moins de 6 octets : l'en-tête est tronqué.
    TooShort,
    /// Aucun zéro UTF-16 avant la fin du tampon.
    UnterminatedDescription,
    /// `FilePathListLength` dépasse ce qui reste après la description.
    DevicePathOutOfBounds,
    /// Un nœud a une longueur inférieure à 4 ou déborde de la liste.
    MalformedDevicePath,
    /// Le chemin ne commence pas par un nœud « Hard Drive » (forme courte).
    NotShortForm,
    /// La partition candidate n'a pas le nœud « Hard Drive » du chemin court.
    NoMatchingPartition,
    /// Le tampon de sortie est trop petit pour le chemin développé.
    BufferTooSmall,
}

fn read_u16(bytes: &[u8], at: usize) -> Option<u16> {
    let end = at.checked_add(2)?;
    let raw: [u8; 2] = bytes.get(at..end)?.try_into().ok()?;
    Some(u16::from_le_bytes(raw))
}

fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
    let end = at.checked_add(4)?;
    let raw: [u8; 4] = bytes.get(at..end)?.try_into().ok()?;
    Some(u32::from_le_bytes(raw))
}

/// Un nœud de chemin de périphérique et le reste de la liste.
pub(crate) struct Node<'a> {
    pub(crate) kind: u8,
    pub(crate) subkind: u8,
    pub(crate) data: &'a [u8],
    pub(crate) rest: &'a [u8],
}

/// Lit le premier nœud de `list`. `Ok(None)` : liste épuisée ou nœud de fin.
pub(crate) fn next_node(list: &[u8]) -> Result<Option<Node<'_>>, LoadOptionError> {
    if list.is_empty() {
        return Ok(None);
    }
    let malformed = LoadOptionError::MalformedDevicePath;
    let kind = *list.first().ok_or(malformed)?;
    let subkind = *list.get(1).ok_or(malformed)?;
    let length = usize::from(read_u16(list, 2).ok_or(malformed)?);
    if length < NODE_HEADER_SIZE {
        return Err(malformed);
    }
    let data = list.get(NODE_HEADER_SIZE..length).ok_or(malformed)?;
    let rest = list.get(length..).ok_or(malformed)?;
    if kind == TYPE_END && subkind == SUBTYPE_END {
        return Ok(None);
    }
    Ok(Some(Node {
        kind,
        subkind,
        data,
        rest,
    }))
}

/// Lit une `EFI_LOAD_OPTION` et vérifie la structure de son chemin.
///
/// Une liste vide ou sans nœud de fin est tolérée (micrologiciels peu
/// rigoureux) : la lecture s'arrête alors à la fin de la liste.
pub fn parse_load_option(bytes: &[u8]) -> Result<LoadOption<'_>, LoadOptionError> {
    let too_short = LoadOptionError::TooShort;
    let attributes = read_u32(bytes, 0).ok_or(too_short)?;
    let path_len = usize::from(read_u16(bytes, 4).ok_or(too_short)?);
    let after_header = bytes.get(HEADER_SIZE..).ok_or(too_short)?;

    let units = after_header.chunks_exact(2);
    let terminator = units
        .clone()
        .position(|unit| unit == [0, 0])
        .ok_or(LoadOptionError::UnterminatedDescription)?;
    let description_len = terminator * 2;
    let description = after_header
        .get(..description_len)
        .ok_or(LoadOptionError::UnterminatedDescription)?;
    let after_description = after_header
        .get(description_len + 2..)
        .ok_or(LoadOptionError::UnterminatedDescription)?;

    let out_of_bounds = LoadOptionError::DevicePathOutOfBounds;
    let device_path = after_description.get(..path_len).ok_or(out_of_bounds)?;
    let optional_data = after_description.get(path_len..).ok_or(out_of_bounds)?;

    let mut list = device_path;
    while let Some(node) = next_node(list)? {
        list = node.rest;
    }

    Ok(LoadOption {
        active: attributes & ATTR_ACTIVE != 0,
        hidden: attributes & ATTR_HIDDEN != 0,
        boot_category: attributes & ATTR_CATEGORY == 0,
        description,
        device_path,
        optional_data,
    })
}

/// Chemin (UTF-16LE, sans zéro final) du dernier nœud « Media / File Path »
/// rencontré avant le nœud de fin, s'il existe.
///
/// Ne panique jamais : sur une liste malformée, renvoie ce qui a été trouvé
/// avant l'anomalie.
pub fn file_path_of(device_path: &[u8]) -> Option<&[u8]> {
    let mut found = None;
    let mut list = device_path;
    while let Ok(Some(node)) = next_node(list) {
        if node.kind == TYPE_MEDIA && node.subkind == SUBTYPE_FILE_PATH {
            found = Some(cut_at_terminator(node.data));
        }
        list = node.rest;
    }
    found
}

/// Coupe les données d'un nœud au premier zéro UTF-16 aligné : le
/// micrologiciel ne lit un chemin que jusque-là.
fn cut_at_terminator(data: &[u8]) -> &[u8] {
    let end = data
        .chunks_exact(2)
        .position(|unit| unit == [0, 0])
        .map_or(data.len(), |index| index * 2);
    data.get(..end).unwrap_or(data)
}

fn fold_ascii(unit: u16) -> u16 {
    if (u16::from(b'A')..=u16::from(b'Z')).contains(&unit) {
        unit + 0x20
    } else {
        unit
    }
}

/// Unité UTF-16LE d'une paire d'octets (0 si la paire est incomplète, ce que
/// `chunks_exact(2)` ne produit jamais).
fn unit_of(pair: &[u8]) -> u16 {
    read_u16(pair, 0).unwrap_or(0)
}

fn utf16_eq_ignore_ascii_case(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len()
        && a.len().is_multiple_of(2)
        && a.chunks_exact(2)
            .zip(b.chunks_exact(2))
            .all(|(x, y)| fold_ascii(unit_of(x)) == fold_ascii(unit_of(y)))
}

/// Chemin du chargeur de secours d'un volume (chemin « média amovible »
/// d'UEFI pour x86-64), là où Silex s'installe.
pub const FALLBACK_LOADER_PATH: &str = "\\EFI\\BOOT\\BOOTX64.EFI";

/// Image du chargeur, pour la reconnaître parmi les entrées.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct OwnImage<'a> {
    /// Nœud « Hard Drive » de sa partition (octets bruts, en-tête compris),
    /// s'il est connu.
    pub partition: Option<&'a [u8]>,
    /// Chemin de son fichier, UTF-16LE sans zéro final.
    pub file_path: &'a [u8],
}

/// Active, non cachée, de catégorie `BOOT`, désigne un fichier, et n'est
/// pas `own`.
///
/// Une entrée est celle du chargeur si son fichier est celui de `own`
/// (comparaison insensible à la casse pour l'ASCII seulement) ET si elle
/// n'a pas de nœud « Hard Drive » ou que ce nœud désigne la partition de
/// `own` ([`same_partition`]). Le chargeur de secours `\EFI\BOOT\BOOTX64.EFI`
/// d'un autre volume (celui d'un autre système) reste ainsi proposé ; si la
/// partition de `own` est inconnue, toute entrée qui en nomme une l'est
/// aussi (au pire, Silex figure dans son propre menu).
pub fn is_bootable_entry(option: &LoadOption<'_>, own: &OwnImage<'_>) -> bool {
    option.active
        && !option.hidden
        && option.boot_category
        && file_path_of(option.device_path).is_some_and(|path| {
            let same_file = utf16_eq_ignore_ascii_case(path, own.file_path);
            let same_partition = match hard_drive_node(option.device_path) {
                None => true,
                Some(entry) => own
                    .partition
                    .is_some_and(|partition| same_partition(entry, partition)),
            };
            !(same_file && same_partition)
        })
}

/// Copie la description en ASCII (tout autre caractère devient `?`) dans
/// `out` et renvoie le nombre d'octets écrits. Un octet final isolé est
/// ignoré ; la sortie est tronquée à `out.len()`.
pub fn description_to_ascii(description: &[u8], out: &mut [u8]) -> usize {
    let mut written = 0;
    for (pair, slot) in description.chunks_exact(2).zip(out.iter_mut()) {
        *slot = u8::try_from(unit_of(pair))
            .ok()
            .filter(|byte| (0x20..=0x7E).contains(byte))
            .unwrap_or(b'?');
        written += 1;
    }
    written
}

/// Libellé de l'entrée `Boot<id>` dans le menu, écrit dans `out` (taille
/// renvoyée) : sa description en ASCII ([`description_to_ascii`]), ou, si
/// elle est vide, le nom de sa variable (`Boot0100`), pour ne jamais
/// montrer une ligne sans nom.
pub fn entry_label(description: &[u8], id: u16, out: &mut [u8]) -> usize {
    let written = description_to_ascii(description, out);
    if written > 0 {
        return written;
    }
    let name = crate::render::boot_variable_name(id);
    let name = name.split_last().map_or(&name[..], |(_, name)| name);
    let mut written = 0;
    for (unit, slot) in name.iter().zip(out.iter_mut()) {
        *slot = u8::try_from(*unit).unwrap_or(b'?');
        written += 1;
    }
    written
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::string::String;
    use std::vec::Vec;

    /// Nœud de chemin de périphérique : type, sous-type, données.
    struct Node(u8, u8, Vec<u8>);

    fn utf16(text: &str, terminated: bool) -> Vec<u8> {
        let mut out: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        if terminated {
            out.extend([0, 0]);
        }
        out
    }

    fn file_node(path: &str) -> Node {
        Node(TYPE_MEDIA, SUBTYPE_FILE_PATH, utf16(path, true))
    }

    fn hard_drive_node() -> Node {
        Node(TYPE_MEDIA, 0x01, std::vec![0xAA; 38])
    }

    fn end_node() -> Node {
        Node(TYPE_END, SUBTYPE_END, Vec::new())
    }

    fn encode_nodes(nodes: &[Node]) -> Vec<u8> {
        let mut out = Vec::new();
        for Node(kind, subkind, data) in nodes {
            out.push(*kind);
            out.push(*subkind);
            out.extend(((data.len() + 4) as u16).to_le_bytes());
            out.extend(data);
        }
        out
    }

    fn load_option(attrs: u32, desc: &str, path_nodes: &[Node], data: &[u8]) -> Vec<u8> {
        let path = encode_nodes(path_nodes);
        let mut out = Vec::new();
        out.extend(attrs.to_le_bytes());
        out.extend((path.len() as u16).to_le_bytes());
        out.extend(utf16(desc, true));
        out.extend(path);
        out.extend(data);
        out
    }

    fn windows_path() -> Vec<Node> {
        std::vec![
            hard_drive_node(),
            file_node("\\EFI\\Microsoft\\Boot\\bootmgfw.efi"),
            end_node()
        ]
    }

    #[test]
    fn parses_description_path_and_optional_data() {
        let bytes = load_option(1, "Windows", &windows_path(), b"opt");
        let parsed = parse_load_option(&bytes).unwrap();
        assert!(parsed.active);
        assert!(!parsed.hidden);
        assert_eq!(parsed.description, utf16("Windows", false));
        assert_eq!(parsed.device_path, encode_nodes(&windows_path()));
        assert_eq!(parsed.optional_data, b"opt");
    }

    #[test]
    fn reads_attribute_bits() {
        let bytes = load_option(1 | 1 << 3, "x", &windows_path(), &[]);
        let parsed = parse_load_option(&bytes).unwrap();
        assert!(parsed.active && parsed.hidden);
        assert!(parsed.optional_data.is_empty());
    }

    #[test]
    fn rejects_truncated_header() {
        assert_eq!(
            parse_load_option(&[1, 0, 0, 0, 0]),
            Err(LoadOptionError::TooShort)
        );
        assert_eq!(parse_load_option(&[]), Err(LoadOptionError::TooShort));
    }

    #[test]
    fn rejects_unterminated_description() {
        let mut bytes = std::vec![1, 0, 0, 0, 0, 0];
        bytes.extend(utf16("abc", false));
        assert_eq!(
            parse_load_option(&bytes),
            Err(LoadOptionError::UnterminatedDescription)
        );
        // Header seul : aucune description du tout.
        assert_eq!(
            parse_load_option(&[1, 0, 0, 0, 0, 0]),
            Err(LoadOptionError::UnterminatedDescription)
        );
    }

    #[test]
    fn terminator_must_be_on_a_two_byte_boundary() {
        // Après l'en-tête : 01 00 | 00 01. Un balayage octet par octet
        // verrait « 00 00 » au décalage 1 ; la recherche alignée n'en trouve
        // aucun.
        let bytes = std::vec![0, 0, 0, 0, 0, 0, 0x01, 0x00, 0x00, 0x01];
        assert_eq!(
            parse_load_option(&bytes),
            Err(LoadOptionError::UnterminatedDescription)
        );
    }

    #[test]
    fn rejects_path_longer_than_buffer() {
        let mut bytes = load_option(1, "x", &windows_path(), &[]);
        bytes[4] = 0xFF;
        bytes[5] = 0xFF;
        assert_eq!(
            parse_load_option(&bytes),
            Err(LoadOptionError::DevicePathOutOfBounds)
        );
    }

    /// Option dont la liste de chemin est exactement `path`.
    fn with_raw_path(path: Vec<u8>) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend(1u32.to_le_bytes());
        bytes.extend((path.len() as u16).to_le_bytes());
        bytes.extend(utf16("x", true));
        bytes.extend(path);
        bytes
    }

    #[test]
    fn rejects_node_with_length_below_4() {
        let mut path = encode_nodes(&[hard_drive_node()]);
        path[2] = 3;
        path[3] = 0;
        assert_eq!(
            parse_load_option(&with_raw_path(path)),
            Err(LoadOptionError::MalformedDevicePath)
        );
    }

    #[test]
    fn rejects_node_running_past_the_list() {
        let mut path = encode_nodes(&[hard_drive_node()]);
        path[2] = 0xFF;
        assert_eq!(
            parse_load_option(&with_raw_path(path)),
            Err(LoadOptionError::MalformedDevicePath)
        );
    }

    #[test]
    fn accepts_empty_or_unterminated_path_list() {
        let empty = load_option(1, "x", &[], &[]);
        assert!(parse_load_option(&empty).is_ok());
        let no_end = load_option(1, "x", &[file_node("\\a")], &[]);
        let parsed = parse_load_option(&no_end).unwrap();
        assert_eq!(
            file_path_of(parsed.device_path),
            Some(utf16("\\a", false).as_slice())
        );
    }

    #[test]
    fn file_path_of_finds_the_file_node() {
        let path = encode_nodes(&windows_path());
        let expected = utf16("\\EFI\\Microsoft\\Boot\\bootmgfw.efi", false);
        assert_eq!(file_path_of(&path), Some(expected.as_slice()));
    }

    #[test]
    fn file_path_of_returns_the_last_file_node() {
        let path = encode_nodes(&[file_node("\\one"), file_node("\\two"), end_node()]);
        assert_eq!(file_path_of(&path), Some(utf16("\\two", false).as_slice()));
    }

    #[test]
    fn file_path_of_ignores_nodes_after_the_end_node() {
        let path = encode_nodes(&[file_node("\\one"), end_node(), file_node("\\ghost")]);
        assert_eq!(file_path_of(&path), Some(utf16("\\one", false).as_slice()));
    }

    #[test]
    fn file_path_of_is_none_for_firmware_volume_or_bare_disk() {
        let fv = encode_nodes(&[Node(0x04, 0x07, std::vec![0; 16]), end_node()]);
        assert_eq!(file_path_of(&fv), None);
        let disk = encode_nodes(&[hard_drive_node(), end_node()]);
        assert_eq!(file_path_of(&disk), None);
        assert_eq!(file_path_of(&[]), None);
    }

    #[test]
    fn file_path_of_never_panics_on_malformed_input() {
        let mut path = encode_nodes(&[file_node("\\one"), hard_drive_node()]);
        path.extend([0x04, 0x04, 0x02, 0x00]);
        assert_eq!(file_path_of(&path), Some(utf16("\\one", false).as_slice()));
        assert_eq!(file_path_of(&[0x04]), None);
        assert_eq!(file_path_of(&[0x04, 0x04, 0xFF, 0xFF, 0]), None);
    }

    #[test]
    fn bootable_requires_active_visible_and_a_file() {
        let own = utf16("\\EFI\\BOOT\\BOOTX64.EFI", false);
        let build = |attrs, nodes: &[Node]| load_option(attrs, "x", nodes, &[]);
        let entry = |bytes: &Vec<u8>| {
            is_bootable_entry(&parse_load_option(bytes).unwrap(), &own_file(&own))
        };
        assert!(entry(&build(1, &windows_path())));
        assert!(!entry(&build(0, &windows_path())));
        assert!(!entry(&build(1 | 1 << 3, &windows_path())));
        assert!(!entry(&build(1, &[hard_drive_node(), end_node()])));
    }

    #[test]
    fn only_entries_of_the_boot_category_are_bootable() {
        // Bits 8 à 12 des attributs : catégorie. 0 = BOOT (un système),
        // 0x100 = APP (outil du micrologiciel : shell, diagnostic…), les
        // autres valeurs sont réservées.
        let own = utf16("\\EFI\\BOOT\\BOOTX64.EFI", false);
        let bootable = |attrs: u32| {
            let bytes = load_option(attrs, "x", &windows_path(), &[]);
            is_bootable_entry(&parse_load_option(&bytes).unwrap(), &own_file(&own))
        };
        assert!(bootable(1));
        // Bits voisins de la catégorie : sans effet.
        assert!(bootable(1 | 1 << 1 | 1 << 13));
        for category in [0x100, 0x200, 0x400, 0x800, 0x1000, 0x1F00] {
            assert!(!bootable(1 | category), "{category:#x}");
        }
    }

    #[test]
    fn own_entry_is_filtered_case_insensitively() {
        let bytes = load_option(
            1,
            "Silex",
            &[file_node("\\EFI\\BOOT\\BOOTX64.EFI"), end_node()],
            &[],
        );
        let parsed = parse_load_option(&bytes).unwrap();
        assert!(!is_bootable_entry(
            &parsed,
            &own_file(&utf16("\\efi\\boot\\bootx64.efi", false))
        ));
        assert!(is_bootable_entry(
            &parsed,
            &own_file(&utf16("\\efi\\boot\\other.efi", false))
        ));
        assert!(is_bootable_entry(
            &parsed,
            &own_file(&utf16("\\efi\\boot", false))
        ));
    }

    /// Image du chargeur dont la partition est inconnue.
    fn own_file(path: &[u8]) -> OwnImage<'_> {
        OwnImage {
            partition: None,
            file_path: path,
        }
    }

    /// Nœud « Hard Drive » GPT de la partition 1, de GUID `[sig; 16]`.
    fn partition_node(sig: u8) -> Node {
        let mut data = 1u32.to_le_bytes().to_vec();
        data.extend(2048u64.to_le_bytes());
        data.extend(4096u64.to_le_bytes());
        data.extend([sig; 16]);
        data.extend([2, 2]);
        Node(TYPE_MEDIA, 0x01, data)
    }

    const FALLBACK: &str = "\\EFI\\BOOT\\BOOTX64.EFI";

    fn bootable(nodes: &[Node], own_partition: Option<u8>) -> bool {
        let bytes = load_option(1, "x", nodes, &[]);
        let parsed = parse_load_option(&bytes).unwrap();
        let partition = own_partition.map(|sig| encode_nodes(&[partition_node(sig)]));
        let file_path = utf16(FALLBACK, false);
        let own = OwnImage {
            partition: partition.as_deref(),
            file_path: &file_path,
        };
        is_bootable_entry(&parsed, &own)
    }

    #[test]
    fn another_volumes_fallback_loader_is_not_hidden() {
        let other = [partition_node(2), file_node(FALLBACK), end_node()];
        assert!(bootable(&other, Some(1)));
    }

    #[test]
    fn the_fallback_loader_of_our_own_partition_is_hidden() {
        let short = [partition_node(1), file_node(FALLBACK), end_node()];
        assert!(!bootable(&short, Some(1)));
        let pci = Node(0x01, 0x01, std::vec![0x02, 0x1F]);
        let full = [pci, partition_node(1), file_node(FALLBACK), end_node()];
        assert!(!bootable(&full, Some(1)));
    }

    #[test]
    fn an_entry_without_a_partition_is_compared_by_file_path_only() {
        let bare = [file_node(FALLBACK), end_node()];
        assert!(!bootable(&bare, Some(1)));
        assert!(!bootable(&bare, None));
    }

    #[test]
    fn an_entry_on_a_partition_is_not_ours_when_our_partition_is_unknown() {
        let short = [partition_node(1), file_node(FALLBACK), end_node()];
        assert!(bootable(&short, None));
    }

    #[test]
    fn another_file_on_our_partition_is_bootable() {
        let other = [
            partition_node(1),
            file_node("\\EFI\\os\\boot.efi"),
            end_node(),
        ];
        assert!(bootable(&other, Some(1)));
    }

    #[test]
    fn file_path_of_stops_at_an_embedded_terminator() {
        let mut data = utf16("\\EFI\\BOOT\\BOOTX64.EFI", true);
        data.extend(utf16("\\extra", true));
        let path = encode_nodes(&[Node(TYPE_MEDIA, SUBTYPE_FILE_PATH, data), end_node()]);
        let expected = utf16("\\EFI\\BOOT\\BOOTX64.EFI", false);
        assert_eq!(file_path_of(&path), Some(expected.as_slice()));
    }

    #[test]
    fn own_entry_disguised_with_trailing_bytes_is_rejected() {
        let mut data = utf16("\\EFI\\BOOT\\BOOTX64.EFI", true);
        data.extend(utf16("junk", false));
        let nodes = [Node(TYPE_MEDIA, SUBTYPE_FILE_PATH, data), end_node()];
        let bytes = load_option(1, "Silex", &nodes, &[]);
        let parsed = parse_load_option(&bytes).unwrap();
        let own = utf16("\\efi\\boot\\bootx64.efi", false);
        assert!(!is_bootable_entry(&parsed, &own_file(&own)));
    }

    #[test]
    fn odd_length_paths_equal_nothing() {
        let mut odd = utf16("\\a", false);
        odd.push(0x41);
        let mut other = odd.clone();
        *other.last_mut().unwrap() = 0x42;
        assert!(!utf16_eq_ignore_ascii_case(&odd, &odd));
        assert!(!utf16_eq_ignore_ascii_case(&odd, &other));
        // Même sans passer par le nœud : une entrée au chemin impair est proposée.
        let nodes = [Node(TYPE_MEDIA, SUBTYPE_FILE_PATH, odd.clone()), end_node()];
        let bytes = load_option(1, "x", &nodes, &[]);
        let parsed = parse_load_option(&bytes).unwrap();
        assert!(is_bootable_entry(&parsed, &own_file(&odd)));
    }

    #[test]
    fn non_ascii_case_pairs_are_not_folded() {
        // U+212A (signe Kelvin) n'est égal à `K` que par repliement Unicode.
        // Seul le repliement ASCII est défini : traiter les deux chemins comme
        // différents est la lecture sûre (l'entrée est proposée, jamais
        // masquée à tort).
        let own = utf16("\\K", false);
        let kelvin = utf16("\\\u{212A}", false);
        assert!(!utf16_eq_ignore_ascii_case(&kelvin, &own));
    }

    fn ascii(desc: &[u8], capacity: usize) -> String {
        let mut out = std::vec![0u8; capacity];
        let n = description_to_ascii(desc, &mut out);
        String::from_utf8(out[..n].to_vec()).unwrap()
    }

    #[test]
    fn description_to_ascii_replaces_non_ascii() {
        assert_eq!(ascii(&utf16("Ubuntu é", false), 32), "Ubuntu ?");
        assert_eq!(ascii(&utf16("a\u{1F600}b", false), 32), "a??b");
        assert_eq!(ascii(&[b'a', 0, 0x07, 0], 32), "a?");
    }

    #[test]
    fn description_to_ascii_truncates_to_buffer() {
        assert_eq!(ascii(&utf16("Windows Boot Manager", false), 7), "Windows");
        assert_eq!(ascii(&utf16("abc", false), 0), "");
    }

    fn label(desc: &[u8], id: u16) -> String {
        let mut out = [0u8; 64];
        let n = entry_label(desc, id, &mut out);
        String::from_utf8(out[..n].to_vec()).unwrap()
    }

    #[test]
    fn an_entry_without_description_is_labelled_by_its_variable_name() {
        assert_eq!(label(&[], 0x0100), "Boot0100");
        assert_eq!(label(&[], 0xABCD), "BootABCD");
        // Un octet isolé ne fait pas un caractère : description vide.
        assert_eq!(label(b"a", 0x0007), "Boot0007");
    }

    #[test]
    fn an_entry_with_a_description_keeps_it_as_label() {
        assert_eq!(label(&utf16("Windows", false), 0x0001), "Windows");
        // Un caractère non ASCII reste un caractère, montré `?`.
        assert_eq!(label(&utf16("é", false), 0x0001), "?");
    }

    #[test]
    fn description_to_ascii_ignores_an_odd_trailing_byte() {
        assert_eq!(ascii(&[b'a', 0, b'b'], 32), "a");
    }
}
