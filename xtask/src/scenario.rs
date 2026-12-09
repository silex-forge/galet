//! Scénarios de test QEMU et vérification de la sortie série.

use std::sync::LazyLock;
use std::time::{Duration, Instant};

use basalte_apic::{TICK_HZ, WALL_CHECK_TICKS};
use basalte_arch::qemu;
use basalte_bootmenu::{
    COUNTDOWN_PREFIX, Event, FIRMWARE_WATCHDOG_SECS, Launch, LaunchOutcome, MAX_ENTRIES,
    MAX_OTHER_ENTRIES, MENU_TIMEOUT_TICKS, MENU_TITLE, Menu, MoreEntries, SkippedEntry, TICK_MS,
    entry_label, render_countdown, testos,
};

use crate::build::{KernelImage, Package, Variant};
use crate::qemu::MEMORY_MIB;
use crate::runner::{Input, RunEnd, Watch};

/// Code de sortie QEMU après l'écriture de `qemu::EXIT_SUCCESS` sur
/// `isa-debug-exit` (33).
pub const EXIT_SUCCESS: i32 = qemu::exit_status(qemu::EXIT_SUCCESS);
/// Code de sortie QEMU après l'écriture de `qemu::EXIT_FAILURE` sur
/// `isa-debug-exit` (35).
pub const EXIT_FAILURE: i32 = qemu::exit_status(qemu::EXIT_FAILURE);
/// Code de sortie QEMU après une triple faute, avec `-no-reboot` : la
/// demande de redémarrage devient un arrêt ordinaire. Plus aucun scénario
/// ne l'attend depuis que les exceptions sont décrites (0.2.19) ; les tests
/// vérifient qu'il est refusé là où une panique décrite est attendue.
#[cfg(test)]
pub const EXIT_TRIPLE_FAULT: i32 = 0;

/// Une attente sur la sortie série.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expect {
    /// Une ligne contenant ce texte.
    Contains(String),
    /// Une ligne `memory: <n> MiB usable` avec `min <= n <= max`.
    UsableMib { min: u64, max: u64 },
    /// Une ligne où `text` est suivi immédiatement d'un nombre `>= min`.
    AtLeast { text: &'static str, min: u64 },
    /// Comme `AtLeast`, et la ligne finit exactement par `end`.
    AtLeastEnding {
        text: &'static str,
        min: u64,
        end: &'static str,
    },
    /// Une ligne contenant chacun de ces textes.
    AllOf(Vec<String>),
    /// Une ligne contenant chacun de `texts` et qui finit exactement par
    /// `end` (une adresse attendue n'est pas le début d'une autre).
    EndsWith { texts: Vec<String>, end: String },
    /// Une ligne `frames: <n> free of <m>` avec `min <= n <= m <= max`.
    Frames { min: u64, max: u64 },
    /// Une ligne où chaque texte est suivi immédiatement d'un nombre de sa
    /// plage `[min, max]`.
    NumbersIn(&'static [(&'static str, u64, u64)]),
}

impl Expect {
    fn matches(&self, line: &str) -> bool {
        match self {
            Self::Contains(text) => line.contains(text),
            Self::UsableMib { min, max } => {
                usable_mib(line).is_some_and(|n| (*min..=*max).contains(&n))
            }
            Self::AtLeast { text, min } => number_after(line, text).is_some_and(|n| n >= *min),
            Self::AtLeastEnding { text, min, end } => {
                line.ends_with(end) && number_after(line, text).is_some_and(|n| n >= *min)
            }
            Self::AllOf(texts) => texts.iter().all(|text| line.contains(text)),
            Self::EndsWith { texts, end } => {
                line.ends_with(end.as_str()) && texts.iter().all(|text| line.contains(text))
            }
            Self::Frames { min, max } => frame_counts(line)
                .is_some_and(|(free, total)| *min <= free && free <= total && total <= *max),
            Self::NumbersIn(parts) => parts.iter().all(|(text, min, max)| {
                number_after(line, text).is_some_and(|n| (*min..=*max).contains(&n))
            }),
        }
    }

    fn describe(&self) -> String {
        match self {
            Self::Contains(text) => format!("« {text} »"),
            Self::UsableMib { min, max } => {
                format!("« memory: <n> MiB usable » avec {min} <= n <= {max}")
            }
            Self::AtLeast { text, min } => format!("« {text}<n> » avec n >= {min}"),
            Self::AtLeastEnding { text, min, end } => {
                format!("« {text}<n>{end} » avec n >= {min}")
            }
            Self::AllOf(texts) => {
                let texts: Vec<String> = texts.iter().map(|t| format!("« {t} »")).collect();
                format!("une ligne avec {}", texts.join(" et "))
            }
            Self::EndsWith { texts, end } => {
                let texts: Vec<String> = texts.iter().map(|t| format!("« {t} »")).collect();
                format!("une ligne avec {}, finie par « {end} »", texts.join(" et "))
            }
            Self::Frames { min, max } => {
                format!("« {FRAMES}<n> free of <m> » avec {min} <= n <= m <= {max}")
            }
            Self::NumbersIn(parts) => {
                let parts: Vec<String> = parts
                    .iter()
                    .map(|(text, min, max)| format!("« {text}<n> » avec {min} <= n <= {max}"))
                    .collect();
                format!("une ligne avec {}", parts.join(" et "))
            }
        }
    }
}

/// Extrait `n` d'une ligne contenant `memory: <n> MiB usable`.
fn usable_mib(line: &str) -> Option<u64> {
    let rest = &line[line.find("memory: ")? + "memory: ".len()..];
    let digits = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    rest[digits..]
        .starts_with(" MiB usable")
        .then(|| rest[..digits].parse().ok())
        .flatten()
}

/// Ligne des protections du processeur : `cpu: smep smap[ umip], xsave <n>
/// bytes` (UMIP selon le processeur).
pub const CPU_LINE: Expect = Expect::AtLeastEnding {
    text: ", xsave ",
    min: 576,
    end: " bytes",
};

/// Ligne de `bench` : `bench: null call <n> ns, thread switch <n> ns,
/// process switch <n> ns`.
pub const BENCH_LINE: Expect = Expect::NumbersIn(&[
    ("bench: null call ", 1, BENCH_MAX_CALL_NS),
    (" ns, thread switch ", 1, BENCH_MAX_SWITCH_NS),
    (" ns, process switch ", 1, BENCH_MAX_SWITCH_NS),
]);
/// Bornes larges des mesures de `bench` (avec ou sans KVM) : une mesure
/// nulle ou absurde échoue ; les valeurs se lisent dans la sortie.
pub const BENCH_MAX_CALL_NS: u64 = 100_000;
pub const BENCH_MAX_SWITCH_NS: u64 = 1_000_000;
/// Coût des primitives spéculatives (fonctionnalité `bench`) : chacune en
/// ns ou `absent` ; `cr3` toujours mesuré.
pub const SPEC_COST_LINE: Expect = Expect::AtLeast {
    text: ", cr3 ",
    min: 1,
};
/// Ligne du scénario `budget` : `budget: <n> ms of cpu in 1000 ms,
/// throttled <k> times`. 20 ms par 100 ms pendant 1 s : 200 ms attendues ;
/// budget ignoré, `n` ≈ 1000 ; groupe jamais rendu, `n` ≤ 20. Une mise en
/// attente par période au moins (dix périodes, les deux bords exceptés).
pub const BUDGET_LINE: Expect = Expect::NumbersIn(&[
    ("budget: ", 150, 260),
    (" ms of cpu in ", 1000, 1000),
    (" ms, throttled ", 8, u64::MAX),
]);

/// Début de la ligne du noyau qui compte les trames de l'allocateur :
/// `frames: <n> free of <m>`.
pub const FRAMES: &str = "frames: ";

/// `(n, m)` d'une ligne contenant `frames: <n> free of <m>`.
fn frame_counts(line: &str) -> Option<(u64, u64)> {
    let free = number_after(line, FRAMES)?;
    let marker = format!("{FRAMES}{free} free of ");
    Some((free, number_after(line, &marker)?))
}

/// Nombre écrit juste après la première occurrence de `text` dans `line`.
fn number_after(line: &str, text: &str) -> Option<u64> {
    let rest = &line[line.find(text)? + text.len()..];
    let digits = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    rest[..digits].parse().ok()
}

/// Un scénario : comment construire l'ESP et ce qu'on attend de la sortie.
#[derive(Debug, Clone)]
pub struct Scenario {
    pub name: &'static str,
    /// Ce que le scénario prouve, en une ligne (`cargo xtask test --list`).
    pub purpose: &'static str,
    pub kernel_features: &'static [&'static str],
    /// Fonctionnalités du chargeur ; vide : le chargeur commun à tous les
    /// scénarios (`selftest` : bilan des pages après un échec du chargement).
    pub boot_features: &'static [&'static str],
    pub kernel_image: KernelImage,
    pub expects: Vec<Expect>,
    /// Code de sortie QEMU attendu ; `None` : QEMU est tué [`GRACE`] après
    /// que les attentes sont satisfaites (voir [`Monitor`]).
    pub exit_code: Option<i32>,
    /// Textes interdits : le scénario échoue si l'un d'eux apparaît ; QEMU
    /// est alors arrêté aussitôt.
    pub forbids: Vec<&'static str>,
    /// (texte, n) : `texte` est interdit dans la sortie reçue avant l'envoi
    /// de `input[n]` (dans toute la sortie si ce texte n'a jamais été
    /// envoyé) ; il peut apparaître ensuite.
    pub forbids_before_input: &'static [(&'static str, usize)],
    /// `Some` : exécution préalable de `basalte-testos` en `BOOTX64.EFI`, qui
    /// inscrit l'entrée `Boot0100` dans les variables partagées avec
    /// l'exécution vérifiée.
    pub testos: Option<Testos>,
    /// Textes envoyés dans l'ordre sur l'entrée de QEMU, chacun quand son
    /// déclencheur apparaît après l'envoi du précédent (et son attente
    /// écoulée).
    pub input: Vec<Input>,
    /// (texte, n) : le scénario échoue si `texte` apparaît plus de `n` fois.
    pub max_count: &'static [(&'static str, usize)],
    /// Mémoire de la machine virtuelle, en Mio (`-m`) : [`MEMORY_MIB`]
    /// partout, sauf `big-memory`.
    pub memory_mib: u32,
    /// Propriétés ajoutées au modèle de processeur de QEMU (`-cpu`) : vide
    /// partout, sauf `no-x2apic` (`x2apic=off`).
    pub cpu_flags: &'static [&'static str],
    /// Scénario lent : lancé seulement par `cargo xtask test --slow`.
    pub slow: bool,
    /// Scénario sensible au temps (sa vérification dépend de la vitesse de
    /// la machine) : exécuté seul, jamais en même temps qu'un autre, quel
    /// que soit le nombre de tâches (`parallel::schedule`).
    pub serial: bool,
    /// Délai propre au scénario ; `None` : le délai commun.
    pub timeout: Option<Duration>,
    /// Intervalle chronométré à l'horloge de l'hôte entre deux lignes
    /// (`tick-wall` seulement).
    pub wall: Option<WallCheck>,
}

/// Bascule vers le moniteur de QEMU, et retour, sur un port série
/// `mon:stdio` (`Ctrl-A c`).
pub const MONITOR_TOGGLE: &str = "\x01c";

impl Scenario {
    /// Vrai si une entrée du scénario passe par le moniteur de QEMU
    /// ([`MONITOR_TOGGLE`]) : le port série est alors `mon:stdio`.
    pub fn uses_monitor(&self) -> bool {
        self.input.iter().any(|i| i.text.contains(MONITOR_TOGGLE))
    }
}

/// Intervalle entre la réception de la première ligne contenant `from` et
/// celle de la première ligne suivante contenant `to`, mesuré à l'horloge
/// de l'hôte, qui doit tenir entre `min` et `max`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WallCheck {
    pub from: &'static str,
    pub to: String,
    pub min: Duration,
    pub max: Duration,
}

/// Mise en place de `basalte-testos` pour un scénario.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Testos {
    /// Fonctionnalités de compilation de `basalte-testos` : choisissent ce que
    /// l'exécution d'inscription écrit (`register-return` : données
    /// optionnelles qui le font rendre la main au lieu d'arrêter QEMU).
    pub features: &'static [&'static str],
    /// `EFI/testos/testos.efi` présent sur l'ESP de l'exécution vérifiée ;
    /// absent, `Boot0100` désigne un fichier introuvable.
    pub on_esp: bool,
}

/// `basalte-testos` inscrit par défaut et présent sur l'ESP.
pub const TESTOS: Testos = Testos {
    features: &[],
    on_esp: true,
};

/// Vérifie que les attentes sont satisfaites dans l'ordre, ligne par ligne.
pub fn check_output(output: &str, expects: &[Expect]) -> Result<(), String> {
    let mut remaining = expects.iter().peekable();
    for line in output.lines() {
        if remaining.peek().is_some_and(|e| e.matches(line)) {
            remaining.next();
        }
    }
    match remaining.next() {
        None => Ok(()),
        Some(missing) => Err(format!(
            "attente non satisfaite (dans l'ordre) : {}",
            missing.describe()
        )),
    }
}

/// La sonde de lecture du noyau ([`KERNEL_PROBE`]) doit avoir fauté comme
/// le mode des tables l'exige : page absente de la vue utilisateur après
/// `cpu: kpti on`, présente et réservée au superviseur après `cpu: kpti
/// off`. Rend l'écart, s'il y en a un.
pub fn kernel_probe_mismatch(output: &str) -> Option<String> {
    let mut isolated = None;
    for line in output.lines() {
        if let Some(rest) = line.strip_prefix(KPTI_LINE) {
            isolated = Some(rest.starts_with("on"));
        } else if let Some(how) = line.strip_prefix(KERNEL_PROBE) {
            let wanted = match isolated {
                Some(true) => "not present)",
                Some(false) => "protection)",
                None => {
                    return Some("sonde de lecture du noyau avant la ligne « cpu: kpti »".into());
                }
            };
            if how != wanted {
                return Some(format!(
                    "sonde de lecture du noyau : « {how} » au lieu de « {wanted} »"
                ));
            }
        }
    }
    None
}

/// Vrai si la sortie contient `panic:` alors qu'aucune attente ne l'annonce.
pub fn has_unexpected_panic(output: &str, expects: &[Expect]) -> bool {
    const PANIC: &str = "panic:";
    output.contains(PANIC)
        && !expects.iter().any(|e| match e {
            Expect::Contains(t) => t.contains(PANIC),
            Expect::AllOf(texts) | Expect::EndsWith { texts, .. } => {
                texts.iter().any(|t| t.contains(PANIC))
            }
            _ => false,
        })
}

/// Verdict d'un scénario : attentes, panique inattendue, textes interdits
/// (partout, ou avant un envoi), code de sortie. `sent_at` donne, pour
/// chaque texte de `input` envoyé, la longueur de la sortie reçue avant lui.
pub fn verdict(
    scenario: &Scenario,
    output: &str,
    end: &RunEnd,
    sent_at: &[usize],
) -> Result<(), String> {
    // Un texte interdit est le diagnostic le plus précis : il passe avant
    // le délai dépassé et explique l'arrêt immédiat (`RunEnd::Stopped`).
    if let Some(text) = scenario.forbids.iter().find(|t| output.contains(*t)) {
        // La ligne qui le porte : laquelle des vérifications a échoué.
        let line = output.lines().find(|l| l.contains(*text)).unwrap_or(text);
        return Err(format!(
            "texte interdit présent : « {text} » (ligne « {line} »)"
        ));
    }
    match end {
        RunEnd::TimedOut => return Err("délai dépassé".to_string()),
        RunEnd::Stopped => {
            return Err("exécution arrêtée sans texte interdit dans la sortie".to_string());
        }
        RunEnd::Exited(_) | RunEnd::Matched => {}
    }
    if has_unexpected_panic(output, &scenario.expects) {
        return Err("panique inattendue dans la sortie".to_string());
    }
    for (text, input) in scenario.forbids_before_input {
        let before = sent_at
            .get(*input)
            .map_or(output, |&at| output.get(..at).unwrap_or(output));
        if before.contains(text) {
            return Err(format!(
                "texte interdit avant l'envoi n° {input} présent : « {text} »"
            ));
        }
    }
    if let Some((text, max)) = scenario
        .max_count
        .iter()
        .find(|(text, max)| output.matches(text).count() > *max)
    {
        return Err(format!("« {text} » apparaît plus de {max} fois"));
    }
    check_output(output, &scenario.expects)?;
    if let Some(err) = kernel_probe_mismatch(output) {
        return Err(err);
    }
    if let Some(expected) = scenario.exit_code
        && *end != RunEnd::Exited(expected)
    {
        return Err(format!("code de sortie attendu {expected}, obtenu {end:?}"));
    }
    Ok(())
}

/// Délai de grâce d'un scénario sans code de sortie attendu : une fois ses
/// attentes satisfaites, la sortie est encore lue pendant ce délai, où un
/// texte interdit (un `init: all checks passed` après un refus) fait encore échouer.
pub const GRACE: Duration = Duration::from_secs(2);

/// Début de la ligne qu'écrit le micrologiciel (OVMF) quand l'application
/// qu'il a lancée lui rend la main avec une erreur (`LOAD_ERROR` pour le
/// chargeur) : la vraie fin d'un démarrage refusé, après laquelle le
/// chargeur n'écrit plus rien.
pub const FIRMWARE_LOAD_FAILED: &str = "BdsDxe: failed to start";

/// Refus d'un segment à la fois inscriptible et exécutable.
const WX_REFUSAL: &str = "boot: error: cannot map kernel: writable and executable segment";

/// Refus d'une table de pages, d'un segment ou de la pile du noyau hors de
/// la projection physique.
const OUTSIDE_PHYSMAP_REFUSAL: &str =
    "boot: error: cannot map kernel: kernel memory outside the physical mapping";

/// Suit la sortie d'une exécution vérifiée ligne par ligne, sans jamais la
/// relire en entier, et décide quand l'arrêter : tout de suite si une ligne
/// contient un texte interdit (`forbids`), quel que soit le scénario ;
/// après le délai de grâce [`GRACE`] quand les attentes sont satisfaites,
/// dans l'ordre, et que le scénario n'attend pas de code de sortie (QEMU ne
/// finirait pas de lui-même). Le verdict reste celui de [`verdict`], sur la
/// sortie complète.
pub struct Monitor<'a> {
    scenario: &'a Scenario,
    /// Attentes déjà satisfaites (même règle que [`check_output`]).
    met: usize,
}

impl<'a> Monitor<'a> {
    pub fn new(scenario: &'a Scenario) -> Self {
        Self { scenario, met: 0 }
    }

    /// Décision après la ligne `line`.
    pub fn line(&mut self, line: &str) -> Watch {
        if self.scenario.forbids.iter().any(|text| line.contains(text)) {
            return Watch::Stop;
        }
        let expects = &self.scenario.expects;
        if expects.get(self.met).is_some_and(|e| e.matches(line)) {
            self.met += 1;
            if self.met == expects.len() && self.scenario.exit_code.is_none() {
                return Watch::StopAfter(GRACE);
            }
        }
        Watch::Continue
    }
}

/// Verdict de l'exécution d'inscription de `basalte-testos` : message
/// `testos: registered` et sortie de QEMU avec le code de succès.
pub fn registration_verdict(output: &str, end: &RunEnd) -> Result<(), String> {
    if output.contains(testos::REGISTERED) && *end == RunEnd::Exited(EXIT_SUCCESS) {
        Ok(())
    } else {
        Err(format!(
            "phase d'inscription de basalte-testos en échec (« {} » et code \
             {EXIT_SUCCESS} attendus, obtenu {end:?})",
            testos::REGISTERED
        ))
    }
}

/// Ligne du noyau : l'alias du trou VGA (`0xA0000`, jamais de la mémoire
/// vive) n'est pas dans la projection physique.
pub const NON_RAM_UNMAPPED: &str = "paging: physmap excludes non-RAM (0xa0000 unmapped)";

/// Ligne du noyau : carte tronquée, le contrôle de `0xA0000` est sauté
/// (une région de mémoire vive qui le contenait a pu être perdue).
pub const NON_RAM_SKIPPED_TRUNCATED: &str = "paging: physmap non-RAM check skipped (map truncated)";

/// Ligne du noyau : la première et la dernière page de chaque région
/// `Usable` sont dans la projection physique.
pub const USABLE_MAPPED: &str = "paging: usable regions mapped";

/// Ligne du noyau : le chargeur a rendu `Reserved` des régions de mémoire
/// vive que la projection physique ne couvrait pas.
pub const UNMAPPED_RESERVED: &str = "memory: unmapped regions reserved";

/// Début de la ligne du noyau qui compte les pages dont l'alias dans la
/// projection physique a été contrôlé : `paging: physmap aliases checked
/// (<n> pages)`.
pub const ALIASES_CHECKED: &str = "paging: physmap aliases checked (";

/// Pages contrôlées au moins : une par segment du noyau (texte, données
/// constantes, données) et chacune de la pile.
pub const MIN_ALIAS_PAGES: u64 = 3 + basalte_boot_info::KERNEL_STACK_PAGES;

/// Ligne du noyau : l'autotest du tas a réussi.
pub const HEAP_OK: &str = "heap: ok";

/// Ligne de l'autotest des trappes (`int3` attrapé et repris).
pub const TRAPS_OK: &str = "traps: ok";
/// Ligne du masquage des IOAPIC (jalon 1.4) : q35 en a un, de 24
/// broches, que l'OVMF laisse toutes masquées.
pub const IOAPIC_MASKED: &str = "ioapic: 24 pins masked (1 IOAPIC, 0 found unmasked)";
/// Même ligne quand le noyau a d'abord démasqué la broche 23 (scénario
/// `ioapic-unmasked`), comme un micrologiciel qui l'aurait laissée active.
pub const IOAPIC_ONE_UNMASKED: &str = "ioapic: 24 pins masked (1 IOAPIC, 1 found unmasked)";
/// Ligne de l'autotest de la racine des périphériques (0.4.12) : l'ECAM
/// de q35, que l'OVMF marque `EfiReservedMemoryType` et que la MCFG
/// désigne, est dérivable ; la mémoire réservée par le micrologiciel hors
/// de l'ECAM (de la mémoire vive sous 256 Mio ou 8 Gio, et la plage de
/// `0xFEFFC000`) est refusée, première et dernière page.
pub const ECAM_DERIVABLE: Expect = Expect::AtLeastEnding {
    text: "devices: ECAM 0xe0000000-0xf0000000 derivable (1 range), ",
    min: 2,
    end: " reserved firmware ranges refused",
};
/// Ligne de l'APIC local en mode x2APIC (QEMU, avec et sans KVM, l'offre)
/// et de sa minuterie.
pub const APIC_X2APIC: &str = "apic: x2apic, timer 100 Hz";
/// Ligne de l'APIC local en mode xAPIC (scénario `no-x2apic`).
pub const APIC_XAPIC: &str = "apic: xapic, timer 100 Hz";
/// Ligne du contrôle des battements : dix battements comptés, en 80 à
/// 150 ms du TSC (le noyau panique sinon).
pub const TIMER_OK: &str = "timer: 10 ticks";
/// Ligne de l'autotest des objets du noyau et des capacités (jalon 1.4),
/// écrite après des appels système faits au nom d'un processus de test,
/// tout détruit et le compte racine revenu à sa valeur de départ.
pub const CAPS_OK: &str = "caps: ok";
/// Ligne de l'autotest de l'anneau 3 (jalon 1.5) : un programme exécuté à
/// l'anneau 3 a passé deux `syscall`, une faute de page sur une page du
/// noyau, une instruction privilégiée et un battement de la minuterie, et
/// le noyau a lu et écrit sa pile par les seules copies permises (une
/// lecture sans `stac` faute sous SMAP).
pub const ENTRY_OK: &str = "entry: ok";
/// Ligne écrite juste avant la première sortie vers `init` (jalon 1.5) :
/// millisecondes depuis l'entrée du noyau.
pub const INIT_ENTERED: &str = "user: init entered at ";
/// Ligne du noyau quand `init` a fini autrement qu'en code 0 (code non
/// nul ou faute).
pub const INIT_EXITED: &str = "kernel: init exited";
/// Ligne du noyau au premier repos sans fil prêt ni échéance : état final
/// sain de l'archive `dist` (scénario `dist-boot`).
pub const KERNEL_IDLE: &str = "kernel: idle, every thread waiting without deadline";
/// Ligne écrite par l'`init` de test par `debug_write` (jalon 1.5) : il
/// tourne à l'anneau 3 dans son espace, et ses appels système sont servis.
pub const INIT_HELLO: &str = "init: started";
/// Dernière ligne de l'`init` de test, avant sa sortie en code 0 (le noyau
/// arrête alors QEMU en succès).
pub const ALL_PASSED: &str = "init: all checks passed";
/// Début de la ligne de la sonde de lecture du noyau ; elle finit par
/// `not present)` en mode isolé, `protection)` sinon
/// ([`kernel_probe_mismatch`]).
pub const KERNEL_PROBE: &str = "fault: probe killed (kernel read at 0xffffffff80000000, ";
/// Ligne du mode des tables du noyau (jalon 1.5) : `cpu: kpti on (pcid)`,
/// `… on (no pcid)`, `… off (rdcl_no)`, `… off (amd)`.
pub const KPTI_LINE: &str = "cpu: kpti ";
/// Ligne du contrôle du cache de PCID (0.4.30) : `pcid: reused slot kept,
/// reload after an inactive unmap flushed, alias seal and unseal flushed
/// the other spaces (<k> kernel, <u> user flushes)` (0.4.37),
/// ou `pcid: off`.
pub const PCID_LINE: &str = "pcid: ";
/// Ligne du contrôle du cache de PCID sans PCID.
pub const PCID_OFF: &str = "pcid: off";
/// Lignes de l'`init` de test sur les fils (tâche 6) : deux fils qui ne
/// cèdent jamais alternent (préemption), `fs:0` suit chaque fil et
/// `thread_set_tls`, aucun fil ne voit les registres de l'autre ;
/// `clock_now(Utc)` (secondes Unix, qui commencent par 1 de 2001 à 2033) ;
/// l'enfant fautif tué, lui seul, lu par `process_status` (0.4.40) ; repos
/// réveillé par la minuterie, sceau d'une grosse mémoire repris et sa mort
/// servie par pas, `need_resched` entre deux bandes, `process_kill` d'un
/// sous-arbre, `process_grant`, mise à mort de soi-même pendant un appel
/// (0.4.44) ; attente par adresse (0.4.50) ; appels du jalon 1.4 servis
/// depuis l'anneau 3 (0.4.51) ; sondes fautives, projection géante,
/// arguments hostiles, fin d'`init` (0.4.52) ; `ping` et `pong` dans deux
/// enfants, quatre poignées transférées (0.5.9) ; mort d'un serveur qui
/// tient un appel devant deux appels en file, `Endpoint` détruites avec des
/// fils en file (0.5.9) ; trois receveurs d'un enfant servent trente
/// appels (0.5.10) ; échéance d'une réception, serveur tué par
/// `process_kill` (`PeerClosed`, cas (a) et (b)) (0.5.11).
pub const THREAD_LINES: [&str; 34] = [
    "pcid: page removed while inactive unreadable after reload",
    "fault: faulty child killed alone, dead with vector 14 at its address",
    "sched: alternated 3 times",
    "tls: ok",
    "fpu: ok",
    "clock: utc 1",
    "wait: deadline never early, waiters woken in order, thread ends notified",
    "idle: timer interrupts taken while the core rested",
    "futex: 2 woken by one wake, refusals and deadline checked",
    "lazy: 640 pages mapped in one call, taken on demand, protected and unmapped in pieces",
    "big: 600-page seal resumed on WouldBlock, its death served in bounded steps",
    "resched: a lower band woke init, which ran before the caller resumed",
    "tree: kill took the subtree, granted handles used, a self-kill never resumed",
    "orphan: a computing grandchild killed its parent, its loaded state forgotten at its end",
    "reap: a killed child died while another computed alone",
    "calls: handles duplicated, described, destroyed; memory derived; DMA address; endpoint tag; MSI message; each refused",
    "ping: sending 1",
    "pong: received 1, replying 2",
    "ping: received 2",
    "transfer: 4 handles moved, rights reduced",
    "death: server died holding 1 call (peer closed), 2 queued calls kept",
    "destroy: 2 queued callers closed, 2 queued receivers refused",
    "multi: 3 receivers served 30 calls",
    "timeout: ok",
    "peer: closed ok",
    "fault: probe killed (page fault at 0x0)",
    "fault: probe killed (stack overflow at 0x",
    KERNEL_PROBE,
    AC_PROBE,
    " MiB mapped, first and last page touched",
    "abi: hostile arguments refused",
    ALL_PASSED,
    " reloads after an inactive unmap, all flushed",
    " large pages split by seals, ",
];
/// Sondes de `clac` (0.4.56) : une exception et des interruptions de la
/// minuterie reçues à l'anneau 3 avec `AC` levé ; le noyau de
/// développement panique si un gestionnaire tourne avec `AC`.
pub const AC_PROBE: &str =
    "fault: probe killed (invalid opcode with ac set), ac and non-canonical rsp spins interrupted";
