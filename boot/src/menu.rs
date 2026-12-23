//! Menu de démarrage : lecture des entrées `Boot####` du micrologiciel,
//! affichage, clavier et minuterie.
//!
//! Toute décision (entrées retenues, touches, compte à rebours, texte) est
//! prise par `galet-bootmenu` ; ce module ne fait que les entrées-sorties
//! UEFI. Une entrée illisible est ignorée : le menu ne bloque jamais Silex.

use core::fmt::Write;
use core::sync::atomic::{AtomicBool, Ordering};
use core::time::Duration;

use crate::load::KernelFile;
use galet_bootmenu::{
    BOOT_ORDER_MAX_BYTES, BootOrderIds, Choice, EntryCheck, EntryStore, Event, FILE_PATH_MAX,
    KeptEntries, LaunchOutcome, LoadOption, MAX_ENTRIES, MAX_ENTRY_BYTES, MAX_OTHER_ENTRIES,
    MENU_TIMEOUT_TICKS, Menu, Outcome, OwnImage, PathText, RawKey, Redraw, SEEN_BYTES, TICK_MS,
    TickSource, VariableRead, Wake, boot_order_ids, boot_order_ids_marking, boot_variable_name,
    discards_pending_keys, entry_count, entry_label, hard_drive_node, is_bootable_entry,
    keep_entries, own_file_path, parse_load_option, read_growing, redraw, render_countdown,
    render_menu,
};
use galet_gfx::{DIAGNOSTIC_LABEL, SILEX_LABEL_MAX, TIMEOUT_SECONDS, silex_label};
use uefi::boot::{
    self, EventType, MemoryType, OpenProtocolAttributes, OpenProtocolParams, TimerTrigger, Tpl,
};
use uefi::proto::console::text::{Color, Key as UefiKey};
use uefi::proto::device_path::DevicePath;
use uefi::proto::loaded_image::LoadedImage;
use uefi::runtime::{self, VariableVendor};
use uefi::{CStr16, Handle, Status, cstr16, system};

use crate::chainload;
use crate::console;
use crate::gfx;
use crate::trace::trace;

/// Longueur maximale affichée d'une description.
const LABEL_MAX: usize = 64;
/// Tampon de `BootOrder` sur la pile (128 identifiants) ; au-delà, un tampon
/// de la taille annoncée par le micrologiciel est alloué.
const BOOT_ORDER_INLINE: usize = 256;
/// Taille maximale du nœud « Hard Drive » de la partition du chargeur
/// (42 octets selon UEFI).
const OWN_PARTITION_MAX: usize = 64;
/// Emplacements de variables `Boot####` : un par autre système du menu,
/// plus un de travail pour les entrées au-delà de la limite (lues
/// seulement pour être comptées).
const SLOTS: usize = MAX_OTHER_ENTRIES + 1;
/// Mémoire des entrées, allouée au micrologiciel plutôt que sur la pile
/// (qu'utilise aussi l'autre système lancé) : les emplacements de
/// [`MAX_ENTRY_BYTES`] octets, puis le chemin développé d'un lancement.
const STORAGE_BYTES: usize = SLOTS * MAX_ENTRY_BYTES + chainload::EXPANDED_PATH_MAX;

/// Vrai dès que le menu graphique a cédé la place au menu texte : il le
/// reste jusqu'à la fin, même au retour d'une erreur du chargement.
static TEXT_ONLY: AtomicBool = AtomicBool::new(false);

/// Attente de la fonctionnalité `selftest-early-keys` avant le premier
/// affichage du menu.
const SELFTEST_EARLY_KEYS_WAIT: Duration = Duration::from_secs(2);

/// Une entrée `Boot####` retenue : taille de sa variable (dans son
/// emplacement de [`Entries::data`]) et sa description ASCII.
#[derive(Clone, Copy)]
struct Entry {
    len: usize,
    label: [u8; LABEL_MAX],
    label_len: usize,
}

impl Entry {
    const EMPTY: Self = Self {
        len: 0,
        label: [0; LABEL_MAX],
        label_len: 0,
    };

    fn label(&self) -> &str {
        self.label
            .get(..self.label_len)
            .and_then(|bytes| core::str::from_utf8(bytes).ok())
            .unwrap_or("?")
    }
}

/// Autres systèmes amorçables, dans l'ordre de `BootOrder` : variables
/// brutes dans `data` (un emplacement de [`MAX_ENTRY_BYTES`] octets par
/// entrée, [`SLOTS`] en tout), et ce que `keep_entries` en a retenu.
struct Entries<'d> {
    data: &'d mut [u8],
    items: [Entry; SLOTS],
    kept: KeptEntries,
}

