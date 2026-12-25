//! Lignes `boot:` qui disent ce que le chargeur a vu des écrans et fait
//! du mode.

// Les types, statiques et imports du menu graphique, partagés entre ses
// modules.
use super::*;

/// Ce que Galet a vu des écrans et ce qu'il en a fait, en lignes `boot:` :
/// les poignées GOP et celle qui est retenue, ses modes (nombre, le plus
/// grand, ce qui est écarté et pourquoi), son EDID, le mode demandé, la
/// réponse de `SetMode`, le mode où l'écran se trouve, et le menu montré.
/// `full` : toutes les poignées (démarrage de diagnostic), sinon la seule
/// retenue. Rien n'est écrit sans aucun GOP.
pub fn report(full: bool, mut emit: impl FnMut(fmt::Arguments<'_>)) {
    let heads = heads();
    if heads.total == 0 {
        return;
    }
    // La poignée retenue est retrouvée dans la liste lue ici, par sa
    // valeur et non par son rang au choix : `connect_all_controllers` a pu
    // en ajouter depuis.
    let current = head();
    let using = heads
        .handles
        .iter()
        .position(|handle| handle.is_some() && *handle == current);
    // Le plus grand mode offert, tous formats confondus, par les poignées
    // lues ici.
    let mut largest: (usize, usize) = (0, 0);
    match using {
        Some(using) => emit(format_args!(
            "boot: gop: {} handles, using #{using}",
            heads.total
        )),
        None => emit(format_args!(
            "boot: gop: {} handles, using none of them",
            heads.total
        )),
    }
    for (index, handle) in heads.handles.iter().enumerate() {
        let Some(handle) = handle else {
            continue;
        };
        if !full && Some(index) != using {
            continue;
        }
        let Some(info) = inspect(*handle) else {
            emit(format_args!("boot: gop #{index}: cannot be opened"));
            continue;
        };
        let kind = if info.physical {
            "device"
        } else {
            "no device path"
        };
        let (width, height) = info.now;
        emit(format_args!(
            "boot: gop #{index}: {kind}, now {width}x{height}, {}",
            info.survey
        ));
        let mut edid = Text::<128>::of(format_args!(
            "edid active {}, discovered {}",
            info.panel.active, info.panel.discovered
        ));
        if let Some((w, h)) = info.survey.largest
            && w.saturating_mul(h) > largest.0.saturating_mul(largest.1)
        {
            largest = (w, h);
        }
        if let Some((width, height)) = info.panel.native.filter(|_| info.panel.borrowed) {
            let _ = write!(
                edid,
                ", panel {width}x{height} read on another handle (a hint, bounds nothing)"
            );
        } else if let Some((width, height)) = info
            .panel
            .native
            .filter(|_| cfg!(feature = "selftest-edid"))
        {
            let _ = write!(edid, ", panel {width}x{height} (selftest)");
        }
        emit(format_args!("boot: gop #{index}: {}", edid.as_str()));
        if full {
            let sizes = Text::<SIZES_BYTES>::of(format_args!(
                "{}",
                Sizes(info.modes.as_slice().iter().copied())
            ));
            emit(format_args!(
                "boot: gop #{index}: sizes: {}{}",
                sizes.as_str(),
                sizes.ending()
            ));
        }
        let larger = Text::<256>::of(format_args!(
            "{}",
            Larger {
                modes: info.modes.as_slice().iter().copied(),
                panel: info.panel.bound(),
                kept_area: info
                    .survey
                    .pick
                    .map_or(0, |pick| pick.width.saturating_mul(pick.height)),
            }
        ));
        if !larger.as_str().is_empty() {
            emit(format_args!(
                "boot: gop #{index}: larger modes skipped: {}{}",
                larger.as_str(),
                larger.ending()
            ));
        }
    }
    if full && heads.total > MAX_HEADS {
        emit(format_args!(
            "boot: gop: {} more handles not read",
            heads.total - MAX_HEADS
        ));
    }
    // Un écran resté petit parce que rien de plus grand n'est offert : le
    // chargeur n'y peut rien, le réglage du micrologiciel si.
    let now = current_mode().map(|(mode, _)| (mode.width, mode.height));
    let small = |(width, height): (usize, usize)| width.saturating_mul(height) <= 1024 * 768;
    if largest != (0, 0) && small(largest) && now.is_some_and(small) {
        emit(format_args!(
            "boot: gop: nothing above {}x{} is offered: look at the firmware setup \
             (CSM or legacy boot off)",
            largest.0, largest.1
        ));
    }
    let mut mode = Text::<560>::new();
    let asks = ASK_COUNT.load(Ordering::Relaxed);
    if asks == 0 {
        let _ = write!(mode, "none asked");
    }
    for index in 0..asks.min(TOLD_ASKS) {
        let Some((width, height, answer)) = asked(index) else {
            continue;
        };
        if index > 0 {
            let _ = write!(mode, "; ");
        }
        // Les premières demandes, puis la dernière.
        if index == TOLD_ASKS - 1 && asks > TOLD_ASKS {
            let _ = write!(mode, "{} others failed; ", asks - TOLD_ASKS);
        }
        let _ = write!(mode, "asked {width}x{height}, ");
        let _ = match answer {
            // Vrai au moment du choix ; plus forcément maintenant.
            Answer::Already if shape_now() == Some((width, height)) => {
                write!(mode, "already set, SetMode not called")
            }
            Answer::Already => write!(mode, "was set at the time, SetMode not called"),
            Answer::Set => write!(mode, "SetMode ok"),
            Answer::Clipped(rows) => {
                write!(mode, "SetMode ok, framebuffer holds only {rows} rows")
            }
            Answer::Refused(status) => write!(mode, "SetMode refused (status {status:#x})"),
            Answer::NoEffect => write!(mode, "SetMode ok but nothing changed"),
            Answer::Elsewhere(w, h) => write!(mode, "SetMode ok but the screen went to {w}x{h}"),
            Answer::NoBuffer => write!(mode, "SetMode ok but no framebuffer"),
            Answer::TooSmall { announced, needed } => write!(
                mode,
                "SetMode ok but framebuffer of {announced} bytes for {needed}"
            ),
        };
    }
    if let Some((width, height)) = now {
        let _ = write!(mode, ", now {width}x{height}");
    }
    // Qui a défait le mode du menu, quand Galet peut le savoir.
    let lent = (
        LENT_WIDTH.load(Ordering::Relaxed),
        LENT_HEIGHT.load(Ordering::Relaxed),
    );
    let _ = match held() {
        Some(Held::SetAgain) => write!(mode, " (undone by the firmware, set again)"),
        Some(Held::Lost) => write!(mode, " (chosen mode undone by the firmware)"),
        None if lent != (0, 0) && shape_now().is_some_and(|now| now != lent) => write!(
            mode,
            " (was {}x{} before the firmware text console wrote)",
            lent.0, lent.1
        ),
        Some(Held::Kept) | None => Ok(()),
    };
    let firmware = (
        FIRMWARE_WIDTH.load(Ordering::Relaxed),
        FIRMWARE_HEIGHT.load(Ordering::Relaxed),
    );
    if firmware != (0, 0) {
        let _ = write!(mode, ", firmware started in {}x{}", firmware.0, firmware.1);
    }
    emit(format_args!(
        "boot: mode: {}{}",
        mode.as_str(),
        mode.ending()
    ));
    if full
        && firmware != (0, 0)
        && let Some(now) = now
        && let Some(info) = current.and_then(inspect)
    {
        let told = Text::<SIZES_BYTES>::of(format_args!(
            "{}",
            Told {
                start: firmware,
                number: FIRMWARE_NUMBER.load(Ordering::Relaxed),
                count: FIRMWARE_COUNT.load(Ordering::Relaxed),
                listed: FIRMWARE_LISTED.load(Ordering::Relaxed),
                now,
                held: held(),
                modes: info.modes.as_slice(),
                panel: info.panel.bound(),
                fate,
            }
        ));
        emit(format_args!(
            "boot: choix: {}{}",
            told.as_str(),
            told.ending()
        ));
    }
    match menu_text() {
        Some(reason) => emit(format_args!("boot: menu: text ({})", reason.as_str())),
        None => emit(format_args!("boot: menu: graphical")),
    }
}
