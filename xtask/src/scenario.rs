//! Scénarios de test QEMU et vérification de la sortie série.

use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::Duration;

use basalte_arch::qemu;
use galet_bootmenu::{
    COUNTDOWN_PREFIX, DIAGNOSTIC_LABEL, Event, FIRMWARE_WATCHDOG_SECS, Launch, LaunchOutcome,
    LogReport, MAX_ENTRIES, MAX_OTHER_ENTRIES, MENU_TIMEOUT_TICKS, MENU_TITLE, Menu, MoreEntries,
    SELFTEST_LOG, SkippedEntry, TICK_MS, entry_label, render_countdown, testos,
};

use galet_gfx::{Kept, ScreenNote, Theme, Why};

use crate::build::{KernelImage, Package, Variant};
use crate::qemu::MEMORY_MIB;
use crate::runner::{Input, RunEnd, Watch};

/// Code de sortie QEMU après l'écriture de `qemu::EXIT_SUCCESS` sur
/// `isa-debug-exit` (33).
pub const EXIT_SUCCESS: i32 = qemu::exit_status(qemu::EXIT_SUCCESS);

/// Code de sortie QEMU après l'écriture de `qemu::EXIT_FAILURE` (35).
#[cfg(test)]
pub const EXIT_FAILURE: i32 = qemu::exit_status(qemu::EXIT_FAILURE);

/// Une attente sur la sortie série.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expect {
    /// Une ligne contenant ce texte.
    Contains(String),
    /// Une ligne où `text` est suivi immédiatement d'un nombre `>= min`.
    AtLeast { text: &'static str, min: u64 },
    /// Une ligne contenant chacun de ces textes.
    AllOf(Vec<String>),
}

impl Expect {
    fn matches(&self, line: &str) -> bool {
        match self {
            Self::Contains(text) => line.contains(text),
            Self::AtLeast { text, min } => number_after(line, text).is_some_and(|n| n >= *min),
            Self::AllOf(texts) => texts.iter().all(|text| line.contains(text)),
        }
    }

    fn describe(&self) -> String {
        match self {
            Self::Contains(text) => format!("« {text} »"),
            Self::AtLeast { text, min } => format!("« {text}<n> » avec n >= {min}"),
            Self::AllOf(texts) => {
                let texts: Vec<String> = texts.iter().map(|t| format!("« {t} »")).collect();
                format!("une ligne avec {}", texts.join(" et "))
            }
        }
    }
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
    /// `Some` : exécution préalable de `galet-testos` en `BOOTX64.EFI`, qui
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
    /// Propriétés ajoutées à la machine de QEMU (`-machine q35,…`) : vide
    /// partout, sauf les scénarios SMBIOS (`smbios-entry-point-type=32`
    /// ou `=64` : jamais le défaut de QEMU).
    pub machine_flags: &'static [&'static str],
    /// Scénario lent : lancé seulement par `cargo xtask test --slow`.
    pub slow: bool,
    /// Scénario sensible au temps (sa vérification dépend de la vitesse de
    /// la machine) : exécuté seul, jamais en même temps qu'un autre, quel
    /// que soit le nombre de tâches (`parallel::schedule`).
    pub serial: bool,
    /// Délai propre au scénario ; `None` : le délai commun.
    pub timeout: Option<Duration>,
    /// Carte graphique de la machine virtuelle : aucune (pas de GOP, menu
    /// texte : les scénarios lisent le menu sur la série), ou la VGA de
    /// QEMU (menu graphique).
    pub display: Display,
    /// Captures d'écran prises pendant l'exécution (`screendump` du
    /// moniteur, envoyé par une entrée de [`shot_input`]) et comparées,
    /// après elle, au menu attendu rendu sur l'hôte par `galet-gfx`.
    pub shots: Vec<Shot>,
    /// Vrai : une réinitialisation de la machine la redémarre (deux
    /// démarrages enchaînés) ; sinon elle arrête QEMU.
    pub reboots: bool,
    /// Fichiers posés sur l'ESP avant le lancement (chemin, contenu).
    pub esp_before: &'static [(&'static str, &'static str)],
    /// Fichiers de l'ESP vérifiés après l'exécution.
    pub esp_after: &'static [EspFile],
}

/// Ce qu'un fichier de l'ESP doit être après l'exécution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EspFile {
    /// Chemin relatif à la racine de l'ESP.
    pub path: &'static str,
    /// Contenu exact attendu ; `None` : le fichier ne doit pas exister.
    pub content: Option<&'static str>,
}

