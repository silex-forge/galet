//! Lancement d'une autre application UEFI (autre système) désignée par une
//! entrée `Boot####` du micrologiciel.

use core::ptr;

use galet_bootmenu::{
    FIRMWARE_WATCHDOG_SECS, ImageServices, Launched, LoadOption, LoadOptionError, MAX_ENTRY_BYTES,
    MediaKind, PartitionSearch, expand_file_only, expand_with_first, find_partition,
    in_expansion_order, is_file_only, is_short_form, launch, load_connecting_once, load_from_first,
};
use uefi::boot::{self, OpenProtocolAttributes, OpenProtocolParams, ScopedProtocol, SearchType};
use uefi::proto::BootPolicy;
use uefi::proto::device_path::DevicePath;
use uefi::proto::loaded_image::LoadedImage;
use uefi::proto::media::block::BlockIO;
use uefi::proto::media::fs::SimpleFileSystem;
use uefi::{Handle, Identify, Status};

/// Taille du tampon du chemin développé d'une entrée en forme courte
/// (fourni par le menu, hors de la pile, car la crate `uefi` est compilée
/// sans `alloc`) : la liste de l'entrée tient dans sa variable (au plus
/// `MAX_ENTRY_BYTES`, 4 Kio), plus le chemin matériel de la partition,
/// quelques dizaines d'octets en pratique (1 Kio de marge).
pub const EXPANDED_PATH_MAX: usize = MAX_ENTRY_BYTES + 1024;
/// Code du chien de garde ; les codes inférieurs à 0x10000 sont réservés au
/// micrologiciel.
const WATCHDOG_CODE: u64 = 0x10000;

/// Désarme le chien de garde ; un échec est ignoré (jamais fatal).
pub fn disable_watchdog() {
    let _ = boot::set_watchdog_timer(0, WATCHDOG_CODE, None);
}

/// Charge l'image désignée par `option` (chemin court développé avec la
/// partition correspondante ; données optionnelles devenant les options de
/// chargement) et la démarre avec un chien de garde de 5 minutes, désarmé
/// à son retour. L'enchaînement (et ce qui est déchargé) est décidé par
/// `galet_bootmenu::launch`, qui rend aussi le dernier appel UEFI fait et
/// son code exact. `expanded` est remis à zéro d'abord : après l'appel,
/// [`tried_path`] y relit le chemin essayé.
pub fn start(option: &LoadOption<'_>, expanded: &mut [u8]) -> Launched {
    expanded.fill(0);
    launch(&mut Services { option, expanded }, option.optional_data)
}

/// Chemin donné à `LoadImage` par le dernier [`start`] de `option` : le
/// chemin développé dans `expanded` (entrée en forme courte ou réduite à
/// son fichier), sinon celui de l'entrée, tel quel — aussi quand le
/// développement n'a rien écrit (partition introuvable).
pub fn tried_path<'p>(option: &LoadOption<'p>, expanded: &'p [u8]) -> &'p [u8] {
    let developed = is_file_only(option.device_path) || is_short_form(option.device_path);
    if developed && expanded.first().is_some_and(|&kind| kind != 0) {
        expanded
    } else {
        option.device_path
    }
}

/// Services UEFI de lancement de l'image d'une entrée.
struct Services<'a, 'o> {
    option: &'a LoadOption<'o>,
    /// Tampon du chemin développé ; vit jusqu'au retour de `StartImage`,
    /// comme le chemin passé à `LoadImage`.
    expanded: &'a mut [u8],
}

impl ImageServices for Services<'_, '_> {
    type Image = Handle;

    fn load(&mut self) -> (usize, Option<Handle>) {
        let device_path = self.option.device_path;
        if is_file_only(device_path) {
            return load_file_only(device_path, self.expanded);
        }
        if !is_short_form(device_path) {
            return load_full_path(device_path);
        }
        match image_path(self.option, self.expanded) {
            Ok(path) => load_image(path),
            Err(err) => (err.status().0, None),
        }
    }

    fn set_load_options(&mut self, image: Handle, options: &[u8]) -> Result<(), usize> {
        set_load_options(image, options).map_err(|err| err.status().0)
    }