impl<'d> Entries<'d> {
    fn new(data: &'d mut [u8]) -> Self {
        Self {
            data,
            items: [Entry::EMPTY; SLOTS],
            kept: KeptEntries::default(),
        }
    }

    /// Emplacement `slot` de `data`.
    fn slot(&mut self, slot: usize) -> Option<&mut [u8]> {
        self.data.chunks_exact_mut(MAX_ENTRY_BYTES).nth(slot)
    }

    /// Entrée proposée d'indice `index` : sa variable lue et son libellé.
    fn get(&self, index: usize) -> Option<(LoadOption<'_>, &str)> {
        let entry = self.items.get(..self.kept.shown)?.get(index)?;
        let data = self.data.chunks_exact(MAX_ENTRY_BYTES).nth(index)?;
        let option = parse_load_option(data.get(..entry.len)?).ok()?;
        Some((option, entry.label()))
    }

    fn label(&self, index: usize) -> &str {
        self.items
            .get(..self.kept.shown)
            .and_then(|items| items.get(index))
            .map_or("", Entry::label)
    }
}

/// Silex choisi dans le menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Started {
    /// Indice de l'entrée choisie : le menu y revient après une erreur.
    pub index: usize,
    /// Démarrage de diagnostic (dernière entrée).
    pub diagnostic: bool,
}

/// Affiche le menu (Silex, les autres systèmes, Silex en diagnostic) et
/// lance les autres systèmes choisis ; revient quand Silex est choisi, en
/// disant comment (aussitôt, sans menu et sans diagnostic, si la mémoire
/// des entrées ne peut être allouée). Le noyau lu d'avance (`kernel`) est
/// rendu avant le lancement d'un autre système : celui-ci ne reçoit pas
/// des pages que le chargeur tiendrait pour rien.
pub fn run(version: &str, back: Option<usize>, kernel: &mut Option<KernelFile>) -> Started {
    let mut own_path = [0; FILE_PATH_MAX];
    let mut own_partition = [0; OWN_PARTITION_MAX];
    let own = own_image(&mut own_path, &mut own_partition);
    with_pool_buffer(STORAGE_BYTES, |storage| {
        let (data, expanded) = storage.split_at_mut(SLOTS * MAX_ENTRY_BYTES);
        show(
            &mut Entries::new(data),
            expanded,
            &own,
            version,
            back,
            kernel,
        )
    })
    .unwrap_or(Started {
        index: 0,
        diagnostic: false,
    })
}

