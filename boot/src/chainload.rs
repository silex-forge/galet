//! Lancement d'une autre application UEFI (autre système) désignée par une
//! entrée `Boot####` du micrologiciel.

use core::ptr;

use silex_bootmenu::{
    Launch, LoadImage, LoadOption, LoadOptionError, expand_short_form, is_short_form,
    load_image_outcome, matches_partition, start_image_outcome,
};
use uefi::boot::{self, OpenProtocolAttributes, OpenProtocolParams, SearchType};
use uefi::proto::BootPolicy;
use uefi::proto::device_path::DevicePath;
use uefi::proto::loaded_image::LoadedImage;
use uefi::proto::media::fs::SimpleFileSystem;
use uefi::{Handle, Identify, Status};

/// Tampon du chemin développé d'une entrée en forme courte, sur la pile car
/// la crate `uefi` est compilée sans `alloc`. 2 Kio : la liste de l'entrée
/// tient dans 1 Kio (taille maximale d'une variable `Boot####` lue par le
/// menu), et le chemin matériel d'une partition fait quelques dizaines
/// d'octets en pratique.
const EXPANDED_PATH_MAX: usize = 2048;
/// Délai du chien de garde laissé à l'image lancée, comme le micrologiciel
/// le fait pour chaque image qu'il démarre (5 minutes).
const WATCHDOG_SECS: usize = 300;
/// Code du chien de garde ; les codes inférieurs à 0x10000 sont réservés au
/// micrologiciel.
const WATCHDOG_CODE: u64 = 0x10000;

/// Désarme le chien de garde ; un échec est ignoré (jamais fatal).
pub fn disable_watchdog() {
    let _ = boot::set_watchdog_timer(0, WATCHDOG_CODE, None);
}

/// Charge l'image désignée par `option` (chemin court développé avec la
/// partition correspondante ; données optionnelles devenant les options de
/// chargement) et la démarre avec un chien de garde de 5 minutes. Ne revient
/// que si le chargement ou le démarrage échoue (`Launch::NotStarted`), ou si
/// l'image rend la main (`Launch::Returned`) ; le chien de garde est alors
/// désarmé.
pub fn start(option: &LoadOption<'_>) -> Launch {
    // Vit jusqu'au retour de `start_image`, comme le chemin qu'il contient.
    let mut expanded = [0; EXPANDED_PATH_MAX];
    let Ok(image) = load(option, &mut expanded) else {
        return Launch::NotStarted;
    };
    if set_load_options(image, option.optional_data).is_err() {
        let _ = boot::unload_image(image);
        return Launch::NotStarted;
    }
    let _ = boot::set_watchdog_timer(WATCHDOG_SECS, WATCHDOG_CODE, None);
    // Une application qui rend la main est déchargée par le micrologiciel.
    let status = boot::start_image(image).map_or_else(|err| err.status(), |()| Status::SUCCESS);
    disable_watchdog();
    let launch = start_image_outcome(status.0);
    if launch == Launch::NotStarted {
        // Refusée avant toute exécution : l'image est encore chargée.
        let _ = boot::unload_image(image);
    }
    launch
}

/// Charge (sans la démarrer) l'image désignée par `option`, en développant
/// dans `expanded` un chemin en forme courte.
fn load(option: &LoadOption<'_>, expanded: &mut [u8]) -> uefi::Result<Handle> {
    let path = if is_short_form(option.device_path) {
        let len = expand_with_partition(option.device_path, expanded)?;
        expanded.get(..len).ok_or(Status::BUFFER_TOO_SMALL)?
    } else {
        option.device_path
    };
    let device_path =
        <&DevicePath>::try_from(path).map_err(|_| uefi::Error::from(Status::INVALID_PARAMETER))?;
    load_image(device_path)
}

