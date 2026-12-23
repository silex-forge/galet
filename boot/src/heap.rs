//! Allocateur global du chargeur : une arène prise d'un bloc au
//! micrologiciel (`AllocatePages`) pour la durée du menu graphique,
//! dimensionnée d'avance (`galet_gfx::arena_bytes`), découpée par la table
//! de bits de `galet-heap`, puis rendue. Hors de cette durée, toute
//! allocation est refusée (pointeur nul).
//!
//! Seule l'interface de Jaspe alloue : le reste du chargeur n'utilise que
//! des tampons du micrologiciel, pris et rendus explicitement.

use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::ptr::{self, NonNull};
use core::sync::atomic::{AtomicBool, Ordering};

use galet_heap::{Units, arena_bytes_for, split};
use uefi::boot::{self, AllocateType, MemoryType};

/// Taille d'une page UEFI.
const PAGE: usize = 4096;

/// Arène en place : ses pages, le début de ses données, sa table.
struct Arena {
    base: NonNull<u8>,
    pages: usize,
    data: NonNull<u8>,
    units: Units<'static>,
}

/// Bilan de l'arène rendue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    /// Octets de données de l'arène.
    pub capacity: usize,
    /// Plus grande occupation.
    pub peak: usize,
    /// Occupation au moment de rendre (0 : tout a été libéré).
    pub used: usize,
}

/// L'allocateur : l'arène en place, sous un drapeau d'accès exclusif.
pub struct Heap {
    busy: AtomicBool,
    arena: UnsafeCell<Option<Arena>>,
}

// SAFETY: l'arène n'est lue ou écrite que sous le drapeau `busy`, pris par
// échange atomique (`with`) ; un second accès simultané (impossible : UEFI
// n'exécute le chargeur que sur un processeur, sans interruption qui
// alloue) serait refusé, jamais concurrent.
unsafe impl Sync for Heap {}

#[global_allocator]
static HEAP: Heap = Heap {
    busy: AtomicBool::new(false),
    arena: UnsafeCell::new(None),
};

impl Heap {
    /// `f` sur l'arène, en accès exclusif ; `None` si elle est déjà prise.
    fn with<R>(&self, f: impl FnOnce(&mut Option<Arena>) -> R) -> Option<R> {
        if self.busy.swap(true, Ordering::Acquire) {
            return None;
        }
        // SAFETY: le drapeau `busy` vient d'être pris : aucune autre
        // référence à l'arène n'existe jusqu'à sa remise à faux.
        let result = f(unsafe { &mut *self.arena.get() });
        self.busy.store(false, Ordering::Release);
        Some(result)
    }
}

// SAFETY: un bloc rendu par `alloc` est dans les données de l'arène, de la
// taille et de l'alignement demandés (unités de 64 octets, données sur une
// page, alignement au plus d'une page sinon refus), disjoint de tout autre
// bloc pris (table de bits) ; `dealloc` ne libère que les unités d'un bloc
// pris, refuse tout autre pointeur ; `realloc` sur place ne prend que des
// unités libres qui suivent le bloc, ou rend ses dernières, et garde son
// début (le contenu reste en place).
unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.with(|arena| {
            let arena = arena.as_mut()?;
            let offset = arena.units.alloc(layout.size(), layout.align())?;
            Some(arena.data.as_ptr().wrapping_add(offset))
        })
        .flatten()
        .unwrap_or(ptr::null_mut())
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        self.with(|arena| {
            if let Some(arena) = arena {
                let offset = (ptr as usize).wrapping_sub(arena.data.as_ptr() as usize);
                arena.units.free(offset, layout.size());
            }
        });
    }

    /// Sur place si les unités qui suivent le bloc le permettent
    /// (`Units::resize`) : l'arène ne tient jamais l'ancien et le nouveau
    /// bloc à la fois. Sinon, nouveau bloc, copie, ancien rendu.
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let in_place = self
            .with(|arena| {
                arena.as_mut().is_some_and(|arena| {
                    let offset = (ptr as usize).wrapping_sub(arena.data.as_ptr() as usize);
                    arena.units.resize(offset, layout.size(), new_size)
                })
            })
            .unwrap_or(false);
        if in_place {
            return ptr;
        }
        // SAFETY: contrat de `GlobalAlloc::realloc` : `layout.align()` est
        // une puissance de deux et `new_size`, arrondi à cet alignement, ne
        // dépasse pas `isize::MAX` ; `ptr` est un bloc pris de `layout`,
        // lisible sur `layout.size()` octets, et le nouveau bloc, disjoint,
        // l'est sur `new_size` : la copie tient dans les deux. L'ancien
        // n'est rendu qu'après la copie, et seulement si elle a eu lieu.
        unsafe {
            let new_layout = Layout::from_size_align_unchecked(new_size, layout.align());
            let new = self.alloc(new_layout);
            if !new.is_null() {
                ptr::copy_nonoverlapping(ptr, new, layout.size().min(new_size));
                self.dealloc(ptr, layout);
            }
            new
        }
    }
}

