//! `galet-testos` : application UEFI de test qui joue « l'autre système »
//! dans les scénarios QEMU du menu de démarrage.
//!
//! Sans variable `Boot0100` : l'inscrit en forme courte, comme Windows ou
//! `efibootmgr` (description `Silex test OS`, chemin = nœud « Hard Drive » de
//! son volume + `\EFI\testos\testos.efi`, données optionnelles = la chaîne
//! UTF-16LE `galet-testos`, ou `galet-testos-return` avec la fonctionnalité
//! `register-return`), l'ajoute à la fin de `BootOrder` (lu quelle que soit
//! sa taille), écrit `testos: registered` et arrête QEMU par
//! `isa-debug-exit` (code 33). Avec `register-large-bootorder`, 300 entrées
//! inactives `Boot2000`… (`testos::PADDING_IDS` de `galet-bootmenu`) sont
//! d'abord ajoutées à `BootOrder`, et testos
//! écrit ensuite (inscrit comme lancé) `testos: boot order holds <n> ids`.
//! Avec `register-self-entries`, deux entrées désignant le fichier de Silex
//! (`\EFI\BOOT\BOOTX64.EFI`) suivent `Boot0100` : `Boot0101`
//! (`Silex on this volume`, partition de testos, qui est celle de Silex)
//! et `Boot0102` (`Silex on another volume`, signature de partition
//! forgée). Avec `register-many-entries`, `Boot0103`… (`testos::EXTRA_IDS`,
//! la première sans description) suivent `Boot0100` vers le même fichier,
//! deux de plus que le menu n'en propose, puis `testos::TOO_LARGE_ID`, plus
//! grande que ce que le chargeur lit.
//!
//! Avec `register-full-path`, `Boot0100` porte le chemin complet du volume
//! (chemin matériel, partition, fichier) ; avec `register-file-only`, le
//! seul nœud « fichier » ; avec `register-no-options`, aucune donnée
//! optionnelle.
//!
//! Sinon, selon ses options de chargement : `galet-testos` → écrit
//! `testos: started (options ok)` et arrête QEMU (code 33) ;
//! `galet-testos-return` → écrit `testos: started (options ok), returning`
//! et rend la main à l'image qui l'a lancé, console laissée en jaune sur
//! bleu ; `galet-testos-disconnect`
//! (inscrit avec `register-disconnect`) → déconnecte les pilotes de son
//! volume (sa partition, qui est aussi celle de Silex), vérifie qu'il
//! n'offre plus de système de fichiers, écrit `testos: started (options
//! ok), volume disconnected, returning` et rend la main ; aucune option →
//! écrit `testos: started (no options)` et arrête QEMU (code 33) ; autre
//! chose → écrit `testos: started (options MISSING)` et arrête QEMU. Avant
//! d'arrêter QEMU, il écrit le format de sa partition
//! (`testos: on an MBR partition`, ou GPT).
//!
//! Description, identifiants de rembourrage et lignes écrites sont définis
//! dans `galet_bootmenu::testos`, que le banc de test lit aussi.
#![no_std]
#![no_main]

use core::arch::asm;
use core::ops::Range;
use core::panic::PanicInfo;

use basalte_arch::qemu;
use galet_bootmenu::testos::{
    BOOT_ORDER_HOLDS, DESCRIPTION, EXTRA_DESCRIPTION, EXTRA_IDS, FILE_PATH, ON_UNKNOWN_PARTITION,
    PADDING_IDS, REGISTERED, SELF_ELSEWHERE, SELF_HERE, STARTED_DISCONNECTED, STARTED_MISSING,
    STARTED_MODE_CHANGED, STARTED_NO_OPTIONS, STARTED_OK, STARTED_RETURNING, TOO_LARGE_DATA,
    TOO_LARGE_DESCRIPTION, TOO_LARGE_ID, other_partition, partition_line,
};
use galet_bootmenu::{
    BOOT_ORDER_MAX_BYTES, END_NODE, FALLBACK_LOADER_PATH, SEEN_BYTES, SUBTYPE_FILE_PATH,
    TYPE_MEDIA, VariableRead, ascii_to_utf16le, boot_order_ids_marking, boot_variable_name,
    hard_drive_node, read_growing,
};
use uefi::boot::{self, MemoryType, OpenProtocolAttributes, OpenProtocolParams};
use uefi::proto::console::gop::GraphicsOutput;
use uefi::proto::console::text::Color;
use uefi::proto::device_path::DevicePath;
use uefi::proto::loaded_image::LoadedImage;
use uefi::proto::media::fs::SimpleFileSystem;
use uefi::runtime::{self, VariableAttributes, VariableVendor};
use uefi::{CStr16, Status, cstr16, entry, println, system};

