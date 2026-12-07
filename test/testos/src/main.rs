//! `silex-testos` : application UEFI de test qui joue « l'autre système »
//! dans les scénarios QEMU du menu de démarrage.
//!
//! Sans variable `Boot0100` : l'inscrit en forme courte, comme Windows ou
//! `efibootmgr` (description `Silex test OS`, chemin = nœud « Hard Drive » de
//! son volume + `\EFI\testos\testos.efi`, données optionnelles = la chaîne
//! UTF-16LE `silex-testos`, ou `silex-testos-return` avec la fonctionnalité
//! `register-return`), l'ajoute à la fin de `BootOrder`, écrit
//! `testos: registered` et arrête QEMU par `isa-debug-exit` (code 33).
//!
//! Sinon, selon ses options de chargement : `silex-testos` → écrit
//! `testos: started (options ok)` et arrête QEMU (code 33) ;
//! `silex-testos-return` → écrit `testos: started (options ok), returning`
//! et rend la main à l'image qui l'a lancé ; autre chose → écrit
//! `testos: started (options MISSING)` et arrête QEMU (code 33).
#![no_std]
#![no_main]

use core::arch::asm;
use core::panic::PanicInfo;

use silex_bootmenu::{boot_order_ids, hard_drive_node};
use uefi::boot::{self, OpenProtocolAttributes, OpenProtocolParams};
use uefi::proto::device_path::DevicePath;
use uefi::proto::loaded_image::LoadedImage;
use uefi::runtime::{self, VariableAttributes, VariableVendor};
use uefi::{CStr16, Status, cstr16, entry, println};

/// Port d'E/S du périphérique `isa-debug-exit` de QEMU.
const EXIT_PORT: u16 = 0xf4;
/// Valeur écrite pour un arrêt réussi (QEMU sort avec le code 33).
const EXIT_SUCCESS: u32 = 0x10;
/// Valeur écrite pour un arrêt en échec (QEMU sort avec le code 35).
const EXIT_FAILURE: u32 = 0x11;
/// Identifiant de l'entrée inscrite (variable `Boot0100`).
const BOOT_ID: u16 = 0x0100;
const BOOT_VARIABLE: &CStr16 = cstr16!("Boot0100");
const BOOT_ORDER: &CStr16 = cstr16!("BootOrder");
const DESCRIPTION: &str = "Silex test OS";
const FILE_PATH: &str = "\\EFI\\testos\\testos.efi";
/// Options de chargement (UTF-16LE sans zéro final) qui font arrêter QEMU.
const OPTIONS_EXIT: &str = "silex-testos";
/// Options de chargement qui font rendre la main au lanceur.
const OPTIONS_RETURN: &str = "silex-testos-return";
/// Données optionnelles inscrites dans `Boot0100` : le chargeur doit les
/// transmettre comme options de chargement.
const OPTIONAL_DATA: &str = if cfg!(feature = "register-return") {
    OPTIONS_RETURN
} else {
    OPTIONS_EXIT
};
/// Taille du tampon de l'`EFI_LOAD_OPTION` construite.
const OPTION_MAX: usize = 1024;
/// Taille maximale lue de `BootOrder` (identifiants de 2 octets).
const BOOT_ORDER_MAX: usize = 512;
/// Nœud « Media / File Path » (type 4, sous-type 4).
const FILE_PATH_NODE: [u8; 2] = [0x04, 0x04];
/// Nœud de fin de chemin de périphérique (type 0x7F, sous-type 0xFF, 4 octets).
const END_NODE: [u8; 4] = [0x7F, 0xFF, 0x04, 0x00];

#[entry]
fn main() -> Status {
    let code = if variable_exists(BOOT_VARIABLE) {
        if received_options(OPTIONS_RETURN) {
            println!("testos: started (options ok), returning");
            return Status::SUCCESS;
        }
        if received_options(OPTIONS_EXIT) {
            println!("testos: started (options ok)");
        } else {
            println!("testos: started (options MISSING)");
        }
        EXIT_SUCCESS
    } else {
        match register() {
            Ok(()) => {
                println!("testos: registered");
                EXIT_SUCCESS
            }
            Err(err) => {
                println!("testos: error: cannot register ({:?})", err.status());
                EXIT_FAILURE
            }
        }
    };
    exit_qemu(code)
}

/// Attributs des variables de démarrage : non volatiles, lisibles pendant
/// et après les services de démarrage.
fn boot_variable_attributes() -> VariableAttributes {
    VariableAttributes::NON_VOLATILE
        | VariableAttributes::BOOTSERVICE_ACCESS
        | VariableAttributes::RUNTIME_ACCESS
}

fn variable_exists(name: &CStr16) -> bool {
    let mut probe = [0; 1];
    match runtime::get_variable(name, &VariableVendor::GLOBAL_VARIABLE, &mut probe) {
        Ok(_) => true,
        Err(err) => err.status() == Status::BUFFER_TOO_SMALL,
    }
}

/// Vrai si `bytes` est exactement `text` (ASCII) en UTF-16LE.
fn is_utf16_of(bytes: &[u8], text: &str) -> bool {
    bytes.len() == text.len() * 2
        && bytes
            .chunks_exact(2)
            .zip(text.bytes())
            .all(|(unit, byte)| unit == [byte, 0])
}

/// Vrai si les options de chargement reçues sont exactement `text` en UTF-16LE.
fn received_options(text: &str) -> bool {
    boot::open_protocol_exclusive::<LoadedImage>(boot::image_handle()).is_ok_and(|image| {
        image
            .load_options_as_bytes()
            .is_some_and(|options| is_utf16_of(options, text))
    })
}