/// Lit les entrées dans `entries` et affiche le menu jusqu'au choix de
/// Silex (ordinaire ou diagnostic) ; `expanded` reçoit le chemin développé
/// de chaque lancement.
fn show(
    entries: &mut Entries<'_>,
    expanded: &mut [u8],
    own: &OwnImage<'_>,
    version: &str,
    back: Option<usize>,
    kernel: &mut Option<KernelFile>,
) -> Started {
    // Même seul, Silex a deux entrées (ordinaire, diagnostic) : le menu
    // est toujours montré, avec son compte à rebours.
    read_entries(own, entries);
    // Entrées trop grandes : signalées avec le menu seulement, juste avant
    // lui (`KeptEntries::skipped_reports`).
    for entry in entries.kept.skipped_reports() {
        console::line(format_args!("{entry}"));
    }
    if let Some(more) = entries.kept.more_skipped() {
        console::line(format_args!("{more}"));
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
    let entries = &*entries;
    let others = entries.kept.shown;
    let count = entry_count(others);
    let mut silex = [0; SILEX_LABEL_MAX];
    // Libellés du menu graphique : Silex, puis les autres systèmes.
    let mut labels = [""; MAX_ENTRIES];
    labels[0] = silex_label(version, &mut silex);
    for (slot, index) in labels.iter_mut().skip(1).zip(0..others) {
        *slot = entries.label(index);
    }
    if let Some(last) = labels.get_mut(count - 1) {
        *last = DIAGNOSTIC_LABEL;
    }
    let labels = labels.get(..count).unwrap_or_default();
    // Menu graphique tant qu'il fonctionne ; après un repli, texte jusqu'à
    // la fin (sans GOP, mode refusé, échec, ou Échap : console de secours).
    let mut graphics = !TEXT_ONLY.load(Ordering::Relaxed);
    let mut tried = back.filter(|&index| index < count);
    let mut menu = tried.map_or_else(
        || Menu::new(count, MENU_TIMEOUT_TICKS),
        |index| Menu::after_launch(count, index),
    );
    loop {
        let choice = if graphics {
            let (default, seconds) = tried.map_or((0, TIMEOUT_SECONDS), |t| (t, 0));
            match gfx::run(labels, default, seconds) {
                gfx::Outcome::Boot(index) => index,
                gfx::Outcome::Text(fallback) => {
                    graphics = false;
                    TEXT_ONLY.store(true, Ordering::Relaxed);
                    trace!("text menu ({})", fallback.reason.as_str());
                    let fallback = gfx::Fallback {
                        selected: fallback.selected.or(tried),
                        stopped: fallback.stopped || back.is_some(),
                        ..fallback
                    };
                    menu = text_menu_after(fallback, count);
                    choose(&mut menu, entries, version)
                }
            }
        } else {
            // Au retour d'une erreur, l'écran peut être dans le mode posé
            // pour Silex : le menu texte passe par la console du
            // micrologiciel, dans son mode.
            gfx::restore_firmware_mode();
            choose(&mut menu, entries, version)
        };
        let started = |diagnostic| Started {
            index: choice,
            diagnostic,
        };
        let other = match galet_bootmenu::choice(choice, others) {
            silex @ (Choice::Silex | Choice::Diagnostic) => {
                // Silex démarre dans le mode d'écran du menu graphique.
                gfx::keep_mode_for_silex();
                return started(silex == Choice::Diagnostic);
            }
            Choice::Other(index) => index,
        };
        // Un autre système reçoit l'écran tel que le micrologiciel l'avait
        // laissé, et les messages de son lancement passent par sa console :
        // réinitialisée (le menu graphique est effacé, le curseur rallumé)
        // même quand aucun mode n'était à remettre.
        gfx::restore_firmware_mode();
        if graphics {
            reset_console();
        }
        // Entrée illisible entre-temps : Silex, démarrage ordinaire.
        let Some((option, label)) = entries.get(other) else {
            return started(false);
        };
        *kernel = None;
        let launched = chainload::start(&option, expanded);
        let launch = launched.launch;
        // Un lancement manqué, ou un système revenu avec une erreur : le
        // code UEFI exact et le chemin essayé sont dits. Le menu graphique
        // les recouvrirait aussitôt : l'écran passe en texte et le message
        // y reste jusqu'à une touche.
        let failed = launched.failed();
        if failed && graphics {
            console::clear();
        }
        console::with_out(|out| {
            if launch.resets_console() {
                // Mode, curseur laissés par l'image : état par défaut,
                // écran effacé. La réinitialisation d'EDK2 ne remet que le
                // fond à noir et garde la couleur du texte choisie par
                // l'image (noir sur noir : menu invisible) : gris clair sur
                // noir, les couleurs du micrologiciel, explicitement. Un
                // échec est sans conséquence.
                let _ = out.reset(false);
                let _ = out.set_color(Color::LightGray, Color::Black);
            }
            let _ = writeln!(out, "{}", LaunchOutcome { launch, label });
            if failed {
                let _ = writeln!(out, "{launched}");
                let path = PathText(chainload::tried_path(&option, expanded));
                let _ = writeln!(out, "boot: path {path}");
            }
        });
        if failed && graphics {
            discard_pending_keys();
            console::line(format_args!("{}", crate::RETURN_PROMPT));
            console::wait_key();
        }
        // Sélection laissée sur l'entrée essayée : `Entrée` la relance.
        menu = Menu::after_launch(count, choice);
        tried = Some(choice);
    }
}

/// Menu texte qui prend la suite du menu graphique : console effacée si le
/// menu graphique a occupé l'écran (`drawn`) ; sans compte à rebours si une
/// touche l'avait arrêté (Échap, flèches), après un lancement ou au retour
/// d'une erreur du chargement (`stopped`), ou si une autre entrée que Silex
/// était choisie ; sinon le menu de départ.
fn text_menu_after(fallback: gfx::Fallback, count: usize) -> Menu {
    if fallback.drawn {
        reset_console();
    }
    match fallback.selected {
        Some(index) if index > 0 || fallback.stopped => Menu::after_launch(count, index),
        None if fallback.stopped => Menu::after_launch(count, 0),
        _ => Menu::new(count, MENU_TIMEOUT_TICKS),
    }
}

/// Console du micrologiciel remise à neuf après le menu graphique : écran
/// effacé, gris clair sur noir, curseur allumé.
fn reset_console() {
    console::with_out(|out| {
        let _ = out.reset(false);
        let _ = out.set_color(Color::LightGray, Color::Black);
        let _ = out.enable_cursor(true);
    });
}

/// Image du chargeur : chemin de son fichier (copié dans `path_buf`,
/// décidé par `own_file_path` : celui que donne le micrologiciel, ou
/// `\EFI\BOOT\BOOTX64.EFI`) et nœud « Hard Drive » de sa partition (copié
/// dans `partition_buf`), s'il est connu.
fn own_image<'a>(
    path_buf: &'a mut [u8; FILE_PATH_MAX],
    partition_buf: &'a mut [u8; OWN_PARTITION_MAX],
) -> OwnImage<'a> {
    let image = crate::shared::open::<LoadedImage>(boot::image_handle()).ok();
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

