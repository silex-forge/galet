//! Point d'entrée SMBIOS à remettre au noyau : celui que la table de
//! configuration de l'UEFI donne pour SMBIOS 3 (ancre `_SM3_`), à défaut
//! pour SMBIOS (ancre `_SM_`), s'il se lit dans la mémoire que le
//! micrologiciel garde pour ses données et s'il a l'ancre, la longueur et
//! les sommes de contrôle de son format. Rien n'est lu avant que
//! `allowed(adresse, longueur)` — la carte mémoire, côté chargeur — ne
//! l'ait permis ; un point d'entrée refusé n'est pas transmis. La table de
//! structures n'est ni lue ni vérifiée : c'est le travail du noyau.
//!
//! Le contrat est celui de Basalte 0.8.2 (`basalte_boot_info`, version 11
//! du `BootInfo`, inchangée) : le drapeau [`BOOT_INFO_SMBIOS`] annonce huit
//! octets placés juste après le `BootInfo`, l'adresse physique du point
//! d'entrée. Ces deux constantes sont à prendre dans `basalte_boot_info`
//! dès que la révision épinglée de Basalte les porte.

use core::fmt;

/// Bit 5 de `BootInfo::flags` : le point d'entrée SMBIOS suit le
/// `BootInfo`.
pub const BOOT_INFO_SMBIOS: u32 = 1 << 5;
/// Octets de la suite du `BootInfo` : l'adresse physique du point d'entrée
/// (`u64` petit-boutiste).
pub const BOOT_INFO_SMBIOS_BYTES: usize = 8;

/// Longueur du point d'entrée 3.x (`_SM3_`).
const ENTRY3_BYTES: usize = 0x18;
/// Longueur du point d'entrée 2.x (`_SM_`) ; la version 2.1 annonçait 0x1E
/// pour la même structure.
const ENTRY2_BYTES: usize = 0x1F;
/// Octets lus au plus d'un point d'entrée.
const ENTRY_MAX: usize = 32;

/// Format d'un point d'entrée.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmbiosAnchor {
    /// SMBIOS 3, sur 64 bits (`_SM3_`).
    Three,
    /// SMBIOS 2, sur 32 bits (`_SM_`).
    Two,
}

impl SmbiosAnchor {
    /// L'ancre, telle qu'elle est écrite en mémoire.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Three => "_SM3_",
            Self::Two => "_SM_",
        }
    }
}

/// Pourquoi un point d'entrée n'est pas transmis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmbiosRefusal {
    /// Adresse nulle dans la table de configuration.
    NullAddress,
    /// Hors de la mémoire que le micrologiciel garde pour ses données,
    /// d'après la carte mémoire : non lu.
    NotFirmwareMemory,
    /// L'ancre n'est pas celle du format annoncé.
    NoAnchor,
    /// Longueur annoncée impossible pour ce format.
    BadLength,
    /// Somme de contrôle fausse.
    BadChecksum,
    /// Format 2.x : ancre `_DMI_` absente ou somme intermédiaire fausse.
    BadIntermediate,
}

impl SmbiosRefusal {
    /// Raison écrite sur la ligne `boot: smbios:`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NullAddress => "null address",
            Self::NotFirmwareMemory => "not in firmware memory",
            Self::NoAnchor => "no anchor",
            Self::BadLength => "bad length",
            Self::BadChecksum => "bad checksum",
            Self::BadIntermediate => "bad intermediate anchor or checksum",
        }
    }
}

/// Un point d'entrée vérifié.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SmbiosEntry {
    /// Adresse physique, celle de la table de configuration.
    pub address: u64,
    /// Format.
    pub anchor: SmbiosAnchor,
    /// Version majeure de SMBIOS.
    pub major: u8,
    /// Version mineure.
    pub minor: u8,
}

/// Ce que le chargeur fait de SMBIOS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Smbios {
    /// Point d'entrée vérifié : transmis au noyau.
    Found(SmbiosEntry),
    /// Un point d'entrée est annoncé, aucun n'est recevable : rien n'est
    /// transmis. La raison est celle du premier examiné.
    Refused(SmbiosAnchor, SmbiosRefusal),
    /// La table de configuration n'en annonce aucun.
    Absent,
}

