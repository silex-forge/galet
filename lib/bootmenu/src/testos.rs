//! Conventions de `galet-testos`, l'application UEFI de test qui joue
//! « l'autre système » dans les scénarios QEMU, partagées avec le banc de
//! test `xtask` : ce que l'une inscrit ou écrit, et que l'autre attend, n'a
//! qu'une définition.

use core::ops::Range;

use crate::device_path::{
    HARD_DRIVE_NODE_SIZE, PARTITION_FORMAT_AT, SIGNATURE_AT, first_node, is_hard_drive,
};

/// Description de l'entrée `Boot0100` que `galet-testos` inscrit.
pub const DESCRIPTION: &str = "Silex test OS";

/// Fichier de `galet-testos` sur l'ESP de l'exécution vérifiée, à la
/// manière UEFI (depuis la racine du volume, séparateur `\`) : désigné par
/// `Boot0100`, placé là par `xtask`.
pub const FILE_PATH: &str = "\\EFI\\testos\\testos.efi";

/// Identifiants des entrées inactives que `galet-testos` ajoute à
/// `BootOrder`, avant `Boot0100`, avec `register-large-bootorder` :
/// `BootOrder` dépasse alors les 128 identifiants du tampon sur la pile du
/// chargeur et les 512 octets de l'ancienne lecture de testos. Chacun a une
/// variable `Boot####` inactive : OVMF retire de `BootOrder`, au démarrage
/// suivant, tout identifiant sans variable, et le menu ignore une entrée
/// inactive.
pub const PADDING_IDS: Range<u16> = 0x2000..0x2000 + 300;

/// Description de l'entrée inscrite avec `register-self-entries` qui
/// désigne le chargeur de secours (`\EFI\BOOT\BOOTX64.EFI`, Silex) de la
/// partition même de testos, qui est celle de Silex : le menu doit la
/// cacher.
pub const SELF_HERE: &str = "Silex on this volume";
/// Description de l'entrée inscrite avec `register-self-entries` qui
/// désigne le même fichier sur une autre partition (signature forgée,
/// [`other_partition`]) : le chargeur de secours d'un autre volume, que le
/// menu doit proposer.
pub const SELF_ELSEWHERE: &str = "Silex on another volume";

/// Aide aux tests, absente du chargeur : copie dans `out` le nœud
/// « Hard Drive » `node` en changeant le premier octet de sa signature
/// (significatif pour MBR comme pour GPT). Le nœud obtenu désigne une autre
/// partition ([`crate::same_partition`] faux), aux mêmes numéro, début,
/// taille et format ; `galet-testos` s'en sert pour forger l'entrée
/// [`SELF_ELSEWHERE`]. Renvoie sa taille ; `None` si `node` n'est pas un
/// nœud « Hard Drive » complet ou si `out` est trop petit.
pub fn other_partition(node: &[u8], out: &mut [u8]) -> Option<usize> {
    let (kind, subkind, raw, _) = first_node(node)?;
    if !is_hard_drive(kind, subkind) || raw.len() < HARD_DRIVE_NODE_SIZE {
        return None;
    }
    let copy = out.get_mut(..raw.len())?;
    copy.copy_from_slice(raw);
    *copy.get_mut(SIGNATURE_AT)? ^= 0xFF;
    Some(raw.len())
}

/// Entrées inscrites avec `register-many-entries` après `Boot0100`, toutes
/// vers le fichier de testos : avec elle, une de plus que les autres
/// systèmes que le menu propose ([`crate::MAX_OTHER_ENTRIES`]), si bien que
/// les deux dernières ne trouvent pas de place. La première n'a pas de
/// description (le menu la nomme `Boot0103`), les autres
/// [`EXTRA_DESCRIPTION`].
pub const EXTRA_IDS: Range<u16> = 0x0103..0x0103 + crate::MAX_OTHER_ENTRIES as u16 + 1;
/// Description des entrées [`EXTRA_IDS`], sauf la première.
pub const EXTRA_DESCRIPTION: &str = "Silex test OS extra";
/// Entrée inscrite en dernier avec `register-many-entries`, plus grande que
/// [`crate::MAX_ENTRY_BYTES`] (données optionnelles de
/// [`TOO_LARGE_DATA`] octets) : le menu la signale sans la lire.
pub const TOO_LARGE_ID: u16 = EXTRA_IDS.end;
/// Taille des données optionnelles de l'entrée [`TOO_LARGE_ID`].
pub const TOO_LARGE_DATA: usize = crate::MAX_ENTRY_BYTES + 512;
/// Description de l'entrée [`TOO_LARGE_ID`].
pub const TOO_LARGE_DESCRIPTION: &str = "Silex too large";