/// Lit `BootOrder` puis chaque `Boot####`, et garde les autres systèmes
/// dans `entries` (`keep_entries`).
fn read_entries(own: &OwnImage<'_>, entries: &mut Entries<'_>) {
    let mut inline = [0; BOOT_ORDER_INLINE];
    match read_boot_order(&mut inline) {
        Ok(order) => keep(boot_order_ids(order), own, entries),
        Err(Some(size)) => {
            // Relue à sa nouvelle taille si elle a grandi entre-temps ; la
            // table des identifiants déjà vus suit la variable dans le même
            // tampon du micrologiciel, pas sur la pile.
            read_growing(size, BOOT_ORDER_MAX_BYTES, |size| {
                with_pool_buffer(size + SEEN_BYTES, |buf| {
                    let (buf, seen) = buf.split_at_mut(size);
                    let Ok(seen) = <&mut [u8; SEEN_BYTES]>::try_from(seen) else {
                        return VariableRead::Failed;
                    };
                    match read_boot_order(buf) {
                        Ok(order) => {
                            keep(boot_order_ids_marking(order, seen), own, entries);
                            VariableRead::Done
                        }
                        Err(Some(needed)) => VariableRead::TooSmall(needed),
                        Err(None) => VariableRead::Failed,
                    }
                })
                .unwrap_or(VariableRead::Failed)
            });
        }
        Err(None) => {}
    }
}