impl Smbios {
    /// Adresse à écrire après le `BootInfo`, s'il y en a une.
    #[must_use]
    pub const fn entry(&self) -> Option<u64> {
        match self {
            Self::Found(entry) => Some(entry.address),
            Self::Refused(..) | Self::Absent => None,
        }
    }
}

/// La ligne `boot: smbios:` : la version et le format, ou pourquoi rien
/// n'est transmis. Rien de ce que les tables contiennent (fabricant,
/// numéros de série) n'y figure : elles ne sont pas lues.
impl fmt::Display for Smbios {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Found(entry) => write!(
                f,
                "boot: smbios: version {}.{} ({} entry point), handed to the kernel",
                entry.major,
                entry.minor,
                entry.anchor.as_str()
            ),
            Self::Refused(anchor, why) => write!(
                f,
                "boot: smbios: {} entry point refused ({}), nothing handed to the kernel",
                anchor.as_str(),
                why.as_str()
            ),
            Self::Absent => f.write_str("boot: smbios: none in the configuration table"),
        }
    }
}

/// Point d'entrée à transmettre : celui de SMBIOS 3 à l'adresse `three`
/// s'il est recevable, sinon celui de SMBIOS à l'adresse `two` (`None` :
/// la table de configuration ne l'annonce pas). `allowed(adresse,
/// longueur)` est demandé avant chaque lecture ; `read(adresse, tampon)`
/// n'est appelé que pour une plage permise.
pub fn find_smbios(
    three: Option<u64>,
    two: Option<u64>,
    mut allowed: impl FnMut(u64, u64) -> bool,
    mut read: impl FnMut(u64, &mut [u8]),
) -> Smbios {
    let mut refused = None;
    let announced = [(three, SmbiosAnchor::Three), (two, SmbiosAnchor::Two)];
    for (address, anchor) in announced {
        let Some(address) = address else {
            continue;
        };
        match check(address, anchor, &mut allowed, &mut read) {
            Ok(entry) => return Smbios::Found(entry),
            Err(why) => refused = refused.or(Some((anchor, why))),
        }
    }
    refused.map_or(Smbios::Absent, |(anchor, why)| Smbios::Refused(anchor, why))
}

fn sums_to_zero(bytes: &[u8]) -> bool {
    bytes.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)) == 0
}