/// Identifiant de l'entrée inscrite (variable `Boot0100`).
const BOOT_ID: u16 = 0x0100;
/// Entrées inscrites, après `Boot0100`, avec `register-self-entries` :
/// `Boot0101` (Silex de cette partition, à cacher) et `Boot0102` (le même
/// fichier sur une autre partition, à proposer).
const SELF_IDS: Range<u16> = 0x0101..0x0103;
const SELF_HERE_ID: u16 = SELF_IDS.start;
const SELF_ELSEWHERE_ID: u16 = SELF_IDS.start + 1;
/// Taille maximale du nœud « Hard Drive » forgé (42 octets selon UEFI).
const PARTITION_MAX: usize = 64;
const BOOT_ORDER: &CStr16 = cstr16!("BootOrder");
/// Options de chargement (UTF-16LE sans zéro final) qui font arrêter QEMU.
const OPTIONS_EXIT: &str = "galet-testos";
/// Options de chargement qui font rendre la main au lanceur.
const OPTIONS_RETURN: &str = "galet-testos-return";
/// Options de chargement qui font changer le mode d'écran puis rendre la main.
const OPTIONS_RETURN_MODE: &str = "galet-testos-return-mode";
/// Options de chargement qui font déconnecter son volume puis rendre la main.
const OPTIONS_DISCONNECT: &str = "galet-testos-disconnect";
/// Couleur du texte dans laquelle testos laisse la console quand il rend la
/// main : pas celle par défaut (gris clair).
const RETURN_FOREGROUND: Color = Color::Yellow;
/// Couleur du fond dans laquelle testos laisse la console quand il rend la
/// main : pas celle par défaut (noir).
const RETURN_BACKGROUND: Color = Color::Blue;
/// Données optionnelles inscrites dans `Boot0100` : le chargeur doit les
/// transmettre comme options de chargement.
const OPTIONAL_DATA: &str = if cfg!(feature = "register-return") {
    OPTIONS_RETURN
} else if cfg!(feature = "register-disconnect") {
    OPTIONS_DISCONNECT
} else if cfg!(feature = "register-return-mode") {
    OPTIONS_RETURN_MODE
} else if cfg!(feature = "register-no-options") {
    ""
} else {
    OPTIONS_EXIT
};
/// Taille du tampon de l'`EFI_LOAD_OPTION` construite.
const OPTION_MAX: usize = 1024;
/// Taille maximale, en UTF-16LE, des options de chargement reconnues.
const OPTIONS_MAX: usize = 64;
/// Description des entrées de rembourrage.
const PADDING_DESCRIPTION: &str = "Silex padding";
/// En-tête (type, sous-type) d'un nœud « Media / File Path ».
const FILE_PATH_NODE: [u8; 2] = [TYPE_MEDIA, SUBTYPE_FILE_PATH];

#[entry]
fn main() -> Status {
    let code = if variable_exists(BOOT_ID) {
        if received_options(OPTIONS_RETURN) {
            println!("{STARTED_RETURNING}");
            // Console laissée dans d'autres couleurs, comme le ferait un
            // vrai système : le chargeur doit les rétablir (scénario
            // `returns`).
            system::with_stdout(|out| {
                let _ = out.set_color(RETURN_FOREGROUND, RETURN_BACKGROUND);
            });
            return Status::SUCCESS;
        }
        if received_options(OPTIONS_RETURN_MODE) {
            match change_screen_mode() {
                Ok(()) => {
                    println!("{STARTED_MODE_CHANGED}");
                    return Status::SUCCESS;
                }
                Err(err) => {
                    println!(
                        "testos: error: cannot change the screen mode ({:?})",
                        err.status()
                    );
                    exit_qemu(qemu::EXIT_FAILURE);
                }
            }
        }
        if received_options(OPTIONS_DISCONNECT) {
            match disconnect_own_volume() {
                Ok(()) => {
                    println!("{STARTED_DISCONNECTED}");
                    return Status::SUCCESS;
                }
                Err(err) => {
                    println!(
                        "testos: error: cannot disconnect its volume ({:?})",
                        err.status()
                    );
                    exit_qemu(qemu::EXIT_FAILURE);
                }
            }
        }
        if received_options(OPTIONS_EXIT) {
            println!("{STARTED_OK}");
        } else if received_no_options() {
            println!("{STARTED_NO_OPTIONS}");
        } else {
            println!("{STARTED_MISSING}");
        }
        report_partition_format();
        report_boot_order_size();
        qemu::EXIT_SUCCESS
    } else {
        match register() {
            Ok(()) => {
                println!("{REGISTERED}");
                report_boot_order_size();
                qemu::EXIT_SUCCESS
            }
            Err(err) => {
                println!("testos: error: cannot register ({:?})", err.status());
                qemu::EXIT_FAILURE
            }
        }
    };
    exit_qemu(code)
}