/// Ligne d'`init` du scénario `nmi-user` sur laquelle l'hôte envoie la NMI.
pub const NMI_WAITING: &str = "nmi: probe spinning with ac set";
/// Ligne du noyau `selftest-nmi` : la NMI est venue de l'anneau 3 pendant
/// la sonde (`AC` levé), son gestionnaire a tourné avec `AC` effacé ; le
/// noyau arrête alors QEMU en succès.
pub const NMI_TAKEN: &str = "nmi: taken in ring 3 with ac set, handler ran with ac clear";
/// Ligne des protections spéculatives (jalon 1.5).
pub const SPEC_LINE: &str = "spec: v2 ";
/// Ligne de l'image de démarrage vérifiée (jalon 1.5).
pub const BOOTIMG_LINE: &str = "bootimg: ";
/// Heure UTC transmise par le chargeur (jalon 1.5) : secondes Unix, qui
/// commencent par 1 de 2001 à 2033.
pub const TIME_LINE: &str = "time: utc 1";
/// Ligne de l'arène DMA (jalon 1.4) : 16 Mio contigus découpés avant
/// l'amorçage de l'allocateur, juste après la ligne des trames.
pub const DMA_LINE: &str = "dma: 16 MiB at 0x";
/// Ligne écrite quand aucune région libre ne contient l'arène : le noyau
/// démarre sans elle (cartes réduites des scénarios `truncate` et
/// `unmapped`).
pub const DMA_NONE: &str = "dma: none, no 16 MiB contiguous region";
/// Préfixe de la ligne écrite quand le noyau ne pose pas de racine des
/// périphériques (carte incomplète, trop de plages exclues).
pub const DEVICES_NONE: &str = "devices: none, ";
/// Sa raison quand la carte mémoire est incomplète (`truncate`,
/// `unmapped`).
pub const DEVICES_MAP_INCOMPLETE: &str = "devices: none, memory map incomplete";
/// Ligne de la fréquence du TSC retenue, `tsc: <n> MHz, <origine>`, avec
/// `n` au moins la plus petite fréquence vraisemblable (le noyau panique
/// sinon).
pub const TSC_LINE: Expect = Expect::AtLeast {
    text: "tsc: ",
    min: basalte_tsc::MIN_TSC_HZ / 1_000_000,
};
/// Première ligne chronométrée du scénario `tick-wall`, écrite juste après
/// un battement.
pub const TICK_WALL_START: &str = "tick-wall: start";

/// Seconde ligne chronométrée du scénario `tick-wall`, écrite
/// `WALL_CHECK_TICKS` battements après la première.
pub fn tick_wall_end() -> String {
    format!("tick-wall: {WALL_CHECK_TICKS} ticks")
}

/// Durée de `WALL_CHECK_TICKS` battements à `TICK_HZ` : 2 s.
const TICK_WALL_EXPECTED: Duration = Duration::from_millis(WALL_CHECK_TICKS * 1000 / TICK_HZ);

/// Intervalle, à l'horloge de l'hôte, entre la réception de la première
/// ligne contenant `from` et celle de la première ligne suivante contenant
/// `to`. `stamps` donne, pour chaque ligne reçue, sa place dans `output` et
/// l'instant de sa lecture. `None` si l'une des deux manque.
pub fn wall_interval(
    output: &str,
    stamps: &[(usize, Instant)],
    from: &str,
    to: &str,
) -> Option<Duration> {
    let line_at = |&(at, _): &(usize, Instant)| {
        let rest = output.get(at..)?;
        Some(rest.split_inclusive('\n').next().unwrap_or(rest))
    };
    let start = stamps
        .iter()
        .position(|stamp| line_at(stamp).is_some_and(|l| l.contains(from)))?;
    let end = stamps[start + 1..]
        .iter()
        .find(|stamp| line_at(stamp).is_some_and(|l| l.contains(to)))?;
    Some(end.1.duration_since(stamps[start].1))
}

/// Début de la ligne des coûts mesurés par `quota-exhaust`.
pub const COST_LINE: &str = "cost: object ";

/// Bornes larges des coûts sous KVM (ns : création, recherche,
/// destruction par poignée), dix fois les minimums de cinq tours relevés
/// en 0.4.7 (6, 1 à 2, 3) : une régression d'un ordre de grandeur se
/// voit, la charge d'une suite parallèle non (le noyau garde le minimum
/// de 25 paires de tours étalées sur 250 ms, depuis 0.4.14). Sans KVM (relevé : 71 à 83, 12, 20 à 21), les valeurs
/// sont seulement rapportées : la traduction de TCG les rend sans rapport
/// avec le matériel.
pub const COST_BOUNDS_KVM: [u64; 3] = [60, 20, 30];

/// Contrôle des coûts d'un scénario qui attend la ligne `cost:`, sous KVM
/// seulement.
pub fn check_costs(scenario: &Scenario, output: &str, kvm: bool) -> Result<(), String> {
    if !kvm || !scenario.expects.contains(&contains(COST_LINE)) {
        return Ok(());
    }
    check_bounds(
        output,
        COST_LINE,
        &[
            (COST_LINE, "création", COST_BOUNDS_KVM[0]),
            (" ns, lookup ", "recherche", COST_BOUNDS_KVM[1]),
            (
                " ns, destroy ",
                "destruction par poignée",
                COST_BOUNDS_KVM[2],
            ),
        ],
    )
}

/// Bornes de `bench` sous KVM (ns, exclues) : la cible de la conception,
/// appel nul sous 1 µs, changement de fil sous 2 µs, de processus sous
/// 3 µs. Relevé en 0.4.54 (minimum de dix tranches de 1 000 tours étalées
/// sur 250 ms, cinq lancements par mode) : 93 à 94, 351 à 366, 604 à 633
/// sans isolement ; 218 à 222, 489 à 500, 757 à 784 isolé. Sans KVM, seules les bornes larges de
/// `BENCH_LINE` s'appliquent.
pub const BENCH_BOUNDS_KVM: [u64; 3] = [1_000, 2_000, 3_000];

/// Contrôle des mesures d'un scénario qui attend la ligne `bench:`, sous
/// KVM seulement.
pub fn check_bench(scenario: &Scenario, output: &str, kvm: bool) -> Result<(), String> {
    if !kvm || !scenario.expects.contains(&BENCH_LINE) {
        return Ok(());
    }
    check_boot_time(output)?;
    let [call, thread, process] = BENCH_BOUNDS_KVM.map(|b| b - 1);
    check_bounds(
        output,
        "bench: null call ",
        &[
            ("bench: null call ", "appel nul", call),
            (" ns, thread switch ", "changement de fil", thread),
            (" ns, process switch ", "changement de processus", process),
        ],
    )
}

/// Borne du démarrage sous KVM (ms, exclue) : la cible de la conception,
/// moins de 100 ms de l'entrée du noyau au premier processus. Relevé en
/// 0.5.2 (5 lancements) : 55 à 56 ms (144 à 145 ms en 0.5.0, dont 100 ms
/// de contrôle de la minuterie). Vérifiée par les bancs, exécutés seuls ;
/// sans KVM, elle n'est pas une cible (83 à 84 ms relevés).
pub const BOOT_BOUND_KVM_MS: u64 = 100;

/// Contrôle de `user: init entered at <n> ms` sous KVM : `n` <
/// [`BOOT_BOUND_KVM_MS`].
fn check_boot_time(output: &str) -> Result<(), String> {
    let line = output
        .lines()
        .find(|l| l.contains(INIT_ENTERED))
        .ok_or_else(|| format!("ligne « {INIT_ENTERED} » absente"))?;
    match number_after(line, INIT_ENTERED) {
        Some(ms) if ms < BOOT_BOUND_KVM_MS => Ok(()),
        Some(ms) => Err(format!(
            "démarrage : {ms} ms jusqu'au premier processus, au-delà de la cible de {BOOT_BOUND_KVM_MS} ms sous KVM"
        )),
        None => Err(format!("temps de démarrage illisible : « {line} »")),
    }
}

/// Contrôle de la première ligne de `output` contenant `marker` : chaque
/// champ `(texte, nom, borne)` est le nombre qui suit `texte`, au plus
/// `borne` ns.
fn check_bounds(output: &str, marker: &str, fields: &[(&str, &str, u64)]) -> Result<(), String> {
    let line = output
        .lines()
        .find(|l| l.contains(marker))
        .ok_or_else(|| format!("ligne « {marker} » absente"))?;
    for &(text, what, bound) in fields {
        match number_after(line, text) {
            Some(v) if v <= bound => {}
            Some(v) => {
                return Err(format!(
                    "coût de {what} : {v} ns, au-delà de {bound} ns sous KVM"
                ));
            }
            None => return Err(format!("coût de {what} illisible : « {line} »")),
        }
    }
    Ok(())
}

/// Contrôle de l'intervalle chronométré du scénario (`Scenario::wall`),
/// s'il en a un.
pub fn check_wall(
    scenario: &Scenario,
    output: &str,
    stamps: &[(usize, Instant)],
) -> Result<(), String> {
    let Some(wall) = &scenario.wall else {
        return Ok(());
    };
    let interval = wall_interval(output, stamps, wall.from, &wall.to)
        .ok_or_else(|| format!("intervalle « {} » → « {} » introuvable", wall.from, wall.to))?;
    if interval < wall.min || interval > wall.max {
        return Err(format!(
            "« {} » → « {} » : {} ms à l'horloge de l'hôte (attendu {} à {} ms)",
            wall.from,
            wall.to,
            interval.as_millis(),
            wall.min.as_millis(),
            wall.max.as_millis()
        ));
    }
    Ok(())
}

/// Trames libres au moins dans le scénario `boot` : les 128 Mio de son
/// minimum de mémoire utilisable, moins 1 % pour les métadonnées de
/// l'allocateur (12 octets par trame de 4 Kio, 0,3 %).
pub const MIN_BOOT_FRAMES: u64 = 128 * 1024 * 1024 / basalte_arch::PAGE_SIZE * 99 / 100;

/// Blocs de 1 Mio au moins que le tas du noyau (16 Mio, `KERNEL_HEAP_MAX`)
/// accorde avant de refuser, dans le scénario `heap-guard` : tous sauf un,
/// les premières pages de la région tenant les blocs des classes.
pub const HEAP_GUARD_MIN_MIB: u64 = 15;

/// Trames de 4 Kio dans `mib` Mio : le plus de trames que l'allocateur
/// d'une machine virtuelle de cette taille puisse compter.
pub const fn frames_of(mib: u32) -> u64 {
    mib as u64 * 1024 * 1024 / basalte_arch::PAGE_SIZE
}

/// Mémoire du scénario `big-memory`, en Mio : 8 Gio, 32 fois celle des
/// autres scénarios. Avec KVM, QEMU n'alloue la mémoire de l'invité qu'à
/// la première écriture.
pub const BIG_MEMORY_MIB: u32 = 8192;

/// Mémoire utilisable au moins dans `big-memory` : 8 Gio moins 256 Mio
/// (relevé : 8185 Mio ; le micrologiciel en garde quelques Mio).
pub const BIG_MEMORY_MIN_USABLE_MIB: u32 = BIG_MEMORY_MIB - 256;

/// Trames libres au moins dans `big-memory` : celles de sa mémoire
/// utilisable minimale, moins 1 % pour les métadonnées de l'allocateur
/// (relevé : 2 087 673).
pub const BIG_MEMORY_MIN_FRAMES: u64 = frames_of(BIG_MEMORY_MIN_USABLE_MIB) * 99 / 100;

/// Trames libres au moins dans un scénario à mémoire réduite (`truncate`,
/// `unmapped`, au moins 1 Mio utilisable) : de quoi amorcer le tas.
pub const MIN_FRAMES: u64 = 64;

/// Pages au moins débitées au processus de `quota-exhaust` à son refus :
/// les trames libres minimales de `boot`, moins l'arène DMA (4 096 trames)
/// et 1 024 pour la réserve du noyau, les métadonnées et les tables.
pub const QUOTA_MIN_PAGES: u64 = MIN_BOOT_FRAMES - 4096 - 1024;

/// Réserve du noyau au moins dans `quota-exhaust`, calculée ici sans le
/// noyau : une page par tranche de 2 Mio des trames libres minimales de
/// `boot`, 16 pages, 18 pour le seul processeur de QEMU. Une réserve mise
/// à 0 (ou une formule réduite) dans le noyau échoue ici.
pub const QUOTA_MIN_RESERVE: u64 = MIN_BOOT_FRAMES.div_ceil(512) + 16 + 18;

/// Ligne de la réserve du noyau, restée intacte à l'épuisement du quota
/// (le noyau panique s'il en manque une seule trame).
pub const QUOTA_RESERVE_LINE: Expect = Expect::AtLeastEnding {
    text: "quota: kernel reserve ",
    min: QUOTA_MIN_RESERVE,
    end: " frames kept",
};

/// Ligne du scénario `quota-exhaust`, écrite après le retour de tout.
pub const QUOTA_LINE: Expect = Expect::AtLeastEnding {
    text: "quota: exhausted at ",
    min: QUOTA_MIN_PAGES,
    end: " pages, frames intact",
};

/// Scénario d'une exception volontaire : la fonctionnalité `features` la
/// déclenche après l'autotest des trappes ; `fault` décrit la ligne
/// d'annonce et la panique attendues. Arrêt en échec, sans survie ni
/// `init: all checks passed`.
/// Scénario d'un accès du noyau qu'une protection du processeur ou des
/// tables refuse : la ligne `announce` puis une faute de page décrite par
/// `fault` ; `escaped` (l'accès a réussi) est interdit.
fn supervisor_fault_scenario(
    name: &'static str,
    purpose: &'static str,
    features: &'static [&'static str],
    announce: &'static str,
    fault: &'static str,
    escaped: &'static str,
) -> Scenario {
    let mut s = fault_scenario(
        name,
        purpose,
        features,
        // La description n'apparaît que sur la ligne `panic: page fault at
        // rip …` (attentes lues ligne à ligne, dans l'ordre).
        vec![
            contains(announce),
            Expect::AllOf(vec![
                "panic: page fault at rip ".to_string(),
                fault.to_string(),
            ]),
        ],
    );
    s.forbids.push(escaped);
    s
}

fn fault_scenario(
    name: &'static str,
    purpose: &'static str,
    features: &'static [&'static str],
    fault: Vec<Expect>,
) -> Scenario {
    let mut expects = vec![contains(HEAP_OK), contains(TRAPS_OK)];
    expects.extend(fault);
    Scenario {
        name,
        purpose,
        kernel_features: features,
        boot_features: &[],
        kernel_image: KernelImage::Built,
        expects,
        exit_code: Some(EXIT_FAILURE),
        forbids_before_input: &[],
        forbids: vec!["NOT FAULTED", "init: all checks passed"],
        testos: None,
        input: vec![],
        max_count: &[],
        memory_mib: MEMORY_MIB,
        cpu_flags: &[],
        slow: false,
        serial: false,
        timeout: None,
        wall: None,
    }
}

/// Scénario d'un processeur privé d'une protection exigée (propriété
/// `flag` de `-cpu`) : le noyau refuse de démarrer, `panic: unsupported
/// CPU: <what>`, avant la création du premier espace d'adressage.
fn cpu_refusal(
    name: &'static str,
    flag: &'static [&'static str],
    what: &'static str,
    version: &str,
) -> Scenario {
    Scenario {
        name,
        purpose: "processeur privé d'une protection exigée (SMAP, XSAVE) : refus décrit avant toute allocation",
        kernel_features: &[],
        boot_features: &[],
        kernel_image: KernelImage::Built,
        expects: vec![
            contains(&format!("silex {version}")),
            contains(&format!("panic: unsupported CPU: {what}")),
        ],
        exit_code: Some(EXIT_FAILURE),
        forbids_before_input: &[],
        forbids: vec![CAPS_OK, HEAP_OK],
        testos: None,
        input: vec![],
        max_count: &[],
        memory_mib: MEMORY_MIB,
        cpu_flags: flag,
        slow: false,
        serial: false,
        timeout: None,
        wall: None,
    }
}

/// Ligne du contrôle de la vue utilisateur des tables isolées (jalon 1.5).
pub const KPTI_VIEW_LINE: &str = "kpti: user view holds ";

/// Image de démarrage annoncée par le chargeur sur une page `Loader` du
/// noyau (`what` : `bootinfo`, page du `BootInfo` ; `tables`, table
/// racine) : le noyau la refuse avant toute lecture. Les segments et la
/// pile du noyau sont des régions `Kernel`, déjà refusées par le contrôle
/// des régions.
fn bootimg_over(name: &'static str, what: &str, version: &str) -> Scenario {
    let (feature, refusal): (&'static [&'static str], &str) = if what == "bootinfo" {
        (
            &["selftest-bootimg-over-bootinfo"],
            "panic: boot image: overlaps the boot info",
        )
    } else {
        (
            &["selftest-bootimg-over-tables"],
            "panic: boot image: overlaps the kernel page tables",
        )
    };
    Scenario {
        name,
        purpose: "une image de démarrage annoncée sur la mémoire Loader du noyau lui-même est refusée",
        kernel_features: &[],
        boot_features: feature,
        kernel_image: KernelImage::Built,
        expects: vec![contains(&format!("silex {version}")), contains(refusal)],
        exit_code: Some(EXIT_FAILURE),
        forbids_before_input: &[],
        forbids: vec![BOOTIMG_LINE, HEAP_OK, "bad boot image magic"],
        testos: None,
        input: vec![],
        max_count: &[],
        memory_mib: MEMORY_MIB,
        cpu_flags: &[],
        slow: false,
        serial: false,
        timeout: None,
        wall: None,
    }
}

/// Démarrage complet avec un mode des tables du noyau imposé par la
/// fonctionnalité `feature` (et `flags` ajoutés au processeur de QEMU) :
/// la ligne `cpu: kpti …` attendue, le contrôle de la vue utilisateur en
/// mode isolé, et l'autotest de l'anneau 3 passé dans ce mode.
fn kpti_scenario(
    name: &'static str,
    feature: &'static [&'static str],
    flags: &'static [&'static str],
    line: &'static str,
    version: &str,
) -> Scenario {
    let isolated = line.starts_with("cpu: kpti on");
    let mut expects = vec![
        contains(&format!("silex {version}")),
        contains(CAPS_OK),
        CPU_LINE,
        contains(line),
        contains(SPEC_LINE),
    ];
    if isolated {
        expects.push(contains(KPTI_VIEW_LINE));
    }
    expects.push(contains(ENTRY_OK));
    // Sans PCID, rien à vider : `pcid: off` ; avec, le contrôle déterministe
    // du vidage (le noyau panique s'il échoue).
    expects.push(contains(if line.contains("no pcid") {
        PCID_OFF
    } else {
        PCID_LINE
    }));
    expects.push(contains(INIT_ENTERED));
    expects.push(contains(INIT_HELLO));
    for line in THREAD_LINES {
        expects.push(contains(line));
    }
    Scenario {
        name,
        purpose: "tables du noyau isolées ou non, imposé : vue utilisateur contrôlée, autotest de l'anneau 3 dans ce mode",
        kernel_features: feature,
        boot_features: &[],
        kernel_image: KernelImage::Built,
        expects,
        exit_code: Some(EXIT_SUCCESS),
        forbids_before_input: &[],
        forbids: if isolated {
            vec!["FAILED"]
        } else {
            vec!["FAILED", KPTI_VIEW_LINE]
        },
        testos: None,
        input: vec![],
        max_count: &[],
        memory_mib: MEMORY_MIB,
        cpu_flags: flags,
        slow: false,
        serial: false,
        timeout: None,
        wall: None,
    }
}

/// Épreuve des budgets de processeur (`selftest-budget`) dans le mode des
/// tables du noyau de `features` (ligne `kpti` attendue) : une sonde à
/// 20 ms par 100 ms tourne 1 s d'horloge, son temps et ses mises en
/// attente bornés ; seule sur le banc (mesure liée au temps).
fn budget_scenario(
    name: &'static str,
    features: &'static [&'static str],
    kpti: &'static str,
) -> Scenario {
    Scenario {
        name,
        purpose: "budget de processeur : une sonde à 20 ms par 100 ms tourne 1 s d'horloge, son temps et ses mises en attente bornés",
        kernel_features: features,
        boot_features: &[],
        kernel_image: KernelImage::Built,
        expects: vec![contains(kpti), contains(INIT_HELLO), BUDGET_LINE],
        exit_code: Some(EXIT_SUCCESS),
        forbids_before_input: &[],
        forbids: vec!["FAILED"],
        testos: None,
        input: vec![],
        max_count: &[],
        memory_mib: MEMORY_MIB,
        cpu_flags: &[],
        slow: false,
        serial: true,
        timeout: None,
        wall: None,
    }
}

/// Ligne du chargeur quand le noyau qu'il charge porte la marque d'une
/// construction de test (`basalte_boot_info::is_test_build`).
pub const TEST_KERNEL_LINE: &str = "boot: test kernel";

/// Propriétés du processeur qui retirent `ARCH_CAPABILITIES` et `BHI_CTRL`
/// : sur un hôte Intel sous KVM, le verdict devient IBRS classique (écrit à
/// chaque entrée et sortie), boucle de purge de l'historique des branches
/// et `verw` (`spec: v2 ibrs, …, stale verw[mds…], …, bhi loop`), chemins
/// jamais exécutés sinon ; les scénarios qui les emploient prouvent qu'ils
/// ne fautent pas.
pub const CLASSIC_MITIGATIONS: &[&str] = &["arch-capabilities=off", "bhi-ctrl=off"];

/// Propriétés qui ne retirent que `ARCH_CAPABILITIES` (`BHI_CTRL` gardé,
/// offert explicitement) : IBRS classique, ni IBPB d'entrée ni boucle de
/// purge (`spec: v2 ibrs, …, ret ok, bhi hw`) ; le seul verdict où rien,
/// après l'écriture de `SPEC_CTRL`, ne remettait `eax` et `ecx` à zéro.
pub const IBRS_WITHOUT_LOOP: &[&str] = &["arch-capabilities=off", "bhi-ctrl=on"];

/// NMI reçue à l'anneau 3 pendant une sonde qui tourne avec `AC` levé,
/// dans le mode des tables du noyau de `features` : l'hôte l'envoie par le
/// moniteur de QEMU dès la ligne [`NMI_WAITING`].
fn nmi_scenario(
    name: &'static str,
    features: &'static [&'static str],
    kpti: &'static str,
) -> Scenario {
    Scenario {
        name,
        purpose: "une NMI reçue à l'anneau 3 avec AC levé : piles de secours, clac, vue du noyau, reprise",
        expects: vec![
            contains(kpti),
            contains(INIT_HELLO),
            contains(NMI_WAITING),
            contains(NMI_TAKEN),
        ],
        kernel_features: features,
        input: nmi_inputs(),
        serial: false,
        ..budget_scenario(name, features, kpti)
    }
}

/// Commande `nmi` du moniteur de QEMU (multiplexé avec le port série).
const NMI_COMMAND: &str = "\x01cnmi\r\x01c";

/// NMI de [`nmi_scenario`] : la première 300 ms après [`NMI_WAITING`]
/// (`init` bloque ensuite, la sonde prend le cœur), puis
/// [`NMI_RETRIES`] autres, une toutes les 500 ms. Une NMI qui tombe dans
/// l'anneau 0 (appel en cours, battement) est ignorée par le noyau
/// `selftest-nmi` ; sans les suivantes, le scénario échouait toujours sans
/// KVM (la ligne arrive à l'hôte pendant l'appel qui l'écrit) et
/// échouerait parfois avec.
fn nmi_inputs() -> Vec<Input> {
    let mut inputs =
        vec![Input::on(NMI_WAITING, NMI_COMMAND).after_waiting(Duration::from_millis(300))];
    inputs.extend(
        (0..NMI_RETRIES)
            .map(|_| Input::on("", NMI_COMMAND).after_waiting(Duration::from_millis(500))),
    );
    inputs
}

/// NMI envoyées après la première ([`nmi_inputs`]).
const NMI_RETRIES: usize = 5;

/// Mesures (fonctionnalité `bench`) dans le mode des tables du noyau de
/// `features` : coût des primitives spéculatives, puis appel nul et
/// changements de fil et de processus mesurés par `init` ; seule sur le
/// banc (mesure liée au temps).
fn bench_scenario(
    name: &'static str,
    features: &'static [&'static str],
    kpti: &'static str,
) -> Scenario {
    Scenario {
        name,
        purpose: "mesures : primitives spéculatives, appel nul, changements de fil et de processus",
        expects: vec![
            contains(kpti),
            SPEC_COST_LINE,
            contains(INIT_HELLO),
            BENCH_LINE,
        ],
        kernel_features: features,
        ..budget_scenario(name, features, kpti)
    }
}

fn contains(text: &str) -> Expect {
    Expect::Contains(text.to_string())
}

/// Les scénarios de test, pour la version `version` du système.
pub fn scenarios(version: &str) -> Vec<Scenario> {
    let mut all = listed_scenarios(version);
    // `spec-ibrs` : `boot` sur un processeur privé d'`ARCH_CAPABILITIES` et
    // de `BHI_CTRL`, après `nmi-user-ibrs`.
    let spec_ibrs = Scenario {
        name: "spec-ibrs",
        purpose: "processeur privé d'ARCH_CAPABILITIES et de BHI_CTRL : IBRS classique, purge de l'historique, verw exécutés à chaque passage",
        cpu_flags: CLASSIC_MITIGATIONS,
        ..all[0].clone()
    };
    let at = all
        .iter()
        .position(|s| s.name == "nmi-user-ibrs")
        .map_or(all.len(), |i| i + 1);
    // `spec-ibrs-hw` : IBRS classique sans IBPB d'entrée ni boucle de
    // purge (`BHI_CTRL` gardé) : les registres écrits par `wrmsr` doivent
    // être remis à zéro quel que soit le verdict (re-relecture, N1).
    let spec_ibrs_hw = Scenario {
        name: "spec-ibrs-hw",
        purpose: "processeur privé d'ARCH_CAPABILITIES, BHI_CTRL gardé : IBRS classique sans IBPB d'entrée ni boucle de purge",
        cpu_flags: IBRS_WITHOUT_LOOP,
        ..spec_ibrs.clone()
    };
    all.insert(at, spec_ibrs);
    all.insert(at + 1, spec_ibrs_hw);
    all
}

