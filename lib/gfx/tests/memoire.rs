//! Mémoire du menu graphique, mesurée sur l'hôte : chaque allocation et
//! libération est consignée par un allocateur global de test, puis rejouée
//! dans l'allocateur de l'arène (`galet-heap`) de la taille que Galet
//! prend au démarrage (`arena_bytes`). Le menu y tient, avec ses pics, et
//! les changements de choix n'y font rien grandir.
#![allow(unsafe_code)]
// Rendus entiers de 640 × 400 à 1 920 × 1 080 : hors de portée de Miri.
#![cfg(not(miri))]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Mutex;

use galet_gfx::{GfxMenu, GopFormat, Mode, Output, PixelKind, Theme, UI_BYTES, arena_bytes};
use galet_heap::{Units, split, words_for};

/// Un événement de l'allocateur : bloc pris (adresse, taille, alignement)
/// ou rendu (adresse).
#[derive(Clone, Copy, Debug)]
enum Event {
    Alloc(usize, usize, usize),
    Free(usize),
    /// Repère posé par le test (retour à l'état de départ).
    Mark,
}

/// Événements consignés : capacité fixe (aucune allocation dans
/// l'allocateur), consignation active seulement pendant la mesure, et
/// seulement pour le fil qui mesure (les autres tests tournent à côté).
struct Log {
    events: Mutex<([Option<Event>; 65_536], usize)>,
}

static LOG: Log = Log {
    events: Mutex::new(([None; 65_536], 0)),
};

thread_local! {
    static RECORDING: Cell<bool> = const { Cell::new(false) };
}

impl Log {
    fn push(&self, event: Event) {
        if !RECORDING.with(Cell::get) {
            return;
        }
        if let Ok(mut guard) = self.events.lock() {
            let (events, len) = &mut *guard;
            if let Some(slot) = events.get_mut(*len) {
                *slot = Some(event);
                *len += 1;
            }
        }
    }
}

struct Recording;