/// Avec `register-large-bootorder` : écrit le nombre d'identifiants de
/// `BootOrder`.
fn report_boot_order_size() {
    if cfg!(feature = "register-large-bootorder") {
        match boot_order_size() {
            Ok(size) => println!("{BOOT_ORDER_HOLDS}{} ids", size / 2),
            Err(err) => println!("testos: error: cannot read BootOrder ({:?})", err.status()),
        }
    }
}

/// Attributs des variables de démarrage : non volatiles, lisibles pendant
/// et après les services de démarrage.
fn boot_variable_attributes() -> VariableAttributes {
    VariableAttributes::NON_VOLATILE
        | VariableAttributes::BOOTSERVICE_ACCESS
        | VariableAttributes::RUNTIME_ACCESS
}

/// Exécute `f` avec le nom de la variable `Boot####` d'identifiant `id`
/// (voir `boot_variable_name`).
fn with_boot_variable<R>(id: u16, f: impl FnOnce(&CStr16) -> uefi::Result<R>) -> uefi::Result<R> {
    let name = boot_variable_name(id);
    f(CStr16::from_u16_with_nul(&name).map_err(|_| Status::INVALID_PARAMETER)?)
}

/// Vrai si la variable `Boot####` d'identifiant `id` existe.
fn variable_exists(id: u16) -> bool {
    let mut probe = [0; 1];
    let read = with_boot_variable(id, |name| {
        runtime::get_variable(name, &VariableVendor::GLOBAL_VARIABLE, &mut probe)
            .map(|_| ())
            .map_err(|err| err.status().into())
    });
    match read {
        Ok(_) => true,
        Err(err) => err.status() == Status::BUFFER_TOO_SMALL,
    }
}

/// Vrai si `bytes` est exactement `text` (ASCII) en UTF-16LE.
fn is_utf16_of(bytes: &[u8], text: &str) -> bool {
    let mut encoded = [0; OPTIONS_MAX];
    ascii_to_utf16le(text, &mut encoded)
        .and_then(|len| encoded.get(..len))
        .is_some_and(|encoded| encoded == bytes)
}

/// Vrai si aucune option de chargement n'a été reçue (absentes ou vides).
fn received_no_options() -> bool {
    boot::open_protocol_exclusive::<LoadedImage>(boot::image_handle()).is_ok_and(|image| {
        image
            .load_options_as_bytes()
            .is_none_or(|options| options.is_empty())
    })
}

/// Écrit le format (MBR, GPT) de la partition de testos.
fn report_partition_format() {
    let line = with_own_volume(|_, partition| Ok(partition_line(partition)));
    println!("{}", line.unwrap_or(ON_UNKNOWN_PARTITION));
}

/// Vrai si les options de chargement reçues sont exactement `text` en UTF-16LE.
fn received_options(text: &str) -> bool {
    boot::open_protocol_exclusive::<LoadedImage>(boot::image_handle()).is_ok_and(|image| {
        image
            .load_options_as_bytes()
            .is_some_and(|options| is_utf16_of(options, text))
    })
}

