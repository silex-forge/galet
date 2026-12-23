//! Journal du noyau préservé d'un démarrage à l'autre (contrat de
//! démarrage 11, `basalte_boot_info::dmesg`) : le chargeur réserve la
//! région à une adresse qui ne dépend que de la carte mémoire du
//! micrologiciel (`galet_bootmenu::log_address`), y cherche le journal du
//! démarrage précédent, le vérifie comme des octets hostiles
//! (`dmesg::parse` : signature, version, bornes, deux sommes) et, intègre,
//! l'écrit dans `\silex\dmesg.log` avant que le noyau ne réutilise la
//! région, puis relit le fichier fermé et le compare au texte vérifié : un
//! fichier qui diffère, ou qui ne se relit pas, est supprimé et dit. Rien de ce que la région contient ne pilote une allocation ni
//! une adresse : seuls les octets que `parse` a bornés sont écrits, 65 472
//! au plus.

use core::ptr::NonNull;

use basalte_boot_info::LOADER_ALLOCATION_MAX;
use basalte_boot_info::dmesg::{self, HEADER_BYTES, Log, LogError, PRESERVED_LOG_BYTES};
use galet_bootmenu::{DMESG_OLD_PATH, DMESG_PATH, LogReport, log_address};
use uefi::CStr16;
use uefi::boot::{self, AllocateType, MemoryType};
use uefi::proto::media::file::{Directory, File, FileAttribute, FileMode, RegularFile};

use crate::trace::trace;

/// Pages de la région.
const PAGES: usize = dmesg::PRESERVED_LOG_PAGES as usize;

/// Réserve la région du journal préservé puis traite ce que le démarrage
/// précédent y a laissé. À appeler avant toute autre allocation du
/// chargeur : la région n'est lue qu'une fois réservée, et rien d'autre
/// n'a pu s'y poser. Ne bloque jamais le démarrage : tout échec est rendu
/// pour être affiché.
pub fn reserve_and_recover() -> LogReport {
    let Some(region) = reserve() else {
        return LogReport::NoRegion;
    };
    // SAFETY: `PAGES` pages que `reserve` vient d'allouer, à ce chargeur
    // seul, projetées à l'identique par le micrologiciel ; aucune autre
    // référence n'existe. Elles sont lues pour ce que le démarrage précédent
    // y a laissé (c'est leur raison d'être : les mettre à zéro, comme les
    // tampons de `with_pages` et de l'arène, effacerait le journal cherché) ;
    // leurs octets ont été écrits hors de ce programme, par le noyau
    // précédent ou la mémoire elle-même, comme ceux d'un périphérique, et
    // `parse` les traite en octets hostiles.
    let bytes = unsafe { core::slice::from_raw_parts_mut(region.as_ptr(), PRESERVED_LOG_BYTES) };
    let report = match dmesg::parse(bytes) {
        Err(LogError::NoMagic) => LogReport::Empty,
        Err(refusal) => LogReport::Refused(reason(refusal)),
        Ok(log) => match write_log(&log) {
            Ok(()) => LogReport::Written {
                bytes: log.len(),
                lost: log.lost,
                panicked: log.panicked(),
                rested: log.rested(),
            },
            Err(step) => LogReport::NotWritten {
                bytes: log.len(),
                step,
            },
        },
    };
    match report {
        // Écrit, ou refusé : l'en-tête est effacé, le même contenu n'est
        // ni réécrit ni redit au démarrage suivant.
        LogReport::Written { .. } | LogReport::Refused(_) => {
            if let Some(header) = bytes.get_mut(..HEADER_BYTES) {
                header.fill(0);
            }
        }
        // Pas écrit : gardé pour le prochain démarrage du chargeur, tant
        // que le noyau ne reprend pas la région.
        LogReport::NotWritten { .. } | LogReport::NoRegion => {}
        LogReport::Empty => {
            #[cfg(feature = "selftest-dmesg-seed")]
            seed_and_reset(bytes);
        }
    }
    report
}

/// Alloue la région à l'adresse que donne la carte mémoire actuelle ;
/// `None` si la carte est illisible, sans place, ou si le micrologiciel
/// refuse l'adresse.
fn reserve() -> Option<NonNull<u8>> {
    let address = {
        let map = boot::memory_map(MemoryType::BOOT_SERVICES_DATA).ok()?;
        log_address(
            uefi::mem::memory_map::MemoryMap::entries(&map)
                .map(|d| (d.ty.0, d.phys_start, d.page_count)),
            dmesg::PRESERVED_LOG_PAGES,
            LOADER_ALLOCATION_MAX,
        )?
    };
    // Type standard : la région est reconnue par son adresse, inscrite
    // dans `memory`, et le noyau la reçoit `MemoryKind::PreservedLog`.
    let region = boot::allocate_pages(
        AllocateType::Address(address),
        MemoryType::LOADER_DATA,
        PAGES,
    )
    .ok()?;
    crate::memory::own_preserved_log(address);
    trace!("preserved log region at {address:#x}");
    Some(region)
}