/// `LoadImage` depuis `device_path`, par l'appel brut : `boot::load_image`
/// de la crate `uefi` jette la poignée rendue avec une erreur, or avec
/// `EFI_SECURITY_VIOLATION` le firmware a bel et bien chargé l'image et
/// créé sa poignée (spécification UEFI, `LoadImage`). Elle est alors
/// déchargée ici, sans quoi l'image resterait en mémoire.
fn load_image(device_path: &DevicePath) -> uefi::Result<Handle> {
    let system_table = uefi::table::system_table_raw().ok_or(Status::UNSUPPORTED)?;
    // SAFETY: table système enregistrée par le point d'entrée de la crate
    // `uefi`, valide tant que les services de démarrage le sont (le menu
    // s'exécute avant leur sortie) ; seule une lecture de champ.
    let boot_services = unsafe { system_table.as_ref() }.boot_services;
    // SAFETY: pointeur non nul (vérifié par `as_ref`) vers la table des
    // services de démarrage du firmware, valide jusqu'à leur sortie ; lue
    // seulement.
    let boot_services = unsafe { boot_services.as_ref() }.ok_or(Status::UNSUPPORTED)?;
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
    let handle = unsafe { Handle::from_ptr(raw_handle) };
    match load_image_outcome(status.0) {
        LoadImage::Loaded => handle.ok_or_else(|| Status::LOAD_ERROR.into()),
        LoadImage::Refused => {
            if let Some(handle) = handle {
                let _ = boot::unload_image(handle);
            }
            Err(status.into())
        }
        LoadImage::Failed => Err(status.into()),
    }
}

/// Développe le chemin court `short_form` dans `out` avec la première
/// partition (porteuse d'un système de fichiers) dont le nœud « Hard Drive »
/// désigne la même partition (`matches_partition` : numéro, début, taille,
/// format, type et signature) ; renvoie la longueur écrite. `NOT_FOUND` sans
/// partition.
///
/// Disques clonés : deux disques copiés bloc à bloc portent des partitions
/// aux nœuds identiques (même GUID ou même signature MBR) ; c'est alors la
/// première trouvée, dans l'ordre des poignées que rend le firmware, qui
/// est lancée, peut-être celle de l'autre disque. Le firmware fait de
/// même pour ses propres entrées en forme courte.
fn expand_with_partition(short_form: &[u8], out: &mut [u8]) -> uefi::Result<usize> {
    let handles = boot::locate_handle_buffer(SearchType::ByProtocol(&SimpleFileSystem::GUID))?;
    for &handle in handles.iter() {
        // SAFETY: ouverture non exclusive (`GetProtocol`) : les pilotes qui
        // utilisent ce protocole ne sont pas déconnectés ; il n'est que lu,
        // pendant que `path` existe.
        let opened = unsafe {
            boot::open_protocol::<DevicePath>(
                OpenProtocolParams {
                    handle,
                    agent: boot::image_handle(),
                    controller: None,
                },
                OpenProtocolAttributes::GetProtocol,
            )
        };
        let Ok(path) = opened else {
            continue;
        };
        if matches_partition(short_form, path.as_bytes()) {
            return expand_short_form(short_form, path.as_bytes(), out).map_err(|err| match err {
                LoadOptionError::BufferTooSmall => Status::BUFFER_TOO_SMALL.into(),
                _ => Status::INVALID_PARAMETER.into(),
            });
        }
    }
    Err(Status::NOT_FOUND.into())
}

/// Donne `data` comme options de chargement à l'image `image` (non démarrée).
fn set_load_options(image: Handle, data: &[u8]) -> uefi::Result {
    if data.is_empty() {
        return Ok(());
    }
    let size = u32::try_from(data.len()).map_err(|_| uefi::Error::from(Status::BAD_BUFFER_SIZE))?;
    let mut loaded = boot::open_protocol_exclusive::<LoadedImage>(image)?;
    // SAFETY: `data` emprunte le tampon de l'entrée, que l'appelant de
    // `start` garde vivant et inchangé jusqu'au retour de `start_image` ;
    // l'image ne lit ses options que pendant qu'elle s'exécute.
    unsafe { loaded.set_load_options(data.as_ptr(), size) };
    Ok(())
}
