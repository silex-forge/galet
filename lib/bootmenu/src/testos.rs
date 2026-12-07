//! Conventions de `silex-testos`, l'application UEFI de test qui joue
//! « l'autre système » dans les scénarios QEMU, partagées avec le banc de
//! test `xtask` : ce que l'une inscrit ou écrit, et que l'autre attend, n'a
//! qu'une définition.

use core::ops::Range;

/// Description de l'entrée `Boot0100` que `silex-testos` inscrit.
pub const DESCRIPTION: &str = "Silex test OS";

/// Fichier de `silex-testos` sur l'ESP de l'exécution vérifiée, à la
/// manière UEFI (depuis la racine du volume, séparateur `\`) : désigné par
/// `Boot0100`, placé là par `xtask`.
pub const FILE_PATH: &str = "\\EFI\\testos\\testos.efi";

/// Identifiants des entrées inactives que `silex-testos` ajoute à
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
/// `other_partition`) : le chargeur de secours d'un autre volume, que le
/// menu doit proposer.
pub const SELF_ELSEWHERE: &str = "Silex on another volume";

/// Inscription réussie.
pub const REGISTERED: &str = "testos: registered";
/// Début de toute ligne de démarrage de testos.
pub const STARTED: &str = "testos: started";
/// Démarré avec les options de chargement `silex-testos`.
pub const STARTED_OK: &str = "testos: started (options ok)";
/// Démarré avec les options `silex-testos-return` : il rend la main.
pub const STARTED_RETURNING: &str = "testos: started (options ok), returning";
/// Démarré sans les options attendues.
pub const STARTED_MISSING: &str = "testos: started (options MISSING)";
/// Début de la ligne qui donne le nombre d'identifiants de `BootOrder`
/// (suivi du nombre puis de ` ids`).
pub const BOOT_ORDER_HOLDS: &str = "testos: boot order holds ";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_start_line_begins_with_the_common_prefix() {
        for line in [STARTED_OK, STARTED_RETURNING, STARTED_MISSING] {
            assert!(line.starts_with(STARTED), "{line}");
        }
        assert!(STARTED_RETURNING.starts_with(STARTED_OK));
    }

    #[test]
    fn the_padding_pushes_boot_order_past_128_ids_and_512_bytes() {
        assert!(PADDING_IDS.len() > 128);
        assert!(PADDING_IDS.len() * 2 > 512);
        assert!(!PADDING_IDS.contains(&0x0100));
    }
}