/// Les scénarios écrits un à un (voir [`scenarios`]).
fn listed_scenarios(version: &str) -> Vec<Scenario> {
    vec![
        Scenario {
            name: "boot",
            purpose: "démarrage complet : bannière, mémoire, contrôles de pagination, sans menu",
            kernel_features: &[],
            boot_features: &[],
            kernel_image: KernelImage::Built,
            expects: vec![
                // Noyau de test (appels de développement) : le chargeur
                // l'annonce avant de le lancer, jamais pour le noyau de
                // `dist`.
                contains(TEST_KERNEL_LINE),
                contains(&format!("silex {version}")),
                // Au plus la mémoire de la machine virtuelle.
                Expect::UsableMib {
                    min: 128,
                    max: u64::from(MEMORY_MIB),
                },
                contains("paging: lower half unmapped"),
                Expect::AtLeast {
                    text: ALIASES_CHECKED,
                    min: MIN_ALIAS_PAGES,
                },
                contains(NON_RAM_UNMAPPED),
                contains(USABLE_MAPPED),
                contains(BOOTIMG_LINE),
                contains(TIME_LINE),
                // Au moins le minimum de mémoire utilisable, moins les
                // métadonnées de l'allocateur (12 octets par trame).
                Expect::Frames {
                    min: MIN_BOOT_FRAMES,
                    max: frames_of(MEMORY_MIB),
                },
                contains(DMA_LINE),
                contains(HEAP_OK),
                contains(TRAPS_OK),
                contains(IOAPIC_MASKED),
                TSC_LINE,
                contains(APIC_X2APIC),
                contains(TIMER_OK),
                ECAM_DERIVABLE,
                contains(CAPS_OK),
                CPU_LINE,
                contains(KPTI_LINE),
                contains(SPEC_LINE),
                contains(ENTRY_OK),
                contains(PCID_LINE),
                contains(INIT_ENTERED),
                contains(INIT_HELLO),
                contains(THREAD_LINES[0]),
                contains(THREAD_LINES[1]),
                contains(THREAD_LINES[2]),
                contains(THREAD_LINES[3]),
                contains(THREAD_LINES[4]),
                contains(THREAD_LINES[5]),
                contains(THREAD_LINES[6]),
                contains(THREAD_LINES[7]),
                contains(THREAD_LINES[8]),
                contains(THREAD_LINES[9]),
                contains(THREAD_LINES[10]),
                contains(THREAD_LINES[11]),
                contains(THREAD_LINES[12]),
                contains(THREAD_LINES[13]),
                contains(THREAD_LINES[14]),
                contains(THREAD_LINES[15]),
                contains(THREAD_LINES[16]),
                contains(THREAD_LINES[17]),
                contains(THREAD_LINES[18]),
                contains(THREAD_LINES[19]),
                contains(THREAD_LINES[20]),
                contains(THREAD_LINES[21]),
                contains(THREAD_LINES[22]),
                contains(THREAD_LINES[23]),
                contains(THREAD_LINES[24]),
                contains(THREAD_LINES[25]),
                contains(THREAD_LINES[26]),
                contains(THREAD_LINES[27]),
                contains(THREAD_LINES[28]),
                contains(THREAD_LINES[29]),
                contains(THREAD_LINES[30]),
                contains(THREAD_LINES[31]),
                contains(THREAD_LINES[33]),
            ],
            exit_code: Some(EXIT_SUCCESS),
            forbids_before_input: &[],
            forbids: vec![
                "FAILED",
                DEVICES_NONE,
                MENU_TITLE,
                DMA_NONE,
                "memory: map truncated",
                UNMAPPED_RESERVED,
            ],
            testos: None,
            input: vec![],
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            slow: false,
            serial: false,
            timeout: None,
            wall: None,
        },
        Scenario {
            name: "panic",
            purpose: "une panique du noyau sort sur le port série et arrête QEMU en échec",
            kernel_features: &["selftest-panic"],
            boot_features: &[],
            kernel_image: KernelImage::Built,
            expects: vec![contains("panic: selftest")],
            exit_code: Some(EXIT_FAILURE),
            forbids_before_input: &[],
            forbids: vec![],
            testos: None,
            input: vec![],
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            slow: false,
            serial: false,
            timeout: None,
            wall: None,
        },
        Scenario {
            name: "corrupt-kernel",
            purpose: "un noyau invalide est refusé, le micrologiciel reprend la main",
            kernel_features: &[],
            boot_features: &[],
            kernel_image: KernelImage::Garbage,
            expects: vec![
                contains("boot: error: bad ELF magic"),
                contains(FIRMWARE_LOAD_FAILED),
            ],
            exit_code: None,
            forbids_before_input: &[],
            forbids: vec!["init: all checks passed"],
            testos: None,
            input: vec![],
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            slow: false,
            serial: false,
            timeout: None,
            wall: None,
        },
        Scenario {
            name: "menu-default",
            purpose: "le menu montre un autre système ; le compte à rebours démarre Silex",
            kernel_features: &[],
            boot_features: &[],
            kernel_image: KernelImage::Built,
            expects: vec![
                contains(MENU_TITLE),
                contains(&TESTOS_ENTRY),
                // Chaque seconde du compte à rebours, dans l'ordre.
                contains(&countdown_line(3)),
                contains(&countdown_line(2)),
                contains(&countdown_line(1)),
                contains("init: all checks passed"),
            ],
            exit_code: Some(EXIT_SUCCESS),
            forbids_before_input: &[],
            forbids: vec![],
            testos: Some(TESTOS),
            input: vec![],
            max_count: &[(MENU_TITLE, 1)],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            slow: false,
            serial: false,
            timeout: None,
            wall: None,
        },
        testos_started(
            "chainload",
            "l'autre système (entrée en forme courte, partition MBR) est lancé depuis le menu, avec ses options",
            &[],
            testos::STARTED_OK,
        ),
        Scenario {
            name: "arrows",
            purpose: "flèche bas puis Entrée lancent la deuxième ligne du menu",
            input: vec![Input::on(MENU_TITLE, ARROW_DOWN_THEN_ENTER)],
            ..testos_started("arrows", "", &[], testos::STARTED_OK)
        },
        testos_started(
            "full-path",
            "une entrée au chemin complet (pas en forme courte) est lancée",
            &["register-full-path"],
            testos::STARTED_OK,
        ),
        testos_started(
            "file-only",
            "une entrée réduite au fichier est lancée depuis le volume qui le porte",
            &["register-file-only"],
            testos::STARTED_OK,
        ),
        testos_started(
            "no-options",
            "une entrée sans données optionnelles est lancée sans options de chargement",
            &["register-no-options"],
            testos::STARTED_NO_OPTIONS,
        ),
        Scenario {
            name: "lowhalf",
            purpose: "la moitié basse n'est plus projetée : lire 0x1000 est une faute de page décrite",
            kernel_features: &["selftest-lowhalf"],
            boot_features: &[],
            kernel_image: KernelImage::Built,
            expects: vec![
                contains("paging: lower half unmapped"),
                contains("lowhalf: probing"),
                Expect::EndsWith {
                    texts: vec!["panic: page fault at rip ".to_string()],
                    end: ", error 0x0 (not present, read, supervisor), cr2 0x1000".to_string(),
                },
            ],
            exit_code: Some(EXIT_FAILURE),
            forbids_before_input: &[],
            forbids: vec!["lowhalf: STILL MAPPED", "init: all checks passed"],
            testos: None,
            input: vec![],
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            slow: false,
            serial: false,
            timeout: None,
            wall: None,
        },
        Scenario {
            name: "lowhalf-segment",
            purpose: "un segment du noyau dans la moitié basse est refusé, la mémoire rendue",
            kernel_features: &[],
            boot_features: &["selftest"],
            kernel_image: KernelImage::LowerHalfSegment,
            expects: vec![
                contains("boot: error: cannot map kernel: segment below kernel base"),
                contains("boot: freed"),
                contains(FIRMWARE_LOAD_FAILED),
            ],
            exit_code: None,
            forbids_before_input: &[],
            forbids: vec!["init: all checks passed", "boot: LEAKED", "boot: OVERFREED"],
            testos: None,
            input: vec![],
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            slow: false,
            serial: false,
            timeout: None,
            wall: None,
        },
        Scenario {
            name: "wx-segment",
            purpose: "un segment inscriptible et exécutable est refusé",
            kernel_features: &[],
            boot_features: &[],
            kernel_image: KernelImage::WritableExecutableSegment,
            expects: vec![contains(WX_REFUSAL), contains(FIRMWARE_LOAD_FAILED)],
            exit_code: None,
            forbids_before_input: &[],
            forbids: vec!["init: all checks passed"],
            testos: None,
            input: vec![],
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            slow: false,
            serial: false,
            timeout: None,
            wall: None,
        },
        Scenario {
            name: "la57",
            purpose: "un micrologiciel en pagination à 5 niveaux est refusé",
            kernel_features: &[],
            // CR4 lu par le chargeur marqué LA57 : seule l'entrée de la
            // décision change, le refus lui-même est le vrai.
            boot_features: &["selftest-la57"],
            kernel_image: KernelImage::Built,
            expects: vec![
                contains("boot: error: unsupported paging mode"),
                contains(FIRMWARE_LOAD_FAILED),
            ],
            exit_code: None,
            forbids_before_input: &[],
            forbids: vec!["init: all checks passed"],
            testos: None,
            input: vec![],
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            slow: false,
            serial: false,
            timeout: None,
            wall: None,
        },
        Scenario {
            name: "no-nx",
            purpose: "un processeur sans NX est refusé avant toute allocation",
            kernel_features: &[],
            // CPUID lu par le chargeur privé du bit NX : seule l'entrée de la
            // décision change, le refus lui-même est le vrai.
            boot_features: &["selftest-no-nx"],
            kernel_image: KernelImage::Built,
            expects: vec![
                contains("boot: error: unsupported CPU: no NX"),
                contains(FIRMWARE_LOAD_FAILED),
            ],
            exit_code: None,
            forbids_before_input: &[],
            forbids: vec!["init: all checks passed"],
            testos: None,
            input: vec![],
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            slow: false,
            serial: false,
            timeout: None,
            wall: None,
        },
        Scenario {
            name: "chainload-fail",
            purpose: "un lancement manqué est signalé, le menu revient sans compte à rebours",
            kernel_features: &[],
            boot_features: &[],
            kernel_image: KernelImage::Built,
            expects: vec![
                contains(MENU_TITLE),
                contains(&TESTOS_ENTRY),
                contains(&CANNOT_START_TESTOS),
                // Menu réaffiché, sélection sur l'entrée essayée.
                contains(&format!("> {}", *TESTOS_ENTRY)),
                contains("init: all checks passed"),
            ],
            exit_code: Some(EXIT_SUCCESS),
            // Compte à rebours arrêté : Silex ne part qu'à l'envoi de `1`,
            // plus de 3 s après le retour au menu.
            forbids_before_input: &[("init: all checks passed", 1)],
            forbids: vec![testos::STARTED],
            testos: Some(Testos {
                features: &[],
                on_esp: false,
            }),
            input: pick_testos_then_basalte_after(&CANNOT_START_TESTOS),
            // Un seul compte à rebours : celui du premier affichage.
            max_count: &[(COUNTDOWN, 1)],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            slow: false,
            serial: false,
            timeout: None,
            wall: None,
        },
        Scenario {
            name: "returns",
            purpose: "une image qui rend la main ramène au menu, sans erreur",
            kernel_features: &[],
            boot_features: &[],
            kernel_image: KernelImage::Built,
            expects: vec![
                contains(MENU_TITLE),
                contains(&TESTOS_ENTRY),
                contains(testos::STARTED_RETURNING),
                // Console réinitialisée (écran effacé) et rendue au gris
                // clair sur noir avant la ligne qui suit le retour : testos
                // l'a laissée en jaune sur bleu, et la réinitialisation
                // d'OVMF garde la couleur du texte.
                Expect::AllOf(vec![
                    CLEAR_SCREEN.to_string(),
                    LIGHT_GRAY_ON_BLACK.to_string(),
                    TESTOS_RETURNED.clone(),
                ]),
                // Menu réaffiché, sélection sur l'entrée essayée.
                contains(&format!("> {}", *TESTOS_ENTRY)),
                contains("init: all checks passed"),
            ],
            exit_code: Some(EXIT_SUCCESS),
            // Compte à rebours arrêté : Silex ne part qu'à l'envoi de `1`,
            // plus de 3 s après le retour au menu.
            forbids_before_input: &[("init: all checks passed", 1)],
            forbids: vec![CANNOT_START_TESTOS.as_str()],
            testos: Some(Testos {
                features: &["register-return"],
                on_esp: true,
            }),
            input: pick_testos_then_basalte_after(&TESTOS_RETURNED),
            // Un seul compte à rebours : celui du premier affichage.
            max_count: &[(COUNTDOWN, 1)],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            slow: false,
            serial: false,
            timeout: None,
            wall: None,
        },
        reconnect(
            "reconnect",
            "une partition déconnectée est retrouvée après la connexion de tous les contrôleurs",
            &["register-disconnect"],
        ),
        reconnect(
            "reconnect-file-only",
            "une entrée réduite au fichier sur un volume déconnecté est lancée après la connexion de tous les contrôleurs",
            &["register-disconnect", "register-file-only"],
        ),
        reconnect(
            "reconnect-full-path",
            "une entrée au chemin complet sur un volume déconnecté est lancée après la connexion de tous les contrôleurs",
            &["register-disconnect", "register-full-path"],
        ),
        Scenario {
            name: "large-bootorder",
            purpose: "un BootOrder de plus de 128 identifiants est lu en entier",
            kernel_features: &[],
            boot_features: &[],
            kernel_image: KernelImage::Built,
            expects: vec![
                contains(MENU_TITLE),
                contains(&TESTOS_ENTRY),
                contains(testos::STARTED_OK),
                // `BootOrder` dépassait bien le tampon de 128 identifiants
                // du chargeur (et les 512 octets de l'ancienne lecture de
                // testos) quand le menu l'a lu.
                Expect::AtLeast {
                    text: testos::BOOT_ORDER_HOLDS,
                    min: testos::PADDING_IDS.len() as u64 + 1,
                },
            ],
            exit_code: Some(EXIT_SUCCESS),
            forbids_before_input: &[],
            forbids: vec!["init: all checks passed"],
            testos: Some(Testos {
                features: &["register-large-bootorder"],
                on_esp: true,
            }),
            input: pick_testos(),
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            slow: false,
            serial: false,
            timeout: None,
            wall: None,
        },
        Scenario {
            name: "self-entries",
            purpose: "Silex est caché de son menu, le chargeur d'un autre volume proposé",
            kernel_features: &[],
            boot_features: &[],
            kernel_image: KernelImage::Built,
            expects: vec![
                contains(MENU_TITLE),
                contains(&TESTOS_ENTRY),
                // Le fichier de Silex sur une autre partition est proposé…
                contains(&format!("3. {}", testos::SELF_ELSEWHERE)),
                // … et, choisi, introuvable (signature forgée) : signalé.
                contains(&CANNOT_START_ELSEWHERE),
                contains("init: all checks passed"),
            ],
            exit_code: Some(EXIT_SUCCESS),
            forbids_before_input: &[],
            // … celui de sa propre partition, caché.
            forbids: vec![testos::SELF_HERE],
            testos: Some(Testos {
                features: &["register-self-entries"],
                on_esp: true,
            }),
            input: vec![
                Input::on(MENU_TITLE, "3"),
                // Sur le menu réaffiché, entrée essayée sélectionnée : une
                // touche envoyée dès la ligne d'erreur arriverait avant le
                // vidage des touches en attente qui précède ce dessin.
                Input::on(&SELF_ELSEWHERE_SELECTED, "1"),
            ],
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            slow: false,
            serial: false,
            timeout: None,
            wall: None,
        },
        Scenario {
            name: "many-entries",
            purpose: "au-delà de huit systèmes, le menu dit combien il en cache ; une entrée trop grande est signalée",
            kernel_features: &[],
            boot_features: &[],
            kernel_image: KernelImage::Built,
            expects: vec![
                // Lue avant le menu : signalée sur sa ligne.
                contains(
                    &SkippedEntry {
                        id: testos::TOO_LARGE_ID,
                    }
                    .to_string(),
                ),
                contains(MENU_TITLE),
                contains(&TESTOS_ENTRY),
                // Entrée sans description : nommée d'après sa variable.
                contains(&format!("3. {}", unnamed_label(testos::EXTRA_IDS.start))),
                contains(&format!("{}. {}", MAX_ENTRIES, testos::EXTRA_DESCRIPTION)),
                contains(
                    &MoreEntries {
                        count: MANY_NOT_SHOWN,
                    }
                    .to_string(),
                ),
                contains(&countdown_line(3)),
                contains("init: all checks passed"),
            ],
            exit_code: Some(EXIT_SUCCESS),
            forbids_before_input: &[],
            forbids: vec![testos::STARTED, testos::TOO_LARGE_DESCRIPTION],
            testos: Some(Testos {
                features: &["register-many-entries"],
                on_esp: true,
            }),
            input: vec![],
            max_count: &[(MENU_TITLE, 1)],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            slow: false,
            serial: false,
            timeout: None,
            wall: None,
        },
        Scenario {
            name: "early-keys",
            purpose: "les touches frappées avant le menu sont ignorées, le compte à rebours va au bout",
            kernel_features: &[],
            // Le chargeur attend 2 s avant d'afficher le menu : les
            // touches envoyées dès son lancement sont arrivées avant. Seul
            // le moment change, le vidage de l'entrée est le vrai.
            boot_features: &["selftest-early-keys"],
            kernel_image: KernelImage::Built,
            expects: vec![
                contains(MENU_TITLE),
                contains(&TESTOS_ENTRY),
                contains(&countdown_line(3)),
                contains(&countdown_line(2)),
                contains(&countdown_line(1)),
                contains("init: all checks passed"),
            ],
            exit_code: Some(EXIT_SUCCESS),
            forbids_before_input: &[],
            // `2` frappé avant le menu aurait lancé testos.
            forbids: vec![testos::STARTED],
            testos: Some(TESTOS),
            input: keys_before_the_menu(),
            // Le menu n'est dessiné qu'une fois : aucune touche ne l'a
            // touché (pas de compte à rebours arrêté, pas de sélection).
            max_count: &[(MENU_TITLE, 1)],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            slow: false,
            serial: false,
            timeout: None,
            wall: None,
        },
        Scenario {
            name: "truncate",
            purpose: "une carte mémoire tronquée est signalée sans empêcher le démarrage",
            kernel_features: &[],
            // Tableau des régions réduit à quelques entrées par le chargeur :
            // le noyau reçoit une carte tronquée, l'annonce, et démarre.
            boot_features: &["selftest-truncate"],
            kernel_image: KernelImage::Built,
            expects: vec![
                contains(&format!("silex {version}")),
                // Seules les premières régions (mémoire basse) sont décrites.
                Expect::UsableMib { min: 1, max: 32 },
                contains("memory: map truncated"),
                contains("paging: lower half unmapped"),
                Expect::AtLeast {
                    text: ALIASES_CHECKED,
                    min: MIN_ALIAS_PAGES,
                },
                contains(NON_RAM_SKIPPED_TRUNCATED),
                contains(USABLE_MAPPED),
                contains(BOOTIMG_LINE),
                contains(TIME_LINE),
                Expect::Frames {
                    min: MIN_FRAMES,
                    max: frames_of(MEMORY_MIB),
                },
                contains(DMA_NONE),
                contains(HEAP_OK),
                contains(DEVICES_MAP_INCOMPLETE),
                contains("init: all checks passed"),
            ],
            exit_code: Some(EXIT_SUCCESS),
            forbids_before_input: &[],
            forbids: vec![MENU_TITLE, DMA_LINE, UNMAPPED_RESERVED, NON_RAM_UNMAPPED],
            testos: None,
            input: vec![],
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            slow: false,
            serial: false,
            timeout: None,
            wall: None,
        },
        Scenario {
            name: "unmapped",
            purpose: "une région de mémoire vive non projetée est transmise réservée",
            kernel_features: &[],
            // Plus grande région `Usable` de la carte finale donnée pour non
            // projetée par le chargeur : seule l'entrée de la décision
            // change, le déclassement et sa transmission sont les vrais.
            boot_features: &["selftest-unmapped"],
            kernel_image: KernelImage::Built,
            expects: vec![
                contains(&format!("silex {version}")),
                // La région rendue `Reserved` ne compte plus : moins que le
                // minimum du scénario `boot` (la moitié de la machine).
                Expect::UsableMib {
                    min: 1,
                    max: u64::from(MEMORY_MIB) / 2 - 1,
                },
                contains(UNMAPPED_RESERVED),
                contains("paging: lower half unmapped"),
                Expect::AtLeast {
                    text: ALIASES_CHECKED,
                    min: MIN_ALIAS_PAGES,
                },
                contains(NON_RAM_UNMAPPED),
                contains(USABLE_MAPPED),
                contains(BOOTIMG_LINE),
                contains(TIME_LINE),
                Expect::Frames {
                    min: MIN_FRAMES,
                    max: frames_of(MEMORY_MIB),
                },
                contains(DMA_NONE),
                contains(HEAP_OK),
                contains(DEVICES_MAP_INCOMPLETE),
                contains("init: all checks passed"),
            ],
            exit_code: Some(EXIT_SUCCESS),
            forbids_before_input: &[],
            forbids: vec![MENU_TITLE, DMA_LINE, "memory: map truncated"],
            testos: None,
            input: vec![],
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            slow: false,
            serial: false,
            timeout: None,
            wall: None,
        },
        Scenario {
            name: "outside-physmap",
            purpose: "une table du noyau hors de la projection physique est refusée, la mémoire rendue",
            kernel_features: &[],
            // Table racine du noyau donnée pour non couverte au contrôle
            // final : seule l'entrée du contrôle change, le refus et la
            // libération des pages sont les vrais.
            boot_features: &["selftest", "selftest-outside-physmap"],
            kernel_image: KernelImage::Built,
            expects: vec![
                contains(OUTSIDE_PHYSMAP_REFUSAL),
                contains("boot: freed"),
                contains(FIRMWARE_LOAD_FAILED),
            ],
            exit_code: None,
            forbids_before_input: &[],
            forbids: vec!["init: all checks passed", "boot: LEAKED", "boot: OVERFREED"],
            testos: None,
            input: vec![],
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            slow: false,
            serial: false,
            timeout: None,
            wall: None,
        },
        Scenario {
            name: "oom",
            purpose: "le noyau épuise ses trames : refus propre, tas qui renvoie nul, tout rendu",
            kernel_features: &["selftest-oom"],
            boot_features: &[],
            kernel_image: KernelImage::Built,
            expects: vec![
                contains(&format!("silex {version}")),
                Expect::Frames {
                    min: MIN_BOOT_FRAMES,
                    max: frames_of(MEMORY_MIB),
                },
                contains(HEAP_OK),
                // Toutes les trames libres, au moins le minimum du scénario
                // `boot` (moins les pages gardées par le tas).
                Expect::AtLeast {
                    text: "oom: ",
                    min: MIN_BOOT_FRAMES - 64,
                },
                contains("oom: all frames returned"),
                contains("init: all checks passed"),
            ],
            exit_code: Some(EXIT_SUCCESS),
            forbids_before_input: &[],
            forbids: vec![MENU_TITLE],
            testos: None,
            input: vec![],
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            slow: false,
            serial: false,
            timeout: None,
            wall: None,
        },
        Scenario {
            name: "quota-exhaust",
            purpose: "un processus épuise son quota en pages prises une à une, sans que l'allocateur ne manque avant",
            kernel_features: &["selftest-quota"],
            boot_features: &[],
            kernel_image: KernelImage::Built,
            expects: vec![
                contains(&format!("silex {version}")),
                Expect::Frames {
                    min: MIN_BOOT_FRAMES,
                    max: frames_of(MEMORY_MIB),
                },
                contains(HEAP_OK),
                contains(CAPS_OK),
                contains(COST_LINE),
                QUOTA_RESERVE_LINE,
                QUOTA_LINE,
                contains("init: all checks passed"),
            ],
            exit_code: Some(EXIT_SUCCESS),
            forbids_before_input: &[],
            forbids: vec![MENU_TITLE],
            testos: None,
            input: vec![],
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            slow: false,
            serial: false,
            timeout: None,
            wall: None,
        },
        Scenario {
            name: "heap-guard",
            purpose: "le tas refuse proprement au-delà de KERNEL_HEAP_MAX, trames libres à l'appui",
            kernel_features: &["selftest-heap-guard"],
            boot_features: &[],
            kernel_image: KernelImage::Built,
            expects: vec![
                contains(&format!("silex {version}")),
                contains(HEAP_OK),
                Expect::AtLeast {
                    text: "heap-guard: refused after ",
                    min: HEAP_GUARD_MIN_MIB,
                },
                contains("heap-guard: all pages returned"),
                contains("init: all checks passed"),
            ],
            exit_code: Some(EXIT_SUCCESS),
            forbids_before_input: &[],
            forbids: vec![MENU_TITLE],
            testos: None,
            input: vec![],
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            slow: false,
            serial: false,
            timeout: None,
            wall: None,
        },
        fault_scenario(
            "page-fault",
            "lire une adresse non projetée est une faute de page décrite, cr2 compris",
            &["selftest-page-fault"],
            vec![
                contains("page-fault: reading 0xffffffffd1000000"),
                Expect::EndsWith {
                    texts: vec!["panic: page fault at rip ".to_string()],
                    end: ", error 0x0 (not present, read, supervisor), cr2 0xffffffffd1000000"
                        .to_string(),
                },
            ],
        ),
        fault_scenario(
            "divide-error",
            "une division par zéro est une exception décrite",
            &["selftest-divide-error"],
            vec![
                contains("divide-error: dividing by zero"),
                contains("panic: divide error at rip 0x"),
            ],
        ),
        fault_scenario(
            "stack-overflow",
            "un débordement de la pile du noyau est une double faute décrite depuis sa pile de secours",
            &["selftest-stack-overflow"],
            vec![
                contains("stack-overflow: recursing"),
                Expect::AllOf(vec![
                    "panic: kernel stack overflow (cr2 0xffffffffbffef".to_string(),
                    "): double fault at rip 0x".to_string(),
                    ", error 0x0".to_string(),
                ]),
            ],
        ),
        fault_scenario(
            "interrupt-17",
            "une interruption matérielle sur un vecteur d'exception est décrite comme telle, sans lire le cadre",
            &["selftest-interrupt-17"],
            vec![
                contains("interrupt-17: sending"),
                contains("panic: unexpected interrupt (vector 17) on an exception vector"),
            ],
        ),
        fault_scenario(
            "early-vector-32",
            "le vecteur de la minuterie avant la prise en main de l'APIC est une interruption inattendue",
            &["selftest-early-vector-32"],
            vec![
                contains("early-vector-32: raising"),
                contains("panic: unexpected interrupt (vector 32) at rip 0x"),
            ],
        ),
        Scenario {
            name: "ioapic-unmasked",
            purpose: "une broche d'IOAPIC laissée active par le micrologiciel est trouvée et masquée",
            kernel_features: &["selftest-ioapic-unmasked"],
            boot_features: &[],
            kernel_image: KernelImage::Built,
            expects: vec![
                contains(HEAP_OK),
                contains(TRAPS_OK),
                contains("ioapic-unmasked: pin 23 unmasked"),
                contains(IOAPIC_ONE_UNMASKED),
                contains(CAPS_OK),
                contains("init: all checks passed"),
            ],
            exit_code: Some(EXIT_SUCCESS),
            forbids_before_input: &[],
            forbids: vec![IOAPIC_MASKED],
            testos: None,
            input: vec![],
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            slow: false,
            serial: false,
            timeout: None,
            wall: None,
        },
        Scenario {
            name: "no-x2apic",
            purpose: "processeur sans x2APIC : l'APIC local est pris en mode xAPIC, registres projetés",
            kernel_features: &[],
            boot_features: &[],
            kernel_image: KernelImage::Built,
            expects: vec![
                contains(HEAP_OK),
                contains(TRAPS_OK),
                TSC_LINE,
                contains(APIC_XAPIC),
                contains(TIMER_OK),
                contains("init: all checks passed"),
            ],
            exit_code: Some(EXIT_SUCCESS),
            forbids_before_input: &[],
            forbids: vec!["apic: x2apic"],
            testos: None,
            input: vec![],
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &["x2apic=off"],
            slow: false,
            serial: false,
            timeout: None,
            wall: None,
        },
        cpu_refusal("no-smap", &["smap=off"], "no SMAP", version),
        cpu_refusal("no-xsave", &["xsave=off"], "no XSAVE", version),
        Scenario {
            name: "invalid-init",
            purpose: "une image de démarrage valide dont init n'est pas un exécutable indépendant de la position est refusée",
            kernel_features: &[],
            boot_features: &[],
            kernel_image: KernelImage::InvalidInit,
            expects: vec![
                contains(&format!("silex {version}")),
                contains("panic: boot image: init: bad ELF magic"),
            ],
            exit_code: Some(EXIT_FAILURE),
            forbids_before_input: &[],
            forbids: vec![BOOTIMG_LINE, HEAP_OK],
            testos: None,
            input: vec![],
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            slow: false,
            serial: false,
            timeout: None,
            wall: None,
        },
        Scenario {
            name: "corrupt-boot-image",
            purpose: "une image de démarrage invalide est refusée par le noyau avant toute lecture d'init",
            kernel_features: &[],
            boot_features: &[],
            kernel_image: KernelImage::CorruptBootImage,
            expects: vec![
                contains(&format!("silex {version}")),
                contains("panic: boot image: bad boot image magic"),
            ],
            exit_code: Some(EXIT_FAILURE),
            forbids_before_input: &[],
            forbids: vec![BOOTIMG_LINE, HEAP_OK],
            testos: None,
            input: vec![],
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            slow: false,
            serial: false,
            timeout: None,
            wall: None,
        },
        bootimg_over("bootimg-over-bootinfo", "bootinfo", version),
        bootimg_over("bootimg-over-tables", "tables", version),
        kpti_scenario(
            "kpti-on",
            &["test-kpti-on"],
            &[],
            // Avec PCID sous KVM (`pcid, forced`) ; le modèle `max` de QEMU
            // sans KVM n'annonce pas PCID (`no pcid, forced`).
            "cpu: kpti on (",
            version,
        ),
        kpti_scenario(
            "kpti-nopcid",
            &["test-kpti-on"],
            &["pcid=off"],
            "cpu: kpti on (no pcid, forced)",
            version,
        ),
        kpti_scenario(
            "kpti-off",
            &["test-kpti-off"],
            &[],
            "cpu: kpti off (forced)",
            version,
        ),
        supervisor_fault_scenario(
            "smep",
            "le noyau appelle une page exécutable du processus d'init : SMEP la refuse, faute décrite",
            &["selftest-smep"],
            "smep: calling 0x",
            "(protection violation, instruction fetch, supervisor)",
            "smep: NOT ENFORCED",
        ),
        supervisor_fault_scenario(
            "smap",
            "le noyau lit une page du processus d'init hors d'usercopy : SMAP la refuse, faute décrite",
            &["selftest-smap"],
            "smap: reading 0x",
            "(protection violation, read, supervisor)",
            "smap: NOT ENFORCED",
        ),
        supervisor_fault_scenario(
            "exec-alias",
            "le noyau écrit par la projection physique dans une trame du texte d'init : alias en lecture seule, faute décrite",
            &["selftest-exec-alias"],
            "exec-alias: writing 0x",
            "(protection violation, write, supervisor)",
            "exec-alias: STILL WRITABLE",
        ),
        supervisor_fault_scenario(
            "seal-alias",
            "le noyau écrit par la projection physique dans une trame d'une mémoire anonyme scellée : alias en lecture seule, faute décrite",
            &["selftest-seal-alias"],
            "seal-alias: writing 0x",
            "(protection violation, write, supervisor)",
            "seal-alias: STILL WRITABLE",
        ),
        Scenario {
            name: "acpi-reserved",
            purpose: "tables ACPI hors de la projection physique (régions ACPI données pour réservées) : lues par la fenêtre temporaire du noyau",
            kernel_features: &[],
            boot_features: &["selftest-acpi-reserved"],
            kernel_image: KernelImage::Built,
            expects: vec![
                contains(TRAPS_OK),
                contains(APIC_X2APIC),
                contains(TIMER_OK),
                contains("init: all checks passed"),
            ],
            exit_code: Some(EXIT_SUCCESS),
            forbids_before_input: &[],
            forbids: vec!["acpi: "],
            testos: None,
            input: vec![],
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            slow: false,
            serial: false,
            timeout: None,
            wall: None,
        },
        Scenario {
            name: "tick-wall",
            purpose: "200 battements de la minuterie durent 2 s à l'horloge de l'hôte (base de temps juste, pas seulement cohérente avec le TSC)",
            kernel_features: &["selftest-tick-wall"],
            boot_features: &[],
            kernel_image: KernelImage::Built,
            expects: vec![
                TSC_LINE,
                contains(APIC_X2APIC),
                contains(TIMER_OK),
                contains(TICK_WALL_START),
                contains(&tick_wall_end()),
                contains("init: all checks passed"),
            ],
            exit_code: Some(EXIT_SUCCESS),
            forbids_before_input: &[],
            forbids: vec![],
            testos: None,
            input: vec![],
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            slow: false,
            serial: false,
            timeout: None,
            // Bornes asymétriques comme les écarts : un battement perdu ou
            // une ligne lue en retard par l'hôte n'allongent l'intervalle
            // que d'une fraction ; une base de temps fausse d'un facteur
            // 1,5 (ou d'un quart en trop vite) en sort.
            wall: Some(WallCheck {
                from: TICK_WALL_START,
                to: tick_wall_end(),
                min: TICK_WALL_EXPECTED * 4 / 5,
                max: TICK_WALL_EXPECTED * 3 / 2,
            }),
        },
        budget_scenario("budget", &["selftest-budget"], KPTI_LINE),
        budget_scenario(
            "budget-kpti",
            &["selftest-budget", "test-kpti-on"],
            "cpu: kpti on (",
        ),
        nmi_scenario("nmi-user", &["selftest-nmi"], KPTI_LINE),
        nmi_scenario(
            "nmi-user-kpti",
            &["selftest-nmi", "test-kpti-on"],
            "cpu: kpti on (",
        ),
        Scenario {
            cpu_flags: CLASSIC_MITIGATIONS,
            ..nmi_scenario("nmi-user-ibrs", &["selftest-nmi"], KPTI_LINE)
        },
        bench_scenario("bench", &["bench"], KPTI_LINE),
        bench_scenario("bench-kpti", &["bench", "test-kpti-on"], "cpu: kpti on ("),
        bench_scenario(
            "bench-flat",
            &["bench", "test-kpti-off"],
            "cpu: kpti off (forced)",
        ),
        budget_scenario(
            "budget-flat",
            &["selftest-budget", "test-kpti-off"],
            "cpu: kpti off (forced)",
        ),
        Scenario {
            name: "big-memory",
            purpose: "8 Gio de mémoire : métadonnées de l'allocateur de trames et projection physique à cette taille",
            kernel_features: &[],
            boot_features: &[],
            kernel_image: KernelImage::Built,
            expects: vec![
                contains(&format!("silex {version}")),
                Expect::UsableMib {
                    min: u64::from(BIG_MEMORY_MIN_USABLE_MIB),
                    max: u64::from(BIG_MEMORY_MIB),
                },
                contains("paging: lower half unmapped"),
                Expect::AtLeast {
                    text: ALIASES_CHECKED,
                    min: MIN_ALIAS_PAGES,
                },
                contains(NON_RAM_UNMAPPED),
                contains(USABLE_MAPPED),
                contains(BOOTIMG_LINE),
                contains(TIME_LINE),
                Expect::Frames {
                    min: BIG_MEMORY_MIN_FRAMES,
                    max: frames_of(BIG_MEMORY_MIB),
                },
                contains(DMA_LINE),
                contains(HEAP_OK),
                contains(TRAPS_OK),
                TSC_LINE,
                contains(APIC_X2APIC),
                contains(TIMER_OK),
                ECAM_DERIVABLE,
                contains(CAPS_OK),
                CPU_LINE,
                contains(KPTI_LINE),
                contains(SPEC_LINE),
                contains(ENTRY_OK),
                contains(INIT_ENTERED),
                contains(INIT_HELLO),
                contains("vm: 4096 MiB mapped, first and last page touched"),
                contains(ALL_PASSED),
            ],
            exit_code: Some(EXIT_SUCCESS),
            forbids_before_input: &[],
            forbids: vec![
                MENU_TITLE,
                DEVICES_NONE,
                "memory: map truncated",
                UNMAPPED_RESERVED,
            ],
            testos: None,
            input: vec![],
            max_count: &[],
            memory_mib: BIG_MEMORY_MIB,
            cpu_flags: &[],
            slow: false,
            serial: false,
            timeout: None,
            wall: None,
        },
        Scenario {
            name: "dist-boot",
            purpose: "l'ESP de cargo xtask dist (noyau sans appel de développement, init de distribution) démarre et finit au repos, sans échec",
            kernel_features: &[],
            boot_features: &[],
            kernel_image: KernelImage::Dist,
            expects: vec![
                contains(&format!("silex {version}")),
                contains(CAPS_OK),
                contains(ENTRY_OK),
                contains(INIT_ENTERED),
                contains(KERNEL_IDLE),
            ],
            // Jamais fini : QEMU est tué `GRACE` après le repos annoncé, et
            // rien ne doit suivre (`init` qui sortirait de son attente).
            exit_code: None,
            forbids_before_input: &[],
            forbids: vec![TEST_KERNEL_LINE, INIT_EXITED, "panic:", "FAILED", "init:"],
            testos: None,
            input: vec![],
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            slow: false,
            serial: false,
            timeout: None,
            wall: None,
        },
        Scenario {
            name: "dist-checks",
            purpose: "noyau de dist, init de dist fini en code 0 après ses vérifications : aucun repos annoncé pendant son attente à échéance",
            kernel_features: &[],
            boot_features: &[],
            kernel_image: KernelImage::DistChecks,
            expects: vec![
                contains(&format!("silex {version}")),
                contains(ENTRY_OK),
                contains(INIT_ENTERED),
            ],
            // Fin en code 0 : la machine s'arrête en succès. Le repos
            // annoncé pendant l'attente de 20 ms des vérifications (une
            // échéance inscrite) fait échouer le scénario.
            exit_code: Some(EXIT_SUCCESS),
            forbids_before_input: &[],
            forbids: vec![
                TEST_KERNEL_LINE,
                INIT_EXITED,
                KERNEL_IDLE,
                "panic:",
                "FAILED",
                "init:",
            ],
            testos: None,
            input: vec![],
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            slow: false,
            serial: false,
            timeout: None,
            wall: None,
        },
        Scenario {
            name: "watchdog",
            purpose: "le menu arrêté survit au chien de garde du micrologiciel (5 min)",
            kernel_features: &[],
            boot_features: &[],
            kernel_image: KernelImage::Built,
            expects: vec![
                contains(MENU_TITLE),
                contains(&TESTOS_ENTRY),
                contains("init: all checks passed"),
            ],
            exit_code: Some(EXIT_SUCCESS),
            forbids_before_input: &[],
            forbids: vec![testos::STARTED],
            testos: Some(TESTOS),
            input: stop_then_basalte_after_watchdog(),
            // Un seul démarrage du firmware ; le menu, et son seul
            // réaffichage complet à l'arrêt du compte à rebours.
            max_count: &[(FIRMWARE_BANNER, 1), (MENU_TITLE, 2)],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            slow: true,
            serial: false,
            timeout: Some(Duration::from_secs(
                WATCHDOG_WAIT.as_secs() + FIRMWARE_WATCHDOG.as_secs() / 4,
            )),
            wall: None,
        },
    ]
}

