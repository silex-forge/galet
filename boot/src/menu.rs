//! Menu de démarrage : lecture des entrées `Boot####` du micrologiciel,
//! affichage, clavier et minuterie.
//!
//! Toute décision (entrées retenues, touches, compte à rebours, texte) est
//! prise par `silex-bootmenu` ; ce module ne fait que les entrées-sorties
//! UEFI. Une entrée illisible est ignorée : le menu ne bloque jamais Silex.

use core::fmt::Write;
use core::time::Duration;

use silex_bootmenu::{
    BOOT_ORDER_MAX_BYTES, Event, FILE_PATH_MAX, Key, Launch, LaunchOutcome, LoadOption,
    MAX_OTHER_ENTRIES, MENU_TIMEOUT_TICKS, Menu, Outcome, OwnImage, Redraw, TICK_MS, TickSource,
    VariableRead, Wake, boot_order_ids, boot_variable_name, discards_pending_keys, entry_label,
    hard_drive_node, is_bootable_entry, key_from_uefi, own_file_path, parse_load_option,
    read_growing, redraw, render_countdown, render_menu,
};
use uefi::boot::{
    self, EventType, MemoryType, OpenProtocolAttributes, OpenProtocolParams, TimerTrigger, Tpl,
};
use uefi::proto::console::text::Key as UefiKey;
use uefi::proto::device_path::DevicePath;
use uefi::proto::loaded_image::LoadedImage;
use uefi::runtime::{self, VariableVendor};
use uefi::{CStr16, Handle, Status, cstr16, system};

use crate::chainload;

/// Taille maximale d'une variable `Boot####` ; au-delà, l'entrée est ignorée.
const OPTION_BUFFER: usize = 1024;
/// Longueur maximale affichée d'une description.
const LABEL_MAX: usize = 64;
/// Tampon de `BootOrder` sur la pile (128 identifiants) ; au-delà, un tampon
/// de la taille annoncée par le micrologiciel est alloué.
const BOOT_ORDER_INLINE: usize = 256;
/// Taille maximale du nœud « Hard Drive » de la partition du chargeur
/// (42 octets selon UEFI).
const OWN_PARTITION_MAX: usize = 64;

/// Attente de la fonctionnalité `selftest-early-keys` avant le premier
/// affichage du menu.
const SELFTEST_EARLY_KEYS_WAIT: Duration = Duration::from_secs(2);

/// Une entrée `Boot####` retenue : la variable brute et sa description ASCII.
struct Entry {
    data: [u8; OPTION_BUFFER],
    len: usize,
    label: [u8; LABEL_MAX],
    label_len: usize,
}

impl Entry {
    const EMPTY: Self = Self {
        data: [0; OPTION_BUFFER],
        len: 0,
        label: [0; LABEL_MAX],
        label_len: 0,
    };

    fn option(&self) -> Option<LoadOption<'_>> {
        parse_load_option(self.data.get(..self.len)?).ok()
    }

    fn label(&self) -> &str {
        self.label
            .get(..self.label_len)
            .and_then(|bytes| core::str::from_utf8(bytes).ok())
            .unwrap_or("?")
    }
}

/// Autres systèmes amorçables, dans l'ordre de `BootOrder`.
struct Entries {
    items: [Entry; MAX_OTHER_ENTRIES],
    count: usize,
}

impl Entries {
    fn get(&self, index: usize) -> Option<&Entry> {
        self.items.get(..self.count)?.get(index)
    }
}

/// Affiche le menu s'il existe d'autres systèmes et lance ceux choisis ;
/// revient quand Silex est choisi (aussitôt, sans menu, s'il est seul).
pub fn run(version: &str) {
    let mut own_path = [0; FILE_PATH_MAX];
    let mut own_partition = [0; OWN_PARTITION_MAX];
    let entries = read_entries(&own_image(&mut own_path, &mut own_partition));
    if entries.count == 0 {
        return;
    }
    // Le menu peut attendre indéfiniment une touche : pas de réinitialisation
    // de la machine par le chien de garde armé par le micrologiciel.
    chainload::disable_watchdog();
    if cfg!(feature = "selftest-early-keys") {
        // Les touches envoyées par le banc de test dès le lancement du
        // chargeur arrivent pendant cette attente, avant le premier
        // affichage (et le vidage de l'entrée qui le précède).
        boot::stall(SELFTEST_EARLY_KEYS_WAIT);
    }
    let mut menu = Menu::new(entries.count + 1, MENU_TIMEOUT_TICKS);
    loop {
        let choice = choose(&mut menu, &entries, version);
        let Some(entry) = choice.checked_sub(1).and_then(|i| entries.get(i)) else {
            return;
        };
        let launch = entry
            .option()
            .map_or(Launch::NotStarted, |option| chainload::start(&option));
        system::with_stdout(|out| {
            if launch.resets_console() {
                // Couleurs, mode, curseur laissés par l'image : état par
                // défaut, écran effacé. Un échec est sans conséquence.
                let _ = out.reset(false);
            }
            let outcome = LaunchOutcome {
                launch,
                label: entry.label(),
            };
            let _ = writeln!(out, "{outcome}");
        });
        // Sélection laissée sur l'entrée essayée : `Entrée` la relance.
        menu = Menu::after_launch(entries.count + 1, choice);
    }
}