/// Vérifie le point d'entrée de format `anchor` à l'adresse `address` :
/// les règles de `basalte_acpi::smbios::locate` pour le point d'entrée
/// (ancre, longueur, sommes), pour ne transmettre que ce que le noyau
/// acceptera de lire.
fn check(
    address: u64,
    anchor: SmbiosAnchor,
    allowed: &mut impl FnMut(u64, u64) -> bool,
    read: &mut impl FnMut(u64, &mut [u8]),
) -> Result<SmbiosEntry, SmbiosRefusal> {
    if address == 0 {
        return Err(SmbiosRefusal::NullAddress);
    }
    let mut bytes = [0u8; ENTRY_MAX];
    // Lit les `len` premiers octets du point d'entrée, si la carte le permet.
    let mut fetch = |bytes: &mut [u8; ENTRY_MAX], len: usize| {
        let part = bytes.get_mut(..len).ok_or(SmbiosRefusal::BadLength)?;
        if !allowed(address, len as u64) {
            return Err(SmbiosRefusal::NotFirmwareMemory);
        }
        read(address, part);
        Ok(())
    };
    let (major, minor) = match anchor {
        SmbiosAnchor::Three => {
            fetch(&mut bytes, ENTRY3_BYTES)?;
            if !bytes.starts_with(b"_SM3_") {
                return Err(SmbiosRefusal::NoAnchor);
            }
            let len = usize::from(bytes[6]);
            if !(ENTRY3_BYTES..=ENTRY_MAX).contains(&len) {
                return Err(SmbiosRefusal::BadLength);
            }
            if len > ENTRY3_BYTES {
                fetch(&mut bytes, len)?;
            }
            if !sums_to_zero(bytes.get(..len).unwrap_or_default()) {
                return Err(SmbiosRefusal::BadChecksum);
            }
            (bytes[7], bytes[8])
        }
        SmbiosAnchor::Two => {
            fetch(&mut bytes, ENTRY2_BYTES)?;
            if !bytes.starts_with(b"_SM_") {
                return Err(SmbiosRefusal::NoAnchor);
            }
            let len = usize::from(bytes[5]);
            if len != ENTRY2_BYTES && len != ENTRY2_BYTES - 1 {
                return Err(SmbiosRefusal::BadLength);
            }
            if !sums_to_zero(bytes.get(..len).unwrap_or_default()) {
                return Err(SmbiosRefusal::BadChecksum);
            }
            let intermediate = bytes.get(16..ENTRY2_BYTES).unwrap_or_default();
            if !intermediate.starts_with(b"_DMI_") || !sums_to_zero(intermediate) {
                return Err(SmbiosRefusal::BadIntermediate);
            }
            (bytes[6], bytes[7])
        }
    };
    Ok(SmbiosEntry {
        address,
        anchor,
        major,
        minor,
    })
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use core::cell::RefCell;
    use std::vec::Vec;

    const AT3: u64 = 0x7F00_0000;
    const AT2: u64 = 0x000F_5A00;

    /// Point d'entrée 3.x de version `major.minor`, somme juste.
    fn entry3(major: u8, minor: u8) -> Vec<u8> {
        let mut e = std::vec![0u8; ENTRY3_BYTES];
        e[..5].copy_from_slice(b"_SM3_");
        e[6] = ENTRY3_BYTES as u8;
        (e[7], e[8]) = (major, minor);
        e[12..16].copy_from_slice(&0x1234u32.to_le_bytes());
        e[16..24].copy_from_slice(&0x7F00_1000u64.to_le_bytes());
        fix(&mut e, 5, 0, ENTRY3_BYTES);
        e
    }

    /// Point d'entrée 2.x de version `major.minor`, sommes justes.
    fn entry2(major: u8, minor: u8) -> Vec<u8> {
        let mut e = std::vec![0u8; ENTRY2_BYTES];
        e[..4].copy_from_slice(b"_SM_");
        e[5] = ENTRY2_BYTES as u8;
        (e[6], e[7]) = (major, minor);
        e[16..21].copy_from_slice(b"_DMI_");
        e[22..24].copy_from_slice(&0x0800u16.to_le_bytes());
        e[24..28].copy_from_slice(&0x000F_6000u32.to_le_bytes());
        fix(&mut e, 21, 16, ENTRY2_BYTES);
        fix(&mut e, 4, 0, ENTRY2_BYTES);
        e
    }

    /// Pose en `at` l'octet qui annule la somme de `e[from..to]`.
    fn fix(e: &mut [u8], at: usize, from: usize, to: usize) {
        e[at] = 0;
        let sum = e[from..to].iter().fold(0u8, |s, b| s.wrapping_add(*b));
        e[at] = 0u8.wrapping_sub(sum);
    }

    /// Fausse mémoire : des blocs à des adresses, lisibles sur `firmware`
    /// octets à partir de leur début (ce que la carte mémoire permet).
    /// Toute lecture hors d'une plage permise fait échouer l'essai.
    struct Memory {
        blocks: Vec<(u64, Vec<u8>, u64)>,
        granted: RefCell<Vec<(u64, u64)>>,
        reads: RefCell<usize>,
    }

    impl Memory {
        fn new() -> Self {
            Self {
                blocks: Vec::new(),
                granted: RefCell::new(Vec::new()),
                reads: RefCell::new(0),
            }
        }

        /// Bloc `bytes` en `at`, dans une région de données du
        /// micrologiciel de `firmware` octets.
        fn with(mut self, at: u64, bytes: &[u8], firmware: u64) -> Self {
            self.blocks.push((at, bytes.to_vec(), firmware));
            self
        }

        fn find(&self, three: Option<u64>, two: Option<u64>) -> Smbios {
            find_smbios(
                three,
                two,
                |addr, len| {
                    let ok = len != 0
                        && self.blocks.iter().any(|(at, _, firmware)| {
                            *at <= addr
                                && addr.checked_add(len).is_some_and(|end| end <= at + firmware)
                        });
                    if ok {
                        self.granted.borrow_mut().push((addr, len));
                    }
                    ok
                },
                |addr, buf| {
                    *self.reads.borrow_mut() += 1;
                    let len = buf.len() as u64;
                    assert!(
                        self.granted
                            .borrow()
                            .iter()
                            .any(|(a, l)| *a <= addr && addr + len <= a + l),
                        "lecture non permise : {len} octets en {addr:#x}"
                    );
                    let (at, bytes, _) = self
                        .blocks
                        .iter()
                        .find(|(at, ..)| *at <= addr)
                        .expect("lecture hors de tout bloc");
                    let from = (addr - at) as usize;
                    // Au-delà du bloc : ce qui traîne en mémoire.
                    for (i, slot) in buf.iter_mut().enumerate() {
                        *slot = bytes.get(from + i).copied().unwrap_or(0xA5);
                    }
                },
            )
        }
    }

    fn found(address: u64, anchor: SmbiosAnchor, major: u8, minor: u8) -> Smbios {
        Smbios::Found(SmbiosEntry {
            address,
            anchor,
            major,
            minor,
        })
    }

    #[test]
    fn the_contract_constants_are_those_of_basalte() {
        assert_eq!(BOOT_INFO_SMBIOS, 0x20);
        assert_eq!(BOOT_INFO_SMBIOS_BYTES, core::mem::size_of::<u64>());
    }

    #[test]
    fn smbios_3_alone_is_handed_over() {
        let memory = Memory::new().with(AT3, &entry3(3, 4), 4096);
        let smbios = memory.find(Some(AT3), None);
        assert_eq!(smbios, found(AT3, SmbiosAnchor::Three, 3, 4));
        assert_eq!(smbios.entry(), Some(AT3));
        assert_eq!(
            std::format!("{smbios}"),
            "boot: smbios: version 3.4 (_SM3_ entry point), handed to the kernel"
        );
    }

    #[test]
    fn smbios_2_alone_is_handed_over() {
        let memory = Memory::new().with(AT2, &entry2(2, 8), 4096);
        let smbios = memory.find(None, Some(AT2));
        assert_eq!(smbios, found(AT2, SmbiosAnchor::Two, 2, 8));
        assert_eq!(
            std::format!("{smbios}"),
            "boot: smbios: version 2.8 (_SM_ entry point), handed to the kernel"
        );
        // La version 2.1 annonçait 0x1E pour la même structure.
        let mut old = entry2(2, 1);
        old[5] = 0x1E;
        fix(&mut old, 4, 0, 0x1E);
        let memory = Memory::new().with(AT2, &old, 4096);
        assert_eq!(memory.find(None, Some(AT2)), found(AT2, SmbiosAnchor::Two, 2, 1));
    }

    #[test]
    fn with_both_smbios_3_wins() {
        let memory = Memory::new()
            .with(AT3, &entry3(3, 6), 4096)
            .with(AT2, &entry2(2, 8), 4096);
        assert_eq!(
            memory.find(Some(AT3), Some(AT2)),
            found(AT3, SmbiosAnchor::Three, 3, 6)
        );
    }

    #[test]
    fn without_any_nothing_is_handed_over_and_nothing_is_read() {
        let memory = Memory::new().with(AT3, &entry3(3, 4), 4096);
        let smbios = memory.find(None, None);
        assert_eq!(smbios, Smbios::Absent);
        assert_eq!(smbios.entry(), None);
        assert_eq!(*memory.reads.borrow(), 0);
        assert_eq!(
            std::format!("{smbios}"),
            "boot: smbios: none in the configuration table"
        );
    }

    #[test]
    fn a_wrong_checksum_hands_nothing_over() {
        let mut bad = entry3(3, 4);
        bad[9] ^= 1;
        let memory = Memory::new().with(AT3, &bad, 4096);
        let smbios = memory.find(Some(AT3), None);
        assert_eq!(
            smbios,
            Smbios::Refused(SmbiosAnchor::Three, SmbiosRefusal::BadChecksum)
        );
        assert_eq!(smbios.entry(), None);
        assert_eq!(
            std::format!("{smbios}"),
            "boot: smbios: _SM3_ entry point refused (bad checksum), nothing handed to the kernel"
        );
        let mut bad = entry2(2, 8);
        bad[8] ^= 1;
        let memory = Memory::new().with(AT2, &bad, 4096);
        assert_eq!(
            memory.find(None, Some(AT2)),
            Smbios::Refused(SmbiosAnchor::Two, SmbiosRefusal::BadChecksum)
        );
        // Format 2.x : la seconde ancre et sa somme comptent aussi.
        let mut bad = entry2(2, 8);
        bad[16] = b'X';
        fix(&mut bad, 4, 0, ENTRY2_BYTES);
        let memory = Memory::new().with(AT2, &bad, 4096);
        assert_eq!(
            memory.find(None, Some(AT2)),
            Smbios::Refused(SmbiosAnchor::Two, SmbiosRefusal::BadIntermediate)
        );
        let mut bad = entry2(2, 8);
        bad[22] ^= 1;
        fix(&mut bad, 4, 0, ENTRY2_BYTES);
        let memory = Memory::new().with(AT2, &bad, 4096);
        assert_eq!(
            memory.find(None, Some(AT2)),
            Smbios::Refused(SmbiosAnchor::Two, SmbiosRefusal::BadIntermediate)
        );
    }

    #[test]
    fn an_absurd_length_hands_nothing_over() {
        for length in [0, 1, 0x17, 0x21, 0xFF] {
            let mut bad = entry3(3, 4);
            bad[6] = length;
            fix(&mut bad, 5, 0, ENTRY3_BYTES);
            let memory = Memory::new().with(AT3, &bad, 4096);
            assert_eq!(
                memory.find(Some(AT3), None),
                Smbios::Refused(SmbiosAnchor::Three, SmbiosRefusal::BadLength),
                "{length:#x}"
            );
        }
        for length in [0, 0x1D, 0x20, 0xFF] {
            let mut bad = entry2(2, 8);
            bad[5] = length;
            fix(&mut bad, 4, 0, ENTRY2_BYTES);
            let memory = Memory::new().with(AT2, &bad, 4096);
            assert_eq!(
                memory.find(None, Some(AT2)),
                Smbios::Refused(SmbiosAnchor::Two, SmbiosRefusal::BadLength),
                "{length:#x}"
            );
        }
        // Une longueur de 3.x plus grande que 0x18, dans les bornes : lue
        // jusqu'au bout, si la carte le permet.
        let mut long = entry3(3, 7);
        long.extend([0; 4]);
        long[6] = 0x1C;
        fix(&mut long, 5, 0, 0x1C);
        let memory = Memory::new().with(AT3, &long, 4096);
        assert_eq!(
            memory.find(Some(AT3), None),
            found(AT3, SmbiosAnchor::Three, 3, 7)
        );
        let memory = Memory::new().with(AT3, &long, 0x1B);
        assert_eq!(
            memory.find(Some(AT3), None),
            Smbios::Refused(SmbiosAnchor::Three, SmbiosRefusal::NotFirmwareMemory)
        );
    }

    #[test]
    fn nothing_is_read_beyond_what_the_memory_map_allows() {
        // Hors de toute région du micrologiciel : aucune lecture.
        let memory = Memory::new().with(AT3, &entry3(3, 4), 4096);
        let smbios = memory.find(Some(0x1000), None);
        assert_eq!(
            smbios,
            Smbios::Refused(SmbiosAnchor::Three, SmbiosRefusal::NotFirmwareMemory)
        );
        assert_eq!(*memory.reads.borrow(), 0);
        // Région qui finit avant la fin du point d'entrée : aucune lecture.
        let memory = Memory::new().with(AT3, &entry3(3, 4), 0x17);
        assert_eq!(
            memory.find(Some(AT3), None),
            Smbios::Refused(SmbiosAnchor::Three, SmbiosRefusal::NotFirmwareMemory)
        );
        assert_eq!(*memory.reads.borrow(), 0);
        let memory = Memory::new().with(AT2, &entry2(2, 8), 0x1E);
        assert_eq!(
            memory.find(None, Some(AT2)),
            Smbios::Refused(SmbiosAnchor::Two, SmbiosRefusal::NotFirmwareMemory)
        );
        // Région exactement de la taille du point d'entrée : lu, sans un
        // octet de plus (la fausse mémoire fait échouer toute autre lecture).
        let memory = Memory::new().with(AT3, &entry3(3, 4), ENTRY3_BYTES as u64);
        assert_eq!(
            memory.find(Some(AT3), None),
            found(AT3, SmbiosAnchor::Three, 3, 4)
        );
        let memory = Memory::new().with(AT2, &entry2(2, 8), ENTRY2_BYTES as u64);
        assert_eq!(
            memory.find(None, Some(AT2)),
            found(AT2, SmbiosAnchor::Two, 2, 8)
        );
        // Adresse nulle, ou au bout de l'espace d'adressage : rien de lu.
        let memory = Memory::new().with(0, &entry3(3, 4), 4096);
        assert_eq!(
            memory.find(Some(0), None),
            Smbios::Refused(SmbiosAnchor::Three, SmbiosRefusal::NullAddress)
        );
        assert_eq!(
            memory.find(Some(u64::MAX - 3), None),
            Smbios::Refused(SmbiosAnchor::Three, SmbiosRefusal::NotFirmwareMemory)
        );
        assert_eq!(*memory.reads.borrow(), 0);
    }

    #[test]
    fn the_anchor_must_be_that_of_the_announced_format() {
        // Un point d'entrée 2.x sous le GUID de SMBIOS 3, et l'inverse.
        let memory = Memory::new()
            .with(AT3, &entry2(2, 8), 4096)
            .with(AT2, &entry3(3, 4), 4096);
        assert_eq!(
            memory.find(Some(AT3), None),
            Smbios::Refused(SmbiosAnchor::Three, SmbiosRefusal::NoAnchor)
        );
        assert_eq!(
            memory.find(None, Some(AT2)),
            Smbios::Refused(SmbiosAnchor::Two, SmbiosRefusal::NoAnchor)
        );
        let memory = Memory::new().with(AT3, &[0xFF; 64], 4096);
        assert_eq!(
            memory.find(Some(AT3), None),
            Smbios::Refused(SmbiosAnchor::Three, SmbiosRefusal::NoAnchor)
        );
    }

    #[test]
    fn a_refused_smbios_3_falls_back_on_smbios_2() {
        let mut bad = entry3(3, 4);
        bad[10] ^= 0x80;
        let memory = Memory::new()
            .with(AT3, &bad, 4096)
            .with(AT2, &entry2(2, 8), 4096);
        assert_eq!(
            memory.find(Some(AT3), Some(AT2)),
            found(AT2, SmbiosAnchor::Two, 2, 8)
        );
        // Les deux refusés : la raison du premier examiné.
        let mut bad2 = entry2(2, 8);
        bad2[5] = 0x40;
        let memory = Memory::new().with(AT3, &bad, 4096).with(AT2, &bad2, 4096);
        assert_eq!(
            memory.find(Some(AT3), Some(AT2)),
            Smbios::Refused(SmbiosAnchor::Three, SmbiosRefusal::BadChecksum)
        );
    }

    #[test]
    fn every_refusal_has_its_own_words() {
        let all = [
            SmbiosRefusal::NullAddress,
            SmbiosRefusal::NotFirmwareMemory,
            SmbiosRefusal::NoAnchor,
            SmbiosRefusal::BadLength,
            SmbiosRefusal::BadChecksum,
            SmbiosRefusal::BadIntermediate,
        ];
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert_ne!(a.as_str(), b.as_str());
            }
        }
    }
}