    fn start(&mut self, image: Handle) -> usize {
        // Comme le micrologiciel le fait pour chaque image qu'il démarre.
        let _ = boot::set_watchdog_timer(FIRMWARE_WATCHDOG_SECS, WATCHDOG_CODE, None);
        let status = boot::start_image(image).map_or_else(|err| err.status().0, |()| 0);
        disable_watchdog();
        status
    }

    fn unload(&mut self, image: Handle) {
        let _ = boot::unload_image(image);
    }
}

/// Chemin de l'image désignée par `option`, en forme courte, développé
/// dans `expanded`.
fn image_path<'p>(option: &LoadOption<'p>, expanded: &'p mut [u8]) -> uefi::Result<&'p DevicePath> {
    let len = expand_with_partition(option.device_path, expanded)?;
    let path = expanded.get(..len).ok_or(Status::BUFFER_TOO_SMALL)?;
    <&DevicePath>::try_from(path).map_err(|_| uefi::Error::from(Status::INVALID_PARAMETER))
}

/// `LoadImage` d'une entrée au chemin complet (support, partition,
/// fichier), donnée telle quelle ; en cas d'échec, tous les contrôleurs
/// sont connectés une fois et le chargement refait une fois
/// (`load_connecting_once`) : avec un démarrage « rapide », le contrôleur
/// de ce disque n'a peut-être pas encore de pilote (EDK2 connecte le
/// chemin de ses propres entrées avant de les charger).
fn load_full_path(device_path: &[u8]) -> (usize, Option<Handle>) {
    let Ok(path) = <&DevicePath>::try_from(device_path) else {
        return (Status::INVALID_PARAMETER.0, None);
    };
    load_connecting_once(|| load_image(path), connect_all_controllers)
}

/// `LoadImage` d'une entrée qui ne nomme que son fichier (`file_only`,
/// premier nœud « File Path ») : le fichier est cherché sur chaque volume
/// déjà connecté, dans l'ordre d'EDK2 (`in_expansion_order` : supports
/// amovibles, puis fixes, puis volumes sans périphérique bloc ; dans chaque
/// classe, l'ordre des poignées du micrologiciel), et le premier dont le
/// chargement n'échoue pas gagne (`load_from_first`). Si aucun ne convient,
/// tous les contrôleurs sont connectés une fois et la recherche refaite une
/// fois (`load_connecting_once`) : avec un démarrage « rapide », le volume
/// du fichier n'a peut-être pas encore de pilote. Contrairement à EDK2, qui
/// connecte tout avant d'ordonner, l'ordre ne vaut donc que parmi les
/// volumes déjà connectés : un volume fixe connecté qui porte le fichier
/// passe avant un support amovible pas encore connecté qui le porte aussi.
/// Le chemin essayé (volume
/// puis fichier) est écrit dans `out`, qui garde celui de l'image chargée
/// jusqu'au retour de `StartImage`.
fn load_file_only(file_only: &[u8], out: &mut [u8]) -> (usize, Option<Handle>) {
    load_connecting_once(
        || load_file_only_once(file_only, out),
        connect_all_controllers,
    )
}

/// Nombre de volumes dont `load_file_only_once` garde la classe
/// (`media_kind`) sur la pile, pour ne la lire qu'une fois.
const CLASSIFIED_VOLUMES: usize = 64;