/// Constructions qu'exigent les scénarios `selected`, chacune une fois,
/// dans l'ordre (paquet, fonctionnalités) : le noyau de chaque scénario
/// (sauf une image `Garbage`, qui n'en a pas besoin), son chargeur, et
/// `basalte-testos` s'il en inscrit un. Une variante qu'aucun scénario choisi
/// n'emploie n'est pas construite.
pub fn variants(selected: &[Scenario]) -> Vec<Variant> {
    let mut variants: Vec<Variant> = Vec::new();
    for scenario in selected {
        match scenario.kernel_image {
            KernelImage::Garbage => {}
            KernelImage::Dist | KernelImage::DistChecks => {
                variants.push(Variant::new(Package::DistKernel, scenario.kernel_features));
            }
            _ => variants.push(Variant::new(Package::Kernel, scenario.kernel_features)),
        }
        variants.push(Variant::new(Package::Boot, scenario.boot_features));
        if let Some(testos) = scenario.testos {
            variants.push(Variant::new(Package::Testos, testos.features));
        }
    }
    variants.sort();
    variants.dedup();
    variants
}

/// Effacement de l'écran (séquence ANSI) que le terminal série d'OVMF
/// écrit quand la console est réinitialisée (`Reset` de la sortie texte).
const CLEAR_SCREEN: &str = "\x1b[2J";
/// Séquence ANSI que le terminal série d'OVMF écrit quand la console passe
/// au gris clair sur noir (attribut par défaut, `SetAttribute(0x07)`) :
/// attributs remis à zéro, texte gris clair, fond noir. OVMF ne l'écrit
/// que si l'attribut change.
const LIGHT_GRAY_ON_BLACK: &str = "\x1b[0m\x1b[37m\x1b[40m";

/// Bannière écrite par le firmware à chaque démarrage d'une entrée.
const FIRMWARE_BANNER: &str = "BdsDxe: starting";
/// Délai du chien de garde armé par le firmware avant de lancer une entrée.
const FIRMWARE_WATCHDOG: Duration = Duration::from_secs(FIRMWARE_WATCHDOG_SECS as u64);
/// Attente du scénario `watchdog`, menu arrêté : au-delà du chien de garde.
const WATCHDOG_WAIT: Duration = Duration::from_secs(330);

/// Début de la ligne du compte à rebours du menu, quelle que soit l'entrée
/// sélectionnée.
const COUNTDOWN: &str = COUNTDOWN_PREFIX;
/// Ligne du compte à rebours (sans fin de ligne) que le chargeur écrit
/// quand il reste `seconds` secondes à un menu neuf, Silex sélectionné :
/// rendue par `basalte_bootmenu::render_countdown`, la seule définition de ce
/// texte. Panique si le compte à rebours ne passe jamais par `seconds`.
fn countdown_line(seconds: u32) -> String {
    let mut menu = Menu::new(2, MENU_TIMEOUT_TICKS);
    while menu.seconds_left().is_some_and(|left| left > seconds) {
        let _ = menu.handle(Event::Tick);
    }
    assert_eq!(
        menu.seconds_left(),
        Some(seconds),
        "le compte à rebours ne passe pas par {seconds} s"
    );
    let mut line = String::new();
    render_countdown(&mut line, &menu).expect("écriture dans une String");
    line.trim_end().to_string()
}

/// Attente au-delà du compte à rebours du menu (3 s) : un menu qui l'aurait
/// relancé aurait déjà démarré Silex.
const PAST_COUNTDOWN: Duration = Duration::from_millis(MENU_TIMEOUT_TICKS as u64 * TICK_MS + 1000);

/// Autres systèmes inscrits par `register-many-entries` qui ne trouvent
/// pas de place dans le menu : `Boot0100` et `testos::EXTRA_IDS`, moins
/// les `MAX_OTHER_ENTRIES` proposés.
const MANY_NOT_SHOWN: usize =
    1 + (testos::EXTRA_IDS.end - testos::EXTRA_IDS.start) as usize - MAX_OTHER_ENTRIES;

/// Libellé que le menu donne à l'entrée `Boot<id>` sans description
/// (`basalte_bootmenu::entry_label`, la seule définition de ce texte).
fn unnamed_label(id: u16) -> String {
    let mut label = [0; 16];
    let len = entry_label(&[], id, &mut label);
    String::from_utf8_lossy(&label[..len]).into_owned()
}

/// Ligne de `basalte-testos` dans le menu (deuxième entrée), sans la marque
/// de sélection.
static TESTOS_ENTRY: LazyLock<String> = LazyLock::new(|| format!("2. {}", testos::DESCRIPTION));
/// Ligne de `basalte-testos` sélectionnée : le menu réaffiché après son
/// lancement, une fois les touches en attente jetées.
static TESTOS_SELECTED: LazyLock<String> = LazyLock::new(|| format!("> {}", *TESTOS_ENTRY));
/// Ligne du chargeur quand `basalte-testos` n'a pas pu être lancé.
static CANNOT_START_TESTOS: LazyLock<String> = LazyLock::new(|| testos_outcome(Launch::NotStarted));
/// Ligne du chargeur quand l'entrée `Silex on another volume` n'a pas pu
/// être lancée.
static CANNOT_START_ELSEWHERE: LazyLock<String> = LazyLock::new(|| {
    LaunchOutcome {
        launch: Launch::NotStarted,
        label: testos::SELF_ELSEWHERE,
    }
    .to_string()
});
/// Ligne `Silex on another volume` sélectionnée : le menu réaffiché après
/// son lancement manqué, une fois les touches en attente jetées.
static SELF_ELSEWHERE_SELECTED: LazyLock<String> =
    LazyLock::new(|| format!("> 3. {}", testos::SELF_ELSEWHERE));
/// Ligne du chargeur quand `basalte-testos` a rendu la main.
static TESTOS_RETURNED: LazyLock<String> = LazyLock::new(|| testos_outcome(Launch::Returned));

/// Ligne écrite par le chargeur après le lancement de `basalte-testos`
/// (`basalte_bootmenu::LaunchOutcome`, la seule définition de ce texte).
fn testos_outcome(launch: Launch) -> String {
    LaunchOutcome {
        launch,
        label: testos::DESCRIPTION,
    }
    .to_string()
}

/// Flèche bas (séquence VT100, que le terminal série du micrologiciel
/// traduit en touche « bas ») puis Entrée.
const ARROW_DOWN_THEN_ENTER: &str = "\x1b[B\r";

/// Scénario qui inscrit `basalte-testos` avec les fonctionnalités
/// `testos_features`, le choisit dans le menu (touche `2`) et attend la
/// ligne `started` puis le format de sa partition (MBR : le disque vvfat
/// de QEMU porte une table MBR) ; Silex ne démarre pas.
fn testos_started(
    name: &'static str,
    purpose: &'static str,
    testos_features: &'static [&'static str],
    started: &'static str,
) -> Scenario {
    Scenario {
        name,
        purpose,
        kernel_features: &[],
        boot_features: &[],
        kernel_image: KernelImage::Built,
        expects: vec![
            contains(MENU_TITLE),
            contains(&TESTOS_ENTRY),
            contains(started),
            contains(testos::ON_MBR_PARTITION),
        ],
        exit_code: Some(EXIT_SUCCESS),
        forbids_before_input: &[],
        forbids: vec!["init: all checks passed", testos::STARTED_MISSING],
        testos: Some(Testos {
            features: testos_features,
            on_esp: true,
        }),
        input: pick_testos(),
        max_count: &[],
        memory_mib: MEMORY_MIB,
        cpu_flags: &[],
        slow: false,
        serial: false,
        timeout: None,
        wall: None,
    }
}

/// Scénario de reconnexion : `basalte-testos`, inscrit avec
/// `testos_features` (dont `register-disconnect`), est lancé ; il
/// déconnecte les pilotes de son volume et rend la main ; relancé, il n'est
/// trouvé qu'après la connexion de tous les contrôleurs par le chargeur.
fn reconnect(
    name: &'static str,
    purpose: &'static str,
    testos_features: &'static [&'static str],
) -> Scenario {
    Scenario {
        name,
        purpose,
        kernel_features: &[],
        boot_features: &[],
        kernel_image: KernelImage::Built,
        expects: vec![
            contains(MENU_TITLE),
            contains(&TESTOS_ENTRY),
            // Premier lancement : testos déconnecte les pilotes de son
            // volume (plus de système de fichiers) et rend la main…
            contains(testos::STARTED_DISCONNECTED),
            contains(&TESTOS_RETURNED),
            // … relancé, il n'est trouvé qu'après la connexion de tous
            // les contrôleurs par le chargeur.
            contains(testos::STARTED_DISCONNECTED),
            contains(&TESTOS_RETURNED),
        ],
        // Le volume de Silex est de nouveau déconnecté : le menu attend,
        // QEMU est arrêté après les attentes.
        exit_code: None,
        forbids_before_input: &[],
        forbids: vec![CANNOT_START_TESTOS.as_str(), "testos: error"],
        testos: Some(Testos {
            features: testos_features,
            on_esp: true,
        }),
        input: vec![Input::on(MENU_TITLE, "2"), Input::on(&TESTOS_SELECTED, "2")],
        max_count: &[],
        memory_mib: MEMORY_MIB,
        cpu_flags: &[],
        slow: false,
        serial: false,
        timeout: None,
        wall: None,
    }
}

/// Choisit `Silex test OS` dans le menu.
fn pick_testos() -> Vec<Input> {
    vec![Input::on(MENU_TITLE, "2")]
}

/// Choisit `Silex test OS`, puis Silex une fois `after` affiché (échec ou
/// retour) et le compte à rebours, s'il avait repris, écoulé.
fn pick_testos_then_basalte_after(after: &'static str) -> Vec<Input> {
    vec![
        Input::on(MENU_TITLE, "2"),
        Input::on(after, "1").after_waiting(PAST_COUNTDOWN),
    ]
}

/// `2` puis `Entrée` frappés dès que le micrologiciel lance le chargeur,
/// avant que le menu n'apparaisse.
fn keys_before_the_menu() -> Vec<Input> {
    vec![Input::on(FIRMWARE_BANNER, "2\r")]
}