/// Inscription réussie.
pub const REGISTERED: &str = "testos: registered";
/// Début de toute ligne de démarrage de testos.
pub const STARTED: &str = "testos: started";
/// Démarré avec les options de chargement `galet-testos`.
pub const STARTED_OK: &str = "testos: started (options ok)";
/// Démarré avec les options `galet-testos-return` : il rend la main.
pub const STARTED_RETURNING: &str = "testos: started (options ok), returning";
/// Démarré avec les options `galet-testos-return-mode` : il pose un autre
/// mode d'écran que celui où il a été lancé (le deuxième du GOP), puis rend
/// la main, comme un système qui change de mode et revient.
pub const STARTED_MODE_CHANGED: &str =
    "testos: started (options ok), screen mode changed, returning";
/// Démarré avec les options `galet-testos-disconnect` : les pilotes de son
/// volume sont déconnectés (plus de système de fichiers), il rend la main.
pub const STARTED_DISCONNECTED: &str =
    "testos: started (options ok), volume disconnected, returning";
/// Démarré sans les options attendues.
pub const STARTED_MISSING: &str = "testos: started (options MISSING)";
/// Démarré sans options de chargement (entrée sans données optionnelles).
pub const STARTED_NO_OPTIONS: &str = "testos: started (no options)";
/// Ligne écrite au démarrage quand la partition de testos (celle de son
/// entrée) est une partition MBR.
pub const ON_MBR_PARTITION: &str = "testos: on an MBR partition";
/// Même ligne pour une partition GPT.
pub const ON_GPT_PARTITION: &str = "testos: on a GPT partition";
/// Même ligne pour un autre format, ou un nœud illisible.
pub const ON_UNKNOWN_PARTITION: &str = "testos: on a partition of unknown format";

/// Ligne qui nomme le format de la partition du nœud « Hard Drive »
/// `node` (format 1 MBR, 2 GPT).
pub fn partition_line(node: &[u8]) -> &'static str {
    let format = first_node(node)
        .filter(|&(kind, subkind, _, _)| is_hard_drive(kind, subkind))
        .and_then(|(_, _, raw, _)| raw.get(PARTITION_FORMAT_AT).copied());
    match format {
        Some(1) => ON_MBR_PARTITION,
        Some(2) => ON_GPT_PARTITION,
        _ => ON_UNKNOWN_PARTITION,
    }
}

/// Début de la ligne qui donne le nombre d'identifiants de `BootOrder`
/// (suivi du nombre puis de ` ids`).
pub const BOOT_ORDER_HOLDS: &str = "testos: boot order holds ";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_start_line_begins_with_the_common_prefix() {
        for line in [
            STARTED_OK,
            STARTED_RETURNING,
            STARTED_DISCONNECTED,
            STARTED_MODE_CHANGED,
            STARTED_MISSING,
            STARTED_NO_OPTIONS,
        ] {
            assert!(line.starts_with(STARTED), "{line}");
        }
        assert!(STARTED_RETURNING.starts_with(STARTED_OK));
        assert!(STARTED_DISCONNECTED.starts_with(STARTED_OK));
        assert!(STARTED_MODE_CHANGED.starts_with(STARTED_OK));
    }

    #[test]
    fn other_partition_is_a_test_aid_of_this_module() {
        // Nœud « Hard Drive » GPT minimal : en-tête (4 octets) puis 38 octets.
        let mut node = [0u8; 42];
        node[..4].copy_from_slice(&[0x04, 0x01, 42, 0]);
        let mut out = [0u8; 42];
        assert_eq!(other_partition(&node, &mut out), Some(42));
        assert!(!crate::same_partition(&node, &out));
    }

    #[test]
    fn the_partition_line_names_the_format_of_the_hard_drive_node() {
        let mut node = [0u8; 42];
        node[..4].copy_from_slice(&[0x04, 0x01, 42, 0]);
        for (format, line) in [
            (1, ON_MBR_PARTITION),
            (2, ON_GPT_PARTITION),
            (3, ON_UNKNOWN_PARTITION),
        ] {
            node[PARTITION_FORMAT_AT] = format;
            assert_eq!(partition_line(&node), line);
        }
        // Pas un nœud « Hard Drive » : format inconnu.
        node[1] = 0x04;
        node[PARTITION_FORMAT_AT] = 1;
        assert_eq!(partition_line(&node), ON_UNKNOWN_PARTITION);
        assert_eq!(partition_line(&[]), ON_UNKNOWN_PARTITION);
    }

    #[test]
    fn many_entries_leave_two_without_a_place_and_add_a_too_large_one() {
        // Boot0100 et les entrées supplémentaires : deux de trop.
        assert_eq!(1 + EXTRA_IDS.len(), crate::MAX_OTHER_ENTRIES + 2);
        for id in [0x0100, 0x0101, 0x0102] {
            assert!(!EXTRA_IDS.contains(&id) && id != TOO_LARGE_ID);
        }
        assert!(!PADDING_IDS.contains(&TOO_LARGE_ID));
        const { assert!(TOO_LARGE_DATA > crate::MAX_ENTRY_BYTES) };
    }

    #[test]
    fn the_padding_pushes_boot_order_past_128_ids_and_512_bytes() {
        assert!(PADDING_IDS.len() > 128);
        assert!(PADDING_IDS.len() * 2 > 512);
        assert!(!PADDING_IDS.contains(&0x0100));
    }
}