/// Une recherche de `load_file_only`, sur les volumes présents.
fn load_file_only_once(file_only: &[u8], out: &mut [u8]) -> (usize, Option<Handle>) {
    let Ok(handles) = boot::locate_handle_buffer(SearchType::ByProtocol(&SimpleFileSystem::GUID))
    else {
        return (Status::NOT_FOUND.0, None);
    };
    // Chaque volume est classé une seule fois (une ouverture de BlockIO),
    // puis `in_expansion_order` repasse sur les classes déjà connues. Au-delà
    // de `CLASSIFIED_VOLUMES` volumes, la classe est relue à chaque passe.
    let mut kinds = [MediaKind::NoBlockIo; CLASSIFIED_VOLUMES];
    for (kind, &handle) in kinds.iter_mut().zip(handles.iter()) {
        *kind = media_kind(handle);
    }
    let by_media = handles.iter().enumerate().map(|(index, &handle)| {
        let kind = kinds.get(index).copied();
        (kind.unwrap_or_else(|| media_kind(handle)), handle)
    });
    let volumes = in_expansion_order(by_media).filter_map(volume_path);
    load_from_first(volumes, |volume| {
        // Rien d'un volume essayé avant ne reste dans `out` : le chemin
        // essayé (`tried_path`) est celui du dernier volume, ou aucun.
        out.fill(0);
        let path = expand_file_only(volume.as_ref(), file_only, out)
            .ok()
            .and_then(|len| out.get(..len))
            .and_then(|path| <&DevicePath>::try_from(path).ok());
        match path {
            Some(path) => load_image(path),
            None => (Status::INVALID_PARAMETER.0, None),
        }
    })
}

/// Support du volume `handle` : amovible ou fixe selon son périphérique
/// bloc (`RemovableMedia`), ou sans périphérique bloc.
fn media_kind(handle: Handle) -> MediaKind {
    // SAFETY: ouverture non exclusive (`GetProtocol`) : les pilotes qui
    // utilisent ce protocole ne sont pas déconnectés ; seul le support est
    // lu, pendant que le protocole est ouvert.
    let block_io = unsafe {
        boot::open_protocol::<BlockIO>(
            OpenProtocolParams {
                handle,
                agent: boot::image_handle(),
                controller: None,
            },
            OpenProtocolAttributes::GetProtocol,
        )
    };
    match block_io {
        Ok(block_io) if block_io.media().is_removable_media() => MediaKind::Removable,
        Ok(_) => MediaKind::Fixed,
        Err(_) => MediaKind::NoBlockIo,
    }
}

/// `LoadImage` depuis `device_path`, par l'appel brut : `boot::load_image`
/// de la crate `uefi` jette la poignée rendue avec une erreur, or avec
/// `EFI_SECURITY_VIOLATION` le firmware a bel et bien chargé l'image et
/// créé sa poignée (spécification UEFI, `LoadImage`), qu'il faut décharger.
/// Rend le code et la poignée tels quels.
fn load_image(device_path: &DevicePath) -> (usize, Option<Handle>) {
    let Some(system_table) = uefi::table::system_table_raw() else {
        return (Status::UNSUPPORTED.0, None);
    };
    // SAFETY: table système enregistrée par le point d'entrée de la crate
    // `uefi`, valide tant que les services de démarrage le sont (le menu
    // s'exécute avant leur sortie) ; seule une lecture de champ.
    let boot_services = unsafe { system_table.as_ref() }.boot_services;
    // SAFETY: pointeur non nul (vérifié par `as_ref`) vers la table des
    // services de démarrage du firmware, valide jusqu'à leur sortie ; lue
    // seulement.
    let Some(boot_services) = (unsafe { boot_services.as_ref() }) else {
        return (Status::UNSUPPORTED.0, None);
    };
    let mut raw_handle = ptr::null_mut();
    // SAFETY: `device_path` est un chemin valide (vérifié par
    // `DevicePath::try_from`) qui vit pendant l'appel ; pas de tampon source
    // (pointeur nul, taille 0) ; `raw_handle` est une variable locale où le
    // firmware écrit la poignée.
    let status = unsafe {
        (boot_services.load_image)(
            BootPolicy::BootSelection.into(),
            boot::image_handle().as_ptr(),
            ptr::from_ref(device_path).cast(),
            ptr::null(),
            0,
            &mut raw_handle,
        )
    };
    // SAFETY: `raw_handle` est nul ou une poignée d'image que le firmware
    // vient de créer.
    (status.0, unsafe { Handle::from_ptr(raw_handle) })
}