/// Garde dans `entries` les autres systèmes désignés par `ids` (ceux de
/// `BootOrder`), selon `keep_entries`.
fn keep(ids: BootOrderIds<'_, '_>, own: &OwnImage<'_>, entries: &mut Entries<'_>) {
    entries.kept = keep_entries(ids, &mut Reader { own, entries });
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

/// Lecture des variables `Boot####` dans les emplacements de `entries`.
struct Reader<'r, 'd> {
    own: &'r OwnImage<'r>,
    entries: &'r mut Entries<'d>,
}

impl EntryStore for Reader<'_, '_> {
    fn check(&mut self, id: u16, slot: Option<usize>) -> EntryCheck {
        // Au-delà de la limite : l'emplacement de travail.
        let index = slot.unwrap_or(MAX_OTHER_ENTRIES);
        let name = boot_variable_name(id);
        let Ok(name) = CStr16::from_u16_with_nul(&name) else {
            return EntryCheck::Ignored;
        };
        let Some(buf) = self.entries.slot(index) else {
            return EntryCheck::Ignored;
        };
        let len = match runtime::get_variable(name, &VariableVendor::GLOBAL_VARIABLE, buf) {
            Ok((data, _)) => data.len(),
            Err(err) if err.status() == Status::BUFFER_TOO_SMALL => return EntryCheck::TooLarge,
            Err(_) => return EntryCheck::Ignored,
        };
        let Some(Ok(option)) = buf.get(..len).map(parse_load_option) else {
            return EntryCheck::Ignored;
        };
        if !is_bootable_entry(&option, self.own) {
            return EntryCheck::Ignored;
        }
        let mut entry = Entry {
            len,
            ..Entry::EMPTY
        };
        entry.label_len = entry_label(option.description, id, &mut entry.label);
        if let Some(item) = self.entries.items.get_mut(index) {
            *item = entry;
        }
        EntryCheck::Bootable
    }
}

/// Affiche le menu et traite les événements jusqu'au choix d'une entrée,
/// dont l'indice est renvoyé (0 = Silex).
fn choose(menu: &mut Menu, entries: &Entries<'_>, version: &str) -> usize {
    let labels: [&str; MAX_OTHER_ENTRIES] = core::array::from_fn(|i| entries.label(i));
    let labels = labels.get(..entries.kept.shown).unwrap_or_default();
    let mut shown = None;
    let mut ticker = Ticker::new();
    loop {
        let view = menu.view();
        if discards_pending_keys(shown) {
            discard_pending_keys();
        }
        console::with_out(|out| {
            let _ = match redraw(shown, view) {
                Redraw::Nothing => Ok(()),
                Redraw::Countdown => render_countdown(out, menu),
                Redraw::Full => render_menu(out, menu, version, labels, entries.kept.not_shown),
            };
        });
        shown = Some(view);
        if let Outcome::Boot(index) = menu.handle(ticker.next_event().text()) {
            return index;
        }
    }
}

/// Les ticks d'une attente : l'événement clavier et une minuterie, créée
/// une fois pour toute l'attente (un menu, une pause) au lieu d'une fois
/// par tick, et fermée à la fin. Sans minuterie, attente active.
pub struct Ticker {
    source: Option<UefiTick>,
}

impl Ticker {
    pub fn new() -> Self {
        let key_event = system::with_stdin(|stdin| stdin.wait_for_key_event());
        // SAFETY: événement minuterie sans fonction de notification : aucun
        // rappel ne s'exécute, ni avant ni après la sortie des services.
        let timer = unsafe { boot::create_event(EventType::TIMER, Tpl::CALLBACK, None, None) };
        let source = match (key_event, timer) {
            (Ok(key_event), Ok(timer)) => Some(UefiTick {
                events: [key_event, timer],
            }),
            (Err(_), Ok(timer)) => {
                let _ = boot::close_event(timer);
                None
            }
            (_, Err(_)) => None,
        };
        Self { source }
    }

    /// Attend une touche ou la fin d'un tick de [`TICK_MS`] millisecondes ;
    /// attente active d'un tick si la minuterie UEFI est indisponible. La
    /// touche est rendue brute (menu graphique) ; `Event::text` la traduit
    /// pour le menu texte.
    pub fn next_event(&mut self) -> Event<RawKey> {
        if let Some(key) = read_key() {
            return Event::Key(key);
        }
        let tick = Duration::from_millis(TICK_MS);
        self.source
            .as_mut()
            .ok_or_else(|| uefi::Error::from(Status::NOT_READY))
            .and_then(|source| source.wait_tick(tick))
            .unwrap_or_else(|_| {
                boot::stall(tick);
                read_key().map_or(Event::Tick, Event::Key)
            })
    }
}

impl Drop for Ticker {
    fn drop(&mut self) {
        if let Some(UefiTick { events: [_, timer] }) = self.source.take() {
            let _ = boot::close_event(timer);
        }
    }
}

/// Événement clavier et minuterie d'un tick (dans cet ordre).
struct UefiTick {
    events: [uefi::Event; 2],
}

impl UefiTick {
    /// Attend une touche lisible ou l'échéance de la minuterie, armée pour
    /// `tick`, selon la boucle de `galet_bootmenu::wait_key_or_tick` (un
    /// événement clavier parasite ne compte pas pour un tick). Une échéance
    /// restée signalée d'une attente précédente (finie par une touche) est
    /// effacée avant : elle ne raccourcit pas ce tick.
    fn wait_tick(&mut self, tick: Duration) -> uefi::Result<Event<RawKey>> {
        let [_, timer] = &self.events;
        let _ = boot::check_event(timer);
        boot::set_timer(timer, TimerTrigger::Relative(tick))?;
        galet_bootmenu::wait_key_or_tick(self)
    }
}

impl TickSource for UefiTick {
    type Error = uefi::Error;
    type Key = RawKey;

    fn wait(&mut self) -> uefi::Result<Wake> {
        match boot::wait_for_event(&self.events) {
            Ok(0) => Ok(Wake::Keyboard),
            Ok(_) => Ok(Wake::Timer),
            Err(err) => Err(uefi::Error::from(err.status())),
        }
    }

    fn read_key(&mut self) -> Option<RawKey> {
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
pub fn discard_pending_keys() {
    if system::with_stdin(|stdin| stdin.reset(false)).is_err() {
        for _ in 0..DRAIN_MAX_KEYS {
            if read_key().is_none() {
                break;
            }
        }
    }
}

/// Touche en attente, brute.
fn read_key() -> Option<RawKey> {
    let key = system::with_stdin(|stdin| stdin.read_key()).ok()??;
    Some(match key {
        UefiKey::Printable(c) => RawKey {
            scan_code: 0,
            unicode: u16::from(c),
        },
        UefiKey::Special(scan) => RawKey {
            scan_code: scan.0,
            unicode: 0,
        },
    })
}
