//! Ouverture non exclusive (`GetProtocol`) des protocoles du micrologiciel.

use uefi::Handle;
use uefi::boot::{self, OpenProtocolAttributes, OpenProtocolParams, ScopedProtocol};
use uefi::proto::ProtocolPointer;

/// Ouvre le protocole `P` de `handle` sans exclusivité : le pilote qui le
/// tient n'est pas déconnecté, et une autre ouverture (exclusive comprise)
/// n'est pas refusée pour autant.
pub fn open<P: ProtocolPointer + ?Sized>(handle: Handle) -> uefi::Result<ScopedProtocol<P>> {
    // SAFETY: ouverture non exclusive (`GetProtocol`) : le pilote qui tient
    // le protocole reste connecté et pourrait le retirer ; les appelants
    // (GOP, EDID, port série, chemins de périphérique, BlockIO, image
    // chargée) ne font que lire ou écrire par lui, sans rien appeler
    // entre-temps qui déconnecte ce pilote, et le referment (fin de
    // `ScopedProtocol`) avant la sortie des services de démarrage.
    unsafe {
        boot::open_protocol::<P>(
            OpenProtocolParams {
                handle,
                agent: boot::image_handle(),
                controller: None,
            },
            OpenProtocolAttributes::GetProtocol,
        )
    }
}