/// Inscrit `Boot0100` et l'ajoute à la fin de `BootOrder` (créé s'il
/// manque), précédé de `PADDING_IDS` avec `register-large-bootorder`, suivi
/// de `SELF_IDS` avec `register-self-entries`.
fn register() -> uefi::Result {
    with_own_volume(|volume, partition| {
        // Forme de `Boot0100` : courte (partition puis fichier), comme
        // Windows et `efibootmgr`, sauf fonctionnalité contraire.
        let prefix = if cfg!(feature = "register-full-path") {
            volume
        } else if cfg!(feature = "register-file-only") {
            &[]
        } else {
            partition
        };
        write_entry(BOOT_ID, DESCRIPTION, prefix, FILE_PATH, OPTIONAL_DATA)?;
        if cfg!(feature = "register-self-entries") {
            write_entry(SELF_HERE_ID, SELF_HERE, partition, FALLBACK_LOADER_PATH, "")?;
            let mut forged = [0; PARTITION_MAX];
            let len = other_partition(partition, &mut forged).ok_or(Status::BUFFER_TOO_SMALL)?;
            let forged = forged.get(..len).ok_or(Status::BUFFER_TOO_SMALL)?;
            write_entry(
                SELF_ELSEWHERE_ID,
                SELF_ELSEWHERE,
                forged,
                FALLBACK_LOADER_PATH,
                "",
            )?;
        }
        if cfg!(feature = "register-many-entries") {
            for (index, id) in EXTRA_IDS.enumerate() {
                let description = if index == 0 { "" } else { EXTRA_DESCRIPTION };
                write_entry(id, description, partition, FILE_PATH, OPTIONAL_DATA)?;
            }
            write_too_large_entry(partition)?;
        }
        Ok(())
    })?;
    if cfg!(feature = "register-large-bootorder") {
        write_padding_entries()?;
        append_to_boot_order(PADDING_IDS)?;
    }
    append_to_boot_order(BOOT_ID..BOOT_ID + 1)?;
    if cfg!(feature = "register-self-entries") {
        append_to_boot_order(SELF_IDS)?;
    }
    if cfg!(feature = "register-many-entries") {
        append_to_boot_order(EXTRA_IDS.start..TOO_LARGE_ID + 1)?;
    }
    Ok(())
}

/// Écrit l'entrée `TOO_LARGE_ID`, active, vers le fichier de testos, avec
/// `TOO_LARGE_DATA` octets nuls de données optionnelles : plus grande que
/// ce que le chargeur lit.
fn write_too_large_entry(partition: &[u8]) -> uefi::Result {
    with_pool_buffer(OPTION_MAX + TOO_LARGE_DATA, |buf| {
        let len = build_load_option(buf, TOO_LARGE_DESCRIPTION, partition, FILE_PATH, "")?;
        // Tampon mis à zéro : les données optionnelles suivent le chemin.
        let option = buf
            .get(..len + TOO_LARGE_DATA)
            .ok_or(Status::BUFFER_TOO_SMALL)?;
        with_boot_variable(TOO_LARGE_ID, |name| {
            runtime::set_variable(
                name,
                &VariableVendor::GLOBAL_VARIABLE,
                boot_variable_attributes(),
                option,
            )
        })
    })
    .unwrap_or_else(|| Err(Status::OUT_OF_RESOURCES.into()))
}

/// Écrit dans la variable `Boot####` d'identifiant `id` une entrée active,
/// de chemin `prefix` (nœuds sans nœud de fin) puis `file_path`, de
/// description `description` et de données optionnelles `optional_data`.
fn write_entry(
    id: u16,
    description: &str,
    prefix: &[u8],
    file_path: &str,
    optional_data: &str,
) -> uefi::Result {
    let mut option = [0; OPTION_MAX];
    let len = build_load_option(&mut option, description, prefix, file_path, optional_data)?;
    let option = option.get(..len).ok_or(Status::BUFFER_TOO_SMALL)?;
    with_boot_variable(id, |name| {
        runtime::set_variable(
            name,
            &VariableVendor::GLOBAL_VARIABLE,
            boot_variable_attributes(),
            option,
        )
    })
}

/// Écrit une entrée `Boot####` inactive (sans chemin) pour chaque
/// identifiant de `PADDING_IDS`.
fn write_padding_entries() -> uefi::Result {
    let mut option = [0; OPTION_MAX];
    let mut out = Writer {
        buf: &mut option,
        len: 0,
    };
    // Attributs : aucun (entrée inactive) ; liste de chemin : le nœud de fin.
    out.bytes(&0u32.to_le_bytes())?;
    out.bytes(&(END_NODE.len() as u16).to_le_bytes())?;
    out.utf16_with_nul(PADDING_DESCRIPTION)?;
    out.bytes(&END_NODE)?;
    let len = out.len;
    let option = option.get(..len).ok_or(Status::BUFFER_TOO_SMALL)?;
    for id in PADDING_IDS {
        with_boot_variable(id, |name| {
            runtime::set_variable(
                name,
                &VariableVendor::GLOBAL_VARIABLE,
                boot_variable_attributes(),
                option,
            )
        })?;
    }
    Ok(())
}