/// Prend une arène d'au moins `bytes` octets de données (pages
/// `LOADER_DATA`) ; faux si le micrologiciel la refuse ou si une arène est
/// déjà en place.
pub fn install(bytes: usize) -> bool {
    // Table de bits en tête, dimensionnée pour l'arène entière (un bit par
    // 64 octets : une page de table couvre 2 Mio) ; le total est un nombre
    // entier de pages.
    let Some(total) = arena_bytes_for(bytes) else {
        return false;
    };
    let pages = total / PAGE;
    let Some(layout) = split(total) else {
        return false;
    };
    HEAP.with(|arena| {
        if arena.is_some() {
            return false;
        }
        let Ok(base) = boot::allocate_pages(AllocateType::AnyPages, MemoryType::LOADER_DATA, pages)
        else {
            return false;
        };
        // SAFETY: `pages` pages fraîchement allouées, alignées sur une page,
        // à nous seuls jusqu'à `free_pages` dans `remove` ; la table
        // (`layout.words` mots, avant `layout.data_offset`) et les données
        // (après) ne se recouvrent pas ; la table vit tant que l'arène est en
        // place et n'est plus utilisée après `remove`. Le contenu des pages
        // rendues par `AllocatePages` n'est pas défini : la table est mise à
        // zéro avant d'être vue comme des `u64` (un octet non initialisé n'en
        // est pas un).
        let (bits, data) = unsafe {
            base.as_ptr().write_bytes(0, layout.words * 8);
            let bits = core::slice::from_raw_parts_mut(base.as_ptr().cast::<u64>(), layout.words);
            (bits, base.add(layout.data_offset))
        };
        let Some(units) = Units::new(bits, layout.units) else {
            // SAFETY: pages allouées ci-dessus, aucune référence ne reste.
            let _ = unsafe { boot::free_pages(base, pages) };
            return false;
        };
        *arena = Some(Arena {
            base,
            pages,
            data,
            units,
        });
        true
    })
    .unwrap_or(false)
}

/// Rend l'arène au micrologiciel si plus rien n'y est pris, et son bilan ;
/// si un bloc y est encore pris, elle reste en place (jamais de mémoire
/// rendue sous un objet vivant) et le bilan le dit (`used` > 0).
pub fn remove() -> Option<Stats> {
    HEAP.with(|slot| {
        let arena = slot.as_ref()?;
        let stats = Stats {
            capacity: arena.units.capacity_bytes(),
            peak: arena.units.peak_bytes(),
            used: arena.units.used_bytes(),
        };
        if stats.used == 0
            && let Some(arena) = slot.take()
        {
            // L'arène (et l'emprunt de sa table) est abandonnée ici.
            let Arena { base, pages, .. } = arena;
            // SAFETY: pages prises par `install`, plus aucun bloc pris et
            // la table vient d'être abandonnée avec l'arène.
            let _ = unsafe { boot::free_pages(base, pages) };
        }
        Some(stats)
    })
    .flatten()
}