/// Image du chargeur : chemin de son fichier (copié dans `path_buf`,
/// décidé par `own_file_path` : celui que donne le micrologiciel, ou
/// `\EFI\BOOT\BOOTX64.EFI`) et nœud « Hard Drive » de sa partition (copié
/// dans `partition_buf`), s'il est connu.
fn own_image<'a>(
    path_buf: &'a mut [u8; FILE_PATH_MAX],
    partition_buf: &'a mut [u8; OWN_PARTITION_MAX],
) -> OwnImage<'a> {
    let image = boot::open_protocol_exclusive::<LoadedImage>(boot::image_handle()).ok();
    let image_path = image
        .as_ref()
        .and_then(|image| image.file_path())
        .map(DevicePath::as_bytes);
    let path_len = own_file_path(image_path, path_buf);
    let partition_len = image
        .as_ref()
        .and_then(|image| image.device())
        .and_then(|device| copy_partition_node(device, partition_buf));
    OwnImage {
        partition: partition_len.and_then(|len| partition_buf.get(..len)),
        file_path: path_buf.get(..path_len).unwrap_or_default(),
    }
}

/// Copie dans `buf` le nœud « Hard Drive » du chemin du périphérique
/// `device` ; renvoie sa taille.
fn copy_partition_node(device: Handle, buf: &mut [u8]) -> Option<usize> {
    // SAFETY: ouverture non exclusive (`GetProtocol`) : les pilotes du
    // disque qui utilisent ce protocole ne sont pas déconnectés ; il n'est
    // que lu, pendant que `path` existe.
    let path = unsafe {
        boot::open_protocol::<DevicePath>(
            OpenProtocolParams {
                handle: device,
                agent: boot::image_handle(),
                controller: None,
            },
            OpenProtocolAttributes::GetProtocol,
        )
    }
    .ok()?;
    let node = hard_drive_node(path.as_bytes())?;
    buf.get_mut(..node.len())?.copy_from_slice(node);
    Some(node.len())
}

/// Lit `BootOrder` puis chaque `Boot####`, et garde les autres systèmes.
fn read_entries(own: &OwnImage<'_>) -> Entries {
    let mut entries = Entries {
        items: [Entry::EMPTY; MAX_OTHER_ENTRIES],
        count: 0,
    };
    let mut inline = [0; BOOT_ORDER_INLINE];
    match read_boot_order(&mut inline) {
        Ok(order) => keep_entries(order, own, &mut entries),
        Err(Some(size)) => {
            // Relue à sa nouvelle taille si elle a grandi entre-temps.
            read_growing(size, BOOT_ORDER_MAX_BYTES, |size| {
                with_pool_buffer(size, |buf| match read_boot_order(buf) {
                    Ok(order) => {
                        keep_entries(order, own, &mut entries);
                        VariableRead::Done
                    }
                    Err(Some(needed)) => VariableRead::TooSmall(needed),
                    Err(None) => VariableRead::Failed,
                })
                .unwrap_or(VariableRead::Failed)
            });
        }
        Err(None) => {}
    }
    entries
}