/// Inscrit `Boot0100` et l'ajoute à la fin de `BootOrder` (créé s'il manque).
fn register() -> uefi::Result {
    let mut option = [0; OPTION_MAX];
    let len = build_load_option(&mut option)?;
    let option = option.get(..len).ok_or(Status::BUFFER_TOO_SMALL)?;
    runtime::set_variable(
        BOOT_VARIABLE,
        &VariableVendor::GLOBAL_VARIABLE,
        boot_variable_attributes(),
        option,
    )?;

    let mut order = [0; BOOT_ORDER_MAX + 2];
    let read = runtime::get_variable(
        BOOT_ORDER,
        &VariableVendor::GLOBAL_VARIABLE,
        &mut order[..BOOT_ORDER_MAX],
    );
    let used = match read {
        // Longueur impaire : l'octet final isolé n'est pas un identifiant.
        Ok((data, _)) => data.len() & !1,
        Err(err) if err.status() == Status::NOT_FOUND => 0,
        Err(err) => return Err(err.status().into()),
    };
    let current = order.get(..used).ok_or(Status::BUFFER_TOO_SMALL)?;
    if boot_order_ids(current).any(|id| id == BOOT_ID) {
        return Ok(());
    }
    let end = used + 2;
    order
        .get_mut(used..end)
        .ok_or(Status::BUFFER_TOO_SMALL)?
        .copy_from_slice(&BOOT_ID.to_le_bytes());
    runtime::set_variable(
        BOOT_ORDER,
        &VariableVendor::GLOBAL_VARIABLE,
        boot_variable_attributes(),
        order.get(..end).ok_or(Status::BUFFER_TOO_SMALL)?,
    )
}

/// Écriture séquentielle dans un tampon fixe.
struct Writer<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl Writer<'_> {
    fn bytes(&mut self, bytes: &[u8]) -> uefi::Result {
        let end = self.len + bytes.len();
        self.buf
            .get_mut(self.len..end)
            .ok_or(Status::BUFFER_TOO_SMALL)?
            .copy_from_slice(bytes);
        self.len = end;
        Ok(())
    }

    /// `text` (ASCII) en UTF-16LE.
    fn utf16(&mut self, text: &str) -> uefi::Result {
        for byte in text.bytes() {
            self.bytes(&u16::from(byte).to_le_bytes())?;
        }
        Ok(())
    }

    /// `text` (ASCII) en UTF-16LE suivi d'un zéro.
    fn utf16_with_nul(&mut self, text: &str) -> uefi::Result {
        self.utf16(text)?;
        self.bytes(&[0, 0])
    }
}

/// Taille en octets de `text` (ASCII) en UTF-16LE avec son zéro final.
fn utf16_with_nul_len(text: &str) -> usize {
    (text.len() + 1) * 2
}

/// Construit l'`EFI_LOAD_OPTION` de `Boot0100` (chemin court et données
/// optionnelles) dans `buf` ; renvoie sa taille.
fn build_load_option(buf: &mut [u8]) -> uefi::Result<usize> {
    let image = boot::open_protocol_exclusive::<LoadedImage>(boot::image_handle())?;
    let device = image.device().ok_or(Status::NOT_FOUND)?;
    // SAFETY: ouverture non exclusive (`GetProtocol`) : les pilotes du disque
    // qui utilisent ce protocole ne sont pas déconnectés ; il n'est que lu,
    // pendant que `volume` existe.
    let volume = unsafe {
        boot::open_protocol::<DevicePath>(
            OpenProtocolParams {
                handle: device,
                agent: boot::image_handle(),
                controller: None,
            },
            OpenProtocolAttributes::GetProtocol,
        )
    }?;
    let Some(partition) = hard_drive_node(volume.as_bytes()) else {
        println!("testos: error: the volume device path has no Hard Drive node");
        return Err(Status::NOT_FOUND.into());
    };

    let file_node_len = FILE_PATH_NODE.len() + 2 + utf16_with_nul_len(FILE_PATH);
    let path_len = partition.len() + file_node_len + END_NODE.len();
    let path_len = u16::try_from(path_len).map_err(|_| Status::BUFFER_TOO_SMALL)?;
    let file_node_len = u16::try_from(file_node_len).map_err(|_| Status::BUFFER_TOO_SMALL)?;

    let mut out = Writer { buf, len: 0 };
    // Attributs : bit 0 = entrée active.
    out.bytes(&1u32.to_le_bytes())?;
    out.bytes(&path_len.to_le_bytes())?;
    out.utf16_with_nul(DESCRIPTION)?;
    // Forme courte : la partition seule, sans le chemin matériel.
    out.bytes(partition)?;
    out.bytes(&FILE_PATH_NODE)?;
    out.bytes(&file_node_len.to_le_bytes())?;
    out.utf16_with_nul(FILE_PATH)?;
    out.bytes(&END_NODE)?;
    out.utf16(OPTIONAL_DATA)?;
    Ok(out.len)
}

/// Demande à QEMU de s'arrêter, puis attend indéfiniment (hors QEMU).
fn exit_qemu(code: u32) -> ! {
    // SAFETY: écriture 32 bits sur un port d'E/S, sans accès mémoire ni pile ;
    // une application UEFI s'exécute en anneau 0.
    unsafe {
        asm!("out dx, eax", in("dx") EXIT_PORT, in("eax") code, options(nomem, nostack, preserves_flags));
    }
    halt()
}

fn halt() -> ! {
    loop {
        // SAFETY: `hlt` suspend le processeur jusqu'à la prochaine
        // interruption ; il ne touche ni à la mémoire ni à la pile.
        unsafe {
            asm!("hlt", options(nomem, nostack, preserves_flags));
        }
    }
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    halt()
}