/// Raison courte d'un refus de `dmesg::parse`.
const fn reason(refusal: LogError) -> &'static str {
    match refusal {
        LogError::TooShort => "region too short",
        LogError::NoMagic => "no signature",
        LogError::Version => "unknown version",
        LogError::HeaderChecksum => "header checksum",
        LogError::Bounds => "fields out of bounds",
        LogError::TextChecksum => "text checksum",
    }
}

/// Écrit le texte du journal vérifié dans `DMESG_PATH`, sur le volume du
/// chargeur, après avoir gardé le fichier précédent sous `DMESG_OLD_PATH`
/// (rotation simple, au mieux) ; l'étape en échec sinon. Après tout échec
/// le fichier est supprimé : mieux vaut aucun journal qu'un journal
/// tronqué ou faux.
fn write_log(log: &Log<'_>) -> Result<(), &'static str> {
    let mut fs = boot::get_image_file_system(boot::image_handle()).map_err(|_| "no boot volume")?;
    let mut volume = fs
        .open_volume()
        .map_err(|_| "cannot open the boot volume")?;
    rotate(&mut volume);
    let stored = store(&mut volume, log);
    // Rien d'écrit si le fichier n'a pas pu être créé : celui qui reste est
    // le journal d'avant, intact.
    if stored.is_err_and(|step| step != CANNOT_CREATE)
        && let Some(wrong) = open(&mut volume, DMESG_PATH, FileMode::ReadWrite)
    {
        let _ = wrong.delete();
    }
    stored
}

/// Étape d'un fichier qui n'a pas pu être créé (rien n'y a été écrit).
const CANNOT_CREATE: &str = "cannot create the file";

/// Crée `DMESG_PATH`, y écrit le texte de `log`, puis relit le fichier
/// fermé et le compare octet pour octet au texte ; l'étape en échec sinon.
fn store(volume: &mut Directory, log: &Log<'_>) -> Result<(), &'static str> {
    let mut file = create(volume, DMESG_PATH).ok_or(CANNOT_CREATE)?;
    file.write(log.first).map_err(|_| "write failed")?;
    file.write(log.second).map_err(|_| "write failed")?;
    file.flush().map_err(|_| "flush failed")?;
    drop(file);
    #[cfg(feature = "selftest-dmesg-readback")]
    spoil(volume);
    match with_pages(|buf| read(volume, DMESG_PATH, buf).map(|len| same(log, buf.get(..len)))) {
        Some(Some(true)) => Ok(()),
        Some(Some(false)) => Err("read back differs, file removed"),
        Some(None) => Err("cannot read the file back, file removed"),
        None => Err("no memory to read the file back, file removed"),
    }
}

/// Vrai si `found`, relu du fichier, est exactement le texte de `log`.
fn same(log: &Log<'_>, found: Option<&[u8]>) -> bool {
    found
        .and_then(|found| found.split_at_checked(log.first.len()))
        .is_some_and(|(first, second)| first == log.first && second == log.second)
}

/// Fonctionnalité `selftest-dmesg-readback` : fausse un octet du fichier
/// qui vient d'être écrit, comme le ferait un volume défaillant ; la
/// relecture doit le voir.
#[cfg(feature = "selftest-dmesg-readback")]
fn spoil(volume: &mut Directory) {
    if let Some(mut file) = open(volume, DMESG_PATH, FileMode::ReadWrite) {
        let _ = file.set_position(7);
        let _ = file.write(b"?");
        let _ = file.flush();
    }
}

/// Prête à `f` un tampon de `PRESERVED_LOG_BYTES` octets (plus que le plus
/// long texte : un fichier trop long se voit), pages rendues aussitôt ;
/// `None` si le micrologiciel les refuse.
fn with_pages<R>(f: impl FnOnce(&mut [u8]) -> R) -> Option<R> {
    let pages =
        boot::allocate_pages(AllocateType::AnyPages, MemoryType::LOADER_DATA, PAGES).ok()?;
    // SAFETY: `PAGES` pages allouées à l'instant, à cette fonction seule
    // jusqu'à `free_pages`. Leur contenu n'est pas défini : elles sont mises
    // à zéro avant d'être vues comme des `u8` (un octet non initialisé n'en
    // est pas un).
    let buf = unsafe {
        pages.as_ptr().write_bytes(0, PRESERVED_LOG_BYTES);
        core::slice::from_raw_parts_mut(pages.as_ptr(), PRESERVED_LOG_BYTES)
    };
    let result = f(buf);
    // SAFETY: pages allouées plus haut ; la tranche `buf`, prêtée à `f`
    // seule, n'est plus utilisée.
    let _ = unsafe { boot::free_pages(pages, PAGES) };
    Some(result)
}

/// Lit le fichier `path` dans `buf`, au plus `buf.len()` octets ; le nombre
/// d'octets lus, `None` si le fichier ne s'ouvre pas ou si une lecture
/// échoue.
fn read(volume: &mut Directory, path: &str, buf: &mut [u8]) -> Option<usize> {
    let mut file = open(volume, path, FileMode::Read)?;
    let mut len = 0;
    while let Some(room) = buf.get_mut(len..).filter(|room| !room.is_empty()) {
        match file.read(room).ok()? {
            0 => break,
            read => len += read.min(room.len()),
        }
    }
    Some(len)
}

/// Ouvre le fichier `path` de `volume`, s'il existe et en est un.
fn open(volume: &mut Directory, path: &str, mode: FileMode) -> Option<RegularFile> {
    let mut buf = [0u16; 64];
    let path = CStr16::from_str_with_buf(path, &mut buf).ok()?;
    volume
        .open(path, mode, FileAttribute::empty())
        .ok()?
        .into_regular_file()
}

/// Crée `path` vide : un fichier du même nom est d'abord supprimé (sa fin
/// ne doit pas survivre à un contenu plus court) ; `None` si la
/// suppression échoue (`Delete` rend alors `EFI_WARN_DELETE_FAILURE`), le
/// fichier restant tel quel.
fn create(volume: &mut Directory, path: &str) -> Option<RegularFile> {
    if let Some(old) = open(volume, path, FileMode::ReadWrite) {
        // Construction de test : la suppression refusée, le fichier reste.
        let deleted = if cfg!(feature = "selftest-dmesg-undeletable") {
            drop(old);
            false
        } else {
            old.delete().is_ok()
        };
        // Pas vidé : écrire par-dessus laisserait sa fin derrière un
        // contenu plus court.
        if !deleted {
            return None;
        }
    }
    let mut file = open(volume, path, FileMode::CreateReadWrite)?;
    // Constructions de test : la taille du fichier créé, lue à sa fin.
    #[cfg(feature = "test-build")]
    {
        let _ = file.set_position(RegularFile::END_OF_FILE);
        trace!("created {path}, {:?} bytes", file.get_position().ok());
    }
    file.set_position(0).ok()?;
    Some(file)
}

/// Copie `DMESG_PATH`, s'il existe, dans `DMESG_OLD_PATH` : au plus
/// `PRESERVED_LOG_BYTES` octets, par un tampon de pages rendu aussitôt.
/// Tout échec laisse simplement l'ancien journal sans copie : une copie
/// dont l'écriture échoue (volume plein…) est supprimée, jamais gardée
/// tronquée.
fn rotate(volume: &mut Directory) {
    with_pages(|buf| {
        let Some(len) = read(volume, DMESG_PATH, buf) else {
            return;
        };
        if let (Some(old), Some(mut copy)) = (buf.get(..len), create(volume, DMESG_OLD_PATH))
            && (copy.write(old).is_err() || copy.flush().is_err())
        {
            let _ = copy.delete();
        }
    });
}

/// Fonctionnalité `selftest-dmesg-seed` : écrit dans la région un journal
/// bien formé, comme l'aurait laissé un noyau (avec
/// `selftest-dmesg-corrupt`, un octet du texte faussé après la somme),
/// puis redémarre la machine à chaud : le démarrage suivant doit le
/// retrouver à la même adresse.
#[cfg(feature = "selftest-dmesg-seed")]
fn seed_and_reset(region: &mut [u8]) -> ! {
    const TEXT: &[u8] = galet_bootmenu::SELFTEST_LOG.as_bytes();
    let header = dmesg::Header {
        capacity: dmesg::TEXT_BYTES as u32,
        start: 0,
        len: TEXT.len() as u32,
        text_crc: dmesg::crc32(TEXT),
        written: TEXT.len() as u64,
        flags: dmesg::FLAG_REST,
    };
    region[HEADER_BYTES..HEADER_BYTES + TEXT.len()].copy_from_slice(TEXT);
    region[..HEADER_BYTES].copy_from_slice(&header.encode());
    if cfg!(feature = "selftest-dmesg-corrupt") {
        region[HEADER_BYTES + 7] ^= 0x01;
    }
    crate::console::say!("dmesg: selftest: log seeded, warm reset");
    uefi::runtime::reset(uefi::runtime::ResetType::WARM, uefi::Status::SUCCESS, None);
    // Le micrologiciel n'a pas redémarré : le scénario échoue à son délai.
    #[allow(unreachable_code)]
    crate::handoff::halt()
}
