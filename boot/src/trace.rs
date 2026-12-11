//! Trace des constructions de test (fonctionnalité `test-build`) : lignes
//! `gfx: …` écrites sur le port série par `EFI_SERIAL_IO_PROTOCOL`, jamais
//! par la console texte, qui les dessinerait par-dessus le menu graphique.
//! Le banc de test les lit pour savoir quand capturer l'écran et ce que le
//! chargeur a décidé. Le chargeur de version n'en contient rien
//! (`cfg!(feature = "test-build")` faux : code retiré).

use core::fmt::{self, Write};

use uefi::boot::{self, OpenProtocolAttributes, OpenProtocolParams};
use uefi::proto::console::serial::Serial;

/// Longueur maximale d'une ligne (au-delà, coupée).
const LINE_MAX: usize = 160;

/// Une ligne en cours d'écriture.
struct Line {
    buf: [u8; LINE_MAX],
    len: usize,
}

impl Write for Line {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for byte in s.bytes() {
            if let Some(slot) = self.buf.get_mut(self.len) {
                *slot = byte;
                self.len += 1;
            }
        }
        Ok(())
    }
}

/// Écrit `gfx: <args>` et une fin de ligne sur le port série.
pub fn line(args: fmt::Arguments<'_>) {
    let mut line = Line {
        buf: [0; LINE_MAX],
        len: 0,
    };
    let _ = line.write_str("gfx: ");
    let _ = line.write_fmt(args);
    let _ = line.write_str("\r\n");
    let Ok(handle) = boot::get_handle_for_protocol::<Serial>() else {
        return;
    };
    // SAFETY: ouverture non exclusive (`GetProtocol`) : le pilote de la
    // console série reste connecté ; le protocole n'est utilisé que pour
    // cette écriture.
    let opened = unsafe {
        boot::open_protocol::<Serial>(
            OpenProtocolParams {
                handle,
                agent: boot::image_handle(),
                controller: None,
            },
            OpenProtocolAttributes::GetProtocol,
        )
    };
    if let Ok(mut serial) = opened
        && let Some(bytes) = line.buf.get(..line.len)
    {
        let _ = serial.write(bytes);
    }
}

/// `trace!(…)` : une ligne de trace dans les constructions de test, rien
/// dans le chargeur de version.
macro_rules! trace {
    ($($arg:tt)*) => {
        if cfg!(feature = "test-build") {
            $crate::trace::line(format_args!($($arg)*));
        }
    };
}

pub(crate) use trace;