/// Une touche ignorée arrête le compte à rebours ; `1` (Silex) part après
/// l'échéance du chien de garde du firmware.
fn stop_then_basalte_after_watchdog() -> Vec<Input> {
    vec![
        Input::on(MENU_TITLE, "x"),
        Input::on("", "1").after_waiting(WATCHDOG_WAIT),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contains(s: &str) -> Expect {
        Expect::Contains(s.to_string())
    }

    #[test]
    fn every_scenario_has_a_unique_name_and_a_one_line_purpose() {
        let all = scenarios("1.2.3");
        for (i, s) in all.iter().enumerate() {
            assert!(!s.purpose.trim().is_empty(), "{}", s.name);
            assert!(!s.purpose.contains('\n'), "{}", s.name);
            assert!(
                all[..i].iter().all(|other| other.name != s.name),
                "{} en double",
                s.name
            );
        }
    }

    /// Ligne d'OVMF après le retour du chargeur avec `LOAD_ERROR`.
    const FAILED: &str = "BdsDxe: failed to start Boot0002 \"UEFI QEMU HARDDISK QM00001 \" \
                          from PciRoot(0x0)/Pci(0x1F,0x2)/Sata(0x0,0xFFFF,0x0): Load Error\n";

    #[test]
    fn frames_expectation_bounds_the_total_too() {
        let e = [Expect::Frames { min: 100, max: 200 }];
        assert!(check_output("frames: 150 free of 200\n", &e).is_ok());
        assert!(check_output("frames: 150 free of 201\n", &e).is_err());
        let err = check_output("rien\n", &e).unwrap_err();
        assert!(err.contains("m <= 200"), "{err}");
    }

    #[test]
    fn every_scenario_but_big_memory_runs_with_the_common_memory() {
        for s in scenarios("1.2.3") {
            let expected = if s.name == "big-memory" {
                8192
            } else {
                MEMORY_MIB
            };
            assert_eq!(s.memory_mib, expected, "{}", s.name);
        }
    }

    #[test]
    fn big_memory_expects_a_frame_count_of_8_gib_and_a_working_kernel() {
        let s = scenarios("1.2.3")
            .into_iter()
            .find(|s| s.name == "big-memory")
            .unwrap();
        const VERSION: &str = "1.2.3";
        assert_eq!(s.exit_code, Some(EXIT_SUCCESS));
        assert!(s.kernel_features.is_empty() && s.boot_features.is_empty());
        // Sortie relevée avec 8 Gio (KVM) : 8185 Mio utilisables,
        // 2 087 673 trames (métadonnées de l'allocateur déduites).
        let output = format!(
            "silex {VERSION}\nmemory: 8185 MiB usable\npaging: lower half unmapped\n\
             paging: physmap aliases checked (27 pages)\n{NON_RAM_UNMAPPED}\n\
             {USABLE_MAPPED}\nbootimg: 1 file, init 10256 bytes\ntime: utc 1796722784\nframes: 2087673 free of 2087673\ndma: 16 MiB at 0x1000000\nheap: ok\ntraps: ok\nioapic: 24 pins masked (1 IOAPIC, 0 found unmasked)\ntsc: 3687 MHz, measured\napic: x2apic, timer 100 Hz\ntimer: 10 ticks\ndevices: ECAM 0xe0000000-0xf0000000 derivable (1 range), 2 reserved firmware ranges refused\ncaps: ok\ncpu: smep smap umip, xsave 832 bytes\ncpu: kpti off (rdcl_no)\nspec: v2 eibrs, ibpb on, stale immune, ret ok, bhi hw, ssb exposed, its immune\nentry: ok\npcid: off\nuser: init entered at 120 ms\ninit: started\npcid: page removed while inactive unreadable after reload\nfault: faulty child killed alone, dead with vector 14 at its address\nsched: alternated 3 times\ntls: ok\nfpu: ok\nclock: utc 1796722784\nwait: deadline never early, waiters woken in order, thread ends notified\nidle: timer interrupts taken while the core rested\nfutex: 2 woken by one wake, refusals and deadline checked\nlazy: 640 pages mapped in one call, taken on demand, protected and unmapped in pieces\nbig: 600-page seal resumed on WouldBlock, its death served in bounded steps\nresched: a lower band woke init, which ran before the caller resumed\ntree: kill took the subtree, granted handles used, a self-kill never resumed\norphan: a computing grandchild killed its parent, its loaded state forgotten at its end\nreap: a killed child died while another computed alone\ncalls: handles duplicated, described, destroyed; memory derived; DMA address; endpoint tag; MSI message; each refused\nping: sending 1\npong: received 1, replying 2\nping: received 2\ntransfer: 4 handles moved, rights reduced\ndeath: server died holding 1 call (peer closed), 2 queued calls kept\ndestroy: 2 queued callers closed, 2 queued receivers refused\nmulti: 3 receivers served 30 calls\ntimeout: ok\npeer: closed ok\nfault: probe killed (page fault at 0x0)\nfault: probe killed (stack overflow at 0x503ffffff8)\nfault: probe killed (kernel read at 0xffffffff80000000, protection)\nfault: probe killed (invalid opcode with ac set), ac and non-canonical rsp spins interrupted\nvm: 4096 MiB mapped, first and last page touched\nabi: hostile arguments refused\ninit: all checks passed\npcid: 1 reloads after an inactive unmap, all flushed\nphysmap: 2 large pages split by seals, 2 kernel frames\n"
        );
        assert!(check_output(&output, &s.expects).is_ok());
        // La même sortie avec la mémoire des autres scénarios (256 Mio)
        // ne suffit pas : ni la mémoire utilisable, ni les trames.
        let small = output
            .replace("8185 MiB", "253 MiB")
            .replace("2087673 free of 2087673", "64000 free of 64000");
        assert!(check_output(&small, &s.expects).is_err());
        let few_frames = output.replace("2087673 free of 2087673", "64000 free of 64000");
        assert!(check_output(&few_frames, &s.expects).is_err());
        // Plus de trames que 8 Gio n'en contiennent : incohérent.
        let too_many = output.replace("2087673 free of 2087673", "2097153 free of 2097153");
        assert!(check_output(&too_many, &s.expects).is_err());
    }

    #[test]
    fn budget_scenario_bounds_the_cpu_time_and_the_waits_and_runs_alone() {
        let s = named("budget");
        assert!(s.serial);
        assert_eq!(s.kernel_features, ["selftest-budget"]);
        let line =
            |n: u64, k: u64| format!("budget: {n} ms of cpu in 1000 ms, throttled {k} times");
        assert!(BUDGET_LINE.matches(&line(200, 10)));
        assert!(BUDGET_LINE.matches(&line(150, 8)));
        assert!(BUDGET_LINE.matches(&line(260, 8)));
        for (n, k) in [(149, 10), (261, 10), (1000, 0), (200, 7), (20, 10)] {
            assert!(!BUDGET_LINE.matches(&line(n, k)), "{n} {k}");
        }
        assert!(!BUDGET_LINE.matches("budget: 200 ms of cpu in 999 ms, throttled 10 times"));
        assert!(!BUDGET_LINE.matches("budget: ms of cpu in 1000 ms, throttled 10 times"));
        assert!(BUDGET_LINE.describe().contains("150 <= n <= 260"));
    }

    #[test]
    fn frames_expectation_reads_the_free_and_total_counts() {
        let e = [Expect::Frames {
            min: 100,
            max: u64::MAX,
        }];
        assert!(check_output("frames: 150 free of 200\n", &e).is_ok());
        assert!(check_output("frames: 200 free of 200\n", &e).is_ok());
        assert!(check_output("frames: 99 free of 200\n", &e).is_err());
        // Plus de trames libres que de trames : incohérent.
        assert!(check_output("frames: 201 free of 200\n", &e).is_err());
        assert!(check_output("frames: 150 free\n", &e).is_err());
        assert!(check_output("frames: 150 free of x\n", &e).is_err());
        let err = check_output("rien\n", &e).unwrap_err();
        assert!(err.contains("frames: <n> free of <m>"), "{err}");
    }

    #[test]
    fn boot_scenario_requires_the_frame_count() {
        let boot = named("boot");
        let missing = BOOT_OUT.replace(
            "frames: 61000 free of 61000\ndma: 16 MiB at 0x1000000\nheap: ok\n",
            "",
        );
        let err = verdict(&boot, &missing, &RunEnd::Exited(EXIT_SUCCESS), &[]).unwrap_err();
        assert!(err.contains("frames:"), "{err}");
        // Moins de trames que la moitié de la machine : refusé.
        let few = BOOT_OUT.replace("61000 free of 61000", "100 free of 100");
        assert!(verdict(&boot, &few, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
    }

    #[test]
    fn boot_scenario_requires_the_caps_self_test_after_the_timer() {
        let boot = named("boot");
        let missing = BOOT_OUT.replace("caps: ok\n", "");
        let err = verdict(&boot, &missing, &RunEnd::Exited(EXIT_SUCCESS), &[]).unwrap_err();
        assert!(err.contains(CAPS_OK), "{err}");
        let early = missing.replace("timer: 10 ticks", "caps: ok\ntimer: 10 ticks");
        assert!(verdict(&boot, &early, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
    }

    #[test]
    fn boot_scenario_requires_the_ring_3_self_test_after_the_cpu_line() {
        for name in ["boot", "big-memory"] {
            let s = named(name);
            assert!(s.expects.contains(&contains(ENTRY_OK)), "{name}");
        }
        let boot = named("boot");
        let missing = BOOT_OUT.replace("entry: ok\n", "");
        let err = verdict(&boot, &missing, &RunEnd::Exited(EXIT_SUCCESS), &[]).unwrap_err();
        assert!(err.contains(ENTRY_OK), "{err}");
        let early = missing.replace("caps: ok\n", "entry: ok\ncaps: ok\n");
        assert!(verdict(&boot, &early, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
    }

    #[test]
    fn a_forbidden_text_names_the_line_that_carries_it() {
        let boot = named("boot");
        let out = BOOT_OUT.replace("tls: ok\n", "tls: FAILED\n");
        let err = verdict(&boot, &out, &RunEnd::Exited(EXIT_SUCCESS), &[]).unwrap_err();
        assert!(err.ends_with("(ligne « tls: FAILED »)"), "{err}");
    }

    #[test]
    fn boot_and_kpti_scenarios_require_init_to_run_after_the_ring_3_self_test() {
        for name in ["boot", "big-memory", "kpti-on", "kpti-nopcid", "kpti-off"] {
            let s = named(name);
            assert!(s.expects.contains(&contains(INIT_ENTERED)), "{name}");
            assert!(s.expects.contains(&contains(INIT_HELLO)), "{name}");
        }
        let boot = named("boot");
        for line in ["user: init entered at 120 ms\n", "init: started\n"] {
            let missing = BOOT_OUT.replace(line, "");
            assert!(verdict(&boot, &missing, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
        }
        let early = BOOT_OUT
            .replace("init: started\n", "")
            .replace("caps: ok\n", "caps: ok\ninit: started\n");
        assert!(verdict(&boot, &early, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
    }

    #[test]
    fn boot_scenario_requires_the_dma_arena_line_after_the_frames() {
        let boot = named("boot");
        let missing = BOOT_OUT.replace("dma: 16 MiB at 0x1000000\n", "");
        let err = verdict(&boot, &missing, &RunEnd::Exited(EXIT_SUCCESS), &[]).unwrap_err();
        assert!(err.contains(DMA_LINE), "{err}");
        let early = missing.replace("frames:", "dma: 16 MiB at 0x1000000\nframes:");
        assert!(verdict(&boot, &early, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
        // Sans arène, `boot` échoue ; les cartes réduites l'exigent absente.
        let none = BOOT_OUT.replace("dma: 16 MiB at 0x1000000", DMA_NONE);
        assert!(verdict(&boot, &none, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
        for name in ["truncate", "unmapped"] {
            let s = named(name);
            assert!(s.expects.contains(&contains(DMA_NONE)), "{name}");
            assert!(s.forbids.contains(&DMA_LINE), "{name}");
            assert!(
                s.expects.contains(&contains(DEVICES_MAP_INCOMPLETE)),
                "{name}"
            );
        }
        // Une machine complète a sa racine des périphériques.
        for name in ["boot", "big-memory"] {
            assert!(named(name).forbids.contains(&DEVICES_NONE), "{name}");
        }
        // À 8 Gio aussi : l'arène, puis l'autotest des objets et des comptes.
        let big = named("big-memory");
        assert!(big.expects.contains(&contains(DMA_LINE)));
        assert!(big.expects.contains(&contains(CAPS_OK)));
    }

    #[test]
    fn boot_scenario_requires_the_heap_self_test() {
        let boot = named("boot");
        assert!(verdict(&boot, BOOT_OUT, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_ok());
        let missing = BOOT_OUT.replace("heap: ok\n", "");
        let err = verdict(&boot, &missing, &RunEnd::Exited(EXIT_SUCCESS), &[]).unwrap_err();
        assert!(err.contains("heap: ok"), "{err}");
        // Avant la ligne des trames : hors d'ordre.
        let early = missing.replace("frames:", "heap: ok\nframes:");
        assert!(verdict(&boot, &early, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
        for name in ["truncate", "unmapped"] {
            let s = named(name);
            assert!(s.expects.contains(&contains(HEAP_OK)), "{name}");
        }
    }

    #[test]
    fn quota_exhaust_scenario_needs_a_plausible_count_and_intact_frames() {
        let s = named("quota-exhaust");
        assert_eq!(s.kernel_features, ["selftest-quota"]);
        let line = |n: u64, end: &str| format!("quota: exhausted at {n}{end}\n");
        let cost = "cost: object 20 ns, lookup 2 ns, destroy 3 ns per handle\n";
        let reserve = |n: u64| format!("quota: kernel reserve {n} frames kept\n");
        let kept = reserve(QUOTA_MIN_RESERVE);
        let out = |l: &str| {
            BOOT_OUT.replace(
                "caps: ok\n",
                &format!("caps: ok\n{cost}{}{l}", reserve(QUOTA_MIN_RESERVE)),
            )
        };
        let ok = out(&line(QUOTA_MIN_PAGES, " pages, frames intact"));
        assert!(verdict(&s, &ok, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_ok());
        // Réserve trop petite (mise à 0 dans le noyau), ou ligne absente.
        let small = ok.replace(&kept, &reserve(QUOTA_MIN_RESERVE - 1));
        assert!(verdict(&s, &small, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
        let zero = ok.replace(&kept, &reserve(0));
        assert!(verdict(&s, &zero, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
        let none = ok.replace(&kept, "");
        assert!(verdict(&s, &none, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
        // Trop tôt (l'allocateur a manqué avant le quota) : refusé.
        let early = out(&line(QUOTA_MIN_PAGES - 1, " pages, frames intact"));
        assert!(verdict(&s, &early, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
        // Trames non revenues : la ligne ne finit pas comme attendu.
        let lost = out(&line(QUOTA_MIN_PAGES, " pages, 3 frames lost"));
        assert!(verdict(&s, &lost, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
        // Ligne absente, ou mesures absentes : refusé.
        assert!(verdict(&s, BOOT_OUT, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
        let blind = ok.replace(cost, "");
        assert!(verdict(&s, &blind, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
    }

    #[test]
    fn costs_are_bounded_under_kvm_and_only_reported_without_it() {
        let s = named("quota-exhaust");
        let out = |c: &str, l: &str, d: &str| {
            format!("caps: ok\ncost: object {c} ns, lookup {l} ns, destroy {d} ns per handle\n")
        };
        assert!(check_costs(&s, &out("20", "2", "3"), true).is_ok());
        assert!(check_costs(&s, &out("60", "20", "30"), true).is_ok());
        for bad in [
            out("61", "2", "3"),
            out("20", "21", "3"),
            out("20", "2", "31"),
        ] {
            assert!(check_costs(&s, &bad, true).is_err(), "{bad}");
        }
        assert!(check_costs(&s, &out("x", "2", "3"), true).is_err());
        assert!(check_costs(&s, "caps: ok\n", true).is_err());
        // Sans KVM : rapportées seulement.
        assert!(check_costs(&s, &out("5000", "90", "400"), false).is_ok());
        // Un scénario sans ligne de coûts n'est pas concerné.
        assert!(check_costs(&named("boot"), "caps: ok\n", true).is_ok());
    }

    #[test]
    fn oom_scenario_exhausts_the_frames_then_gets_them_back() {
        let s = named("oom");
        assert_eq!(s.kernel_features, ["selftest-oom"]);
        assert_eq!(s.exit_code, Some(EXIT_SUCCESS));
        let out = BOOT_OUT.replace(
            "heap: ok\n",
            "heap: ok\noom: 61000 frames allocated, then refused\noom: all frames returned\n",
        );
        assert!(verdict(&s, &out, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_ok());
        // Le refus seul ne suffit pas : tout doit revenir.
        let kept = out.replace("oom: all frames returned\n", "");
        assert!(verdict(&s, &kept, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
        // Un épuisement trop tôt (trames perdues) : refusé.
        let early = out.replace("61000 frames", "12 frames");
        assert!(verdict(&s, &early, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
        // Une panique d'allocation n'est pas un refus propre.
        let panicked = out.replace(
            "oom: all frames returned\n",
            "panic: memory allocation of 8192 bytes failed\n",
        );
        assert!(verdict(&s, &panicked, &RunEnd::Exited(EXIT_FAILURE), &[]).is_err());
    }

    #[test]
    fn heap_guard_scenario_hits_the_heap_limit_with_frames_left() {
        let s = named("heap-guard");
        assert_eq!(s.kernel_features, ["selftest-heap-guard"]);
        assert_eq!(s.exit_code, Some(EXIT_SUCCESS));
        let out = BOOT_OUT.replace(
            "heap: ok\n",
            "heap: ok\nheap-guard: refused after 15 MiB, 59000 frames still free\n\
             heap-guard: all pages returned\n",
        );
        assert!(verdict(&s, &out, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_ok());
        // Refus bien avant la borne de 16 Mio : ce n'est pas la borne.
        let early = out.replace("after 15 MiB", "after 3 MiB");
        assert!(verdict(&s, &early, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
        let kept = out.replace("heap-guard: all pages returned\n", "");
        assert!(verdict(&s, &kept, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
    }

    #[test]
    fn check_output_requires_order() {
        let e = [contains("a"), contains("b")];
        assert!(check_output("a\nb\n", &e).is_ok());
        assert!(check_output("b\na\n", &e).is_err());
    }

    #[test]
    fn check_output_names_the_missing_expectation() {
        let err = check_output("a\n", &[contains("a"), contains("introuvable")]).unwrap_err();
        assert!(err.contains("introuvable"), "{err}");
    }

    #[test]
    fn usable_mib_checks_bounds() {
        let e = [Expect::UsableMib { min: 128, max: 256 }];
        assert!(check_output("memory: 240 MiB usable\n", &e).is_ok());
        assert!(check_output("memory: 64 MiB usable\n", &e).is_err());
        assert!(check_output("memory: 300 MiB usable\n", &e).is_err());
        assert!(check_output("rien\n", &e).is_err());
    }

    #[test]
    fn unexpected_panic_fails() {
        let boot = &scenarios("0.1.0")[0];
        let out = "silex 0.1.0\npanic: x\n";
        assert!(has_unexpected_panic(out, &boot.expects));
        assert!(verdict(boot, out, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
    }

    #[test]
    fn expected_panic_is_not_unexpected() {
        let panic = scenarios("0.1.0")
            .into_iter()
            .find(|s| s.name == "panic")
            .unwrap();
        assert!(!has_unexpected_panic("panic: selftest\n", &panic.expects));
    }

    /// Les nombres de scénarios et de variantes écrits dans le README et le
    /// guide de l'administrateur viennent d'une seule source, `scenarios()`
    /// (27 constructions littérales, 5 par `fault_scenario`, 4 par
    /// `testos_started`, 3 par `reconnect` : 39 en tout dont 1 lent) :
    /// un scénario ajouté sans mettre les documents à jour fait échouer ce
    /// test.
    #[test]
    fn documented_counts_come_from_the_suite() {
        let all = scenarios("0.0.0");
        let normal: Vec<Scenario> = all.iter().filter(|s| !s.slow).cloned().collect();
        let (n, total) = (normal.len(), all.len());
        let slow = total - n;
        let v = variants(&normal).len();
        let readme = include_str!("../../README.md");
        let admin = include_str!("../../docs/manual/admin.html");
        for (doc, text) in [
            (readme, format!("{n} scénarios QEMU")),
            (admin, format!("{n} scénarios, 32 à la fois au plus\n")),
            (admin, format!("{v} variantes compilées (")),
            (
                admin,
                format!("<samp>{v} variantes compilées</samp> pour toute la suite"),
            ),
            (
                admin,
                format!(
                    "<samp>{total} scénarios, 32 à la fois au plus, et {slow} lent à côté</samp>"
                ),
            ),
            (admin, format!("les {} autres scénarios passent", total - 1)),
        ] {
            assert!(doc.contains(&text), "« {text} » absent");
        }
    }

    #[test]
    fn scenarios_embed_the_version() {
        let s = scenarios("9.9.9");
        assert!(matches!(&s[0].expects[0], Expect::Contains(t) if t == TEST_KERNEL_LINE));
        assert!(matches!(&s[0].expects[1], Expect::Contains(t) if t == "silex 9.9.9"));
    }

    #[test]
    fn verdict_requires_the_expected_exit_code() {
        let boot = &scenarios("1.2.3")[0];
        let out = "boot: test kernel\nsilex 1.2.3\nmemory: 200 MiB usable\npaging: lower half unmapped\npaging: physmap aliases checked (21 pages)\npaging: physmap excludes non-RAM (0xa0000 unmapped)\npaging: usable regions mapped\nbootimg: 1 file, init 10256 bytes\ntime: utc 1796722784\nframes: 61000 free of 61000\ndma: 16 MiB at 0x1000000\nheap: ok\ntraps: ok\nioapic: 24 pins masked (1 IOAPIC, 0 found unmasked)\ntsc: 3687 MHz, measured\napic: x2apic, timer 100 Hz\ntimer: 10 ticks\ndevices: ECAM 0xe0000000-0xf0000000 derivable (1 range), 2 reserved firmware ranges refused\ncaps: ok\ncpu: smep smap umip, xsave 832 bytes\ncpu: kpti off (rdcl_no)\nspec: v2 eibrs, ibpb on, stale immune, ret ok, bhi hw, ssb exposed, its immune\nentry: ok\npcid: off\nuser: init entered at 120 ms\ninit: started\npcid: page removed while inactive unreadable after reload\nfault: faulty child killed alone, dead with vector 14 at its address\nsched: alternated 3 times\ntls: ok\nfpu: ok\nclock: utc 1796722784\nwait: deadline never early, waiters woken in order, thread ends notified\nidle: timer interrupts taken while the core rested\nfutex: 2 woken by one wake, refusals and deadline checked\nlazy: 640 pages mapped in one call, taken on demand, protected and unmapped in pieces\nbig: 600-page seal resumed on WouldBlock, its death served in bounded steps\nresched: a lower band woke init, which ran before the caller resumed\ntree: kill took the subtree, granted handles used, a self-kill never resumed\norphan: a computing grandchild killed its parent, its loaded state forgotten at its end\nreap: a killed child died while another computed alone\ncalls: handles duplicated, described, destroyed; memory derived; DMA address; endpoint tag; MSI message; each refused\nping: sending 1\npong: received 1, replying 2\nping: received 2\ntransfer: 4 handles moved, rights reduced\ndeath: server died holding 1 call (peer closed), 2 queued calls kept\ndestroy: 2 queued callers closed, 2 queued receivers refused\nmulti: 3 receivers served 30 calls\ntimeout: ok\npeer: closed ok\nfault: probe killed (page fault at 0x0)\nfault: probe killed (stack overflow at 0x503ffffff8)\nfault: probe killed (kernel read at 0xffffffff80000000, protection)\nfault: probe killed (invalid opcode with ac set), ac and non-canonical rsp spins interrupted\nvm: 100 MiB mapped, first and last page touched\nabi: hostile arguments refused\ninit: all checks passed\npcid: 1 reloads after an inactive unmap, all flushed\nphysmap: 2 large pages split by seals, 2 kernel frames\n";
        assert!(verdict(boot, out, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_ok());
        assert!(verdict(boot, out, &RunEnd::Exited(EXIT_FAILURE), &[]).is_err());
        assert!(verdict(boot, out, &RunEnd::TimedOut, &[]).is_err());
    }

    fn named(name: &str) -> Scenario {
        scenarios("1.2.3")
            .into_iter()
            .find(|s| s.name == name)
            .unwrap()
    }

    /// L'archive `dist` ne doit jamais démarrer en échec : son `init` de
    /// test (`init exited`), une marque de noyau de test, une ligne d'`init`
    /// ou une panique font échouer `dist-boot` ; le repos annoncé le fait
    /// réussir.
    #[test]
    fn dist_boot_runs_the_dist_kernel_and_ends_resting() {
        let s = named("dist-boot");
        assert_eq!(s.kernel_image, KernelImage::Dist);
        assert!(s.kernel_features.is_empty() && s.boot_features.is_empty());
        assert!(
            variants(std::slice::from_ref(&s)).contains(&Variant::new(Package::DistKernel, &[]))
        );
        assert!(!variants(std::slice::from_ref(&s)).contains(&Variant::new(Package::Kernel, &[])));
        let ok = "silex 1.2.3\ncaps: ok\nentry: ok\nuser: init entered at 80 ms\n\
                  kernel: idle, every thread waiting without deadline\n";
        assert!(verdict(&s, ok, &RunEnd::Matched, &[]).is_ok());
        let test_init = "silex 1.2.3\ncaps: ok\nentry: ok\nuser: init entered at 80 ms\n\
                         kernel: init exited (code 0xffffff01)\n";
        assert!(verdict(&s, test_init, &RunEnd::Exited(EXIT_FAILURE), &[]).is_err());
        for bad in [
            "boot: test kernel\n",
            "init: started\n",
            "panic: x\n",
            "kernel: init exited (code 0xd1570005)\n",
        ] {
            let out = format!("{bad}{ok}");
            assert!(verdict(&s, &out, &RunEnd::Matched, &[]).is_err(), "{bad}");
        }
        // Sans le repos annoncé : échec.
        let unfinished = "silex 1.2.3\ncaps: ok\nentry: ok\nuser: init entered at 80 ms\n";
        assert!(verdict(&s, unfinished, &RunEnd::TimedOut, &[]).is_err());
    }

    /// `dist-checks` : noyau de `dist`, `init` de `dist` fini en code 0 après
    /// ses vérifications ; le repos annoncé pendant l'attente à échéance
    /// des vérifications le fait échouer (la ligne ne vient qu'une fois :
    /// `dist-boot` ne peut pas voir qu'elle est venue trop tôt).
    #[test]
    fn dist_checks_ends_in_success_without_announcing_rest() {
        let s = named("dist-checks");
        assert_eq!(s.kernel_image, KernelImage::DistChecks);
        assert_eq!(
            variants(std::slice::from_ref(&s)),
            variants(std::slice::from_ref(&named("dist-boot")))
        );
        let ok = "silex 1.2.3\ncaps: ok\nentry: ok\nuser: init entered at 80 ms\n";
        assert!(verdict(&s, ok, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_ok());
        let early = format!("{ok}kernel: idle, every thread waiting without deadline\n");
        assert!(verdict(&s, &early, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
        let failed = format!("{ok}kernel: init exited (code 0xd1570005)\n");
        assert!(verdict(&s, &failed, &RunEnd::Exited(EXIT_FAILURE), &[]).is_err());
    }

    #[test]
    fn all_of_needs_every_text_on_one_line() {
        let e = [Expect::AllOf(vec!["a".to_string(), "b".to_string()])];
        assert!(check_output("x a b y\n", &e).is_ok());
        assert!(check_output("a\nb\n", &e).is_err());
        assert!(
            check_output("a\n", &e)
                .unwrap_err()
                .contains("« a » et « b »")
        );
    }

    #[test]
    fn many_entries_scenario_expects_the_skipped_and_the_hidden_entries() {
        let s = named("many-entries");
        assert_eq!(
            s.testos,
            Some(Testos {
                features: &["register-many-entries"],
                on_esp: true
            })
        );
        assert_eq!(MANY_NOT_SHOWN, 2);
        assert_eq!(unnamed_label(0x0103), "Boot0103");
        let menu = "boot: entry Boot010C skipped (too large)\nSilex boot menu\n\
                    > 1. Silex 1.2.3\n  2. Silex test OS\n  3. Boot0103\n\
                    \x20 9. Silex test OS extra\nboot: 2 more entries not shown\n\
                    Booting 1 in 3 s - press a number\n";
        let out = format!("{menu}init: all checks passed\n");
        let ok = RunEnd::Exited(EXIT_SUCCESS);
        assert!(verdict(&s, &out, &ok, &[]).is_ok());
        for missing in [
            "boot: entry Boot010C skipped (too large)\n",
            "boot: 2 more entries not shown\n",
            "  3. Boot0103\n",
        ] {
            assert!(verdict(&s, &out.replace(missing, ""), &ok, &[]).is_err());
        }
        let shown = out.replace("Boot0103", "Silex too large");
        assert!(verdict(&s, &shown, &ok, &[]).is_err());
    }

    #[test]
    fn early_keys_scenario_sends_keys_before_the_menu_and_expects_the_full_countdown() {
        let s = named("early-keys");
        assert_eq!(s.testos, Some(TESTOS));
        assert_eq!(s.input.len(), 1);
        assert_eq!(s.input[0].trigger, FIRMWARE_BANNER);
        assert!(!MENU_TITLE.contains(FIRMWARE_BANNER));
        let out = "BdsDxe: starting Boot0002\nSilex boot menu\n  2. Silex test OS\n\
                   Booting 1 in 3 s - press a number\nBooting 1 in 2 s - press a number\n\
                   Booting 1 in 1 s - press a number\ninit: all checks passed\n";
        assert!(verdict(&s, out, &RunEnd::Exited(EXIT_SUCCESS), &[0]).is_ok());
        let launched = "BdsDxe: starting Boot0002\nSilex boot menu\n  2. Silex test OS\n\
                        testos: started (options ok)\n";
        assert!(verdict(&s, launched, &RunEnd::Exited(EXIT_SUCCESS), &[0]).is_err());
    }

    fn variant(package: Package, features: &[&'static str]) -> Variant {
        Variant::new(package, features)
    }

    #[test]
    fn a_variant_is_a_package_and_its_sorted_features_without_duplicates() {
        assert_eq!(
            variant(
                Package::Boot,
                &["selftest-outside-physmap", "selftest", "selftest"]
            ),
            Variant {
                package: Package::Boot,
                features: vec!["selftest", "selftest-outside-physmap"],
            }
        );
    }

    #[test]
    fn the_boot_scenario_needs_the_plain_loader_and_kernel_only() {
        assert_eq!(
            variants(&[named("boot")]),
            [variant(Package::Kernel, &[]), variant(Package::Boot, &[])]
        );
    }

    #[test]
    fn each_scenario_adds_the_variants_it_uses_once() {
        let selected = [
            named("boot"),
            named("panic"),
            named("lowhalf-segment"),
            named("outside-physmap"),
            named("chainload"),
            named("chainload-fail"),
            named("reconnect-file-only"),
        ];
        assert_eq!(
            variants(&selected),
            [
                variant(Package::Kernel, &[]),
                variant(Package::Kernel, &["selftest-panic"]),
                variant(Package::Boot, &[]),
                variant(Package::Boot, &["selftest"]),
                variant(Package::Boot, &["selftest", "selftest-outside-physmap"]),
                // `chainload` et `chainload-fail` : le même testos.
                variant(Package::Testos, &[]),
                variant(
                    Package::Testos,
                    &["register-disconnect", "register-file-only"]
                ),
            ]
        );
    }

    #[test]
    fn a_garbage_kernel_needs_no_kernel_build() {
        assert_eq!(
            variants(&[named("corrupt-kernel")]),
            [variant(Package::Boot, &[])]
        );
    }

    #[test]
    fn a_variant_no_selected_scenario_uses_is_not_built() {
        assert!(variants(&[]).is_empty());
        let only_la57 = variants(&[named("la57")]);
        assert_eq!(
            only_la57,
            [
                variant(Package::Kernel, &[]),
                variant(Package::Boot, &["selftest-la57"])
            ]
        );
    }

    #[test]
    fn the_whole_suite_builds_each_distinct_variant_once() {
        let all = variants(&scenarios("1.2.3"));
        let count = |package| all.iter().filter(|v| v.package == package).count();
        assert_eq!(count(Package::Kernel), 27);
        assert_eq!(count(Package::Boot), 11);
        assert_eq!(count(Package::Testos), 11);
    }

    #[test]
    fn scenarios_are_the_known_ones() {
        let names: Vec<_> = scenarios("1.2.3").iter().map(|s| s.name).collect();
        assert_eq!(
            names,
            [
                "boot",
                "panic",
                "corrupt-kernel",
                "menu-default",
                "chainload",
                "arrows",
                "full-path",
                "file-only",
                "no-options",
                "lowhalf",
                "lowhalf-segment",
                "wx-segment",
                "la57",
                "no-nx",
                "chainload-fail",
                "returns",
                "reconnect",
                "reconnect-file-only",
                "reconnect-full-path",
                "large-bootorder",
                "self-entries",
                "many-entries",
                "early-keys",
                "truncate",
                "unmapped",
                "outside-physmap",
                "oom",
                "quota-exhaust",
                "heap-guard",
                "page-fault",
                "divide-error",
                "stack-overflow",
                "interrupt-17",
                "early-vector-32",
                "ioapic-unmasked",
                "no-x2apic",
                "no-smap",
                "no-xsave",
                "invalid-init",
                "corrupt-boot-image",
                "bootimg-over-bootinfo",
                "bootimg-over-tables",
                "kpti-on",
                "kpti-nopcid",
                "kpti-off",
                "smep",
                "smap",
                "exec-alias",
                "seal-alias",
                "acpi-reserved",
                "tick-wall",
                "budget",
                "budget-kpti",
                "nmi-user",
                "nmi-user-kpti",
                "nmi-user-ibrs",
                "spec-ibrs",
                "spec-ibrs-hw",
                "bench",
                "bench-kpti",
                "bench-flat",
                "budget-flat",
                "big-memory",
                "dist-boot",
                "dist-checks",
                "watchdog"
            ]
        );
    }

    #[test]
    fn only_the_watchdog_scenario_is_slow_and_has_its_own_timeout() {
        for s in scenarios("1.2.3") {
            assert_eq!(s.slow, s.name == "watchdog", "{}", s.name);
            assert_eq!(s.timeout.is_some(), s.slow, "{}", s.name);
        }
    }

    #[test]
    fn watchdog_scenario_waits_past_the_firmware_watchdog_before_booting() {
        let s = named("watchdog");
        assert_eq!(s.testos, Some(TESTOS));
        let [stop, boot] = s.input.as_slice() else {
            panic!("deux envois attendus : {:?}", s.input)
        };
        assert_eq!(*stop, Input::on(MENU_TITLE, "x"));
        assert_eq!((boot.trigger, boot.text), ("", "1"));
        // Le chien de garde du firmware est de 5 minutes.
        assert!(boot.wait >= Duration::from_secs(330));
        assert!(s.timeout.unwrap() > boot.wait + Duration::from_secs(60));
        let out = "BdsDxe: starting Boot0002\nSilex boot menu\n  2. Silex test OS\n\
                   Silex boot menu\ninit: all checks passed\n";
        assert!(verdict(&s, out, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_ok());
        // Réinitialisation pendant l'attente : QEMU (`-no-reboot`) s'arrête.
        let reset = "BdsDxe: starting Boot0002\nSilex boot menu\n  2. Silex test OS\n";
        assert!(verdict(&s, reset, &RunEnd::Exited(0), &[]).is_err());
        // Redémarrage complet : nouvelle bannière du firmware, nouveau menu.
        let rebooted =
            format!("{out}BdsDxe: starting Boot0002\nSilex boot menu\ninit: all checks passed\n");
        let err = verdict(&s, &rebooted, &RunEnd::Exited(EXIT_SUCCESS), &[]).unwrap_err();
        assert!(err.contains("BdsDxe: starting"), "{err}");
    }

    #[test]
    fn bench_lines_need_measures_within_their_bounds() {
        let line = |c: u64, t: u64, p: u64| {
            format!("bench: null call {c} ns, thread switch {t} ns, process switch {p} ns")
        };
        assert!(BENCH_LINE.matches(&line(93, 348, 609)));
        assert!(BENCH_LINE.matches(&line(BENCH_MAX_CALL_NS, 1, BENCH_MAX_SWITCH_NS)));
        for (c, t, p) in [(0, 348, 609), (93, 0, 609), (93, 348, 0), (100_001, 1, 1)] {
            assert!(!BENCH_LINE.matches(&line(c, t, p)), "{c} {t} {p}");
        }
        assert!(!BENCH_LINE.matches(&line(1, 1, BENCH_MAX_SWITCH_NS + 1)));
        // Sous KVM : la cible de la conception (appel nul sous 1 µs,
        // changements sous 2 et 3 µs), bornes comprises exclues.
        for name in ["bench", "bench-kpti", "bench-flat"] {
            let s = named(name);
            let at = |ms: u64| format!("user: init entered at {ms} ms\ninit: started\n");
            let out = |c, t, p| format!("{}{}\n", at(55), line(c, t, p));
            assert!(check_bench(&s, &out(999, 1_999, 2_999), true).is_ok());
            for (c, t, p) in [(1_000, 1, 1), (1, 2_000, 1), (1, 1, 3_000)] {
                assert!(check_bench(&s, &out(c, t, p), true).is_err(), "{c} {t} {p}");
            }
            assert!(check_bench(&s, &at(55), true).is_err());
            // Démarrage sous 100 ms jusqu'au premier processus, sous KVM.
            let slow = |ms| format!("{}{}\n", at(ms), line(93, 348, 609));
            assert!(check_bench(&s, &slow(99), true).is_ok());
            let err = check_bench(&s, &slow(100), true).unwrap_err();
            assert!(err.contains("100 ms jusqu'au premier processus"), "{err}");
            assert!(check_bench(&s, &format!("{}\n", line(93, 348, 609)), true).is_err());
            assert!(
                check_bench(&s, &slow(144), false).is_ok(),
                "sans KVM : pas une cible"
            );
            // Sans KVM : bornes larges seulement.
            assert!(check_bench(&s, &out(50_000, 500_000, 900_000), false).is_ok());
        }
        // Un scénario sans ligne de mesures n'est pas concerné.
        assert!(check_bench(&named("boot"), "caps: ok\n", true).is_ok());
        let cost = "spec: cost ibpb absent, verw absent, cr3 61 ns, ibrs absent";
        assert!(SPEC_COST_LINE.matches(cost));
        assert!(
            !SPEC_COST_LINE.matches("spec: cost ibpb absent, verw absent, cr3 0 ns, ibrs absent")
        );
    }

    #[test]
    fn the_kernel_read_probe_must_fault_as_the_kpti_mode_requires() {
        let out = |mode: &str, how: &str| format!("cpu: kpti {mode}\n{KERNEL_PROBE}{how}\n");
        assert_eq!(
            kernel_probe_mismatch(&out("on (pcid)", "not present)")),
            None
        );
        assert_eq!(
            kernel_probe_mismatch(&out("off (forced)", "protection)")),
            None
        );
        assert!(kernel_probe_mismatch(&out("on (forced, pcid)", "protection)")).is_some());
        assert!(kernel_probe_mismatch(&out("off (rdcl_no)", "not present)")).is_some());
        assert!(kernel_probe_mismatch(&format!("{KERNEL_PROBE}protection)\n")).is_some());
        assert_eq!(kernel_probe_mismatch("cpu: kpti on (pcid)\n"), None);
        // Le verdict d'un scénario l'applique.
        let s = named("kpti-on");
        let ok = "x\n".repeat(3);
        let err = verdict(
            &s,
            &format!("{ok}{}", out("on (forced)", "protection)")),
            &RunEnd::Exited(EXIT_SUCCESS),
            &[],
        );
        assert!(err.is_err());
    }

    #[test]
    fn max_count_limits_how_often_a_text_appears() {
        let mut s = named("boot");
        s.max_count = &[("zz", 2)];
        let ok = "boot: test kernel\nsilex 1.2.3\nmemory: 200 MiB usable\npaging: lower half unmapped\npaging: physmap aliases checked (21 pages)\npaging: physmap excludes non-RAM (0xa0000 unmapped)\npaging: usable regions mapped\nbootimg: 1 file, init 10256 bytes\ntime: utc 1796722784\nframes: 61000 free of 61000\ndma: 16 MiB at 0x1000000\nheap: ok\ntraps: ok\nioapic: 24 pins masked (1 IOAPIC, 0 found unmasked)\ntsc: 3687 MHz, measured\napic: x2apic, timer 100 Hz\ntimer: 10 ticks\ndevices: ECAM 0xe0000000-0xf0000000 derivable (1 range), 2 reserved firmware ranges refused\ncaps: ok\ncpu: smep smap umip, xsave 832 bytes\ncpu: kpti off (rdcl_no)\nspec: v2 eibrs, ibpb on, stale immune, ret ok, bhi hw, ssb exposed, its immune\nentry: ok\npcid: off\nuser: init entered at 120 ms\ninit: started\npcid: page removed while inactive unreadable after reload\nfault: faulty child killed alone, dead with vector 14 at its address\nsched: alternated 3 times\ntls: ok\nfpu: ok\nclock: utc 1796722784\nwait: deadline never early, waiters woken in order, thread ends notified\nidle: timer interrupts taken while the core rested\nfutex: 2 woken by one wake, refusals and deadline checked\nlazy: 640 pages mapped in one call, taken on demand, protected and unmapped in pieces\nbig: 600-page seal resumed on WouldBlock, its death served in bounded steps\nresched: a lower band woke init, which ran before the caller resumed\ntree: kill took the subtree, granted handles used, a self-kill never resumed\norphan: a computing grandchild killed its parent, its loaded state forgotten at its end\nreap: a killed child died while another computed alone\ncalls: handles duplicated, described, destroyed; memory derived; DMA address; endpoint tag; MSI message; each refused\nping: sending 1\npong: received 1, replying 2\nping: received 2\ntransfer: 4 handles moved, rights reduced\ndeath: server died holding 1 call (peer closed), 2 queued calls kept\ndestroy: 2 queued callers closed, 2 queued receivers refused\nmulti: 3 receivers served 30 calls\ntimeout: ok\npeer: closed ok\nfault: probe killed (page fault at 0x0)\nfault: probe killed (stack overflow at 0x503ffffff8)\nfault: probe killed (kernel read at 0xffffffff80000000, protection)\nfault: probe killed (invalid opcode with ac set), ac and non-canonical rsp spins interrupted\nvm: 100 MiB mapped, first and last page touched\nabi: hostile arguments refused\ninit: all checks passed\npcid: 1 reloads after an inactive unmap, all flushed\nphysmap: 2 large pages split by seals, 2 kernel frames\nzz\nzz\n";
        assert!(verdict(&s, ok, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_ok());
        let three = ok.replace("zz\n", "zz\nzz\n");
        let err = verdict(&s, &three, &RunEnd::Exited(EXIT_SUCCESS), &[]).unwrap_err();
        assert!(err.contains("« zz »") && err.contains('2'), "{err}");
    }

    #[test]
    fn a_text_forbidden_before_an_input_may_only_follow_that_input() {
        let mut s = named("boot");
        s.expects = vec![contains("init: all checks passed")];
        s.forbids_before_input = &[("init: all checks passed", 1)];
        let out = "menu\nreturned\ninit: all checks passed\n";
        let sent_second = out.find("init: all checks passed").unwrap();
        // Après le second envoi : permis.
        assert!(verdict(&s, out, &RunEnd::Exited(EXIT_SUCCESS), &[5, sent_second]).is_ok());
        // Avant le second envoi (Silex parti sans lui) : refusé.
        let err = verdict(&s, out, &RunEnd::Exited(EXIT_SUCCESS), &[5, out.len()]).unwrap_err();
        assert!(
            err.contains("init: all checks passed") && err.contains("n° 1"),
            "{err}"
        );
        // Second texte jamais envoyé : toute la sortie compte.
        assert!(verdict(&s, out, &RunEnd::Exited(EXIT_SUCCESS), &[5]).is_err());
        assert!(verdict(&s, out, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
    }

    #[test]
    fn at_least_reads_the_number_right_after_the_text() {
        let e = [Expect::AtLeast {
            text: "holds ",
            min: 301,
        }];
        assert!(check_output("x holds 301 ids\n", &e).is_ok());
        assert!(check_output("x holds 4000 ids\n", &e).is_ok());
        assert!(check_output("x holds 300 ids\n", &e).is_err());
        assert!(check_output("x holds  301 ids\n", &e).is_err());
        assert!(check_output("x holds many\n", &e).is_err());
        assert!(check_output("301 ids\n", &e).is_err());
    }

    #[test]
    fn large_bootorder_scenario_needs_the_padding_and_a_started_testos() {
        let s = named("large-bootorder");
        assert_eq!(
            s.testos,
            Some(Testos {
                features: &["register-large-bootorder"],
                on_esp: true
            })
        );
        assert_eq!(s.input, [Input::on(MENU_TITLE, "2")]);
        let out = "Silex boot menu\n  2. Silex test OS\ntestos: started (options ok)\n\
                   testos: boot order holds 306 ids\n";
        assert!(verdict(&s, out, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_ok());
        // Rembourrage disparu : la lecture par tampon alloué n'est pas prouvée.
        let small = out.replace("306", "6");
        assert!(verdict(&s, &small, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
        let no_entry = "Silex boot menu\ninit: all checks passed\n";
        assert!(verdict(&s, no_entry, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
    }

    /// Vérifie un scénario « lancement puis retour au menu » : `after` est
    /// la ligne qui suit le lancement de testos (précédée de `ran`).
    fn check_back_to_the_menu_then_silex(s: &Scenario, ran: &str, cleared: &str, after: &str) {
        let [pick, silex] = s.input.as_slice() else {
            panic!("deux envois attendus : {:?}", s.input)
        };
        assert_eq!(*pick, Input::on(MENU_TITLE, "2"));
        assert_eq!((silex.trigger, silex.text), (after, "1"));
        // Au-delà du compte à rebours de 3 s, s'il avait repris.
        assert!(silex.wait > Duration::from_secs(3), "{:?}", silex.wait);
        let first = "Silex boot menu\n> 1. Silex 1.2.3\n  2. Silex test OS\n\
                     Booting 1 in 3 s - press a number\n";
        let back = format!(
            "{ran}{cleared}{after}\nSilex boot menu\n  1. Silex 1.2.3\n> 2. Silex test OS\n"
        );
        let out = format!("{first}{back}init: all checks passed\n");
        let sent = [first.len(), first.len() + back.len()];
        let ok = RunEnd::Exited(EXIT_SUCCESS);
        assert!(verdict(s, &out, &ok, &sent).is_ok());
        // Compte à rebours relancé au retour : Silex part de lui-même, avant `1`.
        let restarted =
            format!("{first}{back}Booting 2 in 3 s - press a number\ninit: all checks passed\n");
        let early = [first.len(), restarted.len()];
        let err = verdict(s, &restarted, &ok, &early).unwrap_err();
        assert!(err.contains("init: all checks passed"), "{err}");
        let err = verdict(s, &restarted, &ok, &[first.len()]).unwrap_err();
        assert!(err.contains("init: all checks passed"), "{err}");
        // Compte à rebours de nouveau affiché, même sans démarrage, quelle
        // que soit l'entrée sélectionnée.
        for selected in ["1", "2"] {
            let again = format!(
                "{first}{back}Booting {selected} in 3 s - press a number\ninit: all checks passed\n"
            );
            let sent_again = [first.len(), again.len() - "init: all checks passed\n".len()];
            let err = verdict(s, &again, &ok, &sent_again).unwrap_err();
            assert!(err.contains("Booting "), "{err}");
        }
        // Sélection remise sur Silex au retour.
        let reset = out.replace("  1. Silex 1.2.3\n> 2.", "> 1. Silex 1.2.3\n  2.");
        assert!(verdict(s, &reset, &ok, &sent).is_err());
        // Sans la ligne qui suit le lancement.
        let silent = out.replace(&format!("{after}\n"), "");
        assert!(verdict(s, &silent, &ok, &[first.len(), silent.len() - 9]).is_err());
    }

    #[test]
    fn self_entries_scenario_hides_basalte_here_and_shows_it_elsewhere() {
        let s = named("self-entries");
        assert_eq!(
            s.testos,
            Some(Testos {
                features: &["register-self-entries"],
                on_esp: true
            })
        );
        assert_eq!(s.input[0], Input::on(MENU_TITLE, "3"));
        // `1` part sur le menu réaffiché, entrée essayée sélectionnée :
        // après le vidage des touches en attente qui précède ce dessin.
        assert_eq!(s.input[1], Input::on("> 3. Silex on another volume", "1"));
        let ok = RunEnd::Exited(EXIT_SUCCESS);
        let out = "Silex boot menu\n> 1. Silex 1.2.3\n  2. Silex test OS\n\
                   \x20 3. Silex on another volume\nBooting 1 in 3 s - press a number\n\
                   boot: error: cannot start Silex on another volume\ninit: all checks passed\n";
        assert!(verdict(&s, out, &ok, &[]).is_ok());
        // L'autre volume lancé sans erreur : refusé.
        let started = out.replace("boot: error: cannot start Silex on another volume\n", "");
        assert!(verdict(&s, &started, &ok, &[]).is_err());
        // Ancienne règle (fichier seul) : l'autre volume est caché aussi.
        let both_hidden = out.replace("  3. Silex on another volume\n", "");
        let err = verdict(&s, &both_hidden, &ok, &[]).unwrap_err();
        assert!(err.contains("Silex on another volume"), "{err}");
        // Silex de sa propre partition proposé dans son propre menu.
        let shown = out.replace(
            "  3. Silex on another volume\n",
            "  3. Silex on this volume\n  4. Silex on another volume\n",
        );
        let err = verdict(&s, &shown, &ok, &[]).unwrap_err();
        assert!(err.contains("Silex on this volume"), "{err}");
    }

    /// Vrai si `trigger` est une ligne qu'écrit le chargeur après un
    /// lancement (`LaunchOutcome`) : juste avant le vidage des touches en
    /// attente qui précède le menu réaffiché.
    fn is_launch_outcome_line(trigger: &str) -> bool {
        let launches = [Launch::NotStarted, Launch::Returned];
        let generic = launches.map(|launch| {
            LaunchOutcome {
                launch,
                label: "\u{1}",
            }
            .to_string()
        });
        generic.iter().any(|line| {
            let (before, after) = line.split_once('\u{1}').unwrap();
            trigger.starts_with(before) && trigger.ends_with(after)
        })
    }

    #[test]
    fn no_input_races_the_key_flush_after_a_launch() {
        // Une touche envoyée dès la ligne du lancement arrive avant le
        // vidage des touches en attente et peut être jetée : elle doit
        // attendre que le menu soit réaffiché (au-delà du compte à
        // rebours), ou être déclenchée par une ligne de ce menu.
        assert!(is_launch_outcome_line(&CANNOT_START_ELSEWHERE));
        assert!(is_launch_outcome_line(&TESTOS_RETURNED));
        assert!(!is_launch_outcome_line(&TESTOS_SELECTED));
        for s in scenarios("1.2.3") {
            for input in &s.input {
                if is_launch_outcome_line(input.trigger) {
                    assert!(
                        input.wait >= PAST_COUNTDOWN,
                        "{} : « {} » envoyé sans attente",
                        s.name,
                        input.text
                    );
                }
            }
        }
    }

    #[test]
    fn chainload_fail_scenario_boots_basalte_after_the_error() {
        let s = named("chainload-fail");
        let testos = s.testos.unwrap();
        assert!(!testos.on_esp, "testos.efi doit manquer sur l'ESP vérifiée");
        assert!(testos.features.is_empty());
        let error = "boot: error: cannot start Silex test OS";
        check_back_to_the_menu_then_silex(&s, "", "", error);
        // testos ne doit jamais démarrer.
        let started = format!(
            "Silex boot menu\n  2. Silex test OS\ntestos: started (options ok)\n\
                               {error}\n> 2. Silex test OS\ninit: all checks passed\n"
        );
        assert!(
            verdict(
                &s,
                &started,
                &RunEnd::Exited(EXIT_SUCCESS),
                &[0, started.len() - 9]
            )
            .is_err()
        );
    }

    #[test]
    fn reconnect_scenario_launches_testos_twice_and_refuses_a_failed_launch() {
        let s = named("reconnect");
        assert_eq!(
            s.testos,
            Some(Testos {
                features: &["register-disconnect"],
                on_esp: true
            })
        );
        let ran = "testos: started (options ok), volume disconnected, returning\n\
                   boot: Silex test OS returned\n";
        let twice = format!("Silex boot menu\n  2. Silex test OS\n{ran}> 2. Silex test OS\n{ran}");
        assert_eq!(verdict(&s, &twice, &RunEnd::Matched, &[]), Ok(()));
        // Sans la connexion de tous les contrôleurs, le second lancement
        // échoue : refusé.
        let failed = format!(
            "Silex boot menu\n  2. Silex test OS\n{ran}\
             boot: error: cannot start Silex test OS\n"
        );
        assert!(verdict(&s, &failed, &RunEnd::Matched, &[]).is_err());
        assert_eq!(s.input.len(), 2);
        assert_eq!(s.input[1].text, "2");
        // Déclenché par le menu réaffiché, sélection sur testos : une
        // touche envoyée avant (dès la ligne du retour) serait jetée avec
        // les touches en attente.
        assert_eq!(s.input[1].trigger, "> 2. Silex test OS");
    }

    #[test]
    fn reconnect_variants_are_reconnect_with_another_entry_form() {
        let r = named("reconnect");
        for (name, form) in [
            ("reconnect-file-only", "register-file-only"),
            ("reconnect-full-path", "register-full-path"),
        ] {
            let s = named(name);
            assert_eq!(s.testos.unwrap().features, ["register-disconnect", form]);
            assert_eq!(s.expects, r.expects, "{name}");
            assert_eq!(s.forbids, r.forbids, "{name}");
            assert_eq!(s.input, r.input, "{name}");
            assert_eq!(s.exit_code, None, "{name}");
        }
    }

    #[test]
    fn returns_scenario_expects_the_return_message_then_silex() {
        let s = named("returns");
        assert_eq!(
            s.testos,
            Some(Testos {
                features: &["register-return"],
                on_esp: true
            })
        );
        let returned = "boot: Silex test OS returned";
        let ran = "testos: started (options ok), returning\n";
        // Sortie réelle d'OVMF : la réinitialisation garde le jaune de
        // testos, puis le chargeur rétablit le gris clair sur noir.
        let repaired = "\x1b[1m\x1b[33m\x1b[40m\x1b[2J\x1b[001;001H\x1b[0m\x1b[37m\x1b[40m";
        check_back_to_the_menu_then_silex(&s, ran, repaired, returned);
        // Écran effacé, mais couleur de testos gardée : échec.
        let first = "Silex boot menu\n  2. Silex test OS\n";
        let yellow = format!(
            "{first}{ran}\x1b[1m\x1b[33m\x1b[40m\x1b[2J{returned}\n> 2. Silex test OS\ninit: all checks passed\n"
        );
        let sent = [first.len(), yellow.len() - 9];
        let err = verdict(&s, &yellow, &RunEnd::Exited(EXIT_SUCCESS), &sent).unwrap_err();
        assert!(err.contains("returned"), "{err}");
        // Sans console réinitialisée avant la ligne du retour : échec.
        let first = "Silex boot menu\n  2. Silex test OS\n";
        let uncleared =
            format!("{first}{ran}{returned}\n> 2. Silex test OS\ninit: all checks passed\n");
        let sent = [first.len(), uncleared.len() - 9];
        let err = verdict(&s, &uncleared, &RunEnd::Exited(EXIT_SUCCESS), &sent).unwrap_err();
        assert!(err.contains("returned"), "{err}");
        // L'ancien message d'échec pour une image revenue est interdit.
        let error = format!(
            "Silex boot menu\n  2. Silex test OS\n{ran}{returned}\n\
             boot: error: cannot start Silex test OS\n> 2. Silex test OS\ninit: all checks passed\n"
        );
        assert!(
            verdict(
                &s,
                &error,
                &RunEnd::Exited(EXIT_SUCCESS),
                &[0, error.len() - 9]
            )
            .is_err()
        );
    }

    #[test]
    fn boot_scenario_forbids_a_truncated_memory_map() {
        let boot = named("boot");
        let out = "boot: test kernel\nsilex 1.2.3\nmemory: 200 MiB usable\nmemory: map truncated\n\
                   paging: lower half unmapped\npaging: physmap aliases checked (21 pages)\ninit: all checks passed\n";
        let err = verdict(&boot, out, &RunEnd::Exited(EXIT_SUCCESS), &[]).unwrap_err();
        assert!(err.contains("memory: map truncated"), "{err}");
    }

    /// Sortie complète d'un démarrage normal.
    const BOOT_OUT: &str = "boot: test kernel\nsilex 1.2.3\nmemory: 200 MiB usable\n\
                            paging: lower half unmapped\npaging: physmap aliases checked (21 pages)\n\
                            paging: physmap excludes non-RAM (0xa0000 unmapped)\n\
                            paging: usable regions mapped\nbootimg: 1 file, init 10256 bytes\ntime: utc 1796722784\nframes: 61000 free of 61000\ndma: 16 MiB at 0x1000000\nheap: ok\ntraps: ok\nioapic: 24 pins masked (1 IOAPIC, 0 found unmasked)\ntsc: 3687 MHz, measured\napic: x2apic, timer 100 Hz\ntimer: 10 ticks\ndevices: ECAM 0xe0000000-0xf0000000 derivable (1 range), 2 reserved firmware ranges refused\ncaps: ok\ncpu: smep smap umip, xsave 832 bytes\ncpu: kpti off (rdcl_no)\nspec: v2 eibrs, ibpb on, stale immune, ret ok, bhi hw, ssb exposed, its immune\nentry: ok\npcid: off\nuser: init entered at 120 ms\ninit: started\npcid: page removed while inactive unreadable after reload\nfault: faulty child killed alone, dead with vector 14 at its address\nsched: alternated 3 times\ntls: ok\nfpu: ok\nclock: utc 1796722784\nwait: deadline never early, waiters woken in order, thread ends notified\nidle: timer interrupts taken while the core rested\nfutex: 2 woken by one wake, refusals and deadline checked\nlazy: 640 pages mapped in one call, taken on demand, protected and unmapped in pieces\nbig: 600-page seal resumed on WouldBlock, its death served in bounded steps\nresched: a lower band woke init, which ran before the caller resumed\ntree: kill took the subtree, granted handles used, a self-kill never resumed\norphan: a computing grandchild killed its parent, its loaded state forgotten at its end\nreap: a killed child died while another computed alone\ncalls: handles duplicated, described, destroyed; memory derived; DMA address; endpoint tag; MSI message; each refused\nping: sending 1\npong: received 1, replying 2\nping: received 2\ntransfer: 4 handles moved, rights reduced\ndeath: server died holding 1 call (peer closed), 2 queued calls kept\ndestroy: 2 queued callers closed, 2 queued receivers refused\nmulti: 3 receivers served 30 calls\ntimeout: ok\npeer: closed ok\nfault: probe killed (page fault at 0x0)\nfault: probe killed (stack overflow at 0x503ffffff8)\nfault: probe killed (kernel read at 0xffffffff80000000, protection)\nfault: probe killed (invalid opcode with ac set), ac and non-canonical rsp spins interrupted\nvm: 100 MiB mapped, first and last page touched\nabi: hostile arguments refused\ninit: all checks passed\npcid: 1 reloads after an inactive unmap, all flushed\nphysmap: 2 large pages split by seals, 2 kernel frames\n";

    #[test]
    fn boot_scenario_requires_the_usable_regions_to_be_mapped() {
        let boot = named("boot");
        assert!(verdict(&boot, BOOT_OUT, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_ok());
        let unchecked = BOOT_OUT.replace("paging: usable regions mapped\nbootimg: 1 file, init 10256 bytes\ntime: utc 1796722784\n", "");
        let err = verdict(&boot, &unchecked, &RunEnd::Exited(EXIT_SUCCESS), &[]).unwrap_err();
        assert!(err.contains("paging: usable regions mapped"), "{err}");
    }

    #[test]
    fn boot_scenario_requires_the_boot_image_and_the_utc_time() {
        let boot = named("boot");
        for (line, other) in [
            ("bootimg: 1 file, init 10256 bytes\n", ""),
            ("time: utc 1796722784\n", "time: utc absent\n"),
        ] {
            let out = BOOT_OUT.replace(line, other);
            let err = verdict(&boot, &out, &RunEnd::Exited(EXIT_SUCCESS), &[]).unwrap_err();
            assert!(err.contains(line.split(' ').next().unwrap()), "{err}");
        }
    }

    #[test]
    fn boot_scenario_forbids_reserved_unmapped_regions() {
        let boot = named("boot");
        let out = BOOT_OUT.replace(
            "MiB usable\n",
            "MiB usable\nmemory: unmapped regions reserved\n",
        );
        let err = verdict(&boot, &out, &RunEnd::Exited(EXIT_SUCCESS), &[]).unwrap_err();
        assert!(err.contains("memory: unmapped regions reserved"), "{err}");
    }

    #[test]
    fn unmapped_scenario_expects_the_reserved_regions_then_a_normal_boot() {
        let s = named("unmapped");
        assert_eq!(s.kernel_image, KernelImage::Built);
        assert!(s.kernel_features.is_empty());
        assert_eq!(s.exit_code, Some(EXIT_SUCCESS));
        let out = BOOT_OUT
            .replace(
                "200 MiB usable\n",
                "36 MiB usable\nmemory: unmapped regions reserved\n",
            )
            .replace("dma: 16 MiB at 0x1000000", DMA_NONE)
            .replace("caps: ok", "devices: none, memory map incomplete\ncaps: ok");
        assert!(verdict(&s, &out, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_ok());
        // Sans le déclassement, le scénario échoue : la ligne est ce qu'il
        // prouve.
        let whole = out.replace("memory: unmapped regions reserved\n", "");
        let err = verdict(&s, &whole, &RunEnd::Exited(EXIT_SUCCESS), &[]).unwrap_err();
        assert!(err.contains("memory: unmapped regions reserved"), "{err}");
        // Toute la mémoire encore comptée : la région n'a pas été déclassée.
        let full = out.replace("36 MiB", "249 MiB");
        assert!(verdict(&s, &full, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
        // Le noyau doit ensuite constater ses régions utilisables projetées.
        let unchecked = out.replace("paging: usable regions mapped\nbootimg: 1 file, init 10256 bytes\ntime: utc 1796722784\n", "");
        assert!(verdict(&s, &unchecked, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
        let truncated = out.replace("MiB usable\n", "MiB usable\nmemory: map truncated\n");
        assert!(verdict(&s, &truncated, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
    }

    #[test]
    fn boot_scenario_requires_the_lower_half_to_be_unmapped() {
        let boot = named("boot");
        let out =
            "boot: test kernel\nsilex 1.2.3\nmemory: 200 MiB usable\ninit: all checks passed\n";
        let err = verdict(&boot, out, &RunEnd::Exited(EXIT_SUCCESS), &[]).unwrap_err();
        assert!(err.contains("paging: lower half unmapped"), "{err}");
    }

    #[test]
    fn wx_segment_scenario_expects_the_refusal_reason() {
        let s = named("wx-segment");
        assert_eq!(s.kernel_image, KernelImage::WritableExecutableSegment);
        let out = format!("{WX_REFUSAL}\n{FAILED}");
        assert!(verdict(&s, &out, &RunEnd::Matched, &[]).is_ok());
        let bare = format!("boot: error: cannot map kernel\n{FAILED}");
        assert!(verdict(&s, &bare, &RunEnd::Matched, &[]).is_err());
        let booted = format!("{out}init: all checks passed\n");
        assert!(verdict(&s, &booted, &RunEnd::Matched, &[]).is_err());
    }

    #[test]
    fn lowhalf_segment_scenario_proves_the_loader_frees_its_pages() {
        let s = named("lowhalf-segment");
        assert_eq!(s.boot_features, ["selftest"]);
        let refused = "boot: error: cannot map kernel: segment below kernel base\n";
        let freed = format!("{refused}boot: freed\n{FAILED}");
        assert!(verdict(&s, &freed, &RunEnd::Matched, &[]).is_ok());
        // Le refus seul ne suffit plus : la libération doit être constatée.
        let unfreed = format!("{refused}{FAILED}");
        assert!(verdict(&s, &unfreed, &RunEnd::Matched, &[]).is_err());
        let leaked = format!("{refused}boot: LEAKED 3 pages\nboot: freed\n{FAILED}");
        let err = verdict(&s, &leaked, &RunEnd::Matched, &[]).unwrap_err();
        assert!(err.contains("boot: LEAKED"), "{err}");
        let overfreed = format!("{refused}boot: OVERFREED 2 pages\nboot: freed\n{FAILED}");
        let err = verdict(&s, &overfreed, &RunEnd::Matched, &[]).unwrap_err();
        assert!(err.contains("boot: OVERFREED"), "{err}");
    }

    #[test]
    fn only_the_selftest_scenarios_use_a_loader_feature() {
        for s in scenarios("1.2.3") {
            let expected: &[&str] = match s.name {
                "lowhalf-segment" => &["selftest"],
                "la57" => &["selftest-la57"],
                "no-nx" => &["selftest-no-nx"],
                "early-keys" => &["selftest-early-keys"],
                "truncate" => &["selftest-truncate"],
                "unmapped" => &["selftest-unmapped"],
                "outside-physmap" => &["selftest", "selftest-outside-physmap"],
                "acpi-reserved" => &["selftest-acpi-reserved"],
                "bootimg-over-bootinfo" => &["selftest-bootimg-over-bootinfo"],
                "bootimg-over-tables" => &["selftest-bootimg-over-tables"],
                _ => &[],
            };
            assert_eq!(s.boot_features, expected, "{}", s.name);
        }
    }

    #[test]
    fn outside_physmap_scenario_expects_the_refusal_and_the_pages_freed() {
        let s = named("outside-physmap");
        assert_eq!(s.kernel_image, KernelImage::Built);
        let refused =
            "boot: error: cannot map kernel: kernel memory outside the physical mapping\n";
        let freed = format!("{refused}boot: freed\n{FAILED}");
        assert!(verdict(&s, &freed, &RunEnd::Matched, &[]).is_ok());
        // Sans le refus, ou avec des pages perdues, ou un noyau démarré : échec.
        let silent = format!("boot: freed\n{FAILED}");
        assert!(verdict(&s, &silent, &RunEnd::Matched, &[]).is_err());
        let leaked = format!("{refused}boot: LEAKED 1 pages\n{FAILED}");
        assert!(verdict(&s, &leaked, &RunEnd::Matched, &[]).is_err());
        let booted = format!("{freed}init: all checks passed\n");
        assert!(verdict(&s, &booted, &RunEnd::Matched, &[]).is_err());
    }

    #[test]
    fn truncate_scenario_expects_the_truncation_then_a_normal_boot() {
        let s = named("truncate");
        assert_eq!(s.kernel_image, KernelImage::Built);
        assert!(s.kernel_features.is_empty());
        assert_eq!(s.exit_code, Some(EXIT_SUCCESS));
        let out = "boot: test kernel\nsilex 1.2.3\nmemory: 3 MiB usable\nmemory: map truncated\n\
                   paging: lower half unmapped\npaging: physmap aliases checked (21 pages)\n\
                   paging: physmap non-RAM check skipped (map truncated)\n\
                   paging: usable regions mapped\nbootimg: 1 file, init 10256 bytes\ntime: utc 1796722784\nframes: 700 free of 700\ndma: none, no 16 MiB contiguous region\nheap: ok\ntraps: ok\nioapic: 24 pins masked (1 IOAPIC, 0 found unmasked)\ntsc: 3687 MHz, measured\napic: x2apic, timer 100 Hz\ntimer: 10 ticks\ndevices: none, memory map incomplete\ncaps: ok\ncpu: smep smap umip, xsave 832 bytes\ncpu: kpti off (rdcl_no)\nspec: v2 eibrs, ibpb on, stale immune, ret ok, bhi hw, ssb exposed, its immune\nentry: ok\npcid: off\nuser: init entered at 120 ms\ninit: started\npcid: page removed while inactive unreadable after reload\nfault: faulty child killed alone, dead with vector 14 at its address\nsched: alternated 3 times\ntls: ok\nfpu: ok\nclock: utc 1796722784\nwait: deadline never early, waiters woken in order, thread ends notified\nidle: timer interrupts taken while the core rested\nfutex: 2 woken by one wake, refusals and deadline checked\nlazy: 640 pages mapped in one call, taken on demand, protected and unmapped in pieces\nbig: 600-page seal resumed on WouldBlock, its death served in bounded steps\nresched: a lower band woke init, which ran before the caller resumed\ntree: kill took the subtree, granted handles used, a self-kill never resumed\norphan: a computing grandchild killed its parent, its loaded state forgotten at its end\nreap: a killed child died while another computed alone\ncalls: handles duplicated, described, destroyed; memory derived; DMA address; endpoint tag; MSI message; each refused\nping: sending 1\npong: received 1, replying 2\nping: received 2\ntransfer: 4 handles moved, rights reduced\ndeath: server died holding 1 call (peer closed), 2 queued calls kept\ndestroy: 2 queued callers closed, 2 queued receivers refused\nmulti: 3 receivers served 30 calls\ntimeout: ok\npeer: closed ok\nfault: probe killed (page fault at 0x0)\nfault: probe killed (stack overflow at 0x503ffffff8)\nfault: probe killed (kernel read at 0xffffffff80000000, protection)\nfault: probe killed (invalid opcode with ac set), ac and non-canonical rsp spins interrupted\nvm: 100 MiB mapped, first and last page touched\nabi: hostile arguments refused\ninit: all checks passed\npcid: 1 reloads after an inactive unmap, all flushed\nphysmap: 2 large pages split by seals, 2 kernel frames\n";
        assert!(verdict(&s, out, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_ok());
        // Carte tronquée : le contrôle de 0xa0000 doit être sauté, jamais
        // conclu sur une carte incomplète.
        let checked = out.replace(
            "paging: physmap non-RAM check skipped (map truncated)",
            NON_RAM_UNMAPPED,
        );
        let err = verdict(&s, &checked, &RunEnd::Exited(EXIT_SUCCESS), &[]).unwrap_err();
        assert!(err.contains(NON_RAM_UNMAPPED), "{err}");
        let listed = out.replace("(map truncated)", "(0xa0000 listed as RAM)");
        assert!(verdict(&s, &listed, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
        // Sans troncature, le scénario échoue : la ligne est ce qu'il prouve.
        let whole = out.replace("memory: map truncated\n", "");
        assert!(verdict(&s, &whole, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
        // La troncature ne doit pas empêcher le démarrage.
        let stopped =
            "boot: test kernel\nsilex 1.2.3\nmemory: 3 MiB usable\nmemory: map truncated\n";
        assert!(verdict(&s, stopped, &RunEnd::Exited(EXIT_FAILURE), &[]).is_err());
        // Bornes propres : la mémoire décrite est réduite aux premières régions.
        let normal = out.replace("3 MiB", "249 MiB");
        assert!(verdict(&s, &normal, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
    }

    #[test]
    fn no_nx_scenario_expects_the_cpu_refusal() {
        let s = named("no-nx");
        assert_eq!(s.kernel_image, KernelImage::Built);
        assert!(s.kernel_features.is_empty());
        let out = format!("boot: error: unsupported CPU: no NX\n{FAILED}");
        assert!(verdict(&s, &out, &RunEnd::Matched, &[]).is_ok());
        // Le chargeur a accepté le processeur : le noyau a démarré.
        let booted = "silex 1.2.3\ninit: all checks passed\n";
        assert!(verdict(&s, booted, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
        let both = format!("{out}init: all checks passed\n");
        assert!(verdict(&s, &both, &RunEnd::Matched, &[]).is_err());
        // Un autre refus ne prouve rien.
        let other = format!("boot: error: unsupported paging mode\n{FAILED}");
        assert!(verdict(&s, &other, &RunEnd::Matched, &[]).is_err());
    }

    #[test]
    fn la57_scenario_expects_the_paging_mode_refusal() {
        let s = named("la57");
        assert_eq!(s.kernel_image, KernelImage::Built);
        let out = format!("boot: error: unsupported paging mode\n{FAILED}");
        assert!(verdict(&s, &out, &RunEnd::Matched, &[]).is_ok());
        // Le chargeur a accepté la pagination : le noyau a démarré.
        let booted = "silex 1.2.3\ninit: all checks passed\n";
        assert!(verdict(&s, booted, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
        let both = format!("{out}init: all checks passed\n");
        let err = verdict(&s, &both, &RunEnd::Matched, &[]).unwrap_err();
        assert!(err.contains("init: all checks passed"), "{err}");
    }

    #[test]
    fn lowhalf_scenario_expects_a_described_page_fault_at_the_probe() {
        let s = named("lowhalf");
        assert_eq!(s.kernel_features, ["selftest-lowhalf"]);
        let out = "silex 1.2.3\npaging: lower half unmapped\nlowhalf: probing\n\
                   panic: page fault at rip 0xffffffff80001234, error 0x0 \
                   (not present, read, supervisor), cr2 0x1000\n";
        assert!(verdict(&s, out, &RunEnd::Exited(EXIT_FAILURE), &[]).is_ok());
        // La lecture a abouti : la moitié basse est encore projetée.
        let mapped = "silex 1.2.3\npaging: lower half unmapped\nlowhalf: probing\n\
                      lowhalf: STILL MAPPED\n";
        let err = verdict(&s, mapped, &RunEnd::Exited(EXIT_FAILURE), &[]).unwrap_err();
        assert!(err.contains("STILL MAPPED"), "{err}");
        // Triple faute (exceptions non décrites), autre adresse, autre
        // code de sortie, délai dépassé : refusés.
        assert!(verdict(&s, out, &RunEnd::Exited(EXIT_TRIPLE_FAULT), &[]).is_err());
        let elsewhere = out.replace("cr2 0x1000", "cr2 0x2000");
        assert!(verdict(&s, &elsewhere, &RunEnd::Exited(EXIT_FAILURE), &[]).is_err());
        // L'adresse est exacte : 0x10000 commence par 0x1000 sans l'être.
        let longer = out.replace("cr2 0x1000", "cr2 0x10000");
        assert!(verdict(&s, &longer, &RunEnd::Exited(EXIT_FAILURE), &[]).is_err());
        assert!(verdict(&s, out, &RunEnd::TimedOut, &[]).is_err());
        assert!(verdict(&s, out, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
        let unprobed = "silex 1.2.3\npaging: lower half unmapped\n";
        assert!(verdict(&s, unprobed, &RunEnd::Exited(EXIT_FAILURE), &[]).is_err());
    }

    #[test]
    fn the_boot_scenario_expects_the_trap_self_test() {
        let s = named("boot");
        assert!(
            s.expects.contains(&contains("traps: ok")),
            "{:?}",
            s.expects
        );
    }

    #[test]
    fn the_boot_scenario_expects_the_apic_in_x2apic_mode_after_the_traps() {
        for name in ["boot", "big-memory"] {
            let s = named(name);
            let at = |e: &Expect| s.expects.iter().position(|x| x == e);
            let traps = at(&contains("traps: ok")).unwrap();
            let apic = at(&contains("apic: x2apic, timer 100 Hz")).expect(name);
            let timer = at(&contains("timer: 10 ticks")).expect(name);
            let boot = at(&contains("init: all checks passed")).expect(name);
            assert!(traps < apic && apic < timer && timer < boot, "{name}");
            assert!(s.cpu_flags.is_empty(), "{name}");
        }
    }

    #[test]
    fn the_no_x2apic_scenario_hides_x2apic_and_expects_the_xapic_mode() {
        let s = named("no-x2apic");
        assert_eq!(s.cpu_flags, ["x2apic=off"]);
        assert!(s.kernel_features.is_empty());
        let ok = "silex 1.2.3\nheap: ok\ntraps: ok\nioapic: 24 pins masked (1 IOAPIC, 0 found unmasked)\ntsc: 3687 MHz, measured\napic: xapic, timer 100 Hz\n\
                  timer: 10 ticks\ndevices: ECAM 0xe0000000-0xf0000000 derivable (1 range), 2 reserved firmware ranges refused\ncaps: ok\ncpu: smep smap umip, xsave 832 bytes\ncpu: kpti off (rdcl_no)\nspec: v2 eibrs, ibpb on, stale immune, ret ok, bhi hw, ssb exposed, its immune\nentry: ok\npcid: off\nuser: init entered at 120 ms\ninit: started\npcid: page removed while inactive unreadable after reload\nfault: faulty child killed alone, dead with vector 14 at its address\nsched: alternated 3 times\ntls: ok\nfpu: ok\nclock: utc 1796722784\nwait: deadline never early, waiters woken in order, thread ends notified\nidle: timer interrupts taken while the core rested\nfutex: 2 woken by one wake, refusals and deadline checked\nlazy: 640 pages mapped in one call, taken on demand, protected and unmapped in pieces\nbig: 600-page seal resumed on WouldBlock, its death served in bounded steps\nresched: a lower band woke init, which ran before the caller resumed\ntree: kill took the subtree, granted handles used, a self-kill never resumed\norphan: a computing grandchild killed its parent, its loaded state forgotten at its end\nreap: a killed child died while another computed alone\ncalls: handles duplicated, described, destroyed; memory derived; DMA address; endpoint tag; MSI message; each refused\nping: sending 1\npong: received 1, replying 2\nping: received 2\ntransfer: 4 handles moved, rights reduced\ndeath: server died holding 1 call (peer closed), 2 queued calls kept\ndestroy: 2 queued callers closed, 2 queued receivers refused\nmulti: 3 receivers served 30 calls\ntimeout: ok\npeer: closed ok\nfault: probe killed (page fault at 0x0)\nfault: probe killed (stack overflow at 0x503ffffff8)\nfault: probe killed (kernel read at 0xffffffff80000000, protection)\nfault: probe killed (invalid opcode with ac set), ac and non-canonical rsp spins interrupted\nvm: 100 MiB mapped, first and last page touched\nabi: hostile arguments refused\ninit: all checks passed\npcid: 1 reloads after an inactive unmap, all flushed\nphysmap: 2 large pages split by seals, 2 kernel frames\n";
        assert!(verdict(&s, ok, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_ok());
        let x2 = "silex 1.2.3\nheap: ok\ntraps: ok\nioapic: 24 pins masked (1 IOAPIC, 0 found unmasked)\ntsc: 3687 MHz, measured\napic: x2apic, timer 100 Hz\n\
                  timer: 10 ticks\ndevices: ECAM 0xe0000000-0xf0000000 derivable (1 range), 2 reserved firmware ranges refused\ncaps: ok\ncpu: smep smap umip, xsave 832 bytes\ncpu: kpti off (rdcl_no)\nspec: v2 eibrs, ibpb on, stale immune, ret ok, bhi hw, ssb exposed, its immune\nentry: ok\npcid: off\nuser: init entered at 120 ms\ninit: started\npcid: page removed while inactive unreadable after reload\nfault: faulty child killed alone, dead with vector 14 at its address\nsched: alternated 3 times\ntls: ok\nfpu: ok\nclock: utc 1796722784\nwait: deadline never early, waiters woken in order, thread ends notified\nidle: timer interrupts taken while the core rested\nfutex: 2 woken by one wake, refusals and deadline checked\nlazy: 640 pages mapped in one call, taken on demand, protected and unmapped in pieces\nbig: 600-page seal resumed on WouldBlock, its death served in bounded steps\nresched: a lower band woke init, which ran before the caller resumed\ntree: kill took the subtree, granted handles used, a self-kill never resumed\norphan: a computing grandchild killed its parent, its loaded state forgotten at its end\nreap: a killed child died while another computed alone\ncalls: handles duplicated, described, destroyed; memory derived; DMA address; endpoint tag; MSI message; each refused\nping: sending 1\npong: received 1, replying 2\nping: received 2\ntransfer: 4 handles moved, rights reduced\ndeath: server died holding 1 call (peer closed), 2 queued calls kept\ndestroy: 2 queued callers closed, 2 queued receivers refused\nmulti: 3 receivers served 30 calls\ntimeout: ok\npeer: closed ok\nfault: probe killed (page fault at 0x0)\nfault: probe killed (stack overflow at 0x503ffffff8)\nfault: probe killed (kernel read at 0xffffffff80000000, protection)\nfault: probe killed (invalid opcode with ac set), ac and non-canonical rsp spins interrupted\nvm: 100 MiB mapped, first and last page touched\nabi: hostile arguments refused\ninit: all checks passed\npcid: 1 reloads after an inactive unmap, all flushed\nphysmap: 2 large pages split by seals, 2 kernel frames\n";
        assert!(verdict(&s, x2, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
        let silent = "silex 1.2.3\nheap: ok\ntraps: ok\nioapic: 24 pins masked (1 IOAPIC, 0 found unmasked)\ntsc: 3687 MHz, measured\napic: xapic, timer 100 Hz\ninit: all checks passed\n";
        assert!(verdict(&s, silent, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
        let early = "silex 1.2.3\nheap: ok\napic: xapic, timer 100 Hz\ntraps: ok\n\
                     timer: 10 ticks\ndevices: ECAM 0xe0000000-0xf0000000 derivable (1 range), 2 reserved firmware ranges refused\ncaps: ok\ncpu: smep smap umip, xsave 832 bytes\ncpu: kpti off (rdcl_no)\nspec: v2 eibrs, ibpb on, stale immune, ret ok, bhi hw, ssb exposed, its immune\nentry: ok\npcid: off\nuser: init entered at 120 ms\ninit: started\npcid: page removed while inactive unreadable after reload\nfault: faulty child killed alone, dead with vector 14 at its address\nsched: alternated 3 times\ntls: ok\nfpu: ok\nclock: utc 1796722784\nwait: deadline never early, waiters woken in order, thread ends notified\nidle: timer interrupts taken while the core rested\nfutex: 2 woken by one wake, refusals and deadline checked\nlazy: 640 pages mapped in one call, taken on demand, protected and unmapped in pieces\nbig: 600-page seal resumed on WouldBlock, its death served in bounded steps\nresched: a lower band woke init, which ran before the caller resumed\ntree: kill took the subtree, granted handles used, a self-kill never resumed\norphan: a computing grandchild killed its parent, its loaded state forgotten at its end\nreap: a killed child died while another computed alone\ncalls: handles duplicated, described, destroyed; memory derived; DMA address; endpoint tag; MSI message; each refused\nping: sending 1\npong: received 1, replying 2\nping: received 2\ntransfer: 4 handles moved, rights reduced\ndeath: server died holding 1 call (peer closed), 2 queued calls kept\ndestroy: 2 queued callers closed, 2 queued receivers refused\nmulti: 3 receivers served 30 calls\ntimeout: ok\npeer: closed ok\nfault: probe killed (page fault at 0x0)\nfault: probe killed (stack overflow at 0x503ffffff8)\nfault: probe killed (kernel read at 0xffffffff80000000, protection)\nfault: probe killed (invalid opcode with ac set), ac and non-canonical rsp spins interrupted\nvm: 100 MiB mapped, first and last page touched\nabi: hostile arguments refused\ninit: all checks passed\npcid: 1 reloads after an inactive unmap, all flushed\nphysmap: 2 large pages split by seals, 2 kernel frames\n";
        assert!(verdict(&s, early, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
        assert!(verdict(&s, ok, &RunEnd::Exited(EXIT_FAILURE), &[]).is_err());
        for other in scenarios("1.2.3") {
            if ![
                "no-x2apic",
                "no-smap",
                "no-xsave",
                "kpti-nopcid",
                "nmi-user-ibrs",
                "spec-ibrs",
                "spec-ibrs-hw",
            ]
            .contains(&other.name)
            {
                assert!(other.cpu_flags.is_empty(), "{}", other.name);
            }
        }
    }

    #[test]
    fn supervisor_access_scenarios_require_the_described_fault_and_refuse_an_escape() {
        let cases = [
            (
                "smep",
                "selftest-smep",
                "smep: calling 0x40003c\n\
                 panic: page fault at rip 0x40003c, error 0x11 \
                 (protection violation, instruction fetch, supervisor), cr2 0x40003c\n",
                "smep: NOT ENFORCED\n",
            ),
            (
                "smap",
                "selftest-smap",
                "smap: reading 0x400000\n\
                 panic: page fault at rip 0xffffffff80004321, error 0x1 \
                 (protection violation, read, supervisor), cr2 0x400000\n",
                "smap: NOT ENFORCED\n",
            ),
            (
                "exec-alias",
                "selftest-exec-alias",
                "exec-alias: writing 0xffff80000e035000\n\
                 panic: page fault at rip 0xffffffff80004321, error 0x3 \
                 (protection violation, write, supervisor), cr2 0xffff80000e035000\n",
                "exec-alias: STILL WRITABLE\n",
            ),
            (
                "seal-alias",
                "selftest-seal-alias",
                "seal-alias: writing 0xffff800001234000\n\
                 panic: page fault at rip 0xffffffff80004321, error 0x3 \
                 (protection violation, write, supervisor), cr2 0xffff800001234000\n",
                "seal-alias: STILL WRITABLE\n",
            ),
        ];
        let head = "silex 1.2.3\nheap: ok\ntraps: ok\n";
        for (name, feature, fault, escaped) in cases {
            let s = named(name);
            assert_eq!(s.kernel_features, [feature], "{name}");
            let out = format!("{head}{fault}");
            assert_eq!(
                verdict(&s, &out, &RunEnd::Exited(EXIT_FAILURE), &[]),
                Ok(()),
                "{name}"
            );
            // L'accès a réussi : la ligne d'échappée est interdite, même
            // suivie d'une faute.
            let escape = format!("{head}{escaped}{fault}");
            assert!(
                verdict(&s, &escape, &RunEnd::Exited(EXIT_FAILURE), &[]).is_err(),
                "{name}"
            );
            // Une autre faute (page absente) ne prouve rien.
            let absent = out.replace("protection violation", "not present");
            assert!(
                verdict(&s, &absent, &RunEnd::Exited(EXIT_FAILURE), &[]).is_err(),
                "{name}"
            );
        }
    }

    #[test]
    fn fault_scenarios_expect_a_described_exception_after_the_trap_self_test() {
        let cases = [
            (
                "page-fault",
                "selftest-page-fault",
                "page-fault: reading 0xffffffffd1000000\n\
                 panic: page fault at rip 0xffffffff80004321, error 0x0 \
                 (not present, read, supervisor), cr2 0xffffffffd1000000\n",
            ),
            (
                "divide-error",
                "selftest-divide-error",
                "divide-error: dividing by zero\n\
                 panic: divide error at rip 0xffffffff80004321\n",
            ),
            (
                "stack-overflow",
                "selftest-stack-overflow",
                "stack-overflow: recursing\n\
                 panic: kernel stack overflow (cr2 0xffffffffbffefff8): double fault \
                 at rip 0xffffffff80004321, error 0x0\n",
            ),
            (
                "interrupt-17",
                "selftest-interrupt-17",
                "interrupt-17: sending\n\
                 panic: unexpected interrupt (vector 17) on an exception vector\n",
            ),
            (
                "early-vector-32",
                "selftest-early-vector-32",
                "early-vector-32: raising\n\
                 panic: unexpected interrupt (vector 32) at rip 0xffffffff80004321\n",
            ),
        ];
        for (name, feature, fault) in cases {
            let s = named(name);
            assert_eq!(s.kernel_features, [feature], "{name}");
            let head = "silex 1.2.3\nheap: ok\ntraps: ok\n";
            let out = format!("{head}{fault}");
            assert!(
                verdict(&s, &out, &RunEnd::Exited(EXIT_FAILURE), &[]).is_ok(),
                "{name}"
            );
            // Une triple faute, un délai dépassé, un démarrage qui
            // continue : refusés.
            assert!(verdict(&s, &out, &RunEnd::Exited(EXIT_TRIPLE_FAULT), &[]).is_err());
            assert!(verdict(&s, &out, &RunEnd::TimedOut, &[]).is_err());
            let survived = format!("{out}{name}: NOT FAULTED\ninit: all checks passed\n");
            assert!(
                verdict(&s, &survived, &RunEnd::Exited(EXIT_FAILURE), &[]).is_err(),
                "{name}"
            );
            // Sans l'autotest des trappes avant la faute : refusé.
            let untested = format!("silex 1.2.3\nheap: ok\n{fault}");
            assert!(
                verdict(&s, &untested, &RunEnd::Exited(EXIT_FAILURE), &[]).is_err(),
                "{name}"
            );
        }
        // Une interruption sur le vecteur 17 prise pour #AC (cadre lu avec
        // un code d'erreur qui n'existe pas) est refusée, et le vecteur 32
        // avant la prise en main de l'APIC n'est pas un battement.
        let s = named("interrupt-17");
        let misaligned = "silex 1.2.3\nheap: ok\ntraps: ok\ninterrupt-17: sending\n\
                          panic: traps: misaligned trap frame (vector 17)\n";
        assert!(verdict(&s, misaligned, &RunEnd::Exited(EXIT_FAILURE), &[]).is_err());
        let s = named("early-vector-32");
        let ticked = "silex 1.2.3\nheap: ok\ntraps: ok\nearly-vector-32: raising\n\
                      early-vector-32: NOT FAULTED\n";
        assert!(verdict(&s, ticked, &RunEnd::Exited(EXIT_FAILURE), &[]).is_err());
        // L'adresse de la faute de page est exacte, chiffre par chiffre.
        let s = named("page-fault");
        let longer = "silex 1.2.3\nheap: ok\ntraps: ok\npage-fault: reading 0xffffffffd1000000\n\
                      panic: page fault at rip 0x1, error 0x0 (not present, read, supervisor), \
                      cr2 0xffffffffd10000000\n";
        assert!(verdict(&s, longer, &RunEnd::Exited(EXIT_FAILURE), &[]).is_err());
        // Une faute de page ailleurs que dans la garde de la pile n'est pas
        // un débordement.
        let s = named("stack-overflow");
        let pf = "silex 1.2.3\nheap: ok\ntraps: ok\nstack-overflow: recursing\n\
                  panic: page fault at rip 0x1, error 0x0 (not present, read, supervisor), \
                  cr2 0x1000\n";
        assert!(verdict(&s, pf, &RunEnd::Exited(EXIT_FAILURE), &[]).is_err());
    }

    #[test]
    fn a_panic_announced_by_an_all_of_expectation_is_not_unexpected() {
        let e = [Expect::AllOf(vec!["panic: x".to_string(), "y".to_string()])];
        assert!(!has_unexpected_panic("panic: x y\n", &e));
        let other = [Expect::AllOf(vec!["a".to_string()])];
        assert!(has_unexpected_panic("panic: x\n", &other));
    }

    #[test]
    fn chainload_scenario_forbids_boot_ok() {
        let s = named("chainload");
        assert_eq!(s.testos, Some(TESTOS));
        assert_eq!(s.input, [Input::on(MENU_TITLE, "2")]);
        let out = "Silex boot menu\n  2. Silex test OS\ntestos: started (options ok)\n\
                   testos: on an MBR partition\n";
        assert!(verdict(&s, out, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_ok());
        let missing = out.replace("options ok", "options MISSING");
        assert!(verdict(&s, &missing, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
        let gpt = out.replace("an MBR", "a GPT");
        assert!(verdict(&s, &gpt, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
        let with_kernel = format!("{out}init: all checks passed\n");
        let err = verdict(&s, &with_kernel, &RunEnd::Exited(EXIT_SUCCESS), &[]).unwrap_err();
        assert!(err.contains("init: all checks passed"), "{err}");
    }

    #[test]
    fn entry_form_scenarios_register_testos_differently_and_expect_its_start() {
        for (name, feature, started) in [
            (
                "full-path",
                "register-full-path",
                "testos: started (options ok)",
            ),
            (
                "file-only",
                "register-file-only",
                "testos: started (options ok)",
            ),
            (
                "no-options",
                "register-no-options",
                "testos: started (no options)",
            ),
        ] {
            let s = named(name);
            assert_eq!(s.testos.map(|t| t.features), Some(&[feature][..]), "{name}");
            assert_eq!(s.input, [Input::on(MENU_TITLE, "2")], "{name}");
            let ok = RunEnd::Exited(EXIT_SUCCESS);
            let out = format!(
                "Silex boot menu\n  2. Silex test OS\n{started}\ntestos: on an MBR partition\n"
            );
            assert!(verdict(&s, &out, &ok, &[]).is_ok(), "{name}");
            // Lancement manqué : Silex démarre à la place.
            let failed = "Silex boot menu\n  2. Silex test OS\n\
                          boot: error: cannot start Silex test OS\ninit: all checks passed\n";
            assert!(verdict(&s, failed, &ok, &[]).is_err(), "{name}");
        }
        // Sans options : la ligne « options MISSING » (options reçues mais
        // fausses) est refusée.
        let s = named("no-options");
        let wrong = "Silex boot menu\n  2. Silex test OS\ntestos: started (options MISSING)\n\
                     testos: on an MBR partition\n";
        assert!(verdict(&s, wrong, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
    }

    #[test]
    fn arrows_scenario_selects_the_second_line_with_the_down_arrow_and_enter() {
        let s = named("arrows");
        assert_eq!(s.input, [Input::on(MENU_TITLE, "\x1b[B\r")]);
        assert_eq!(s.testos, Some(TESTOS));
        let out = "Silex boot menu\n  2. Silex test OS\ntestos: started (options ok)\n\
                   testos: on an MBR partition\n";
        assert!(verdict(&s, out, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_ok());
    }

    /// Lignes de `output` passées une à une au moniteur de `s` ; renvoie
    /// la décision prise après chacune.
    fn watched(s: &Scenario, output: &str) -> Vec<Watch> {
        let mut monitor = Monitor::new(s);
        output
            .split_inclusive('\n')
            .map(|l| monitor.line(l))
            .collect()
    }

    #[test]
    fn a_forbidden_line_stops_every_kind_of_scenario_at_once() {
        // Sans code attendu : refus puis démarrage quand même.
        let wx = named("wx-segment");
        assert_eq!(
            watched(&wx, "BdsDxe: starting\ninit: all checks passed\n"),
            [Watch::Continue, Watch::Stop]
        );
        // Avec code attendu : menu affiché alors qu'il est interdit.
        let boot = named("boot");
        assert_eq!(
            watched(&boot, "silex 1.2.3\nSilex boot menu\n"),
            [Watch::Continue, Watch::Stop]
        );
        // Arrêt de QEMU par lui-même attendu (panique décrite).
        let lowhalf = named("lowhalf");
        assert_eq!(
            watched(&lowhalf, "lowhalf: probing\nlowhalf: STILL MAPPED\n"),
            [Watch::Continue, Watch::Stop]
        );
    }

    #[test]
    fn met_expectations_start_a_grace_period_only_without_an_exit_code() {
        let wx = named("wx-segment");
        let out = format!("{WX_REFUSAL}\n{FIRMWARE_LOAD_FAILED} Boot0002: Load Error\nmore\n");
        assert_eq!(
            watched(&wx, &out),
            [Watch::Continue, Watch::StopAfter(GRACE), Watch::Continue]
        );
        // Code de sortie attendu : on attend la fin de QEMU.
        let boot = named("boot");
        let out = "boot: test kernel\nsilex 1.2.3\nmemory: 200 MiB usable\npaging: lower half unmapped\n\
                   paging: physmap aliases checked (21 pages)\n\
                   paging: physmap excludes non-RAM (0xa0000 unmapped)\ninit: all checks passed\n";
        assert!(watched(&boot, out).iter().all(|w| *w == Watch::Continue));
    }

    #[test]
    fn the_monitor_follows_the_expectations_like_check_output() {
        let wx = named("wx-segment");
        // Dans le désordre : jamais satisfaites.
        let out = format!("{FIRMWARE_LOAD_FAILED} Boot0002: Load Error\n{WX_REFUSAL}\n");
        assert!(check_output(&out, &wx.expects).is_err());
        assert!(watched(&wx, &out).iter().all(|w| *w == Watch::Continue));
    }

    #[test]
    fn the_grace_period_is_two_seconds() {
        assert_eq!(GRACE, Duration::from_secs(2));
    }

    #[test]
    fn refusal_scenarios_wait_for_the_firmware_to_report_the_failure() {
        for name in [
            "corrupt-kernel",
            "lowhalf-segment",
            "wx-segment",
            "la57",
            "no-nx",
        ] {
            let s = named(name);
            assert_eq!(s.exit_code, None, "{name}");
            assert_eq!(
                s.expects.last(),
                Some(&contains(FIRMWARE_LOAD_FAILED)),
                "{name}"
            );
            assert!(s.forbids.contains(&"init: all checks passed"), "{name}");
        }
        // Le refus seul, sans le retour du chargeur au micrologiciel : non.
        let s = named("corrupt-kernel");
        let refused = "boot: error: bad ELF magic\n";
        assert!(verdict(&s, refused, &RunEnd::Matched, &[]).is_err());
        let failed = format!("{refused}{FIRMWARE_LOAD_FAILED} Boot0002 \"x\": Load Error\n");
        assert!(verdict(&s, &failed, &RunEnd::Matched, &[]).is_ok());
    }

    #[test]
    fn a_stopped_run_names_the_forbidden_text() {
        let s = named("corrupt-kernel");
        let out = "boot: error: bad ELF magic\ninit: all checks passed\n";
        let err = verdict(&s, out, &RunEnd::Stopped, &[]).unwrap_err();
        assert!(
            err.contains("texte interdit") && err.contains("init: all checks passed"),
            "{err}"
        );
        // Même après un délai dépassé, le texte interdit est le diagnostic.
        let err = verdict(&s, out, &RunEnd::TimedOut, &[]).unwrap_err();
        assert!(err.contains("init: all checks passed"), "{err}");
        // Un arrêt immédiat sans texte interdit n'est jamais un succès.
        let ok = format!("boot: error: bad ELF magic\n{FIRMWARE_LOAD_FAILED} x\n");
        assert!(verdict(&s, &ok, &RunEnd::Stopped, &[]).is_err());
    }

    #[test]
    fn countdown_texts_are_the_loader_rendering() {
        // Chaque seconde attendue par `menu-default` est la ligne que
        // `render_countdown` écrit pour un menu neuf (Silex sélectionné).
        let mut menu = basalte_bootmenu::Menu::new(2, MENU_TIMEOUT_TICKS);
        let mut rendered = Vec::new();
        while menu.seconds_left().is_some_and(|s| s > 0) {
            let mut line = String::new();
            basalte_bootmenu::render_countdown(&mut line, &menu).unwrap();
            if rendered.last() != Some(&line) {
                rendered.push(line);
            }
            let _ = menu.handle(basalte_bootmenu::Event::Tick);
        }
        let expected: Vec<String> = (1..=3)
            .rev()
            .map(|s| format!("{}\n", countdown_line(s)))
            .collect();
        assert_eq!(rendered, expected);
        let s = named("menu-default");
        for line in &expected {
            assert!(s.expects.contains(&contains(line.trim_end())), "{line}");
        }
        // `max_count` des scénarios de retour compte ces lignes-là.
        assert!(expected.iter().all(|l| l.starts_with(COUNTDOWN)));
    }

    #[test]
    fn menu_default_scenario_registers_testos_without_input() {
        let s = named("menu-default");
        assert_eq!(s.testos, Some(TESTOS));
        assert!(s.input.is_empty());
        let out = "Silex boot menu\n  2. Silex test OS\nBooting 1 in 3 s - press a number\n\
                   Booting 1 in 2 s - press a number\nBooting 1 in 1 s - press a number\ninit: all checks passed\n";
        assert!(verdict(&s, out, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_ok());
        // Le menu n'est pas réécrit en entier à chaque seconde.
        let repeated = format!("Silex boot menu\n{out}");
        assert!(verdict(&s, &repeated, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
        // Chaque seconde du compte à rebours est affichée, dans l'ordre.
        for second in ["3", "2", "1"] {
            let line = format!("Booting 1 in {second} s - press a number\n");
            let missing = out.replace(&line, "");
            let err = verdict(&s, &missing, &RunEnd::Exited(EXIT_SUCCESS), &[]).unwrap_err();
            assert!(err.contains(&format!("Booting 1 in {second} s")), "{err}");
        }
        let swapped = out
            .replace("in 2 s", "in X s")
            .replace("in 1 s", "in 2 s")
            .replace("in X s", "in 1 s");
        assert!(verdict(&s, &swapped, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
    }

    #[test]
    fn boot_scenario_requires_the_physmap_aliases_to_be_checked() {
        let boot = named("boot");
        let out = "boot: test kernel\nsilex 1.2.3\nmemory: 200 MiB usable\npaging: lower half unmapped\ninit: all checks passed\n";
        let err = verdict(&boot, out, &RunEnd::Exited(EXIT_SUCCESS), &[]).unwrap_err();
        assert!(err.contains("paging: physmap aliases checked"), "{err}");
    }

    #[test]
    fn every_booting_scenario_requires_a_plausible_count_of_checked_alias_pages() {
        // Au moins une page par segment du noyau (texte, constantes,
        // données) et toutes celles de la pile.
        assert_eq!(MIN_ALIAS_PAGES, 3 + basalte_boot_info::KERNEL_STACK_PAGES);
        for name in ["boot", "truncate", "unmapped"] {
            let s = named(name);
            let out = match name {
                "truncate" => TRUNCATE_OUT,
                "unmapped" => UNMAPPED_OUT,
                _ => BOOT_OUT,
            };
            assert!(
                verdict(&s, out, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_ok(),
                "{name}"
            );
            // Ligne sans compte (format d'avant) ou compte trop petit : refusé.
            for line in [
                "paging: physmap aliases checked\n".to_string(),
                format!(
                    "paging: physmap aliases checked ({} pages)\n",
                    MIN_ALIAS_PAGES - 1
                ),
            ] {
                let bad = out.replace("paging: physmap aliases checked (21 pages)\n", &line);
                let err = verdict(&s, &bad, &RunEnd::Exited(EXIT_SUCCESS), &[]).unwrap_err();
                assert!(
                    err.contains("paging: physmap aliases checked ("),
                    "{name}: {err}"
                );
            }
        }
    }

    /// Sortie complète du scénario `truncate`.
    const TRUNCATE_OUT: &str = "boot: test kernel\nsilex 1.2.3\nmemory: 3 MiB usable\nmemory: map truncated\n\
                                paging: lower half unmapped\npaging: physmap aliases checked (21 pages)\n\
                                paging: physmap non-RAM check skipped (map truncated)\n\
                                paging: usable regions mapped\nbootimg: 1 file, init 10256 bytes\ntime: utc 1796722784\nframes: 700 free of 700\ndma: none, no 16 MiB contiguous region\nheap: ok\ntraps: ok\nioapic: 24 pins masked (1 IOAPIC, 0 found unmasked)\ntsc: 3687 MHz, measured\napic: x2apic, timer 100 Hz\ntimer: 10 ticks\ndevices: none, memory map incomplete\ncaps: ok\ncpu: smep smap umip, xsave 832 bytes\ncpu: kpti off (rdcl_no)\nspec: v2 eibrs, ibpb on, stale immune, ret ok, bhi hw, ssb exposed, its immune\nentry: ok\npcid: off\nuser: init entered at 120 ms\ninit: started\npcid: page removed while inactive unreadable after reload\nfault: faulty child killed alone, dead with vector 14 at its address\nsched: alternated 3 times\ntls: ok\nfpu: ok\nclock: utc 1796722784\nwait: deadline never early, waiters woken in order, thread ends notified\nidle: timer interrupts taken while the core rested\nfutex: 2 woken by one wake, refusals and deadline checked\nlazy: 640 pages mapped in one call, taken on demand, protected and unmapped in pieces\nbig: 600-page seal resumed on WouldBlock, its death served in bounded steps\nresched: a lower band woke init, which ran before the caller resumed\ntree: kill took the subtree, granted handles used, a self-kill never resumed\norphan: a computing grandchild killed its parent, its loaded state forgotten at its end\nreap: a killed child died while another computed alone\ncalls: handles duplicated, described, destroyed; memory derived; DMA address; endpoint tag; MSI message; each refused\nping: sending 1\npong: received 1, replying 2\nping: received 2\ntransfer: 4 handles moved, rights reduced\ndeath: server died holding 1 call (peer closed), 2 queued calls kept\ndestroy: 2 queued callers closed, 2 queued receivers refused\nmulti: 3 receivers served 30 calls\ntimeout: ok\npeer: closed ok\nfault: probe killed (page fault at 0x0)\nfault: probe killed (stack overflow at 0x503ffffff8)\nfault: probe killed (kernel read at 0xffffffff80000000, protection)\nfault: probe killed (invalid opcode with ac set), ac and non-canonical rsp spins interrupted\nvm: 100 MiB mapped, first and last page touched\nabi: hostile arguments refused\ninit: all checks passed\npcid: 1 reloads after an inactive unmap, all flushed\nphysmap: 2 large pages split by seals, 2 kernel frames\n";

    /// Sortie complète du scénario `unmapped`.
    const UNMAPPED_OUT: &str = "boot: test kernel\nsilex 1.2.3\nmemory: 100 MiB usable\nmemory: unmapped regions reserved\n\
                                paging: lower half unmapped\npaging: physmap aliases checked (21 pages)\n\
                                paging: physmap excludes non-RAM (0xa0000 unmapped)\n\
                                paging: usable regions mapped\nbootimg: 1 file, init 10256 bytes\ntime: utc 1796722784\nframes: 25000 free of 25000\ndma: none, no 16 MiB contiguous region\nheap: ok\ntraps: ok\nioapic: 24 pins masked (1 IOAPIC, 0 found unmasked)\ntsc: 3687 MHz, measured\napic: x2apic, timer 100 Hz\ntimer: 10 ticks\ndevices: none, memory map incomplete\ncaps: ok\ncpu: smep smap umip, xsave 832 bytes\ncpu: kpti off (rdcl_no)\nspec: v2 eibrs, ibpb on, stale immune, ret ok, bhi hw, ssb exposed, its immune\nentry: ok\npcid: off\nuser: init entered at 120 ms\ninit: started\npcid: page removed while inactive unreadable after reload\nfault: faulty child killed alone, dead with vector 14 at its address\nsched: alternated 3 times\ntls: ok\nfpu: ok\nclock: utc 1796722784\nwait: deadline never early, waiters woken in order, thread ends notified\nidle: timer interrupts taken while the core rested\nfutex: 2 woken by one wake, refusals and deadline checked\nlazy: 640 pages mapped in one call, taken on demand, protected and unmapped in pieces\nbig: 600-page seal resumed on WouldBlock, its death served in bounded steps\nresched: a lower band woke init, which ran before the caller resumed\ntree: kill took the subtree, granted handles used, a self-kill never resumed\norphan: a computing grandchild killed its parent, its loaded state forgotten at its end\nreap: a killed child died while another computed alone\ncalls: handles duplicated, described, destroyed; memory derived; DMA address; endpoint tag; MSI message; each refused\nping: sending 1\npong: received 1, replying 2\nping: received 2\ntransfer: 4 handles moved, rights reduced\ndeath: server died holding 1 call (peer closed), 2 queued calls kept\ndestroy: 2 queued callers closed, 2 queued receivers refused\nmulti: 3 receivers served 30 calls\ntimeout: ok\npeer: closed ok\nfault: probe killed (page fault at 0x0)\nfault: probe killed (stack overflow at 0x503ffffff8)\nfault: probe killed (kernel read at 0xffffffff80000000, protection)\nfault: probe killed (invalid opcode with ac set), ac and non-canonical rsp spins interrupted\nvm: 100 MiB mapped, first and last page touched\nabi: hostile arguments refused\ninit: all checks passed\npcid: 1 reloads after an inactive unmap, all flushed\nphysmap: 2 large pages split by seals, 2 kernel frames\n";

    #[test]
    fn boot_scenario_requires_non_ram_to_be_left_out_of_the_physmap() {
        let boot = named("boot");
        let out = "boot: test kernel\nsilex 1.2.3\nmemory: 200 MiB usable\npaging: lower half unmapped\n\
                   paging: physmap aliases checked (21 pages)\ninit: all checks passed\n";
        let err = verdict(&boot, out, &RunEnd::Exited(EXIT_SUCCESS), &[]).unwrap_err();
        assert!(err.contains(NON_RAM_UNMAPPED), "{err}");
        // Contrôle sauté (adresse rangée dans la mémoire vive) : refusé
        // aussi, la carte d'OVMF ne la range jamais ainsi.
        let skipped = out.replace(
            "init: all checks passed",
            "paging: physmap non-RAM check skipped (0xa0000 listed as RAM)\ninit: all checks passed",
        );
        assert!(verdict(&boot, &skipped, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
        let checked = out.replace(
            "init: all checks passed",
            &format!("{NON_RAM_UNMAPPED}\n{USABLE_MAPPED}\nbootimg: 1 file, init 10256 bytes\ntime: utc 1796722784\nframes: 61000 free of 61000\ndma: 16 MiB at 0x1000000\nheap: ok\ntraps: ok\nioapic: 24 pins masked (1 IOAPIC, 0 found unmasked)\ntsc: 3687 MHz, measured\napic: x2apic, timer 100 Hz\ntimer: 10 ticks\ndevices: ECAM 0xe0000000-0xf0000000 derivable (1 range), 2 reserved firmware ranges refused\ncaps: ok\ncpu: smep smap umip, xsave 832 bytes\ncpu: kpti off (rdcl_no)\nspec: v2 eibrs, ibpb on, stale immune, ret ok, bhi hw, ssb exposed, its immune\nentry: ok\npcid: off\nuser: init entered at 120 ms\ninit: started\npcid: page removed while inactive unreadable after reload\nfault: faulty child killed alone, dead with vector 14 at its address\nsched: alternated 3 times\ntls: ok\nfpu: ok\nclock: utc 1796722784\nwait: deadline never early, waiters woken in order, thread ends notified\nidle: timer interrupts taken while the core rested\nfutex: 2 woken by one wake, refusals and deadline checked\nlazy: 640 pages mapped in one call, taken on demand, protected and unmapped in pieces\nbig: 600-page seal resumed on WouldBlock, its death served in bounded steps\nresched: a lower band woke init, which ran before the caller resumed\ntree: kill took the subtree, granted handles used, a self-kill never resumed\norphan: a computing grandchild killed its parent, its loaded state forgotten at its end\nreap: a killed child died while another computed alone\ncalls: handles duplicated, described, destroyed; memory derived; DMA address; endpoint tag; MSI message; each refused\nping: sending 1\npong: received 1, replying 2\nping: received 2\ntransfer: 4 handles moved, rights reduced\ndeath: server died holding 1 call (peer closed), 2 queued calls kept\ndestroy: 2 queued callers closed, 2 queued receivers refused\nmulti: 3 receivers served 30 calls\ntimeout: ok\npeer: closed ok\nfault: probe killed (page fault at 0x0)\nfault: probe killed (stack overflow at 0x503ffffff8)\nfault: probe killed (kernel read at 0xffffffff80000000, protection)\nfault: probe killed (invalid opcode with ac set), ac and non-canonical rsp spins interrupted\nvm: 100 MiB mapped, first and last page touched\nabi: hostile arguments refused\ninit: all checks passed\npcid: 1 reloads after an inactive unmap, all flushed\nphysmap: 2 large pages split by seals, 2 kernel frames"),
        );
        assert!(verdict(&boot, &checked, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_ok());
    }

    #[test]
    fn boot_scenario_forbids_the_menu() {
        let boot = named("boot");
        let out = BOOT_OUT;
        assert!(verdict(&boot, out, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_ok());
        let with_menu = format!("Silex boot menu\n{out}");
        assert!(verdict(&boot, &with_menu, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
    }

    #[test]
    fn registration_requires_the_message_and_a_clean_exit() {
        let ok = "testos: registered\n";
        assert!(registration_verdict(ok, &RunEnd::Exited(EXIT_SUCCESS)).is_ok());
        for (out, end) in [
            ("", RunEnd::Exited(EXIT_SUCCESS)),
            (ok, RunEnd::Exited(EXIT_FAILURE)),
            (ok, RunEnd::TimedOut),
            ("testos: started\n", RunEnd::Exited(EXIT_SUCCESS)),
        ] {
            let err = registration_verdict(out, &end).unwrap_err();
            assert!(err.contains("inscription"), "{err}");
        }
    }

    #[test]
    fn lowhalf_segment_scenario_requires_the_reason() {
        let s = named("lowhalf-segment");
        assert_eq!(s.kernel_image, KernelImage::LowerHalfSegment);
        let out = format!(
            "boot: error: cannot map kernel: segment below kernel base\nboot: freed\n{FAILED}"
        );
        assert!(verdict(&s, &out, &RunEnd::Matched, &[]).is_ok());
        let bare = format!("boot: error: cannot map kernel\nboot: freed\n{FAILED}");
        assert!(verdict(&s, &bare, &RunEnd::Matched, &[]).is_err());
    }

    #[test]
    fn verdict_without_exit_code_accepts_a_match() {
        let s = scenarios("1.2.3")
            .into_iter()
            .find(|s| s.name == "corrupt-kernel")
            .unwrap();
        let out = format!("boot: error: bad ELF magic\n{FAILED}");
        assert!(verdict(&s, &out, &RunEnd::Matched, &[]).is_ok());
        assert!(verdict(&s, "", &RunEnd::Matched, &[]).is_err());
    }

    #[test]
    fn the_wall_interval_runs_from_the_start_line_to_the_next_end_line() {
        use std::time::Instant;
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let out = "a\ntick-wall: start\nx\ntick-wall: 200 ticks\n";
        let stamps = [(0, ms(0)), (2, ms(1000)), (19, ms(2000)), (21, ms(3100))];
        let interval = |out, stamps: &[(usize, Instant)]| {
            wall_interval(out, stamps, TICK_WALL_START, &tick_wall_end())
        };
        assert_eq!(interval(out, &stamps), Some(Duration::from_millis(2100)));
        // Fin absente, ou seulement avant le début : pas d'intervalle.
        assert_eq!(interval("tick-wall: start\n", &stamps[..1]), None);
        let reversed = "tick-wall: 200 ticks\ntick-wall: start\n";
        assert_eq!(interval(reversed, &[(0, ms(0)), (21, ms(5))]), None);
    }

    #[test]
    fn the_tick_wall_scenario_times_200_ticks_against_the_host_clock() {
        use std::time::Instant;
        let s = named("tick-wall");
        assert_eq!(s.kernel_features, ["selftest-tick-wall"]);
        assert!(!s.serial, "bornes larges : pas besoin d'être seul");
        let wall = s.wall.clone().expect("tick-wall chronométré");
        // 200 battements à 100 Hz : 2 s. Une base de temps fausse d'un
        // facteur 1,5 (ou d'un quart en trop vite) sort des bornes.
        let expected = Duration::from_millis(WALL_CHECK_TICKS * 1000 / TICK_HZ);
        assert!(wall.min < expected && expected < wall.max);
        assert!(wall.max < expected * 3 / 2 + Duration::from_millis(1));
        assert!(wall.min > expected * 3 / 4);
        let t0 = Instant::now();
        let end = tick_wall_end();
        let out = format!("{TICK_WALL_START}\n{end}\n");
        let after = |ms| {
            [
                (0, t0),
                (TICK_WALL_START.len() + 1, t0 + Duration::from_millis(ms)),
            ]
        };
        assert!(check_wall(&s, &out, &after(2000)).is_ok());
        assert!(check_wall(&s, &out, &after(1500)).is_err());
        assert!(check_wall(&s, &out, &after(3100)).is_err());
        assert!(check_wall(&s, "", &[]).is_err());
        // Les deux lignes sont aussi des attentes ordinaires.
        assert!(s.expects.contains(&contains(TICK_WALL_START)));
        assert!(s.expects.contains(&contains(&end)));
        assert!(s.expects.contains(&contains("init: all checks passed")));
        // Aucun autre scénario n'est chronométré.
        for other in scenarios("1.2.3") {
            if other.name != "tick-wall" {
                assert!(other.wall.is_none(), "{}", other.name);
                assert!(check_wall(&other, "", &[]).is_ok());
            }
        }
    }

    #[test]
    fn booting_scenarios_require_the_tsc_line() {
        for name in ["boot", "no-x2apic", "big-memory", "tick-wall"] {
            assert!(named(name).expects.contains(&TSC_LINE.clone()), "{name}");
        }
        assert!(TSC_LINE.matches("tsc: 3687 MHz, measured"));
        assert!(TSC_LINE.matches("tsc: 2400 MHz, cpuid (measured 2400 MHz)"));
        assert!(!TSC_LINE.matches("tsc: implausible"));
    }

    #[test]
    fn the_acpi_reserved_scenario_hides_the_acpi_regions_and_expects_a_full_boot() {
        let s = named("acpi-reserved");
        assert_eq!(s.boot_features, ["selftest-acpi-reserved"]);
        assert!(s.kernel_features.is_empty());
        let ok = "silex 1.2.3\nheap: ok\ntraps: ok\nioapic: 24 pins masked (1 IOAPIC, 0 found unmasked)\ntsc: 3687 MHz, measured\n\
                  apic: x2apic, timer 100 Hz\ntimer: 10 ticks\ndevices: ECAM 0xe0000000-0xf0000000 derivable (1 range), 2 reserved firmware ranges refused\ncaps: ok\ncpu: smep smap umip, xsave 832 bytes\ncpu: kpti off (rdcl_no)\nspec: v2 eibrs, ibpb on, stale immune, ret ok, bhi hw, ssb exposed, its immune\nentry: ok\npcid: off\nuser: init entered at 120 ms\ninit: started\npcid: page removed while inactive unreadable after reload\nfault: faulty child killed alone, dead with vector 14 at its address\nsched: alternated 3 times\ntls: ok\nfpu: ok\nclock: utc 1796722784\nwait: deadline never early, waiters woken in order, thread ends notified\nidle: timer interrupts taken while the core rested\nfutex: 2 woken by one wake, refusals and deadline checked\nlazy: 640 pages mapped in one call, taken on demand, protected and unmapped in pieces\nbig: 600-page seal resumed on WouldBlock, its death served in bounded steps\nresched: a lower band woke init, which ran before the caller resumed\ntree: kill took the subtree, granted handles used, a self-kill never resumed\norphan: a computing grandchild killed its parent, its loaded state forgotten at its end\nreap: a killed child died while another computed alone\ncalls: handles duplicated, described, destroyed; memory derived; DMA address; endpoint tag; MSI message; each refused\nping: sending 1\npong: received 1, replying 2\nping: received 2\ntransfer: 4 handles moved, rights reduced\ndeath: server died holding 1 call (peer closed), 2 queued calls kept\ndestroy: 2 queued callers closed, 2 queued receivers refused\nmulti: 3 receivers served 30 calls\ntimeout: ok\npeer: closed ok\nfault: probe killed (page fault at 0x0)\nfault: probe killed (stack overflow at 0x503ffffff8)\nfault: probe killed (kernel read at 0xffffffff80000000, protection)\nfault: probe killed (invalid opcode with ac set), ac and non-canonical rsp spins interrupted\nvm: 100 MiB mapped, first and last page touched\nabi: hostile arguments refused\ninit: all checks passed\npcid: 1 reloads after an inactive unmap, all flushed\nphysmap: 2 large pages split by seals, 2 kernel frames\n";
        assert!(verdict(&s, ok, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_ok());
        let refused = "silex 1.2.3\nheap: ok\ntraps: ok\n\
                       panic: acpi: table at 0x7fb7e014 not readable\n";
        assert!(verdict(&s, refused, &RunEnd::Exited(EXIT_FAILURE), &[]).is_err());
    }
}