/// Vérifie les fichiers `expected` de l'ESP après l'exécution ; `read` rend
/// le contenu d'un fichier du volume, `None` s'il n'existe pas. Un volume
/// illisible est un échec, jamais un fichier absent.
pub fn verify_esp(
    read: impl Fn(&str) -> Result<Option<Vec<u8>>, String>,
    expected: &[EspFile],
) -> Result<(), String> {
    for file in expected {
        match (file.content, read(file.path)?) {
            (None, None) => {}
            (None, Some(_)) => return Err(format!("fichier inattendu sur l'ESP : {}", file.path)),
            (Some(_), None) => return Err(format!("fichier absent de l'ESP : {}", file.path)),
            (Some(want), Some(got)) if got != want.as_bytes() => {
                return Err(format!(
                    "contenu inattendu de {} : {:?}",
                    file.path,
                    String::from_utf8_lossy(&got)
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Carte graphique d'un scénario.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Display {
    /// `-vga none` : OVMF n'a pas de GOP, le chargeur affiche le menu texte.
    NoGop,
    /// La VGA standard de QEMU : GOP au format BGR, menu graphique.
    Vga,
    /// La même, avec cette mémoire vidéo en Mio : OVMF n'offre que les
    /// modes qui y tiennent, une autre liste de modes que [`Self::Vga`].
    VgaMemory(u32),
    /// Deux cartes : la VGA à 8 Mio (1 920 × 1 080 au plus) puis une
    /// `bochs-display` à 16 Mio (2 560 × 1 600) ; OVMF publie plusieurs
    /// poignées GOP, dont celle de sa console.
    TwoCards,
}

impl Display {
    /// Vrai avec une carte graphique (GOP, menu graphique).
    pub const fn is_graphic(self) -> bool {
        !matches!(self, Self::NoGop)
    }

    /// Mémoire vidéo demandée, en Mio ; `None` : celle de QEMU.
    pub const fn video_memory_mib(self) -> Option<u32> {
        match self {
            Self::VgaMemory(mib) => Some(mib),
            Self::TwoCards => Some(8),
            Self::NoGop | Self::Vga => None,
        }
    }

    /// Vrai avec une seconde carte graphique.
    pub const fn has_second_card(self) -> bool {
        matches!(self, Self::TwoCards)
    }
}

/// Une capture d'écran attendue : nom du fichier et état du menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shot {
    /// Nom de la capture (`<dossier cible>/screens/<scénario>/<nom>.ppm`).
    pub name: &'static str,
    /// Menu attendu à l'écran.
    pub screen: Screen,
}

/// État attendu du menu graphique : menu neuf (Silex et `galet-testos`,
/// Silex choisi, compte à rebours de 3 s) dans le thème donné, après ces
/// touches puis ces secondes écoulées.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Screen {
    pub theme: Theme,
    /// Ce que l'habillage du menu dit du mode d'écran.
    pub note: ScreenNote,
    /// Touches UEFI (code de balayage, caractère).
    pub keys: &'static [(u16, u16)],
    pub seconds: u32,
    /// Vrai : la capture doit montrer le bandeau d'erreur du chargeur
    /// (`galet_gfx::error_band`) en haut de l'écran, quel que soit le
    /// reste ; le menu n'est pas comparé.
    pub band: bool,
    /// Vrai : la capture doit montrer les cinq jalons du chargeur en bas à
    /// droite de l'écran (`galet_gfx::handoff_mark`), et aucun de ceux du
    /// noyau ; le reste n'est pas comparé.
    pub marks: bool,
    /// `Some(n)` : la capture doit montrer les petits pavés de la sortie
    /// des services de démarrage (`galet_gfx::exit_mark`) pour `n`
    /// tentatives refusées, puis ceux d'une tentative acceptée s'il en
    /// reste une.
    pub exit_marks: Option<usize>,
    /// Vrai : la capture doit montrer des lignes écrites par le chargeur
    /// lui-même dans le tampon d'image (`galet_gfx::console_line`), ce
    /// qu'il fait dans le mode d'écran qu'il a posé.
    pub lines: bool,
}

/// Chemin d'une capture d'écran de `scenario`.
pub fn shot_path(scenario: &str, shot: &str) -> PathBuf {
    crate::build::target_dir()
        .join("screens")
        .join(scenario)
        .join(format!("{shot}.ppm"))
}

/// Entrée qui capture l'écran dans [`shot_path`] dès que `trigger`
/// apparaît : la machine est suspendue le temps de la capture (`stop`,
/// `screendump`, `cont` au moniteur), qu'aucune seconde du compte à
/// rebours ne change l'image entre-temps.
pub fn shot_input(trigger: &'static str, scenario: &str, shot: &str) -> Input {
    let path = shot_path(scenario, shot);
    let text = format!(
        "{MONITOR_TOGGLE}stop\nscreendump {}\ncont\n{MONITOR_TOGGLE}",
        path.display()
    );
    Input::on(trigger, text.leak())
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

/// Mise en place de `galet-testos` pour un scénario.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Testos {
    /// Fonctionnalités de compilation de `galet-testos` : choisissent ce que
    /// l'exécution d'inscription écrit (`register-return` : données
    /// optionnelles qui le font rendre la main au lieu d'arrêter QEMU).
    pub features: &'static [&'static str],
    /// `EFI/testos/testos.efi` présent sur l'ESP de l'exécution vérifiée ;
    /// absent, `Boot0100` désigne un fichier introuvable.
    pub on_esp: bool,
}

/// `galet-testos` inscrit par défaut et présent sur l'ESP.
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

/// Vrai si la sortie contient `panic:` alors qu'aucune attente ne l'annonce.
pub fn has_unexpected_panic(output: &str, expects: &[Expect]) -> bool {
    const PANIC: &str = "panic:";
    output.contains(PANIC)
        && !expects.iter().any(|e| match e {
            Expect::Contains(t) => t.contains(PANIC),
            Expect::AllOf(texts) => texts.iter().any(|t| t.contains(PANIC)),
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

/// Invite du chargeur sous une erreur du chargement : l'erreur reste à
/// l'écran, une touche ramène au menu.
pub const RETURN_PROMPT: &str = "Appuyez sur une touche pour revenir au menu.";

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

/// Verdict de l'exécution d'inscription de `galet-testos` : message
/// `testos: registered` et sortie de QEMU avec le code de succès.
pub fn registration_verdict(output: &str, end: &RunEnd) -> Result<(), String> {
    if output.contains(testos::REGISTERED) && *end == RunEnd::Exited(EXIT_SUCCESS) {
        Ok(())
    } else {
        Err(format!(
            "phase d'inscription de galet-testos en échec (« {} » et code \
             {EXIT_SUCCESS} attendus, obtenu {end:?})",
            testos::REGISTERED
        ))
    }
}

fn contains(text: &str) -> Expect {
    Expect::Contains(text.to_string())
}

/// Les scénarios de test, pour la version `version` du système.
pub fn scenarios() -> Vec<Scenario> {
    listed_scenarios()
}

/// Les scénarios écrits un à un (voir [`scenarios`]).
fn listed_scenarios() -> Vec<Scenario> {
    vec![
        Scenario {
            name: "corrupt-kernel",
            purpose: "un noyau invalide est refusé, le micrologiciel reprend la main",
            boot_features: &[],
            kernel_image: KernelImage::Garbage,
            expects: vec![
                contains("boot: error: bad ELF magic"),
                // En clair : ce qui se passe, puis quoi faire.
                contains(", ou ce n'est pas un noyau de Silex."),
                contains("Que faire : r"),
                contains(RETURN_PROMPT),
                contains(MENU_TITLE),
            ],
            exit_code: None,
            forbids_before_input: &[],
            forbids: vec!["init: all checks passed"],
            testos: None,
            input: vec![Input::on(RETURN_PROMPT, "x")],
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            machine_flags: &[],
            slow: false,
            serial: false,
            display: Display::NoGop,
            shots: vec![],
            timeout: None,
            reboots: false,
            esp_before: &[],
            esp_after: &[],
        },
        Scenario {
            name: "menu-default",
            purpose: "le menu montre un autre système ; le compte à rebours démarre Silex",
            boot_features: &[],
            kernel_image: KernelImage::Built,
            expects: vec![
                contains(MENU_TITLE),
                // Silex est nommé par la version de son noyau.
                Expect::AtLeast {
                    text: "> 1. Silex ",
                    min: 0,
                },
                contains(&TESTOS_ENTRY),
                // Chaque seconde du compte à rebours, dans l'ordre.
                contains(&countdown_line(3)),
                contains(&countdown_line(2)),
                contains(&countdown_line(1)),
                contains("marrage de Silex"),
                Expect::AllOf(vec![
                    "boot: memory map: ".to_string(),
                    " RAM ranges (limit 256)".to_string(),
                ]),
                contains("boot: leaving the firmware, starting the kernel"),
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
            machine_flags: &[],
            slow: false,
            serial: false,
            display: Display::NoGop,
            shots: vec![],
            timeout: None,
            reboots: false,
            esp_before: &[],
            esp_after: &[],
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
            name: "lowhalf-segment",
            purpose: "un segment du noyau dans la moitié basse est refusé, la mémoire rendue",
            boot_features: &["selftest"],
            kernel_image: KernelImage::LowerHalfSegment,
            expects: vec![
                contains("boot: error: cannot map kernel: segment below kernel base"),
                contains("boot: freed"),
                contains(RETURN_PROMPT),
                contains(MENU_TITLE),
            ],
            exit_code: None,
            forbids_before_input: &[],
            forbids: vec!["init: all checks passed", "boot: LEAKED", "boot: OVERFREED"],
            testos: None,
            input: vec![Input::on(RETURN_PROMPT, "x")],
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            machine_flags: &[],
            slow: false,
            serial: false,
            display: Display::NoGop,
            shots: vec![],
            timeout: None,
            reboots: false,
            esp_before: &[],
            esp_after: &[],
        },
        Scenario {
            name: "wx-segment",
            purpose: "un segment inscriptible et exécutable est refusé",
            boot_features: &[],
            kernel_image: KernelImage::WritableExecutableSegment,
            expects: vec![
                contains(WX_REFUSAL),
                contains(RETURN_PROMPT),
                contains(MENU_TITLE),
            ],
            exit_code: None,
            forbids_before_input: &[],
            forbids: vec!["init: all checks passed"],
            testos: None,
            input: vec![Input::on(RETURN_PROMPT, "x")],
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            machine_flags: &[],
            slow: false,
            serial: false,
            display: Display::NoGop,
            shots: vec![],
            timeout: None,
            reboots: false,
            esp_before: &[],
            esp_after: &[],
        },
        Scenario {
            name: "la57",
            purpose: "un micrologiciel en pagination à 5 niveaux est refusé",
            // CR4 lu par le chargeur marqué LA57 : seule l'entrée de la
            // décision change, le refus lui-même est le vrai.
            boot_features: &["selftest-la57"],
            kernel_image: KernelImage::Built,
            expects: vec![
                contains("boot: error: unsupported paging mode"),
                contains(RETURN_PROMPT),
                contains(MENU_TITLE),
            ],
            exit_code: None,
            forbids_before_input: &[],
            forbids: vec!["init: all checks passed"],
            testos: None,
            input: vec![Input::on(RETURN_PROMPT, "x")],
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            machine_flags: &[],
            slow: false,
            serial: false,
            display: Display::NoGop,
            shots: vec![],
            timeout: None,
            reboots: false,
            esp_before: &[],
            esp_after: &[],
        },
        Scenario {
            name: "no-nx",
            purpose: "un processeur sans NX est refusé avant toute allocation",
            // CPUID lu par le chargeur privé du bit NX : seule l'entrée de la
            // décision change, le refus lui-même est le vrai.
            boot_features: &["selftest-no-nx"],
            kernel_image: KernelImage::Built,
            expects: vec![
                contains("boot: error: unsupported CPU: no NX"),
                contains(RETURN_PROMPT),
                contains(MENU_TITLE),
            ],
            exit_code: None,
            forbids_before_input: &[],
            forbids: vec!["init: all checks passed"],
            testos: None,
            input: vec![Input::on(RETURN_PROMPT, "x")],
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            machine_flags: &[],
            slow: false,
            serial: false,
            display: Display::NoGop,
            shots: vec![],
            timeout: None,
            reboots: false,
            esp_before: &[],
            esp_after: &[],
        },
        Scenario {
            name: "chainload-fail",
            purpose: "un lancement manqué est signalé, le menu revient sans compte à rebours",
            boot_features: &[],
            kernel_image: KernelImage::Built,
            expects: vec![
                contains(MENU_TITLE),
                contains(&TESTOS_ENTRY),
                contains(&CANNOT_START_TESTOS),
                // Le code UEFI exact (`EFI_NOT_FOUND`) et le chemin essayé.
                contains("boot: LoadImage status 0x800000000000000e"),
                Expect::AllOf(vec!["boot: path ".to_string(), "HD(".to_string()]),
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
            input: pick_testos_then_silex_after(&CANNOT_START_TESTOS),
            // Un seul compte à rebours : celui du premier affichage.
            max_count: &[(COUNTDOWN, 1)],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            machine_flags: &[],
            slow: false,
            serial: false,
            display: Display::NoGop,
            shots: vec![],
            timeout: None,
            reboots: false,
            esp_before: &[],
            esp_after: &[],
        },
        Scenario {
            name: "returns",
            purpose: "une image qui rend la main ramène au menu, sans erreur",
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
            input: pick_testos_then_silex_after(&TESTOS_RETURNED),
            // Un seul compte à rebours : celui du premier affichage.
            max_count: &[(COUNTDOWN, 1)],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            machine_flags: &[],
            slow: false,
            serial: false,
            display: Display::NoGop,
            shots: vec![],
            timeout: None,
            reboots: false,
            esp_before: &[],
            esp_after: &[],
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
            machine_flags: &[],
            slow: false,
            serial: false,
            display: Display::NoGop,
            shots: vec![],
            timeout: None,
            reboots: false,
            esp_before: &[],
            esp_after: &[],
        },
        Scenario {
            name: "self-entries",
            purpose: "Silex est caché de son menu, le chargeur d'un autre volume proposé",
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
            machine_flags: &[],
            slow: false,
            serial: false,
            display: Display::NoGop,
            shots: vec![],
            timeout: None,
            reboots: false,
            esp_before: &[],
            esp_after: &[],
        },
        Scenario {
            name: "many-entries",
            purpose: "au-delà de huit systèmes, le menu dit combien il en cache ; une entrée trop grande est signalée",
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
                contains(&format!(
                    "{}. {}",
                    MAX_ENTRIES - 1,
                    testos::EXTRA_DESCRIPTION
                )),
                contains(&format!("{MAX_ENTRIES}. {DIAGNOSTIC_LABEL}")),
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
            machine_flags: &[],
            slow: false,
            serial: false,
            display: Display::NoGop,
            shots: vec![],
            timeout: None,
            reboots: false,
            esp_before: &[],
            esp_after: &[],
        },
        Scenario {
            name: "early-keys",
            purpose: "les touches frappées avant le menu sont ignorées, le compte à rebours va au bout",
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
            machine_flags: &[],
            slow: false,
            serial: false,
            display: Display::NoGop,
            shots: vec![],
            timeout: None,
            reboots: false,
            esp_before: &[],
            esp_after: &[],
        },
        Scenario {
            name: "outside-physmap",
            purpose: "une table du noyau hors de la projection physique est refusée, la mémoire rendue",
            // Table racine du noyau donnée pour non couverte au contrôle
            // final : seule l'entrée du contrôle change, le refus et la
            // libération des pages sont les vrais.
            boot_features: &["selftest", "selftest-outside-physmap"],
            kernel_image: KernelImage::Built,
            expects: vec![
                contains(OUTSIDE_PHYSMAP_REFUSAL),
                contains("boot: freed"),
                contains(RETURN_PROMPT),
                contains(MENU_TITLE),
            ],
            exit_code: None,
            forbids_before_input: &[],
            forbids: vec!["init: all checks passed", "boot: LEAKED", "boot: OVERFREED"],
            testos: None,
            input: vec![Input::on(RETURN_PROMPT, "x")],
            max_count: &[],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            machine_flags: &[],
            slow: false,
            serial: false,
            display: Display::NoGop,
            shots: vec![],
            timeout: None,
            reboots: false,
            esp_before: &[],
            esp_after: &[],
        },
        menu_text_fallback(),
        gfx_default(),
        gfx_scenario(
            "gfx-light",
            "menu graphique en thème clair (construction theme-light) ; le compte à rebours démarre Silex",
            &["test-build", "theme-light"],
            "gfx: output Framebuffer(Bgrx)",
            Shot {
                name: "attente-clair",
                screen: Screen {
                    theme: Theme::Light,
                    note: LARGEST,
                    keys: &[],
                    seconds: 0,
                    band: false,
                    marks: false,
                    exit_marks: None,
                    lines: false,
                },
            },
        ),
        gfx_blt(),
        gfx_framebuffer_null(),
        gfx_keys(),
        gfx_escape(),
        gfx_return_mode(),
        gfx_step_fallback(),
        mode_small_list(),
        mode_edid(),
        mode_refused(),
        mode_refused_escape(),
        mode_refused_chainload(),
        mode_refused_once(),
        mode_tiny_list(),
        mode_report(),
        mode_step(),
        mode_step_refused(),
        mode_two_cards(),
        error_screen(),
        band_scenario(
            "panic-shown",
            "une panique du chargeur s'écrit en bandeau rouge à l'écran et sur la console, au lieu d'un arrêt muet",
            &["selftest-panic"],
            &["boot: panic: selftest: deliberate panic at boot/src/main.rs:"],
            "boot: panic: selftest: deliberate panic",
        ),
        band_scenario(
            "panic-late",
            "une panique après la sortie des services de démarrage s'écrit encore à l'écran, sans le micrologiciel",
            &["selftest-panic-late"],
            &[
                "gfx: firmware left at attempt 1",
                "boot: panic: selftest: deliberate late panic at boot/src/main.rs:",
            ],
            "boot: panic: selftest: deliberate late panic",
        ),
        exit_refused(),
        exit_retry(),
        handoff_marks(),
        gfx_chainload_fail(),
        gfx_no_memory(),
        diagnostic(),
        silex_alone(),
        smbios(),
        smbios_3(),
        smbios_unreadable(),
        dmesg_recovered(),
        dmesg_rotated(),
        dmesg_corrupt(),
        dmesg_unverified(),
        dmesg_undeletable(),
        Scenario {
            name: "watchdog",
            purpose: "le menu arrêté survit au chien de garde du micrologiciel (5 min)",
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
            input: stop_then_silex_after_watchdog(),
            // Un seul démarrage du firmware ; le menu, et son seul
            // réaffichage complet à l'arrêt du compte à rebours.
            max_count: &[(FIRMWARE_BANNER, 1), (MENU_TITLE, 2)],
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            machine_flags: &[],
            slow: true,
            serial: false,
            display: Display::NoGop,
            shots: vec![],
            timeout: Some(Duration::from_secs(
                WATCHDOG_WAIT.as_secs() + FIRMWARE_WATCHDOG.as_secs() / 4,
            )),
            reboots: false,
            esp_before: &[],
            esp_after: &[],
        },
    ]
}

/// Déclencheur de la `n`-ième image rendue par le menu graphique (trace
/// `gfx: frame <n> rect …` des constructions de test).
fn frame(n: u32) -> &'static str {
    format!("gfx: frame {n} rect").leak()
}

/// Trace d'une touche lue par le menu graphique, et l'entrée choisie après
/// elle.
fn gfx_key(scan: u16, selected: usize) -> String {
    format!("gfx: key {scan:#x},0x0 selected Some({selected})")
}

/// Sous QEMU, OVMF ne donne pas d'EDID : le mode posé est le plus grand
/// offert, et l'habillage du menu le dit.
const LARGEST: ScreenNote = ScreenNote::Chosen(Why::Largest);

/// Menu graphique neuf, thème sombre.
const WAITING_DARK: Screen = Screen {
    theme: Theme::Dark,
    note: LARGEST,
    keys: &[],
    seconds: 0,
    band: false,
    marks: false,
    exit_marks: None,
    lines: false,
};

/// Flèches (séquences VT100 que le terminal série du micrologiciel
/// traduit en touches « haut » et « bas »).
const ARROW_DOWN: &str = "\x1b[B";
const ARROW_UP_TWICE: &str = "\x1b[A\x1b[A";

/// Base des scénarios du menu graphique : VGA de QEMU, `galet-testos`
/// inscrit (le menu a deux entrées), aucune ligne du menu texte.
fn gfx_base(
    name: &'static str,
    purpose: &'static str,
    features: &'static [&'static str],
) -> Scenario {
    Scenario {
        name,
        purpose,
        boot_features: features,
        kernel_image: KernelImage::Built,
        expects: vec![],
        exit_code: Some(EXIT_SUCCESS),
        forbids_before_input: &[],
        forbids: vec![
            MENU_TITLE,
            "gfx: arena KEPT",
            "gfx: arena short",
            "gfx: text menu",
        ],
        testos: Some(TESTOS),
        input: vec![],
        max_count: &[],
        memory_mib: MEMORY_MIB,
        cpu_flags: &[],
        machine_flags: &[],
        slow: false,
        serial: false,
        timeout: None,
        reboots: false,
        esp_before: &[],
        esp_after: &[],
        display: Display::Vga,
        shots: vec![],
    }
}

/// Menu graphique capturé à sa première image (`shot`), puis Silex
/// démarré par le compte à rebours, l'arène rendue.
fn gfx_scenario(
    name: &'static str,
    purpose: &'static str,
    features: &'static [&'static str],
    output: &str,
    shot: Shot,
) -> Scenario {
    Scenario {
        expects: vec![
            contains(output),
            contains(frame(1)),
            contains("gfx: arena freed"),
            contains("init: all checks passed"),
        ],
        forbids: vec![
            MENU_TITLE,
            "gfx: arena KEPT",
            "gfx: arena short",
            "gfx: text menu",
            testos::STARTED,
        ],
        input: vec![shot_input(frame(1), name, shot.name)],
        shots: vec![shot],
        ..gfx_base(name, purpose, features)
    }
}

/// Menu graphique par défaut : capturé neuf puis une seconde plus tard,
/// chaque seconde du compte à rebours redessinée, puis le vrai noyau de
/// Basalte démarré après le menu.
/// Trace de la lecture du noyau sur le volume.
const KERNEL_READ: &str = "gfx: read \\silex\\kernel.elf";

fn gfx_default() -> Scenario {
    let name = "gfx-default";
    Scenario {
        expects: vec![
            // Le noyau lu une fois, avant le menu (audit 5.1).
            contains(KERNEL_READ),
            contains("gfx: screen "),
            contains("gfx: mode 2560x1600 "),
            contains("gfx: output Framebuffer(Bgrx)"),
            contains(frame(1)),
            contains("gfx: first frame "),
            Expect::AllOf(vec![frame(2).to_string(), "countdown Some(2)".to_string()]),
            Expect::AllOf(vec![frame(3).to_string(), "countdown Some(1)".to_string()]),
            contains("gfx: arena freed"),
            // Sans EDID (OVMF n'en donne pas) : le plus grand mode de la
            // liste, et non celui qu'OVMF avait choisi.
            Expect::AllOf(vec![
                "boot: screen: 2560x1600 BGR at ".to_string(),
                ", largest mode offered (no EDID), firmware had ".to_string(),
            ]),
            // Fenêtre de l'écran dans les tables du noyau : non cachable.
            contains("gfx: screen window uncached Some(true)"),
            contains("init: all checks passed"),
        ],
        forbids: vec![
            MENU_TITLE,
            "gfx: arena KEPT",
            "gfx: arena short",
            "gfx: text menu",
            testos::STARTED,
        ],
        input: vec![
            shot_input(frame(1), name, "attente"),
            shot_input(frame(2), name, "attente-1s"),
        ],
        max_count: &[(KERNEL_READ, 1)],
        shots: vec![
            Shot {
                name: "attente",
                screen: WAITING_DARK,
            },
            Shot {
                name: "attente-1s",
                screen: Screen {
                    seconds: 1,
                    ..WAITING_DARK
                },
            },
        ],
        ..gfx_base(
            name,
            "menu graphique sombre par défaut, capturé et comparé ; le compte à rebours démarre le vrai noyau",
            &["test-build"],
        )
    }
}

/// Navigation au clavier dans le menu graphique : bas (capturé), deux fois
/// haut (la liste boucle : de la première ligne à la dernière), deux fois
/// bas (de la dernière à la première, puis la seconde), Entrée lancent
/// `galet-testos`.
fn gfx_keys() -> Scenario {
    let name = "gfx-keys";
    Scenario {
        expects: vec![
            contains(frame(1)),
            contains(&gfx_key(0x2, 1)),
            contains(frame(2)),
            contains(&gfx_key(0x1, 0)),
            // De la première ligne à la dernière : le diagnostic.
            contains(&gfx_key(0x1, 2)),
            contains(&gfx_key(0x2, 0)),
            contains(&gfx_key(0x2, 1)),
            contains("gfx: arena freed"),
            // L'autre système reçoit l'écran du micrologiciel.
            contains(FIRMWARE_MODE_AGAIN),
            contains(testos::STARTED_OK),
        ],
        forbids: vec![
            MENU_TITLE,
            "gfx: arena KEPT",
            "gfx: arena short",
            "gfx: text menu",
            "init: all checks passed",
        ],
        input: vec![
            Input::on(frame(1), ARROW_DOWN),
            shot_input(frame(2), name, "touche"),
            Input::on("", ARROW_UP_TWICE).after_waiting(Duration::from_millis(500)),
            Input::on("selected Some(2)", "\x1b[B\x1b[B\r")
                .after_waiting(Duration::from_millis(500)),
        ],
        shots: vec![Shot {
            name: "touche",
            screen: Screen {
                keys: &[(0x02, 0)],
                ..WAITING_DARK
            },
        }],
        ..gfx_base(
            name,
            "flèches (qui bouclent) et Entrée dans le menu graphique lancent l'autre système",
            &["test-build"],
        )
    }
}

/// Échap dans le menu graphique : console de secours, le menu texte prend
/// la suite avec la même entrée choisie ; `1` y démarre Silex.
fn gfx_escape() -> Scenario {
    Scenario {
        expects: vec![
            contains(frame(1)),
            contains(&gfx_key(0x2, 1)),
            contains("gfx: arena freed"),
            // Mode sûr : l'écran revient au mode du micrologiciel avant le
            // menu texte, et Silex démarre dans ce mode.
            contains(FIRMWARE_MODE_AGAIN),
            contains("gfx: text menu (console)"),
            contains(MENU_TITLE),
            contains(&TESTOS_SELECTED),
            Expect::AllOf(vec![
                "boot: screen: ".to_string(),
                ", firmware mode kept (text menu, safe mode)".to_string(),
            ]),
            // Le mode demandé avant le menu, et celui où l'écran est revenu.
            contains("boot: mode: asked 2560x1600, SetMode ok, now 1280x800"),
            contains("boot: menu: text (console)"),
            contains("init: all checks passed"),
        ],
        forbids: vec![
            "gfx: arena KEPT",
            "gfx: arena short",
            testos::STARTED,
            ", firmware had ",
        ],
        input: vec![
            Input::on(frame(1), ARROW_DOWN),
            Input::on(frame(2), "\x1b"),
            Input::on(MENU_TITLE, "1"),
        ],
        ..gfx_base(
            "gfx-escape",
            "Échap dans le menu graphique rend le menu texte (console de secours), même entrée choisie",
            &["test-build"],
        )
    }
}

/// `SetMode` refusé puis Échap (audit 4.2.1) : rien n'est à remettre, et
/// la raison du mode reste le refus ; ce n'est pas le mode sûr qui a gardé
/// l'écran dans le mode du micrologiciel.
fn mode_refused_escape() -> Scenario {
    Scenario {
        expects: vec![
            contains("gfx: screen SetMode refused"),
            contains(frame(1)),
            contains("gfx: text menu (console)"),
            contains(MENU_TITLE),
            Expect::AllOf(vec![
                "boot: screen: ".to_string(),
                ", firmware mode kept (SetMode refused)".to_string(),
            ]),
            contains("boot: menu: text (console)"),
            contains("init: all checks passed"),
        ],
        forbids: vec![
            "gfx: arena KEPT",
            "gfx: arena short",
            "(text menu, safe mode)",
            testos::STARTED,
            ", firmware had ",
        ],
        input: vec![Input::on(frame(1), "\x1b"), Input::on(MENU_TITLE, "1")],
        ..gfx_base(
            "mode-refused-escape",
            "SetMode refusé puis Échap : la ligne de l'écran garde la raison du refus, pas celle du mode sûr",
            &["selftest-setmode-refused"],
        )
    }
}

/// `SetMode` refusé, l'autre système lancé du menu graphique (audit
/// 4.2.6) : aucun mode n'est à remettre, mais la console du micrologiciel
/// est quand même réinitialisée (écran effacé, curseur rallumé) avant
/// le lancement, pour que l'autre système ne parte pas sur l'image du menu.
fn mode_refused_chainload() -> Scenario {
    Scenario {
        expects: vec![
            contains("gfx: screen SetMode refused"),
            contains(frame(1)),
            contains("gfx: arena freed"),
            // Écran effacé juste avant la ligne de testos (la couleur était
            // déjà le gris clair sur noir : OVMF n'écrit rien pour elle).
            Expect::AllOf(vec![
                CLEAR_SCREEN.to_string(),
                testos::STARTED_OK.to_string(),
            ]),
        ],
        forbids: vec![
            MENU_TITLE,
            "gfx: arena KEPT",
            "gfx: arena short",
            "gfx: text menu",
            "init: all checks passed",
        ],
        input: vec![Input::on(frame(1), ARROW_DOWN_THEN_ENTER)],
        ..gfx_base(
            "mode-refused-chainload",
            "SetMode refusé puis l'autre système lancé du menu graphique : la console est réinitialisée avant le lancement",
            &["selftest-setmode-refused"],
        )
    }
}

/// Repli en texte après un changement de mode par les flèches (audit
/// 4.2.6, `selftest-step-no-arena`) : une touche a été frappée, le menu
/// texte vient sans compte à rebours, l'entrée choisie gardée, et la
/// console est effacée (le menu graphique occupait l'écran).
fn gfx_step_fallback() -> Scenario {
    Scenario {
        expects: vec![
            contains(frame(1)),
            contains("gfx: step to "),
            contains("gfx: text menu (no arena)"),
            Expect::AllOf(vec![CLEAR_SCREEN.to_string(), MENU_TITLE.to_string()]),
            contains("boot: menu: text (no arena)"),
            contains("init: all checks passed"),
        ],
        forbids_before_input: &[("init: all checks passed", 1)],
        forbids: vec![
            "gfx: arena KEPT",
            "gfx: arena short",
            COUNTDOWN,
            testos::STARTED,
        ],
        input: vec![
            Input::on(frame(1), ARROW_RIGHT),
            Input::on(MENU_TITLE, "1").after_waiting(PAST_COUNTDOWN),
        ],
        ..gfx_base(
            "gfx-step-fallback",
            "menu graphique refusé après les flèches : le menu texte vient sans compte à rebours",
            &["selftest-step-no-arena"],
        )
    }
}

/// Un autre système change le mode d'écran et revient (audit 4.2.1) : le
/// mode du micrologiciel retenu reste celui d'avant le lancement, et la
/// ligne de l'écran le dit. Sous OVMF la réinitialisation de la console au
/// retour remet déjà le mode de la console : ce scénario ne montre pas le
/// défaut corrigé, il garde le chemin d'un système qui change de mode.
fn gfx_return_mode() -> Scenario {
    Scenario {
        expects: vec![
            contains(frame(1)),
            contains(testos::STARTED_MODE_CHANGED),
            contains(&TESTOS_RETURNED),
            contains(frame(1)),
            Expect::AllOf(vec![
                "boot: screen: 2560x1600 BGR at ".to_string(),
                ", firmware had 1280x800".to_string(),
            ]),
            contains("init: all checks passed"),
        ],
        forbids: vec![
            MENU_TITLE,
            "gfx: arena KEPT",
            "gfx: arena short",
            "gfx: text menu",
        ],
        testos: Some(Testos {
            features: &["register-return-mode"],
            on_esp: true,
        }),
        input: vec![
            Input::on(frame(1), ARROW_DOWN_THEN_ENTER),
            Input::on(testos::STARTED_MODE_CHANGED, ""),
            Input::on(frame(1), "\x1b[A\r"),
        ],
        ..gfx_base(
            "gfx-return-mode",
            "un système qui change le mode d'écran et revient : le mode du micrologiciel retenu reste celui d'avant",
            &["test-build"],
        )
    }
}

/// `FrameBufferBase` nul (audit 4.2.2, `selftest-framebuffer-null`) : le
/// menu graphique passe par `Blt` au lieu de tomber en texte ; aucun mode
/// n'est posé pour le noyau, qui démarre sans écran.
fn gfx_framebuffer_null() -> Scenario {
    Scenario {
        expects: vec![
            contains("gfx: output Blt"),
            contains(frame(1)),
            contains("gfx: arena freed"),
            contains("no screen for the kernel"),
            contains("boot: menu: graphical"),
            contains("init: all checks passed"),
        ],
        forbids: vec![
            MENU_TITLE,
            "gfx: arena KEPT",
            "gfx: arena short",
            "gfx: text menu",
            testos::STARTED,
        ],
        ..gfx_base(
            "gfx-framebuffer-null",
            "tampon d'image annoncé à l'adresse nulle : menu graphique par Blt, noyau sans écran",
            &["selftest-framebuffer-null"],
        )
    }
}

/// Trace du retour au mode d'écran du micrologiciel, réussi.
const FIRMWARE_MODE_AGAIN: &str = "gfx: screen firmware mode set again: true";

/// Scénario du choix du mode d'écran : menu graphique capturé dans le mode
/// retenu, puis Silex démarré, la ligne `boot: screen:` disant ce mode
/// (`screen`) et pourquoi (`why`).
fn mode_scenario(
    name: &'static str,
    purpose: &'static str,
    features: &'static [&'static str],
    display: Display,
    screen: &str,
    why: &str,
) -> Scenario {
    let mut scenario = gfx_scenario(
        name,
        purpose,
        features,
        &format!("gfx: mode {screen} "),
        Shot {
            name: "menu",
            screen: WAITING_DARK,
        },
    );
    scenario.display = display;
    scenario.expects.insert(
        scenario.expects.len() - 1,
        Expect::AllOf(vec![
            format!("boot: screen: {screen} BGR at "),
            format!(", {why}"),
        ]),
    );
    scenario
}

/// Autre liste de modes : avec 8 Mio de mémoire vidéo, OVMF n'offre rien
/// au-delà de 1 920 × 1 080, que le chargeur prend (le plus grand, sans
/// EDID) ; menu à l'échelle 1.
fn mode_small_list() -> Scenario {
    mode_scenario(
        "mode-small-list",
        "autre liste de modes (8 Mio de mémoire vidéo) : le plus grand mode offert est pris, 1920x1080, et dit",
        &["test-build"],
        Display::VgaMemory(8),
        "1920x1080",
        "largest mode offered (no EDID), firmware had ",
    )
}

/// Dalle de 1 024 × 768 selon l'EDID (`selftest-edid`) : son mode natif est
/// pris, ni celui d'OVMF ni le plus grand.
fn mode_edid() -> Scenario {
    let mut scenario = mode_scenario(
        "mode-edid",
        "EDID d'une dalle de 1024x768 : son mode natif est pris, ni celui du micrologiciel ni le plus grand",
        &["selftest-edid"],
        Display::Vga,
        "1024x768",
        "native mode of the panel (EDID), firmware had ",
    );
    for shot in &mut scenario.shots {
        shot.screen.note = ScreenNote::Chosen(Why::Panel);
    }
    // D'où vient la dalle, et ce qu'elle écarte.
    scenario.expects.insert(
        scenario.expects.len() - 1,
        contains(", panel 1024x768 (selftest)"),
    );
    scenario.expects.insert(
        scenario.expects.len() - 1,
        contains(": larger modes skipped: 2048x2048 over the panel, 2560x1600 over the panel, "),
    );
    scenario
}

/// Invite de la pause du démarrage de diagnostic, après le rapport de
/// l'écran.
const SCREEN_REPORT_PROMPT: &str = "boot: screen report above; press a key to go on";
const ARROW_RIGHT: &str = "\x1b[C";
const ARROW_LEFT: &str = "\x1b[D";

/// Démarrage de diagnostic depuis le menu graphique : le rapport de
/// l'écran (poignées GOP, modes, EDID, mode demandé, réponse de `SetMode`,
/// menu) est écrit et reste à l'écran jusqu'à une touche.
fn mode_report() -> Scenario {
    Scenario {
        expects: vec![
            contains(frame(1)),
            contains("boot: diagnostic boot: "),
            Expect::AllOf(vec![
                "boot: gop: ".to_string(),
                " handles, using #".to_string(),
            ]),
            Expect::AllOf(vec![
                "boot: gop #".to_string(),
                ", now 2560x1600, ".to_string(),
                " modes, largest 2048x2048, best usable 2560x1600".to_string(),
            ]),
            contains(": edid active none, discovered none"),
            // Toutes les tailles offertes, poignée par poignée.
            Expect::AllOf(vec![
                "boot: gop #".to_string(),
                ": sizes: ".to_string(),
                " 640x480 ".to_string(),
                " 2560x1600".to_string(),
                " 2048x2048".to_string(),
            ]),
            // La console virtuelle d'OVMF, sans chemin de périphérique : lue
            // aussi, restée dans son mode.
            Expect::AllOf(vec![
                "boot: gop #".to_string(),
                ": no device path, now ".to_string(),
            ]),
            contains(
                "boot: mode: asked 2560x1600, SetMode ok, now 2560x1600, firmware started in 1280x800",
            ),
            contains("boot: menu: graphical"),
            contains(SCREEN_REPORT_PROMPT),
            contains("boot: reading "),
            contains("init: all checks passed"),
        ],
        forbids: vec![
            MENU_TITLE,
            "gfx: arena KEPT",
            "gfx: arena short",
            "gfx: text menu",
            "boot: error",
            testos::STARTED,
        ],
        // Rien n'est lu du noyau tant que la pause dure.
        forbids_before_input: &[("boot: reading ", 1)],
        input: vec![
            // La liste boucle : de Silex à la dernière entrée, le diagnostic.
            Input::on(frame(1), "\x1b[A\r"),
            Input::on(SCREEN_REPORT_PROMPT, " ").after_waiting(Duration::from_millis(500)),
        ],
        ..gfx_base(
            "mode-report",
            "démarrage de diagnostic : le rapport de l'écran (poignées GOP, modes, EDID, SetMode) reste à l'écran jusqu'à une touche",
            &["test-build"],
        )
    }
}

/// Choix manuel du mode : flèche droite (du plus grand mode au premier de
/// la liste, celui d'OVMF), encore (le deuxième), flèche gauche (retour),
/// flèche droite, Entrée ; Silex démarre dans le mode choisi, et les
/// lignes le disent.
fn mode_step() -> Scenario {
    const FIRST: &str = "gfx: step to 1280x800 (1 of ";
    const SECOND: &str = "gfx: step to 640x480 (2 of ";
    Scenario {
        expects: vec![
            contains("gfx: mode 2560x1600 "),
            contains(frame(1)),
            contains(FIRST),
            contains("gfx: mode 1280x800 "),
            contains(SECOND),
            contains(FIRST),
            contains(SECOND),
            contains("gfx: mode 640x480 "),
            Expect::AllOf(vec![
                "boot: screen: 640x480 BGR at ".to_string(),
                ", mode chosen by hand in the menu, firmware had 1280x800".to_string(),
            ]),
            contains("boot: mode: asked 640x480, SetMode ok, now 640x480"),
            contains("init: all checks passed"),
        ],
        forbids: vec![
            MENU_TITLE,
            "gfx: arena KEPT",
            "gfx: arena short",
            "gfx: text menu",
            "): false",
            testos::STARTED,
        ],
        input: vec![
            Input::on(frame(1), ARROW_RIGHT),
            Input::on(frame(1), ARROW_RIGHT).after_waiting(Duration::from_millis(300)),
            Input::on(frame(1), ARROW_LEFT).after_waiting(Duration::from_millis(300)),
            Input::on(frame(1), ARROW_RIGHT).after_waiting(Duration::from_millis(300)),
            Input::on(frame(1), "\r").after_waiting(Duration::from_millis(300)),
        ],
        ..gfx_base(
            "mode-step",
            "flèches gauche et droite dans le menu graphique : le mode d'écran change, Entrée démarre Silex avec",
            &["test-build"],
        )
    }
}

/// Choix manuel refusé par `SetMode` (`selftest-setmode-refused`) : l'écran
/// reste comme il était, le menu aussi, et Silex démarre dans le mode du
/// micrologiciel ; la ligne `boot: mode` donne le code du refus.
fn mode_step_refused() -> Scenario {
    Scenario {
        expects: vec![
            contains(frame(1)),
            Expect::AllOf(vec!["gfx: step to ".to_string(), "): false".to_string()]),
            Expect::AllOf(vec![
                "boot: screen: ".to_string(),
                ", firmware mode kept (SetMode refused)".to_string(),
            ]),
            Expect::AllOf(vec![
                "boot: mode: asked ".to_string(),
                ", SetMode refused (status 0x8000000000000003), now ".to_string(),
            ]),
            contains("init: all checks passed"),
        ],
        forbids: vec![
            MENU_TITLE,
            "gfx: arena KEPT",
            "gfx: arena short",
            "gfx: text menu",
            ", firmware had ",
            testos::STARTED,
        ],
        input: vec![
            Input::on(frame(1), ARROW_RIGHT),
            Input::on("): false", "\r").after_waiting(Duration::from_millis(700)),
        ],
        ..gfx_base(
            "mode-step-refused",
            "choix manuel d'un mode que SetMode refuse : écran inchangé, Silex démarre dans le mode du micrologiciel, le code du refus est dit",
            &["selftest-setmode-refused"],
        )
    }
}

/// Deux cartes graphiques : OVMF publie plusieurs poignées GOP. Le
/// chargeur les lit toutes et prend celle qui offre le plus grand mode (la
/// seconde carte, 2 560 × 1 600), non la première venue.
fn mode_two_cards() -> Scenario {
    Scenario {
        expects: vec![
            // La première poignée est la VGA à 8 Mio (1 920 × 1 080 au
            // plus), la seule que lisait la 0.5.0.
            contains("gfx: gop handle 1 of 3"),
            contains("gfx: mode 2560x1600 "),
            contains(frame(1)),
            contains("boot: screen: 2560x1600 BGR at "),
            contains("boot: gop: 3 handles, using #1"),
            contains("boot: gop #1: device, now 2560x1600, "),
            contains("boot: mode: asked 2560x1600, SetMode ok, now 2560x1600"),
            contains("boot: menu: graphical"),
            contains("init: all checks passed"),
        ],
        forbids: vec![
            MENU_TITLE,
            "gfx: arena KEPT",
            "gfx: arena short",
            "gfx: text menu",
            "boot: gop #0",
            testos::STARTED,
        ],
        display: Display::TwoCards,
        ..gfx_base(
            "mode-two-cards",
            "deux cartes graphiques, plusieurs poignées GOP : toutes sont lues, celle au plus grand mode est prise",
            &["test-build"],
        )
    }
}

/// `SetMode` refusé (`selftest-setmode-refused`) : le mode du micrologiciel
/// est gardé, le menu graphique s'y affiche, et la ligne le dit.
fn mode_refused() -> Scenario {
    let mut scenario = gfx_scenario(
        "mode-refused",
        "SetMode refusé : le mode du micrologiciel est gardé, menu graphique compris, et la ligne de l'écran le dit",
        &["selftest-setmode-refused"],
        "gfx: screen SetMode refused",
        Shot {
            name: "menu",
            screen: WAITING_DARK,
        },
    );
    scenario.expects.insert(
        scenario.expects.len() - 1,
        Expect::AllOf(vec![
            "boot: screen: ".to_string(),
            ", firmware mode kept (SetMode refused)".to_string(),
        ]),
    );
    // Le mode demandé et le code UEFI du refus.
    scenario.expects.insert(
        scenario.expects.len() - 1,
        Expect::AllOf(vec![
            "boot: mode: asked 2560x1600, SetMode refused (status 0x8000000000000003); asked "
                .to_string(),
            ", now 1280x800, firmware started in 1280x800".to_string(),
        ]),
    );
    for shot in &mut scenario.shots {
        shot.screen.note = ScreenNote::Chosen(Why::Firmware(Kept::Refused));
    }
    scenario.forbids.push(", firmware had ");
    scenario.forbids.push("gfx: mode 2560x1600");
    scenario
}

/// Premier `SetMode` refusé (`selftest-setmode-refused-once`) : le chargeur
/// ne retombe pas dans le mode du micrologiciel, il essaie le meilleur des
/// modes restants, et la ligne `boot: mode` dit les deux demandes.
fn mode_refused_once() -> Scenario {
    let mut scenario = mode_scenario(
        "mode-refused-once",
        "premier SetMode refusé : le meilleur des modes restants est essayé et pris, les deux demandes sont dites",
        &["selftest-setmode-refused-once"],
        Display::Vga,
        "2560x1440",
        "largest mode offered (no EDID), firmware had ",
    );
    scenario.expects.insert(
        scenario.expects.len() - 1,
        contains(
            "boot: mode: asked 2560x1600, SetMode refused (status 0x8000000000000003); \
             asked 2560x1440, SetMode ok, now 2560x1440",
        ),
    );
    scenario
}

/// Micrologiciel qui n'offre que de petits modes (2 Mio de mémoire vidéo :
/// rien au-delà de 832 × 624, et OVMF démarre en 800 × 600) : le chargeur
/// prend le plus grand et dit que
/// rien de plus grand n'est offert, et où regarder.
fn mode_tiny_list() -> Scenario {
    let mut scenario = mode_scenario(
        "mode-tiny-list",
        "le micrologiciel n'offre rien au-delà de 832x624 : ce mode est pris, et le chargeur dit que rien de plus grand n'est offert",
        &["test-build"],
        Display::VgaMemory(2),
        "832x624",
        "largest mode offered (no EDID), firmware had 800x600",
    );
    scenario.expects.insert(
        scenario.expects.len() - 1,
        contains(
            "boot: gop: nothing above 832x624 is offered: look at the firmware setup \
             (CSM or legacy boot off)",
        ),
    );
    scenario
}

/// Mode donné pour `PixelBltOnly` : le menu est posé par `Blt` (même image
/// que par le tampon d'image), et le noyau, qui ne reçoit aucun tampon
/// d'image, démarre après l'avertissement du chargeur.
fn gfx_blt() -> Scenario {
    let mut scenario = gfx_scenario(
        "gfx-blt",
        "mode Blt seul : menu posé par Blt, même image ; le noyau démarre sans écran, le chargeur l'a dit",
        &["selftest-gfx-blt"],
        "gfx: output Blt",
        Shot {
            name: "attente-blt",
            // Aucun mode n'a de tampon d'image : celui du micrologiciel reste.
            screen: Screen {
                note: ScreenNote::Chosen(Why::Firmware(Kept::Unusable)),
                ..WAITING_DARK
            },
        },
    );
    scenario.expects.insert(
        scenario.expects.len() - 1,
        contains("boot: warning: no screen for the kernel: the firmware gives no framebuffer"),
    );
    scenario
}

/// Capture qui doit montrer le bandeau d'erreur.
const BAND: Screen = Screen {
    band: true,
    ..WAITING_DARK
};

/// Erreur du chargement en mode graphique : elle s'écrit en clair, reste
/// à l'écran (capturée), et une touche ramène au menu graphique, sans
/// compte à rebours.
fn error_screen() -> Scenario {
    let name = "error-screen";
    Scenario {
        kernel_image: KernelImage::Garbage,
        expects: vec![
            contains("marrage de Silex"),
            contains("boot: screen: "),
            contains("boot: error: bad ELF magic"),
            contains("Que faire : r"),
            contains(RETURN_PROMPT),
            Expect::AllOf(vec![frame(1).to_string(), "countdown None".to_string()]),
        ],
        exit_code: None,
        forbids: vec![
            "init: all checks passed",
            FIRMWARE_LOAD_FAILED,
            "gfx: text menu",
        ],
        testos: None,
        input: vec![Input::on(RETURN_PROMPT, "x")],
        ..gfx_base(
            name,
            "en mode graphique, une erreur du chargement s'affiche, reste, et une touche ramène au menu",
            &["test-build"],
        )
    }
}

/// Scénario dont la capture, prise quand `trigger` paraît, doit montrer le
/// bandeau rouge du chargeur.
fn band_scenario(
    name: &'static str,
    purpose: &'static str,
    features: &'static [&'static str],
    expects: &[&str],
    trigger: &'static str,
) -> Scenario {
    Scenario {
        expects: expects.iter().map(|text| contains(text)).collect(),
        exit_code: None,
        forbids: vec!["init: all checks passed", FIRMWARE_LOAD_FAILED],
        testos: None,
        input: vec![shot_input(trigger, name, "bandeau").after_waiting(Duration::from_millis(300))],
        shots: vec![Shot {
            name: "bandeau",
            screen: BAND,
        }],
        ..gfx_base(name, purpose, features)
    }
}

/// Sortie des services de démarrage refusée quatre fois (clé faussée) :
/// le bandeau, et au-dessus des jalons les petits pavés des quatre
/// tentatives, chacune jusqu'à son refus. Le bandeau est écrit sans la
/// console du micrologiciel, qui n'est plus appelée après une tentative.
fn exit_refused() -> Scenario {
    let mut scenario = band_scenario(
        "exit-refused",
        "ExitBootServices refusé quatre fois : le refus s'écrit à l'écran sans le micrologiciel, chaque tentative y laisse ses pavés, ni panique ni redémarrage",
        &["selftest-exit-refused"],
        &["boot: error: firmware refused to exit boot services 4 times"],
        "boot: error: firmware refused to exit boot services",
    );
    for shot in &mut scenario.shots {
        shot.screen.exit_marks = Some(4);
    }
    // Une seule fois : par COM1, jamais par la console du micrologiciel.
    scenario.max_count = &[("boot: error: firmware refused to exit boot services", 1)];
    scenario
}

/// Sortie des services de démarrage refusée deux fois (clé faussée) puis
/// acceptée : le noyau démarre.
fn exit_retry() -> Scenario {
    Scenario {
        expects: vec![
            contains("boot: leaving the firmware, starting the kernel"),
            contains("descriptors, 0 of a custom type"),
            contains("gfx: firmware left at attempt 3"),
            contains("init: all checks passed"),
        ],
        forbids: vec![
            "boot: error",
            "boot: panic",
            "boot: final map: 0 descriptors",
        ],
        testos: None,
        display: Display::NoGop,
        ..gfx_base(
            "exit-retry",
            "ExitBootServices refusé deux fois puis accepté : nouvelle carte, nouvelle clé, le noyau démarre",
            &["selftest-exit-retry"],
        )
    }
}

/// Lancement manqué depuis le menu graphique : l'écran passe en texte, le
/// code UEFI exact et le chemin essayé y restent jusqu'à une touche, puis
/// le menu graphique revient et Silex démarre.
fn gfx_chainload_fail() -> Scenario {
    Scenario {
        expects: vec![
            contains(frame(1)),
            contains(&CANNOT_START_TESTOS),
            contains("boot: LoadImage status 0x800000000000000e"),
            Expect::AllOf(vec!["boot: path ".to_string(), "HD(".to_string()]),
            contains(RETURN_PROMPT),
            contains("init: all checks passed"),
        ],
        forbids_before_input: &[("init: all checks passed", 2)],
        forbids: vec![
            MENU_TITLE,
            "gfx: arena KEPT",
            "gfx: arena short",
            "gfx: text menu",
            testos::STARTED,
        ],
        testos: Some(Testos {
            features: &[],
            on_esp: false,
        }),
        input: vec![
            Input::on(frame(1), "\x1b[B\r"),
            Input::on(RETURN_PROMPT, "x").after_waiting(Duration::from_millis(500)),
            Input::on("", "\x1b[A\r").after_waiting(Duration::from_secs(2)),
        ],
        ..gfx_base(
            "gfx-chainload-fail",
            "un lancement manqué depuis le menu graphique reste à l'écran avec son code UEFI et le chemin essayé, une touche ramène au menu",
            &["test-build"],
        )
    }
}

/// Jalons du passage de relais : le chargeur s'arrête juste avant le saut
/// (`selftest-marks-halt`), tables du noyau chargées ; l'écran porte ses
/// cinq pavés, le dernier peint par la fenêtre du tampon d'image posée
/// dans les tables du noyau, et le contrat annonce cette fenêtre (`0x14` :
/// heure UTC et `BOOT_INFO_SCREEN_MAPPED`).
fn handoff_marks() -> Scenario {
    Scenario {
        expects: vec![
            contains("boot: leaving the firmware, starting the kernel"),
            contains("descriptors, 0 of a custom type"),
            contains("gfx: firmware left at attempt 1"),
            contains("boot: flags 0x34"),
        ],
        exit_code: None,
        forbids: vec![
            "boot: error",
            "boot: panic",
            "init: all checks passed",
            "boot: final map: 0 descriptors",
        ],
        testos: None,
        input: vec![
            shot_input("boot: flags 0x34", "handoff-marks", "jalons")
                .after_waiting(Duration::from_millis(300)),
        ],
        shots: vec![Shot {
            name: "jalons",
            screen: Screen {
                marks: true,
                exit_marks: Some(0),
                // Les lignes du démarrage, écrites par le chargeur dans le
                // mode qu'il a posé.
                lines: true,
                ..WAITING_DARK
            },
        }],
        ..gfx_base(
            "handoff-marks",
            "du dernier mot du chargeur au saut, chaque étape laisse un pavé de couleur à l'écran, le dernier par les tables du noyau",
            &["selftest-marks-halt"],
        )
    }
}

/// N3 de Jaspe : l'arène ne suffit pas au tampon arrière, `jaspe-boot`
/// rend `BootError::Memory` au lieu d'arrêter le chargeur ; le menu texte
/// prend la suite et Silex démarre par son compte à rebours.
fn gfx_no_memory() -> Scenario {
    Scenario {
        expects: vec![
            contains("gfx: text menu (no memory for the back buffer)"),
            contains(MENU_TITLE),
            contains(&TESTOS_ENTRY),
            contains(&countdown_line(3)),
            // Le menu a manqué de mémoire, pas le mode : Silex le reçoit.
            Expect::AllOf(vec![
                "boot: screen: 2560x1600 BGR at ".to_string(),
                ", largest mode offered (no EDID), firmware had ".to_string(),
            ]),
            contains("boot: menu: text (no memory for the back buffer)"),
            contains("init: all checks passed"),
        ],
        forbids: vec![
            "gfx: frame",
            "gfx: arena KEPT",
            "gfx: arena short",
            "boot: panic",
            testos::STARTED,
        ],
        max_count: &[(MENU_TITLE, 1)],
        ..gfx_base(
            "gfx-no-memory",
            "tampon arrière du menu graphique refusé par l'allocateur : repli sur le menu texte, Silex démarre",
            &["selftest-gfx-no-memory"],
        )
    }
}

/// La dernière entrée du menu démarre Silex avec le drapeau de diagnostic
/// (bit 3 des drapeaux du `BootInfo`, avec l'heure UTC et le point d'entrée
/// SMBIOS d'OVMF : `0x2c`).
fn diagnostic() -> Scenario {
    Scenario {
        expects: vec![
            contains(MENU_TITLE),
            contains(&TESTOS_ENTRY),
            contains(&format!("  3. {DIAGNOSTIC_LABEL}")),
            contains("boot: diagnostic boot: "),
            contains("boot: flags 0x2c"),
            contains("init: all checks passed"),
        ],
        forbids: vec!["boot: error", testos::STARTED],
        input: vec![Input::on(DIAGNOSTIC_LABEL, "3")],
        max_count: &[(MENU_TITLE, 1)],
        display: Display::NoGop,
        ..gfx_base(
            "diagnostic",
            "la dernière entrée, « Silex - diagnostic », pose le drapeau de diagnostic du contrat de démarrage",
            &["test-build"],
        )
    }
}

/// Silex seul : le menu est quand même montré (Silex, diagnostic), et le
/// compte à rebours démarre Silex sans le drapeau de diagnostic (`0x24` :
/// l'heure UTC et le point d'entrée SMBIOS d'OVMF).
fn silex_alone() -> Scenario {
    Scenario {
        expects: vec![
            contains(MENU_TITLE),
            contains(&format!("  2. {DIAGNOSTIC_LABEL}")),
            contains(&countdown_line(1)),
            contains("boot: flags 0x24"),
            contains("init: all checks passed"),
        ],
        forbids: vec!["boot: error", "boot: diagnostic boot"],
        testos: None,
        max_count: &[(MENU_TITLE, 1)],
        display: Display::NoGop,
        ..gfx_base(
            "silex-alone",
            "sans autre système, le menu propose Silex et son diagnostic ; le compte à rebours démarre Silex",
            &["test-build"],
        )
    }
}

/// SMBIOS : le chargeur vérifie le point d'entrée que le micrologiciel
/// publie (ancre `anchor`, version majeure `major`), le dit (sans rien de
/// ce que les tables contiennent), pose le drapeau `BOOT_INFO_SMBIOS`
/// (`0x24` avec l'heure UTC) et écrit l'adresse après le `BootInfo` ; le
/// noyau lit le drapeau, suit l'adresse, vérifie le point d'entrée et
/// copie les tables pour son premier service.
fn smbios_handed(
    name: &'static str,
    purpose: &'static str,
    machine_flags: &'static [&'static str],
    anchor: &str,
    major: u8,
) -> Scenario {
    Scenario {
        expects: vec![
            Expect::AllOf(vec![
                format!("boot: smbios: version {major}."),
                format!(" ({anchor} entry point), handed to the kernel"),
            ]),
            contains("boot: flags 0x24"),
            Expect::AllOf(vec![
                format!("smbios: version {major}."),
                " bytes of structures".to_string(),
            ]),
            contains("smbios: copied for init ("),
            contains("init: all checks passed"),
        ],
        forbids: vec![
            "boot: error",
            "boot: panic",
            "entry point refused",
            "smbios: not given by the loader",
            "smbios: refused",
        ],
        testos: None,
        display: Display::NoGop,
        machine_flags,
        ..gfx_base(name, purpose, &["test-build"])
    }
}

/// Le point d'entrée SMBIOS sur 32 bits, demandé à QEMU : son défaut
/// change d'une version de QEMU à l'autre (32 ou 64 bits), et chaque
/// scénario prouve un cas précis sur toute machine.
fn smbios() -> Scenario {
    smbios_handed(
        "smbios",
        "le point d'entrée SMBIOS (_SM_) du micrologiciel est vérifié, dit et remis au noyau (drapeau 0x20), qui le lit",
        &["smbios-entry-point-type=32"],
        "_SM_",
        2,
    )
}

/// Le point d'entrée SMBIOS 3, sur 64 bits, que QEMU publie sur demande.
fn smbios_3() -> Scenario {
    smbios_handed(
        "smbios-3",
        "le point d'entrée SMBIOS 3 (_SM3_) du micrologiciel est vérifié, dit et remis au noyau, qui le lit",
        &["smbios-entry-point-type=64"],
        "_SM3_",
        3,
    )
}

/// Point d'entrée SMBIOS hors de la mémoire que la carte dit lisible
/// (`selftest-smbios-unreadable`) : il n'est pas lu, rien n'est transmis
/// (`0x4` : l'heure UTC seule), la ligne dit pourquoi, Silex démarre.
fn smbios_unreadable() -> Scenario {
    Scenario {
        expects: vec![
            contains(
                "boot: smbios: _SM_ entry point refused (not in firmware memory), nothing handed to the kernel",
            ),
            contains("boot: flags 0x4"),
            contains("smbios: not given by the loader"),
            contains("init: all checks passed"),
        ],
        forbids: vec![
            "boot: error",
            "boot: panic",
            "boot: flags 0x24",
            "smbios: copied for init",
        ],
        testos: None,
        display: Display::NoGop,
        // Le type du point d'entrée est fixé : la ligne attendue le nomme.
        machine_flags: &["smbios-entry-point-type=32"],
        ..gfx_base(
            "smbios-unreadable",
            "point d'entrée SMBIOS hors de la mémoire lisible : non lu, rien de transmis au noyau, raison dite",
            &["selftest-smbios-unreadable"],
        )
    }
}

/// Ligne du chargeur quand il a écrit le journal de test retrouvé.
fn seed_written() -> String {
    LogReport::Written {
        bytes: SELFTEST_LOG.len(),
        lost: 0,
        panicked: false,
        rested: true,
    }
    .to_string()
}

/// Deux démarrages enchaînés : au premier le chargeur de test écrit un
/// journal dans la région préservée et redémarre à chaud ; au second il le
/// retrouve à la même adresse, le vérifie, l'écrit dans `silex/dmesg.log`,
/// puis démarre Silex.
fn dmesg_recovered() -> Scenario {
    Scenario {
        expects: vec![
            contains(SEEDED),
            contains(&seed_written()),
            contains(MENU_TITLE),
            contains("init: all checks passed"),
        ],
        forbids: vec!["boot: error", "dmesg: warning", "dmesg.old"],
        testos: None,
        max_count: &[(SEEDED, 1), (MENU_TITLE, 1)],
        display: Display::NoGop,
        reboots: true,
        esp_after: &[
            EspFile {
                path: "silex/dmesg.log",
                content: Some(SELFTEST_LOG),
            },
            EspFile {
                path: "silex/dmesg.old",
                content: None,
            },
        ],
        ..gfx_base(
            "dmesg-recovered",
            "journal du noyau retrouvé après un redémarrage à chaud, vérifié et écrit dans dmesg.log",
            &["selftest-dmesg-seed"],
        )
    }
}

/// Rotation : un `dmesg.log` plus ancien est d'abord copié dans
/// `dmesg.old`, puis le fichier est recréé vide et reçoit le journal
/// retrouvé. Les deux fichiers sont relus dans l'image de l'ESP ; que
/// `dmesg.log` est recréé vide est lu dans l'invité.
fn dmesg_rotated() -> Scenario {
    Scenario {
        expects: vec![
            contains(SEEDED),
            contains("gfx: created \\silex\\dmesg.old, Some(0) bytes"),
            contains("gfx: created \\silex\\dmesg.log, Some(0) bytes"),
            contains(&seed_written()),
            contains("init: all checks passed"),
        ],
        forbids: vec!["boot: error", "dmesg: warning"],
        testos: None,
        max_count: &[(SEEDED, 1)],
        display: Display::NoGop,
        reboots: true,
        esp_before: &[("silex/dmesg.log", OLDER_LOG)],
        esp_after: &[
            EspFile {
                path: "silex/dmesg.old",
                content: Some(OLDER_LOG),
            },
            EspFile {
                path: "silex/dmesg.log",
                content: Some(SELFTEST_LOG),
            },
        ],
        ..gfx_base(
            "dmesg-rotated",
            "un dmesg.log plus ancien est gardé sous dmesg.old avant l'écriture du journal retrouvé",
            &["selftest-dmesg-seed"],
        )
    }
}

/// Région corrompue (un octet du texte faussé après la somme) : refusée,
/// dite, rien n'est écrit ; l'en-tête est effacé et Silex démarre.
fn dmesg_corrupt() -> Scenario {
    Scenario {
        expects: vec![
            contains(SEEDED),
            contains(&LogReport::Refused("text checksum").to_string()),
            contains(MENU_TITLE),
            contains("init: all checks passed"),
        ],
        forbids: vec!["boot: error", "written to"],
        testos: None,
        max_count: &[(SEEDED, 1), (MENU_TITLE, 1)],
        display: Display::NoGop,
        reboots: true,
        esp_after: &[EspFile {
            path: "silex/dmesg.log",
            content: None,
        }],
        ..gfx_base(
            "dmesg-corrupt",
            "région du journal préservé corrompue : refusée par la vérification, rien n'est écrit, Silex démarre",
            &["selftest-dmesg-corrupt"],
        )
    }
}

/// Fichier relu différent de ce qui a été écrit (un octet faussé par la
/// construction de test avant la relecture) : le chargeur le voit, supprime
/// le fichier, le dit, et Silex démarre ; le journal plus ancien reste sous
/// `dmesg.old`.
fn dmesg_unverified() -> Scenario {
    Scenario {
        expects: vec![
            contains(SEEDED),
            contains(&unverified()),
            contains(MENU_TITLE),
            contains("init: all checks passed"),
        ],
        forbids: vec!["boot: error", ") written to"],
        testos: None,
        max_count: &[(SEEDED, 1), (MENU_TITLE, 1)],
        display: Display::NoGop,
        reboots: true,
        esp_before: &[("silex/dmesg.log", OLDER_LOG)],
        esp_after: &[
            EspFile {
                path: "silex/dmesg.log",
                content: None,
            },
            EspFile {
                path: "silex/dmesg.old",
                content: Some(OLDER_LOG),
            },
        ],
        ..gfx_base(
            "dmesg-unverified",
            "dmesg.log relu différent du journal vérifié : fichier supprimé, dit à l'écran, Silex démarre",
            &["selftest-dmesg-readback"],
        )
    }
}

/// Suppression refusée par le volume (construction de test : `Delete`
/// donné pour échoué, le fichier reste) : un fichier qui ne peut pas être
/// vidé n'est pas réécrit par-dessus, sa fin survivrait à un contenu plus
/// court. `dmesg.old`, plus long que `dmesg.log`, reste intact, et
/// `dmesg.log`, où rien n'a été écrit, aussi ; le chargeur le dit et Silex
/// démarre.
fn dmesg_undeletable() -> Scenario {
    Scenario {
        expects: vec![
            contains(SEEDED),
            contains(
                &LogReport::NotWritten {
                    bytes: SELFTEST_LOG.len(),
                    step: "cannot create the file",
                }
                .to_string(),
            ),
            contains(MENU_TITLE),
            contains("init: all checks passed"),
        ],
        forbids: vec!["boot: error", ") written to"],
        testos: None,
        max_count: &[(SEEDED, 1), (MENU_TITLE, 1)],
        display: Display::NoGop,
        reboots: true,
        esp_before: &[
            ("silex/dmesg.log", OLDER_LOG),
            ("silex/dmesg.old", OLDEST_LOG),
        ],
        esp_after: &[
            EspFile {
                path: "silex/dmesg.log",
                content: Some(OLDER_LOG),
            },
            EspFile {
                path: "silex/dmesg.old",
                content: Some(OLDEST_LOG),
            },
        ],
        ..gfx_base(
            "dmesg-undeletable",
            "suppression refusée par le volume : ni dmesg.old ni dmesg.log réécrits par-dessus, dit à l'écran, Silex démarre",
            &["selftest-dmesg-undeletable"],
        )
    }
}

/// Journal plus ancien encore, plus long que [`OLDER_LOG`] : sa fin
/// survivrait à une copie écrite par-dessus sans le vider.
const OLDEST_LOG: &str = "log of a much older boot, longer than the next one\n";

/// Ligne du chargeur quand le fichier relu diffère du journal semé.
fn unverified() -> String {
    LogReport::NotWritten {
        bytes: SELFTEST_LOG.len(),
        step: "read back differs, file removed",
    }
    .to_string()
}

/// Journal d'un démarrage plus ancien, posé sur l'ESP avant le scénario
/// `dmesg-rotated`.
const OLDER_LOG: &str = "log of an older boot\n";

/// Ligne du chargeur de test qui a écrit un journal et redémarre.
const SEEDED: &str = "dmesg: selftest: log seeded, warm reset";

/// Machine sans carte graphique (pas de GOP) : repli sur le menu texte,
/// inchangé, et Silex démarré par son compte à rebours.
fn menu_text_fallback() -> Scenario {
    Scenario {
        expects: vec![
            contains("gfx: text menu (no GOP)"),
            contains(MENU_TITLE),
            contains(&TESTOS_ENTRY),
            contains(&countdown_line(3)),
            contains("init: all checks passed"),
        ],
        forbids: vec!["gfx: frame", "gfx: output", testos::STARTED],
        max_count: &[(MENU_TITLE, 1)],
        display: Display::NoGop,
        ..gfx_base(
            "menu-text-fallback",
            "sans GOP, le menu texte remplace le menu graphique et démarre Silex",
            &["test-build"],
        )
    }
}

/// Constructions qu'exigent les scénarios `selected`, chacune une fois,
/// dans l'ordre (paquet, fonctionnalités) : le chargeur de chaque scénario,
/// et `galet-testos` s'il en inscrit un (le noyau de Basalte est le même
/// pour tous, `build::basalte_kernel`). Une variante qu'aucun scénario choisi
/// n'emploie n'est pas construite.
pub fn variants(selected: &[Scenario]) -> Vec<Variant> {
    let mut variants: Vec<Variant> = Vec::new();
    for scenario in selected {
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
/// rendue par `galet_bootmenu::render_countdown`, la seule définition de ce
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
/// (`galet_bootmenu::entry_label`, la seule définition de ce texte).
fn unnamed_label(id: u16) -> String {
    let mut label = [0; 16];
    let len = entry_label(&[], id, &mut label);
    String::from_utf8_lossy(&label[..len]).into_owned()
}

/// Ligne de `galet-testos` dans le menu (deuxième entrée), sans la marque
/// de sélection.
static TESTOS_ENTRY: LazyLock<String> = LazyLock::new(|| format!("2. {}", testos::DESCRIPTION));
/// Ligne de `galet-testos` sélectionnée : le menu réaffiché après son
/// lancement, une fois les touches en attente jetées.
static TESTOS_SELECTED: LazyLock<String> = LazyLock::new(|| format!("> {}", *TESTOS_ENTRY));
/// Ligne du chargeur quand `galet-testos` n'a pas pu être lancé.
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
/// Ligne du chargeur quand `galet-testos` a rendu la main.
static TESTOS_RETURNED: LazyLock<String> = LazyLock::new(|| testos_outcome(Launch::Returned));

/// Ligne écrite par le chargeur après le lancement de `galet-testos`
/// (`galet_bootmenu::LaunchOutcome`, la seule définition de ce texte).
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

/// Scénario qui inscrit `galet-testos` avec les fonctionnalités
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
        machine_flags: &[],
        slow: false,
        serial: false,
        display: Display::NoGop,
        shots: vec![],
        timeout: None,
        reboots: false,
        esp_before: &[],
        esp_after: &[],
    }
}

/// Scénario de reconnexion : `galet-testos`, inscrit avec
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
        machine_flags: &[],
        slow: false,
        serial: false,
        display: Display::NoGop,
        shots: vec![],
        timeout: None,
        reboots: false,
        esp_before: &[],
        esp_after: &[],
    }
}