/// Développe le chemin court `short_form` dans `out` avec la première
/// partition (porteuse d'un système de fichiers) dont le nœud « Hard Drive »
/// désigne la même partition (`matches_partition` : numéro, format, type de
/// signature et signature, règle d'EDK2) ; renvoie la longueur écrite.
/// Introuvable d'abord, elle est cherchée une seconde fois après la
/// connexion de tous les contrôleurs (`find_partition`) ; `NOT_FOUND` sans
/// partition.
///
/// Disques clonés : deux disques copiés bloc à bloc portent des partitions
/// aux nœuds identiques (même GUID ou même signature MBR) ; c'est alors la
/// première trouvée, dans l'ordre des poignées que rend le firmware, qui
/// est lancée, peut-être celle de l'autre disque. Le firmware fait de
/// même pour ses propres entrées en forme courte.
fn expand_with_partition(short_form: &[u8], out: &mut [u8]) -> uefi::Result<usize> {
    find_partition(&mut Partitions { short_form, out }).unwrap_or(Err(Status::NOT_FOUND.into()))
}

/// Recherche de la partition d'un chemin court parmi les volumes UEFI.
struct Partitions<'a> {
    short_form: &'a [u8],
    out: &'a mut [u8],
}

impl PartitionSearch for Partitions<'_> {
    /// Longueur du chemin développé, ou échec du développement.
    type Found = uefi::Result<usize>;

    fn search(&mut self) -> Option<uefi::Result<usize>> {
        // Aucun volume (`NOT_FOUND`) ou liste illisible : rien de trouvé.
        let handles =
            boot::locate_handle_buffer(SearchType::ByProtocol(&SimpleFileSystem::GUID)).ok()?;
        let volumes = handles.iter().filter_map(|&handle| volume_path(handle));
        // Le premier volume qui convient gagne (`expand_with_first`).
        expand_with_first(self.short_form, volumes, self.out).map(|expanded| {
            expanded.map_err(|err| match err {
                LoadOptionError::BufferTooSmall => Status::BUFFER_TOO_SMALL.into(),
                _ => Status::INVALID_PARAMETER.into(),
            })
        })
    }

    fn connect_all(&mut self) {
        connect_all_controllers();
    }
}

/// Chemin matériel d'un volume, vu comme octets.
struct VolumePath(ScopedProtocol<DevicePath>);

impl AsRef<[u8]> for VolumePath {
    fn as_ref(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

/// Chemin matériel du volume `handle` ; `None` s'il n'en a pas.
fn volume_path(handle: Handle) -> Option<VolumePath> {
    // SAFETY: ouverture non exclusive (`GetProtocol`) : les pilotes qui
    // utilisent ce protocole ne sont pas déconnectés ; il n'est que lu,
    // pendant que le `VolumePath` existe.
    unsafe {
        boot::open_protocol::<DevicePath>(
            OpenProtocolParams {
                handle,
                agent: boot::image_handle(),
                controller: None,
            },
            OpenProtocolAttributes::GetProtocol,
        )
    }
    .ok()
    .map(VolumePath)
}

/// Connecte récursivement les pilotes de chaque poignée, comme le
/// « connect all » du micrologiciel ; un échec (liste illisible, poignée
/// sans pilote) est ignoré.
fn connect_all_controllers() {
    let Ok(handles) = boot::locate_handle_buffer(SearchType::AllHandles) else {
        return;
    };
    for &handle in handles.iter() {
        let _ = boot::connect_controller(handle, &[], None, true);
    }
}

/// Donne `data` comme options de chargement à l'image `image` (non démarrée).
fn set_load_options(image: Handle, data: &[u8]) -> uefi::Result {
    let size = u32::try_from(data.len()).map_err(|_| uefi::Error::from(Status::BAD_BUFFER_SIZE))?;
    // Sans exclusivité, comme partout dans Galet : une ouverture exclusive
    // serait refusée (`EFI_ACCESS_DENIED`) si un pilote tenait déjà le
    // protocole de l'image.
    let mut loaded = crate::shared::open::<LoadedImage>(image)?;
    // SAFETY: `data` emprunte le tampon de l'entrée, que l'appelant de
    // `start` garde vivant et inchangé jusqu'au retour de `start_image` ;
    // l'image ne lit ses options que pendant qu'elle s'exécute.
    unsafe { loaded.set_load_options(data.as_ptr(), size) };
    Ok(())
}
