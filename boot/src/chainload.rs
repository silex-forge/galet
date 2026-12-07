//! Lancement d'une autre application UEFI (autre système) désignée par une
//! entrée `Boot####` du micrologiciel.

use silex_bootmenu::LoadOption;
use uefi::boot::{self, LoadImageSource};
use uefi::proto::BootPolicy;
use uefi::proto::device_path::DevicePath;
use uefi::proto::loaded_image::LoadedImage;
use uefi::{Handle, Status};

/// Charge l'image désignée par `option` (ses données optionnelles devenant
/// les options de chargement) et la démarre. Ne revient que si le
/// chargement ou le démarrage échoue, ou si l'image rend la main.
pub fn start(option: &LoadOption<'_>) -> uefi::Result {
    let device_path = <&DevicePath>::try_from(option.device_path)
        .map_err(|_| uefi::Error::from(Status::INVALID_PARAMETER))?;
    let image = boot::load_image(
        boot::image_handle(),
        LoadImageSource::FromDevicePath {
            device_path,
            boot_policy: BootPolicy::BootSelection,
        },
    )?;
    if let Err(err) = set_load_options(image, option.optional_data) {
        let _ = boot::unload_image(image);
        return Err(err);
    }
    // Une application qui rend la main est déchargée par le micrologiciel.
    boot::start_image(image)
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