/// Taille en octets de `BootOrder` ; 0 s'il n'existe pas.
fn boot_order_size() -> uefi::Result<usize> {
    match runtime::get_variable(BOOT_ORDER, &VariableVendor::GLOBAL_VARIABLE, &mut []) {
        Ok(_) => Ok(0),
        Err(err) if err.status() == Status::NOT_FOUND => Ok(0),
        Err(err) if err.status() == Status::BUFFER_TOO_SMALL => {
            err.data().ok_or_else(|| Status::BUFFER_TOO_SMALL.into())
        }
        Err(err) => Err(err.status().into()),
    }
}

/// Ajoute à la fin de `BootOrder` (créé s'il manque) les identifiants de
/// `ids` qui n'y sont pas encore. `BootOrder` est lu quelle que soit sa
/// taille, comme le fait le chargeur : tampon alloué à la taille annoncée,
/// relu (nombre de fois borné) s'il a grandi entre-temps.
fn append_to_boot_order(ids: Range<u16>) -> uefi::Result {
    let extra = ids.len() * 2;
    let size = boot_order_size()?;
    if size == 0 {
        return with_pool_buffer(extra, |buf| write_with_ids(buf, 0, ids))
            .unwrap_or_else(|| Err(Status::OUT_OF_RESOURCES.into()));
    }
    // Résultat si toutes les lectures trouvent une variable plus grande.
    let mut outcome: uefi::Result = Err(Status::BUFFER_TOO_SMALL.into());
    read_growing(size, BOOT_ORDER_MAX_BYTES, |size| {
        let read = with_pool_buffer(size + extra, |buf| {
            let current = buf.get_mut(..size).unwrap_or_default();
            match runtime::get_variable(BOOT_ORDER, &VariableVendor::GLOBAL_VARIABLE, current) {
                Ok((data, _)) => {
                    // Longueur impaire : l'octet final isolé n'est pas un identifiant.
                    let used = data.len() & !1;
                    outcome = write_with_ids(buf, used, ids.clone());
                    VariableRead::Done
                }
                Err(err) if err.status() == Status::BUFFER_TOO_SMALL => err
                    .data()
                    .map_or(VariableRead::Failed, VariableRead::TooSmall),
                Err(err) => {
                    outcome = Err(err.status().into());
                    VariableRead::Failed
                }
            }
        });
        read.unwrap_or_else(|| {
            outcome = Err(Status::OUT_OF_RESOURCES.into());
            VariableRead::Failed
        })
    });
    outcome
}

/// `buf[..used]` est `BootOrder` ; y ajoute les identifiants de `ids` qui
/// n'y sont pas encore (la place suit) et écrit le résultat s'il a changé.
fn write_with_ids(buf: &mut [u8], used: usize, ids: Range<u16>) -> uefi::Result {
    let mut end = used;
    let mut seen = [0; SEEN_BYTES];
    for id in ids {
        let current = buf.get(..end).ok_or(Status::BUFFER_TOO_SMALL)?;
        if boot_order_ids_marking(current, &mut seen).any(|known| known == id) {
            continue;
        }
        let next = end + 2;
        buf.get_mut(end..next)
            .ok_or(Status::BUFFER_TOO_SMALL)?
            .copy_from_slice(&id.to_le_bytes());
        end = next;
    }
    if end == used {
        return Ok(());
    }
    runtime::set_variable(
        BOOT_ORDER,
        &VariableVendor::GLOBAL_VARIABLE,
        boot_variable_attributes(),
        buf.get(..end).ok_or(Status::BUFFER_TOO_SMALL)?,
    )
}