/// Choisit `Silex test OS` dans le menu.
fn pick_testos() -> Vec<Input> {
    vec![Input::on(MENU_TITLE, "2")]
}

/// Choisit `Silex test OS`, puis Silex une fois `after` affiché (échec ou
/// retour) et le compte à rebours, s'il avait repris, écoulé.
fn pick_testos_then_silex_after(after: &'static str) -> Vec<Input> {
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
fn stop_then_silex_after_watchdog() -> Vec<Input> {
    vec![
        Input::on(MENU_TITLE, "x"),
        Input::on("", "1").after_waiting(WATCHDOG_WAIT),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Scénario minimal pour éprouver le verdict : un démarrage du noyau
    /// jusqu'au bout des vérifications d'init, en code 33, le menu et
    /// « FAILED » interdits.
    fn plain_boot() -> Scenario {
        Scenario {
            name: "plain-boot",
            expects: vec![contains("init: all checks passed")],
            exit_code: Some(EXIT_SUCCESS),
            forbids: vec![MENU_TITLE, "FAILED"],
            forbids_before_input: &[],
            testos: None,
            input: vec![],
            max_count: &[],
            ..named("menu-default")
        }
    }

    fn contains(s: &str) -> Expect {
        Expect::Contains(s.to_string())
    }

    #[test]
    fn smbios_scenarios_fix_the_entry_point_type_they_expect() {
        // Jamais le défaut de QEMU : il dépend de sa version.
        let flags = |name: &str| {
            scenarios()
                .into_iter()
                .find(|s| s.name == name)
                .unwrap()
                .machine_flags
        };
        assert_eq!(flags("smbios"), ["smbios-entry-point-type=32"]);
        assert_eq!(flags("smbios-unreadable"), ["smbios-entry-point-type=32"]);
        assert_eq!(flags("smbios-3"), ["smbios-entry-point-type=64"]);
    }

    #[test]
    fn every_scenario_has_a_unique_name_and_a_one_line_purpose() {
        let all = scenarios();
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
    /// Les deux phrases en clair sous un noyau refusé.
    const ADVICE: &str = "Le fichier du noyau est abime, ou ce n'est pas un noyau de Silex.\n\
                          Que faire : reinstallez Silex, ou demarrez depuis la cle d'installation.\n";
    const FAILED: &str = "Appuyez sur une touche pour revenir au menu.\nSilex boot menu\n";

    #[test]
    fn every_scenario_but_big_memory_runs_with_the_common_memory() {
        for s in scenarios() {
            let expected = if s.name == "big-memory" {
                8192
            } else {
                MEMORY_MIB
            };
            assert_eq!(s.memory_mib, expected, "{}", s.name);
        }
    }

    #[test]
    fn a_forbidden_text_names_the_line_that_carries_it() {
        let boot = plain_boot();
        let out = BOOT_OUT.replace("tls: ok\n", "tls: FAILED\n");
        let err = verdict(&boot, &out, &RunEnd::Exited(EXIT_SUCCESS), &[]).unwrap_err();
        assert!(err.ends_with("(ligne « tls: FAILED »)"), "{err}");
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
    fn unexpected_panic_fails() {
        let boot = &plain_boot();
        let out = "silex 0.1.0\npanic: x\n";
        assert!(has_unexpected_panic(out, &boot.expects));
        assert!(verdict(boot, out, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
    }

    /// Les nombres de scénarios et de variantes écrits dans le README et le
    /// guide de l'administrateur viennent d'une seule source, `scenarios()`
    /// (28 constructions littérales, 5 par `fault_scenario`, 4 par
    /// `testos_started`, 3 par `reconnect` : 40 en tout dont 1 lent) :
    /// un scénario ajouté sans mettre les documents à jour fait échouer ce
    /// test.
    #[test]
    fn the_two_boot_scenarios_reboot_and_read_the_volume_afterwards() {
        for s in scenarios() {
            let chained = s.name.starts_with("dmesg-");
            assert_eq!(s.reboots, chained, "{}", s.name);
            assert_eq!(!s.esp_after.is_empty(), chained, "{}", s.name);
            if chained {
                // Un seul journal semé : une région perdue ne boucle pas.
                assert!(s.max_count.contains(&(SEEDED, 1)), "{}", s.name);
            }
        }
        let corrupt = named("dmesg-corrupt");
        assert_eq!(
            corrupt.esp_after,
            [EspFile {
                path: "silex/dmesg.log",
                content: None
            }]
        );
        assert!(corrupt.forbids.contains(&"written to"));
        assert_eq!(
            named("dmesg-rotated").esp_before,
            [("silex/dmesg.log", OLDER_LOG)]
        );
        // Les lignes attendues sont celles du contrat de Basalte.
        assert_eq!(
            galet_bootmenu::DMESG_PATH,
            basalte_boot_info::dmesg::DMESG_PATH
        );
        assert!(seed_written().contains("(55 bytes, reached rest)"));
    }

    #[test]
    fn the_esp_is_checked_file_by_file() {
        let dir = crate::build::scratch_dir("esp-check");
        let _ = std::fs::remove_dir_all(&dir);
        let tree = dir.join("tree");
        std::fs::create_dir_all(tree.join("silex")).unwrap();
        std::fs::write(tree.join("silex/a"), "text").unwrap();
        let image = dir.join("esp.img");
        crate::fatimg::build(&tree, &image).unwrap();
        let read = |path: &str| crate::fatimg::read(&image, path).map_err(|e| e.to_string());
        let file = |path, content| EspFile { path, content };
        assert!(verify_esp(read, &[file("silex/a", Some("text"))]).is_ok());
        assert!(verify_esp(read, &[file("silex/b", None)]).is_ok());
        assert!(verify_esp(read, &[file("silex/a", Some("other"))]).is_err());
        assert!(verify_esp(read, &[file("silex/a", None)]).is_err());
        assert!(verify_esp(read, &[file("silex/b", Some("text"))]).is_err());
        // Volume illisible : un échec, même pour un fichier attendu absent.
        let unreadable = |_: &str| Err("volume illisible".to_string());
        assert!(verify_esp(unreadable, &[file("silex/b", None)]).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_diagnostic_scenarios_tell_the_flag_from_its_absence() {
        let diagnostic = named("diagnostic");
        assert_eq!(diagnostic.input, [Input::on(DIAGNOSTIC_LABEL, "3")]);
        let out = "Silex boot menu\n> 1. Silex 0.6.0\n  2. Silex test OS\n  3. Silex - diagnostic\n\
                   boot: diagnostic boot: on\nboot: flags 0x2c\ninit: all checks passed\n";
        let ok = RunEnd::Exited(EXIT_SUCCESS);
        assert!(verdict(&diagnostic, out, &ok, &[]).is_ok());
        let plain = out.replace("flags 0x2c", "flags 0x24");
        assert!(verdict(&diagnostic, &plain, &ok, &[]).is_err());
        let alone = named("silex-alone");
        assert!(alone.testos.is_none());
        assert!(alone.forbids.contains(&"boot: diagnostic boot"));
    }

    #[test]
    fn documented_counts_come_from_the_suite() {
        let all = scenarios();
        let normal: Vec<Scenario> = all.iter().filter(|s| !s.slow).cloned().collect();
        let (n, total) = (normal.len(), all.len());
        let slow = total - n;
        let v = variants(&normal).len();
        let readme = include_str!("../../README.md");
        for text in [
            format!("{n} scénarios QEMU"),
            format!("{slow} scénario lent"),
            format!("{v} variantes compilées"),
            format!("{total} scénarios en tout"),
        ] {
            assert!(readme.contains(&text), "« {text} » absent du README");
        }
    }

    #[test]
    fn verdict_requires_the_expected_exit_code() {
        let boot = &plain_boot();
        let out = "boot: test kernel\nsilex 1.2.3\nmemory: 200 MiB usable\npaging: lower half unmapped\npaging: physmap aliases checked (21 pages)\npaging: physmap excludes non-RAM (0xa0000 unmapped)\npaging: usable regions mapped\nbootimg: 1 file, init 10256 bytes\ntime: utc 1796722784\nframes: 61000 free of 61000\ndma: 16 MiB at 0x1000000\nheap: ok\ntraps: ok\nioapic: 24 pins masked (1 IOAPIC, 0 found unmasked)\ntsc: 3687 MHz, measured\napic: x2apic, timer 100 Hz\ntimer: 10 ticks\ndevices: ECAM 0xe0000000-0xf0000000 derivable (1 range), 2 reserved firmware ranges refused\ncaps: ok\ncpu: smep smap umip, xsave 832 bytes\ncpu: kpti off (rdcl_no)\nspec: v2 eibrs, ibpb on, stale immune, ret ok, bhi hw, ssb exposed, its immune\nentry: ok\npcid: off\nuser: init entered at 120 ms\ninit: started\npcid: page removed while inactive unreadable after reload\nfault: faulty child killed alone, dead with vector 14 at its address\nsched: alternated 3 times\ntls: ok\nfpu: ok\nclock: utc 1796722784\nwait: deadline never early, waiters woken in order, thread ends notified\nidle: timer interrupts taken while the core rested\nfutex: 2 woken by one wake, refusals and deadline checked\nlazy: 640 pages mapped in one call, taken on demand, protected and unmapped in pieces\nbig: 600-page seal resumed on WouldBlock, its death served in bounded steps\nresched: a lower band woke init, which ran before the caller resumed\ntree: kill took the subtree, granted handles used, a self-kill never resumed\norphan: a computing grandchild killed its parent, its loaded state forgotten at its end\nreap: a killed child died while another computed alone\ncalls: handles duplicated, described, destroyed; memory derived; DMA address; endpoint tag; MSI message; each refused\nping: sending 1\npong: received 1, replying 2\nping: received 2\ntransfer: 4 handles moved, rights reduced\ndeath: server died holding 1 call (peer closed), 2 queued calls kept\ndestroy: 2 queued callers closed, 2 queued receivers refused\nmulti: 3 receivers served 30 calls\ntimeout: ok\npeer: closed ok\nfault: probe killed (page fault at 0x0)\nfault: probe killed (stack overflow at 0x503ffffff8)\nfault: probe killed (kernel read at 0xffffffff80000000, protection)\nfault: probe killed (invalid opcode with ac set), ac and non-canonical rsp spins interrupted\nvm: 100 MiB mapped, first and last page touched\nabi: hostile arguments refused\ninit: all checks passed\npcid: 1 reloads after an inactive unmap, all flushed\nphysmap: 2 large pages split by seals, 2 kernel frames\n";
        assert!(verdict(boot, out, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_ok());
        assert!(verdict(boot, out, &RunEnd::Exited(EXIT_FAILURE), &[]).is_err());
        assert!(verdict(boot, out, &RunEnd::TimedOut, &[]).is_err());
    }

    fn named(name: &str) -> Scenario {
        scenarios().into_iter().find(|s| s.name == name).unwrap()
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
        let menu = "boot: entry Boot010B skipped (too large)\nSilex boot menu\n\
                    > 1. Silex 1.2.3\n  2. Silex test OS\n  3. Boot0103\n\
                    \x20 8. Silex test OS extra\n  9. Silex - diagnostic\nboot: 2 more entries not shown\n\
                    Booting 1 in 3 s - press a number\n";
        let out = format!("{menu}init: all checks passed\n");
        let ok = RunEnd::Exited(EXIT_SUCCESS);
        assert!(verdict(&s, &out, &ok, &[]).is_ok());
        for missing in [
            "boot: entry Boot010B skipped (too large)\n",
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
    fn each_scenario_adds_the_variants_it_uses_once() {
        let selected = [
            named("menu-default"),
            named("lowhalf-segment"),
            named("outside-physmap"),
            named("chainload"),
            named("chainload-fail"),
            named("reconnect-file-only"),
        ];
        assert_eq!(
            variants(&selected),
            [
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
    fn a_garbage_kernel_needs_the_plain_loader_only() {
        assert_eq!(
            variants(&[named("corrupt-kernel")]),
            [variant(Package::Boot, &[])]
        );
    }

    #[test]
    fn a_variant_no_selected_scenario_uses_is_not_built() {
        assert!(variants(&[]).is_empty());
        let only_la57 = variants(&[named("la57")]);
        assert_eq!(only_la57, [variant(Package::Boot, &["selftest-la57"])]);
    }

    #[test]
    fn the_whole_suite_builds_each_distinct_variant_once() {
        let all = variants(&scenarios());
        let count = |package| all.iter().filter(|v| v.package == package).count();
        assert_eq!(count(Package::Boot), 25);
        assert_eq!(count(Package::Testos), 12);
    }

    #[test]
    fn every_shot_is_taken_by_an_input_and_only_graphic_scenarios_have_shots() {
        for s in scenarios() {
            if !s.shots.is_empty() {
                assert!(s.display.is_graphic(), "{}", s.name);
            }
            for shot in &s.shots {
                let path = shot_path(s.name, shot.name).display().to_string();
                assert!(
                    s.input
                        .iter()
                        .any(|i| i.text.contains(&format!("screendump {path}\n"))),
                    "{} : capture {} jamais prise",
                    s.name,
                    shot.name
                );
            }
            // Le menu graphique n'existe qu'avec une carte graphique ; les
            // scénarios du menu texte n'en ont pas.
            let graphic = s.name.starts_with("gfx-")
                || s.name.starts_with("mode-")
                || [
                    "error-screen",
                    "panic-shown",
                    "panic-late",
                    "exit-refused",
                    "handoff-marks",
                    "gfx-chainload-fail",
                ]
                .contains(&s.name);
            assert_eq!(s.display.is_graphic(), graphic, "{}", s.name);
        }
    }

    #[test]
    fn scenarios_are_the_known_ones() {
        let names: Vec<_> = scenarios().iter().map(|s| s.name).collect();
        assert_eq!(
            names,
            [
                "corrupt-kernel",
                "menu-default",
                "chainload",
                "arrows",
                "full-path",
                "file-only",
                "no-options",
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
                "outside-physmap",
                "menu-text-fallback",
                "gfx-default",
                "gfx-light",
                "gfx-blt",
                "gfx-framebuffer-null",
                "gfx-keys",
                "gfx-escape",
                "gfx-return-mode",
                "gfx-step-fallback",
                "mode-small-list",
                "mode-edid",
                "mode-refused",
                "mode-refused-escape",
                "mode-refused-chainload",
                "mode-refused-once",
                "mode-tiny-list",
                "mode-report",
                "mode-step",
                "mode-step-refused",
                "mode-two-cards",
                "error-screen",
                "panic-shown",
                "panic-late",
                "exit-refused",
                "exit-retry",
                "handoff-marks",
                "gfx-chainload-fail",
                "gfx-no-memory",
                "diagnostic",
                "silex-alone",
                "smbios",
                "smbios-3",
                "smbios-unreadable",
                "dmesg-recovered",
                "dmesg-rotated",
                "dmesg-corrupt",
                "dmesg-unverified",
                "dmesg-undeletable",
                "watchdog",
            ]
        );
    }

    #[test]
    fn only_the_watchdog_scenario_is_slow_and_has_its_own_timeout() {
        for s in scenarios() {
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
    fn max_count_limits_how_often_a_text_appears() {
        let mut s = plain_boot();
        s.max_count = &[("zz", 2)];
        let ok = "boot: test kernel\nsilex 1.2.3\nmemory: 200 MiB usable\npaging: lower half unmapped\npaging: physmap aliases checked (21 pages)\npaging: physmap excludes non-RAM (0xa0000 unmapped)\npaging: usable regions mapped\nbootimg: 1 file, init 10256 bytes\ntime: utc 1796722784\nframes: 61000 free of 61000\ndma: 16 MiB at 0x1000000\nheap: ok\ntraps: ok\nioapic: 24 pins masked (1 IOAPIC, 0 found unmasked)\ntsc: 3687 MHz, measured\napic: x2apic, timer 100 Hz\ntimer: 10 ticks\ndevices: ECAM 0xe0000000-0xf0000000 derivable (1 range), 2 reserved firmware ranges refused\ncaps: ok\ncpu: smep smap umip, xsave 832 bytes\ncpu: kpti off (rdcl_no)\nspec: v2 eibrs, ibpb on, stale immune, ret ok, bhi hw, ssb exposed, its immune\nentry: ok\npcid: off\nuser: init entered at 120 ms\ninit: started\npcid: page removed while inactive unreadable after reload\nfault: faulty child killed alone, dead with vector 14 at its address\nsched: alternated 3 times\ntls: ok\nfpu: ok\nclock: utc 1796722784\nwait: deadline never early, waiters woken in order, thread ends notified\nidle: timer interrupts taken while the core rested\nfutex: 2 woken by one wake, refusals and deadline checked\nlazy: 640 pages mapped in one call, taken on demand, protected and unmapped in pieces\nbig: 600-page seal resumed on WouldBlock, its death served in bounded steps\nresched: a lower band woke init, which ran before the caller resumed\ntree: kill took the subtree, granted handles used, a self-kill never resumed\norphan: a computing grandchild killed its parent, its loaded state forgotten at its end\nreap: a killed child died while another computed alone\ncalls: handles duplicated, described, destroyed; memory derived; DMA address; endpoint tag; MSI message; each refused\nping: sending 1\npong: received 1, replying 2\nping: received 2\ntransfer: 4 handles moved, rights reduced\ndeath: server died holding 1 call (peer closed), 2 queued calls kept\ndestroy: 2 queued callers closed, 2 queued receivers refused\nmulti: 3 receivers served 30 calls\ntimeout: ok\npeer: closed ok\nfault: probe killed (page fault at 0x0)\nfault: probe killed (stack overflow at 0x503ffffff8)\nfault: probe killed (kernel read at 0xffffffff80000000, protection)\nfault: probe killed (invalid opcode with ac set), ac and non-canonical rsp spins interrupted\nvm: 100 MiB mapped, first and last page touched\nabi: hostile arguments refused\ninit: all checks passed\npcid: 1 reloads after an inactive unmap, all flushed\nphysmap: 2 large pages split by seals, 2 kernel frames\nzz\nzz\n";
        assert!(verdict(&s, ok, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_ok());
        let three = ok.replace("zz\n", "zz\nzz\n");
        let err = verdict(&s, &three, &RunEnd::Exited(EXIT_SUCCESS), &[]).unwrap_err();
        assert!(err.contains("« zz »") && err.contains('2'), "{err}");
    }

    #[test]
    fn a_text_forbidden_before_an_input_may_only_follow_that_input() {
        let mut s = plain_boot();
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
    /// la ligne qui suit le lancement de testos (précédée de `ran`, suivie
    /// des lignes `detail`).
    fn check_back_to_the_menu_then_silex(
        s: &Scenario,
        ran: &str,
        cleared: &str,
        after: &str,
        detail: &str,
    ) {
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
            "{ran}{cleared}{after}\n{detail}Silex boot menu\n  1. Silex 1.2.3\n> 2. Silex test OS\n"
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
    fn self_entries_scenario_hides_silex_here_and_shows_it_elsewhere() {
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
        for s in scenarios() {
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
    fn chainload_fail_scenario_boots_silex_after_the_error() {
        let s = named("chainload-fail");
        let testos = s.testos.unwrap();
        assert!(!testos.on_esp, "testos.efi doit manquer sur l'ESP vérifiée");
        assert!(testos.features.is_empty());
        let error = "boot: error: cannot start Silex test OS";
        let detail = "boot: LoadImage status 0x800000000000000e\n\
                      boot: path Path(2,1)/HD(1)/\\EFI\\galet\\testos.efi\n";
        check_back_to_the_menu_then_silex(&s, "", "", error, detail);
        // Sans le code UEFI ni le chemin essayé : échec.
        let bare = format!(
            "Silex boot menu\n  2. Silex test OS\n{error}\n> 2. Silex test OS\ninit: all checks passed\n"
        );
        let sent = [30, bare.len() - 24];
        assert!(verdict(&s, &bare, &RunEnd::Exited(EXIT_SUCCESS), &sent).is_err());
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
        check_back_to_the_menu_then_silex(&s, ran, repaired, returned, "");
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

    /// Sortie complète d'un démarrage normal.
    const BOOT_OUT: &str = "boot: test kernel\nsilex 1.2.3\nmemory: 200 MiB usable\n\
                            paging: lower half unmapped\npaging: physmap aliases checked (21 pages)\n\
                            paging: physmap excludes non-RAM (0xa0000 unmapped)\n\
                            paging: usable regions mapped\nbootimg: 1 file, init 10256 bytes\ntime: utc 1796722784\nframes: 61000 free of 61000\ndma: 16 MiB at 0x1000000\nheap: ok\ntraps: ok\nioapic: 24 pins masked (1 IOAPIC, 0 found unmasked)\ntsc: 3687 MHz, measured\napic: x2apic, timer 100 Hz\ntimer: 10 ticks\ndevices: ECAM 0xe0000000-0xf0000000 derivable (1 range), 2 reserved firmware ranges refused\ncaps: ok\ncpu: smep smap umip, xsave 832 bytes\ncpu: kpti off (rdcl_no)\nspec: v2 eibrs, ibpb on, stale immune, ret ok, bhi hw, ssb exposed, its immune\nentry: ok\npcid: off\nuser: init entered at 120 ms\ninit: started\npcid: page removed while inactive unreadable after reload\nfault: faulty child killed alone, dead with vector 14 at its address\nsched: alternated 3 times\ntls: ok\nfpu: ok\nclock: utc 1796722784\nwait: deadline never early, waiters woken in order, thread ends notified\nidle: timer interrupts taken while the core rested\nfutex: 2 woken by one wake, refusals and deadline checked\nlazy: 640 pages mapped in one call, taken on demand, protected and unmapped in pieces\nbig: 600-page seal resumed on WouldBlock, its death served in bounded steps\nresched: a lower band woke init, which ran before the caller resumed\ntree: kill took the subtree, granted handles used, a self-kill never resumed\norphan: a computing grandchild killed its parent, its loaded state forgotten at its end\nreap: a killed child died while another computed alone\ncalls: handles duplicated, described, destroyed; memory derived; DMA address; endpoint tag; MSI message; each refused\nping: sending 1\npong: received 1, replying 2\nping: received 2\ntransfer: 4 handles moved, rights reduced\ndeath: server died holding 1 call (peer closed), 2 queued calls kept\ndestroy: 2 queued callers closed, 2 queued receivers refused\nmulti: 3 receivers served 30 calls\ntimeout: ok\npeer: closed ok\nfault: probe killed (page fault at 0x0)\nfault: probe killed (stack overflow at 0x503ffffff8)\nfault: probe killed (kernel read at 0xffffffff80000000, protection)\nfault: probe killed (invalid opcode with ac set), ac and non-canonical rsp spins interrupted\nvm: 100 MiB mapped, first and last page touched\nabi: hostile arguments refused\ninit: all checks passed\npcid: 1 reloads after an inactive unmap, all flushed\nphysmap: 2 large pages split by seals, 2 kernel frames\n";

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
        for s in scenarios() {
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
                "menu-text-fallback" | "gfx-default" | "gfx-keys" | "gfx-escape" => &["test-build"],
                "gfx-return-mode" => &["test-build"],
                "gfx-framebuffer-null" => &["selftest-framebuffer-null"],
                "gfx-step-fallback" => &["selftest-step-no-arena"],
                "gfx-chainload-fail" | "mode-small-list" | "mode-tiny-list" => &["test-build"],
                "mode-refused-once" => &["selftest-setmode-refused-once"],
                "mode-edid" => &["selftest-edid"],
                "mode-refused"
                | "mode-step-refused"
                | "mode-refused-escape"
                | "mode-refused-chainload" => &["selftest-setmode-refused"],
                "mode-report" | "mode-step" | "mode-two-cards" => &["test-build"],
                "diagnostic" | "silex-alone" | "smbios" | "smbios-3" => &["test-build"],
                "smbios-unreadable" => &["selftest-smbios-unreadable"],
                "gfx-no-memory" => &["selftest-gfx-no-memory"],
                "dmesg-recovered" | "dmesg-rotated" => &["selftest-dmesg-seed"],
                "dmesg-corrupt" => &["selftest-dmesg-corrupt"],
                "dmesg-unverified" => &["selftest-dmesg-readback"],
                "dmesg-undeletable" => &["selftest-dmesg-undeletable"],
                "gfx-light" => &["test-build", "theme-light"],
                "gfx-blt" => &["selftest-gfx-blt"],
                "error-screen" => &["test-build"],
                "panic-shown" => &["selftest-panic"],
                "panic-late" => &["selftest-panic-late"],
                "exit-refused" => &["selftest-exit-refused"],
                "exit-retry" => &["selftest-exit-retry"],
                "handoff-marks" => &["selftest-marks-halt"],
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
    fn no_nx_scenario_expects_the_cpu_refusal() {
        let s = named("no-nx");
        assert_eq!(s.kernel_image, KernelImage::Built);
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
        let boot = plain_boot();
        assert_eq!(
            watched(&boot, "silex 1.2.3\nSilex boot menu\n"),
            [Watch::Continue, Watch::Stop]
        );
    }

    #[test]
    fn met_expectations_start_a_grace_period_only_without_an_exit_code() {
        let wx = named("wx-segment");
        let out = format!("{WX_REFUSAL}\n{RETURN_PROMPT}\n{MENU_TITLE}\nmore\n");
        assert_eq!(
            watched(&wx, &out),
            [
                Watch::Continue,
                Watch::Continue,
                Watch::StopAfter(GRACE),
                Watch::Continue
            ]
        );
        // Code de sortie attendu : on attend la fin de QEMU.
        let boot = plain_boot();
        let out = "boot: test kernel\nsilex 1.2.3\nmemory: 200 MiB usable\npaging: lower half unmapped\n\
                   paging: physmap aliases checked (21 pages)\n\
                   paging: physmap excludes non-RAM (0xa0000 unmapped)\ninit: all checks passed\n";
        assert!(watched(&boot, out).iter().all(|w| *w == Watch::Continue));
    }

    #[test]
    fn the_monitor_follows_the_expectations_like_check_output() {
        let wx = named("wx-segment");
        // Dans le désordre : jamais satisfaites.
        let out = format!("{RETURN_PROMPT}\n{MENU_TITLE}\n{WX_REFUSAL}\n");
        assert!(check_output(&out, &wx.expects).is_err());
        assert!(watched(&wx, &out).iter().all(|w| *w == Watch::Continue));
    }

    #[test]
    fn the_grace_period_is_two_seconds() {
        assert_eq!(GRACE, Duration::from_secs(2));
    }

    #[test]
    fn refusal_scenarios_wait_for_the_return_to_the_menu() {
        for name in [
            "corrupt-kernel",
            "lowhalf-segment",
            "wx-segment",
            "la57",
            "no-nx",
        ] {
            let s = named(name);
            assert_eq!(s.exit_code, None, "{name}");
            assert_eq!(s.expects.last(), Some(&contains(MENU_TITLE)), "{name}");
            assert!(s.forbids.contains(&"init: all checks passed"), "{name}");
        }
        // Le refus seul, sans le retour du chargeur au micrologiciel : non.
        let s = named("corrupt-kernel");
        let refused = "boot: error: bad ELF magic\n";
        assert!(verdict(&s, refused, &RunEnd::Matched, &[]).is_err());
        let failed = format!("{refused}{ADVICE}{RETURN_PROMPT}\n{MENU_TITLE}\n");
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
        let ok = format!("boot: error: bad ELF magic\n{RETURN_PROMPT}\n{MENU_TITLE}\n");
        assert!(verdict(&s, &ok, &RunEnd::Stopped, &[]).is_err());
    }

    #[test]
    fn countdown_texts_are_the_loader_rendering() {
        // Chaque seconde attendue par `menu-default` est la ligne que
        // `render_countdown` écrit pour un menu neuf (Silex sélectionné).
        let mut menu = galet_bootmenu::Menu::new(2, MENU_TIMEOUT_TICKS);
        let mut rendered = Vec::new();
        while menu.seconds_left().is_some_and(|s| s > 0) {
            let mut line = String::new();
            galet_bootmenu::render_countdown(&mut line, &menu).unwrap();
            if rendered.last() != Some(&line) {
                rendered.push(line);
            }
            let _ = menu.handle(galet_bootmenu::Event::Tick);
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
        let out = "Silex boot menu\n> 1. Silex 0.6.0\n  2. Silex test OS\nBooting 1 in 3 s - press a number\n\
                   Booting 1 in 2 s - press a number\nBooting 1 in 1 s - press a number\n\
                   Demarrage de Silex...\nboot: memory map: 125 entries, 6 RAM ranges (limit 256)\n\
                   boot: leaving the firmware, starting the kernel\ninit: all checks passed\n";
        assert!(verdict(&s, out, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_ok());
        // Un chargeur qui ne dit pas qu'il passe la main est refusé.
        let silent = out.replace("boot: leaving the firmware, starting the kernel\n", "");
        assert!(verdict(&s, &silent, &RunEnd::Exited(EXIT_SUCCESS), &[]).is_err());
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
        let s = scenarios()
            .into_iter()
            .find(|s| s.name == "corrupt-kernel")
            .unwrap();
        let out = format!("boot: error: bad ELF magic\n{ADVICE}{FAILED}");
        assert!(verdict(&s, &out, &RunEnd::Matched, &[]).is_ok());
        assert!(verdict(&s, "", &RunEnd::Matched, &[]).is_err());
    }
}