// SAFETY: délègue à `System`, sans changer les pointeurs ni les tailles ;
// la consignation n'alloue rien (tableau statique).
unsafe impl GlobalAlloc for Recording {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: même contrat que l'appelant.
        let p = unsafe { System.alloc(layout) };
        LOG.push(Event::Alloc(p as usize, layout.size(), layout.align()));
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LOG.push(Event::Free(ptr as usize));
        // SAFETY: même contrat que l'appelant.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: Recording = Recording;

/// Les tests de ce fichier mesurent tour à tour (un seul journal).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// Les événements de `f`, consignés.
fn record(f: impl FnOnce()) -> Vec<Event> {
    let _turn = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    {
        let mut guard = LOG.events.lock().unwrap();
        guard.1 = 0;
    }
    RECORDING.with(|r| r.set(true));
    f();
    RECORDING.with(|r| r.set(false));
    let guard = LOG.events.lock().unwrap();
    assert!(guard.1 < guard.0.len(), "journal plein");
    guard.0[..guard.1].iter().flatten().copied().collect()
}

/// Rejoue `events` dans une arène de `total` octets ; rend l'occupation
/// après chaque événement et le pic. Échoue si un bloc ne tient pas.
fn replay(events: &[Event], total: usize) -> (Vec<usize>, usize) {
    let (used, _, peak) = replay_marked(events, total);
    (used, peak)
}

/// Comme [`replay`], et l'occupation à chaque repère.
fn replay_marked(events: &[Event], total: usize) -> (Vec<usize>, Vec<usize>, usize) {
    let mut marks = Vec::new();
    let s = split(total).unwrap();
    let mut bits = vec![0u64; words_for(s.units)];
    let mut units = Units::new(&mut bits, s.units).unwrap();
    let mut live: HashMap<usize, (usize, usize)> = HashMap::new();
    let mut used = Vec::new();
    for e in events {
        match *e {
            Event::Alloc(p, size, align) => {
                let off = units
                    .alloc(size, align)
                    .unwrap_or_else(|| panic!("{size} octets ne tiennent pas dans l'arène"));
                live.insert(p, (off, size));
            }
            Event::Free(p) => {
                // Bloc pris avant la mesure : hors de l'arène rejouée.
                if let Some((off, size)) = live.remove(&p) {
                    assert!(units.free(off, size));
                }
            }
            Event::Mark => marks.push(units.used_bytes()),
        }
        used.push(units.used_bytes());
    }
    (used, marks, units.peak_bytes())
}

const LABELS: [&str; 9] = [
    "Silex 0.2.0",
    "Windows Boot Manager",
    "ubuntu",
    "UEFI Shell",
    "Fedora Linux 43 (Workstation Edition) installed on nvme0n1p3 X",
    "debian",
    "Arch Linux",
    "FreeBSD",
    "?????????? ??????",
];

fn mode(width: usize, height: usize) -> Mode {
    Mode {
        width,
        height,
        stride: width,
        kind: PixelKind::Bgr,
        framebuffer_bytes: width * height * 4,
    }
}

/// Menu de neuf entrées construit, rendu, puis `keys` touches (bas puis
/// haut, alternées), chacune suivie d'un rendu ; à la fin, détruit.
fn session(width: usize, height: usize, keys: usize) -> Vec<Event> {
    let mut out = vec![0u32; width * height];
    record(|| {
        let mut menu = GfxMenu::new(&LABELS, 0, 3, width, height, Theme::Dark).unwrap();
        menu.render(&mut out, width, GopFormat::Bgrx).unwrap();
        for i in 0..keys {
            let scan = if (i / 4) % 2 == 0 { 0x02 } else { 0x01 };
            menu.key(scan, 0).unwrap();
            menu.render(&mut out, width, GopFormat::Bgrx).unwrap();
            if i % 8 == 7 {
                LOG.push(Event::Mark);
            }
        }
        drop(menu);
    })
}

#[test]
fn the_menu_fits_in_the_arena_galet_takes_and_gives_everything_back() {
    for (w, h) in [(640, 400), (1280, 800), (1920, 1080)] {
        let events = session(w, h, 40);
        let total = arena_bytes(&mode(w, h), Output::Framebuffer(GopFormat::Bgrx)).unwrap();
        let (used, peak) = replay(&events, total);
        assert_eq!(used.last(), Some(&0), "{w}×{h} : tout est rendu");
        let ui = peak - w * h * 4;
        println!("{w}×{h} : pic {peak} octets dont interface {ui} (prévu {UI_BYTES})");
        assert!(ui < UI_BYTES / 4, "{w}×{h} : interface {ui} octets");
    }
}

#[test]
fn changing_the_choice_does_not_grow_the_memory() {
    // Bas ×4, haut ×4 : toutes les 8 touches, le même état (repère).
    let (w, h) = (1280, 800);
    let events = session(w, h, 400);
    let total = arena_bytes(&mode(w, h), Output::Framebuffer(GopFormat::Bgrx)).unwrap();
    let (_, marks, peak_long) = replay_marked(&events, total);
    let (_, peak_short) = replay(&session(w, h, 16), total);
    assert_eq!(marks.len(), 50);
    assert!(marks.windows(2).all(|m| m[0] == m[1]), "{marks:?}");
    assert_eq!(
        peak_long, peak_short,
        "le pic ne grandit pas avec les touches"
    );
    println!(
        "400 touches : occupation stable {} octets, pic {peak_long} octets",
        marks[0]
    );
}

/// Nombre de blocs pris par `events`.
fn allocations(events: &[Event]) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, Event::Alloc(..)))
        .count()
}

/// Blocs que le cœur de `jaspe-boot` (révision de `jaspe.rev`) prend pour
/// redessiner une seconde du compte à rebours (mise en page du texte) :
/// Galet n'y peut rien, et l'audit 5.2 le comptait à tort pour
/// l'habillage. Celui-ci en prenait neuf de plus (59 en tout, 0.9.0).
const JASPE_BLOCKS_PER_SECOND: usize = 50;

/// Audit 5.2 : une fois le menu affiché, l'habillage ne prend plus aucun
/// bloc (l'aide des touches est mise en lignes une fois, à la
/// construction) : une seconde du compte à rebours ne prend que les blocs
/// de Jaspe, chaque seconde les mêmes, et une touche ne fait rien grandir.
#[test]
fn the_dressing_takes_no_block_once_the_menu_is_shown() {
    let (w, h) = (1280, 800);
    let mut out = vec![0u32; w * h];
    let mut menu = GfxMenu::new(&LABELS, 0, 3, w, h, Theme::Dark).unwrap();
    menu.render(&mut out, w, GopFormat::Bgrx).unwrap();
    let mut second = || {
        record(|| {
            for _ in 0..galet_gfx::TICKS_PER_SECOND {
                menu.tick().unwrap();
            }
            assert!(
                !menu
                    .render(&mut out, w, GopFormat::Bgrx)
                    .unwrap()
                    .is_empty()
            );
        })
    };
    let (first, next) = (second(), second());
    assert_eq!(allocations(&first), JASPE_BLOCKS_PER_SECOND);
    assert_eq!(allocations(&next), JASPE_BLOCKS_PER_SECOND);
}