/// Appelle `f` avec un tampon de `size` octets alloué au micrologiciel,
/// libéré ensuite ; `None` si l'allocation échoue.
fn with_pool_buffer<R>(size: usize, f: impl FnOnce(&mut [u8]) -> R) -> Option<R> {
    let start = boot::allocate_pool(MemoryType::LOADER_DATA, size).ok()?;
    // SAFETY: `size` octets fraîchement alloués, à nous seuls jusqu'à
    // `free_pool` ; mis à zéro avant d'être vus comme une tranche.
    let buf = unsafe {
        start.as_ptr().write_bytes(0, size);
        core::slice::from_raw_parts_mut(start.as_ptr(), size)
    };
    let result = f(buf);
    // SAFETY: zone allouée ci-dessus par `allocate_pool` ; la tranche `buf`
    // n'est plus utilisée.
    let _ = unsafe { boot::free_pool(start) };
    Some(result)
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
        let free = self.buf.get_mut(self.len..).unwrap_or_default();
        self.len += ascii_to_utf16le(text, free).ok_or(Status::BUFFER_TOO_SMALL)?;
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

/// Déconnecte tous les pilotes du volume d'où testos a été chargé (sa
/// partition, qui est aussi celle de Silex), comme un micrologiciel en
/// démarrage « rapide » qui ne l'aurait pas connecté, puis vérifie que ce
/// volume n'offre plus de système de fichiers (`ABORTED` sinon).
/// Pose le deuxième mode du premier GOP (un autre que celui d'OVMF au
/// lancement, le premier de sa liste).
fn change_screen_mode() -> uefi::Result {
    let handle = boot::get_handle_for_protocol::<GraphicsOutput>()?;
    // SAFETY: ouverture non exclusive (`GetProtocol`) : la console du
    // micrologiciel garde le GOP ; il n'est utilisé que pour `SetMode`,
    // pendant que le protocole est ouvert.
    let mut gop = unsafe {
        boot::open_protocol::<GraphicsOutput>(
            OpenProtocolParams {
                handle,
                agent: boot::image_handle(),
                controller: None,
            },
            OpenProtocolAttributes::GetProtocol,
        )
    }?;
    let mode = gop.modes().nth(1).ok_or(Status::NOT_FOUND)?;
    gop.set_mode(&mode)
}

fn disconnect_own_volume() -> uefi::Result {
    let device = boot::open_protocol_exclusive::<LoadedImage>(boot::image_handle())?
        .device()
        .ok_or(Status::NOT_FOUND)?;
    boot::disconnect_controller(device, None, None)?;
    let still_there = boot::test_protocol::<SimpleFileSystem>(OpenProtocolParams {
        handle: device,
        agent: boot::image_handle(),
        controller: None,
    })
    .unwrap_or(false);
    if still_there {
        return Err(Status::ABORTED.into());
    }
    Ok(())
}

/// Appelle `f` avec le chemin du volume de testos (nœud de fin exclu) et le
/// nœud « Hard Drive » de sa partition.
fn with_own_volume<R>(f: impl FnOnce(&[u8], &[u8]) -> uefi::Result<R>) -> uefi::Result<R> {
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
    let path = volume.as_bytes();
    let Some(partition) = hard_drive_node(path) else {
        println!("testos: error: the volume device path has no Hard Drive node");
        return Err(Status::NOT_FOUND.into());
    };
    let nodes = path
        .strip_suffix(&END_NODE)
        .ok_or(Status::INVALID_PARAMETER)?;
    f(nodes, partition)
}

/// Construit dans `buf` une `EFI_LOAD_OPTION` active de chemin `prefix`
/// (nœuds sans nœud de fin : partition seule pour la forme courte) puis
/// `file_path` ; renvoie sa taille.
fn build_load_option(
    buf: &mut [u8],
    description: &str,
    prefix: &[u8],
    file_path: &str,
    optional_data: &str,
) -> uefi::Result<usize> {
    let file_node_len = FILE_PATH_NODE.len() + 2 + utf16_with_nul_len(file_path);
    let path_len = prefix.len() + file_node_len + END_NODE.len();
    let path_len = u16::try_from(path_len).map_err(|_| Status::BUFFER_TOO_SMALL)?;
    let file_node_len = u16::try_from(file_node_len).map_err(|_| Status::BUFFER_TOO_SMALL)?;

    let mut out = Writer { buf, len: 0 };
    // Attributs : bit 0 = entrée active.
    out.bytes(&1u32.to_le_bytes())?;
    out.bytes(&path_len.to_le_bytes())?;
    out.utf16_with_nul(description)?;
    out.bytes(prefix)?;
    out.bytes(&FILE_PATH_NODE)?;
    out.bytes(&file_node_len.to_le_bytes())?;
    out.utf16_with_nul(file_path)?;
    out.bytes(&END_NODE)?;
    out.utf16(optional_data)?;
    Ok(out.len)
}

/// Demande à QEMU de s'arrêter, puis attend indéfiniment (hors QEMU).
fn exit_qemu(code: u32) -> ! {
    // SAFETY: écriture 32 bits sur un port d'E/S, sans accès mémoire ni pile ;
    // une application UEFI s'exécute en anneau 0.
    unsafe {
        asm!("out dx, eax", in("dx") qemu::EXIT_PORT, in("eax") code, options(nomem, nostack, preserves_flags));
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
