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
            let sizes = Text::<SIZES_BYTES>::of(format_args!("{}", Sizes(info.modes.iter())));
            emit(format_args!(
                "boot: gop #{index}: sizes: {}",
                sizes.as_str()
            ));
        }
        let larger = Text::<256>::of(format_args!(
            "{}",
            Larger {
                modes: info.modes.iter(),
                panel: info.panel.bound(),
                kept_area: info
                    .survey
                    .pick
                    .map_or(0, |pick| pick.width.saturating_mul(pick.height)),
            }
        ));
        if !larger.as_str().is_empty() {
            emit(format_args!(
                "boot: gop #{index}: larger modes skipped: {}",
                larger.as_str()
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
    let mut mode = Text::<400>::new();
    let asks = ASK_COUNT.load(Ordering::Relaxed);
    if asks == 0 {
        let _ = write!(mode, "none asked");
    }
    for (index, [width, height, status]) in ASKS.iter().take(asks).enumerate() {
        let (width, height) = (
            width.load(Ordering::Relaxed),
            height.load(Ordering::Relaxed),
        );
        if index > 0 {
            let _ = write!(mode, "; ");
        }
        let _ = match status.load(Ordering::Relaxed) {
            ALREADY_SET => write!(
                mode,
                "asked {width}x{height}, already set, SetMode not called"
            ),
            0 => write!(mode, "asked {width}x{height}, SetMode ok"),
            status => write!(
                mode,
                "asked {width}x{height}, SetMode refused (status {status:#x})"
            ),
        };
    }
    if let Some((width, height)) = now {
        let _ = write!(mode, ", now {width}x{height}");
    }
    let firmware = (
        FIRMWARE_WIDTH.load(Ordering::Relaxed),
        FIRMWARE_HEIGHT.load(Ordering::Relaxed),
    );
    if firmware != (0, 0) {
        let _ = write!(mode, ", firmware started in {}x{}", firmware.0, firmware.1);
    }
    emit(format_args!("boot: mode: {}", mode.as_str()));
    match menu_text() {
        Some(reason) => emit(format_args!("boot: menu: text ({})", reason.as_str())),
        None => emit(format_args!("boot: menu: graphical")),
    }
}
