//! Journal du noyau préservé d'un démarrage à l'autre (contrat de
//! démarrage 11 de Basalte) : choix de l'adresse de la région, et ce que
//! le chargeur dit de ce qu'il y a retrouvé. Le format de la région est
//! celui de `basalte_boot_info::dmesg` ; rien ici ne le lit.

use core::fmt;

/// Type UEFI de la mémoire libre (`EfiConventionalMemory`).
pub const EFI_CONVENTIONAL_MEMORY: u32 = 7;
/// Plus basse adresse de la région : le premier mégaoctet est laissé au
/// micrologiciel (tables historiques, tremplins).
pub const LOG_FLOOR: u64 = 1 << 20;

const PAGE: u64 = 4096;

/// Adresse de la région du journal préservé, de `pages` pages, d'après la
/// carte mémoire du micrologiciel (`map` : type UEFI, début, pages, dans
/// n'importe quel ordre) : la plus basse adresse alignée sur une page, à
/// partir de [`LOG_FLOOR`], où `pages` pages tiennent dans un seul
/// descripteur de mémoire libre et finissent au plus à `last` (dernier
/// octet admis). La règle ne dépend que de la carte : tant que le
/// micrologiciel présente la même mémoire libre basse, l'adresse est la
/// même d'un démarrage à l'autre, sans rien écrire nulle part. `None` si
/// aucun descripteur ne convient.
///
/// La carte est lue sans confiance : arithmétique saturée, descripteurs
/// vides ou débordants ignorés.
pub fn log_address(
    map: impl IntoIterator<Item = (u32, u64, u64)>,
    pages: u64,
    last: u64,
) -> Option<u64> {
    let bytes = pages.checked_mul(PAGE).filter(|&b| b != 0)?;
    map.into_iter()
        .filter(|&(ty, _, _)| ty == EFI_CONVENTIONAL_MEMORY)
        .filter_map(|(_, start, count)| {
            let end = start.checked_add(count.checked_mul(PAGE)?)?;
            let at = start.max(LOG_FLOOR).checked_next_multiple_of(PAGE)?;
            let log_end = at.checked_add(bytes)?;
            (log_end <= end && log_end - 1 <= last).then_some(at)
        })
        .min()
}

/// Texte du journal que les constructions de test du chargeur écrivent
/// dans la région (`selftest-dmesg-seed`) ; le banc le cherche dans
/// `dmesg.log`.
pub const SELFTEST_LOG: &str = "silex 0.0.0\nseed: kernel log left by the previous boot\n";

