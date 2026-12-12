//! Mesure : combien de plages de mémoire vive le chargeur retient-il
//! d'une carte mémoire UEFI ? `basalte_paging::RamRanges` en garde au plus
//! `MAX_RAM_RANGES` (256), après fusion des plages contiguës : seuls les
//! trous (régions réservées, services d'exécution, MMIO) séparent deux
//! plages. Ces tests rejouent le chemin du chargeur (`memory_kind_from_uefi`
//! puis `RamRanges::push`, carte triée) sur des cartes à l'image de celles
//! des micrologiciels : la limite n'est atteinte que par une carte
//! percée de plus de 255 trous.

use basalte_boot_info::memory_kind_from_uefi;
use basalte_paging::{MAX_RAM_RANGES, MapFailure, PhysAddr, RamRange, RamRanges};

/// Types UEFI employés par les cartes d'essai.
const RESERVED: u32 = 0;
const LOADER_DATA: u32 = 2;
const BOOT_CODE: u32 = 3;
const BOOT_DATA: u32 = 4;
const RUNTIME_CODE: u32 = 5;
const RUNTIME_DATA: u32 = 6;
const CONVENTIONAL: u32 = 7;
const ACPI_RECLAIM: u32 = 9;
const ACPI_NVS: u32 = 10;
const MMIO: u32 = 11;

/// Carte : (type UEFI, pages), descripteurs contigus depuis l'adresse 0.
type Map = Vec<(u32, u64)>;

/// Plages retenues par le chargeur pour `map`, ou son refus.
fn ram_ranges(map: &Map) -> Result<usize, MapFailure> {
    let mut ranges = RamRanges::new();
    let mut start = 0u64;
    for &(ty, pages) in map {
        let len = pages * 4096;
        if memory_kind_from_uefi(ty, 0x8000_0000).is_ram_like() {
            ranges.push(RamRange {
                start: PhysAddr::new(start),
                len,
            })?;
        }
        start += len;
    }
    Ok(ranges.as_slice().len())
}

/// Carte à l'image de celle d'un portable : mémoire basse, trou des
/// 640 Kio, longue suite de descripteurs de mémoire vive de types mêlés
/// (ce que laissent les pilotes du micrologiciel), `holes` régions
/// réservées ou d'exécution disséminées, tables ACPI, MMIO, puis la
/// mémoire au-dessus de 4 Gio.
fn laptop(descriptors: usize, holes: usize) -> Map {
    let ram = [
        CONVENTIONAL,
        BOOT_DATA,
        BOOT_CODE,
        LOADER_DATA,
        CONVENTIONAL,
    ];
    let hole = [RUNTIME_DATA, RUNTIME_CODE, RESERVED];
    let mut map = vec![(CONVENTIONAL, 0x9F), (RESERVED, 0x61)];
    let every = descriptors / holes.max(1);
    for index in 0..descriptors {
        map.push((ram[index % ram.len()], 16 + (index as u64 % 7) * 32));
        if holes > 0 && index % every == every - 1 && index / every < holes {
            map.push((hole[(index / every) % hole.len()], 4));
        }
    }
    map.extend([
        (ACPI_RECLAIM, 32),
        (ACPI_NVS, 256),
        (RESERVED, 1024),
        (MMIO, 0x1_0000),
        (CONVENTIONAL, 0x40_0000),
    ]);
    map
}

#[test]
fn contiguous_ram_descriptors_of_any_kind_are_one_range() {
    // 400 descripteurs de mémoire vive de cinq types, sans trou : mémoire
    // basse, puis une seule plage jusqu'au MMIO, puis la mémoire haute.
    let map = laptop(400, 0);
    assert!(map.len() > MAX_RAM_RANGES);
    assert_eq!(ram_ranges(&map), Ok(3));
}

#[test]
fn realistic_maps_stay_far_below_the_limit() {
    // OVMF sous QEMU, mesuré par le chargeur : 125 entrées, 6 plages.
    // Portables : de 150 à 400 descripteurs, de 10 à 60 régions réservées
    // ou d'exécution ; chaque trou coûte au plus une plage.
    for (descriptors, holes) in [(125, 5), (150, 10), (250, 30), (400, 60)] {
        let ranges = ram_ranges(&laptop(descriptors, holes)).unwrap();
        assert!(
            ranges <= holes + 3,
            "{descriptors} descripteurs, {holes} trous : {ranges}"
        );
        assert!(ranges * 4 <= MAX_RAM_RANGES, "{ranges} plages");
    }
}

#[test]
fn only_more_than_255_holes_reach_the_limit() {
    // 253 trous : 256 plages, la dernière place. 254 : refus, lisible.
    assert_eq!(ram_ranges(&laptop(1024, 253)), Ok(MAX_RAM_RANGES));
    let refused = ram_ranges(&laptop(1024, 254)).unwrap_err();
    assert_eq!(refused, MapFailure::TooManyRamRanges);
    assert_eq!(refused.to_string(), "too many memory ranges");
}