/// Lit `BootOrder` dans `buf` ; en cas de tampon trop petit, l'erreur porte
/// la taille nécessaire.
fn read_boot_order(buf: &mut [u8]) -> Result<&[u8], Option<usize>> {
    match runtime::get_variable(cstr16!("BootOrder"), &VariableVendor::GLOBAL_VARIABLE, buf) {
        Ok((order, _)) => Ok(order),
        Err(err) if err.status() == Status::BUFFER_TOO_SMALL => Err(*err.data()),
        Err(_) => Err(None),
    }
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

/// Garde, dans l'ordre et sans doublon, les identifiants de `order` qui
/// désignent d'autres systèmes amorçables.
fn keep_entries(order: &[u8], own: &OwnImage<'_>, entries: &mut Entries) {
    for id in boot_order_ids(order) {
        let Some(slot) = entries.items.get_mut(entries.count) else {
            break;
        };
        if read_entry(id, own, slot) {
            entries.count += 1;
        }
    }
}

/// Lit `Boot<id>` dans `slot` ; vrai si c'est un autre système amorçable.
fn read_entry(id: u16, own: &OwnImage<'_>, slot: &mut Entry) -> bool {
    let name = boot_variable_name(id);
    let Ok(name) = CStr16::from_u16_with_nul(&name) else {
        return false;
    };
    let Ok((data, _)) =
        runtime::get_variable(name, &VariableVendor::GLOBAL_VARIABLE, &mut slot.data)
    else {
        return false;
    };
    let len = data.len();
    let Some(Ok(option)) = slot.data.get(..len).map(parse_load_option) else {
        return false;
    };
    if !is_bootable_entry(&option, own) {
        return false;
    }
    slot.label_len = entry_label(option.description, id, &mut slot.label);
    slot.len = len;
    true
}

/// Affiche le menu et traite les événements jusqu'au choix d'une entrée,
/// dont l'indice est renvoyé (0 = Silex).
fn choose(menu: &mut Menu, entries: &Entries, version: &str) -> usize {
    let labels: [&str; MAX_OTHER_ENTRIES] =
        core::array::from_fn(|i| entries.get(i).map_or("", Entry::label));
    let labels = labels.get(..entries.count).unwrap_or_default();
    let mut shown = None;
    loop {
        let view = menu.view();
        if discards_pending_keys(shown) {
            discard_pending_keys();
        }
        system::with_stdout(|out| {
            let _ = match redraw(shown, view) {
                Redraw::Nothing => Ok(()),
                Redraw::Countdown => render_countdown(out, menu),
                Redraw::Full => render_menu(out, menu, version, labels),
            };
        });
        shown = Some(view);
        if let Outcome::Boot(index) = menu.handle(next_event()) {
            return index;
        }
    }
}

/// Attend une touche ou la fin d'un tick de [`TICK_MS`] millisecondes ;
/// attente active d'un tick si la minuterie UEFI est indisponible.
fn next_event() -> Event {
    if let Some(key) = read_key() {
        return Event::Key(key);
    }
    let tick = Duration::from_millis(TICK_MS);
    wait_key_or_tick(tick).unwrap_or_else(|_| {
        boot::stall(tick);
        read_key().map_or(Event::Tick, Event::Key)
    })
}

/// Attend une touche lisible ou l'échéance d'une minuterie de durée `tick`,
/// selon la boucle de `silex_bootmenu::wait_key_or_tick` (un événement
/// clavier parasite ne compte pas pour un tick).
fn wait_key_or_tick(tick: Duration) -> uefi::Result<Event> {
    let key_event = system::with_stdin(|stdin| stdin.wait_for_key_event())?;
    // SAFETY: événement minuterie sans fonction de notification : aucun
    // rappel ne s'exécute, ni avant ni après la sortie des services.
    let timer = unsafe { boot::create_event(EventType::TIMER, Tpl::CALLBACK, None, None) }?;
    let mut source = UefiTick {
        events: [key_event, timer],
    };
    let [_, timer] = &source.events;
    let waited = boot::set_timer(timer, TimerTrigger::Relative(tick))
        .and_then(|()| silex_bootmenu::wait_key_or_tick(&mut source));
    let [_, timer] = source.events;
    let _ = boot::close_event(timer);
    waited
}

/// Événement clavier et minuterie d'un tick (dans cet ordre).
struct UefiTick {
    events: [uefi::Event; 2],
}

impl TickSource for UefiTick {
    type Error = uefi::Error;

    fn wait(&mut self) -> uefi::Result<Wake> {
        match boot::wait_for_event(&self.events) {
            Ok(0) => Ok(Wake::Keyboard),
            Ok(_) => Ok(Wake::Timer),
            Err(err) => Err(uefi::Error::from(err.status())),
        }
    }

    fn read_key(&mut self) -> Option<Key> {
        read_key()
    }

    fn timer_fired(&mut self) -> bool {
        let [_, timer] = &self.events;
        // Un échec de la vérification termine le tick : jamais d'attente
        // sans fin.
        boot::check_event(timer).unwrap_or(true)
    }
}

/// Nombre maximal de touches lues pour vider l'entrée si sa
/// réinitialisation échoue.
const DRAIN_MAX_KEYS: usize = 64;

/// Jette les touches en attente : réinitialisation de l'entrée (tampons
/// du clavier et du terminal série vidés) ou, si elle échoue, lecture d'au
/// plus [`DRAIN_MAX_KEYS`] touches.
fn discard_pending_keys() {
    if system::with_stdin(|stdin| stdin.reset(false)).is_err() {
        for _ in 0..DRAIN_MAX_KEYS {
            if read_key().is_none() {
                break;
            }
        }
    }
}

/// Touche en attente, traduite pour le menu.
fn read_key() -> Option<Key> {
    let key = system::with_stdin(|stdin| stdin.read_key()).ok()??;
    Some(match key {
        UefiKey::Printable(c) => key_from_uefi(u16::from(c), 0),
        UefiKey::Special(scan) => key_from_uefi(0, scan.0),
    })
}