/// Ce que le chargeur a fait du journal du démarrage précédent ; affiché
/// en une ligne (`dmesg: …`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogReport {
    /// Aucune région n'a pu être réservée : le noyau n'en recevra pas.
    NoRegion,
    /// Région réservée, sans journal (mémoire neuve, ou réécrite).
    Empty,
    /// Région refusée par la vérification (raison courte).
    Refused(&'static str),
    /// Journal intègre, écrit dans le fichier.
    Written {
        bytes: usize,
        lost: u64,
        panicked: bool,
        rested: bool,
    },
    /// Journal intègre, mais le fichier n'a pas pu être écrit (étape en
    /// échec) : il reste dans la région, le démarrage continue.
    NotWritten { bytes: usize, step: &'static str },
}

impl LogReport {
    /// Vrai si l'utilisateur doit le lire même sans l'avoir demandé.
    pub const fn is_warning(&self) -> bool {
        matches!(
            self,
            Self::NoRegion | Self::Refused(_) | Self::NotWritten { .. }
        )
    }
}

/// Fichier nommé par les lignes de [`LogReport`] (celui du contrat,
/// `basalte_boot_info::dmesg::DMESG_PATH` ; un test du banc les compare).
pub const DMESG_PATH: &str = "\\silex\\dmesg.log";
/// Le journal précédent, gardé par la rotation.
pub const DMESG_OLD_PATH: &str = "\\silex\\dmesg.old";

impl fmt::Display for LogReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::NoRegion => f.write_str("dmesg: warning: no memory kept for the kernel log"),
            Self::Empty => f.write_str("dmesg: no previous kernel log"),
            Self::Refused(reason) => {
                write!(f, "dmesg: warning: previous kernel log refused: {reason}")
            }
            Self::Written {
                bytes,
                lost,
                panicked,
                rested,
            } => {
                write!(f, "dmesg: previous kernel log ({bytes} bytes")?;
                if lost != 0 {
                    write!(f, ", {lost} older bytes lost")?;
                }
                if panicked {
                    f.write_str(", PANIC")?;
                }
                if rested {
                    f.write_str(", reached rest")?;
                }
                write!(f, ") written to {DMESG_PATH}")
            }
            Self::NotWritten { bytes, step } => write!(
                f,
                "dmesg: warning: previous kernel log ({bytes} bytes) NOT written to {DMESG_PATH}: {step}"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::string::ToString;

    const FREE: u32 = EFI_CONVENTIONAL_MEMORY;
    const LAST: u64 = (1 << 40) - 1;

    #[test]
    fn the_region_is_the_lowest_free_room_from_one_mebibyte() {
        // Carte à l'image d'OVMF : mémoire basse, puis libre dès 1 Mio.
        let map = [
            (FREE, 0x1000, 0x9F),
            (FREE, 0x10_0000, 0x700),
            (10, 0x80_0000, 8),
            (FREE, 0x80_8000, 0x1000),
        ];
        assert_eq!(log_address(map, 16, LAST), Some(0x10_0000));
        // L'ordre de la carte ne compte pas.
        let mut reversed = map;
        reversed.reverse();
        assert_eq!(log_address(reversed, 16, LAST), Some(0x10_0000));
        // Un descripteur à cheval sur 1 Mio : à partir de 1 Mio.
        assert_eq!(
            log_address([(FREE, 0x8_0000, 0x200)], 16, LAST),
            Some(0x10_0000)
        );
        // Début non aligné : arrondi à la page suivante.
        assert_eq!(
            log_address([(FREE, 0x20_0800, 17)], 16, LAST),
            Some(0x20_1000)
        );
    }

    #[test]
    fn only_free_memory_wide_enough_and_under_the_limit_is_taken() {
        // Trop court dès 1 Mio : le suivant.
        let map = [
            (FREE, 0x10_0000, 15),
            (4, 0x20_0000, 64),
            (FREE, 0x30_0000, 16),
        ];
        assert_eq!(log_address(map, 16, LAST), Some(0x30_0000));
        // Rien sous 1 Mio, rien d'un autre type.
        assert_eq!(
            log_address([(FREE, 0, 0x100), (2, 0x10_0000, 64)], 16, LAST),
            None
        );
        // Dernier octet admis : exactement la fin, pas un octet de plus.
        let one = [(FREE, 0x10_0000, 16)];
        assert_eq!(log_address(one, 16, 0x10_FFFF), Some(0x10_0000));
        assert_eq!(log_address(one, 16, 0x10_FFFE), None);
        assert_eq!(log_address(one, 0, LAST), None);
        assert_eq!(log_address([], 16, LAST), None);
    }

    #[test]
    fn a_hostile_map_never_overflows() {
        let map = [
            (FREE, u64::MAX - 0xFFF, 16),
            (FREE, 0x10_0000, u64::MAX),
            (FREE, u64::MAX, u64::MAX),
            (FREE, 0x40_0000, 0),
        ];
        assert_eq!(log_address(map, 16, u64::MAX), None);
        assert_eq!(
            log_address([(FREE, 0x10_0000, 16)], u64::MAX, u64::MAX),
            None
        );
    }

    #[test]
    fn each_report_is_one_plain_line() {
        let written = LogReport::Written {
            bytes: 1234,
            lost: 0,
            panicked: false,
            rested: true,
        };
        assert_eq!(
            written.to_string(),
            "dmesg: previous kernel log (1234 bytes, reached rest) written to \\silex\\dmesg.log"
        );
        let panicked = LogReport::Written {
            bytes: 65472,
            lost: 10,
            panicked: true,
            rested: false,
        };
        assert_eq!(
            panicked.to_string(),
            "dmesg: previous kernel log (65472 bytes, 10 older bytes lost, PANIC) written to \\silex\\dmesg.log"
        );
        let failed = LogReport::NotWritten {
            bytes: 7,
            step: "cannot create the file",
        };
        assert_eq!(
            failed.to_string(),
            "dmesg: warning: previous kernel log (7 bytes) NOT written to \\silex\\dmesg.log: cannot create the file"
        );
        assert_eq!(
            LogReport::Refused("text checksum").to_string(),
            "dmesg: warning: previous kernel log refused: text checksum"
        );
        assert_eq!(
            LogReport::Empty.to_string(),
            "dmesg: no previous kernel log"
        );
        for (report, warning) in [
            // Audit 4.1.7 : la ligne dit « warning », l'avertissement aussi.
            (LogReport::NoRegion, true),
            (LogReport::Empty, false),
            (written, false),
            (failed, true),
            (LogReport::Refused("x"), true),
        ] {
            assert_eq!(report.is_warning(), warning, "{report:?}");
            assert!(report.to_string().starts_with("dmesg: "));
            assert!(!report.to_string().contains('\n'));
        }
    }
}
