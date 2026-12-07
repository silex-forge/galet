//! Scénarios de test QEMU et vérification de la sortie série.

use crate::build::KernelImage;
use crate::runner::RunEnd;

/// Code de sortie QEMU après une écriture de `0x10` sur `isa-debug-exit`.
pub const EXIT_SUCCESS: i32 = 33;
/// Code de sortie QEMU après une écriture de `0x11` sur `isa-debug-exit`.
pub const EXIT_FAILURE: i32 = 35;
/// Code de sortie QEMU après une triple faute, avec `-no-reboot` : la
/// demande de redémarrage devient un arrêt ordinaire.
pub const EXIT_TRIPLE_FAULT: i32 = 0;

/// Une attente sur la sortie série.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expect {
    /// Une ligne contenant ce texte.
    Contains(String),
    /// Une ligne `memory: <n> MiB usable` avec `min <= n <= max`.
    UsableMib { min: u64, max: u64 },
}

impl Expect {
    fn matches(&self, line: &str) -> bool {
        match self {
            Self::Contains(text) => line.contains(text),
            Self::UsableMib { min, max } => {
                usable_mib(line).is_some_and(|n| (*min..=*max).contains(&n))
            }
        }
    }

    fn describe(&self) -> String {
        match self {
            Self::Contains(text) => format!("« {text} »"),
            Self::UsableMib { min, max } => {
                format!("« memory: <n> MiB usable » avec {min} <= n <= {max}")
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

/// Un scénario : comment construire l'ESP et ce qu'on attend de la sortie.
#[derive(Debug, Clone)]
pub struct Scenario {
    pub name: &'static str,
    pub kernel_features: &'static [&'static str],
    pub kernel_image: KernelImage,
    pub expects: Vec<Expect>,
    /// Code de sortie QEMU attendu ; `None` : QEMU est tué dès la sortie validée.
    pub exit_code: Option<i32>,
    /// Textes interdits : le scénario échoue si l'un d'eux apparaît.
    pub forbids: &'static [&'static str],
    /// Exécution préalable de `silex-testos` en `BOOTX64.EFI`, qui inscrit
    /// l'entrée `Boot0100` dans les variables partagées avec l'exécution vérifiée.
    pub register_testos: bool,
    /// Texte envoyé une fois sur l'entrée de QEMU après `Silex boot menu`.
    pub input: Option<&'static str>,
}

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
        && !expects
            .iter()
            .any(|e| matches!(e, Expect::Contains(t) if t.contains(PANIC)))
}

/// Verdict d'un scénario : attentes, panique inattendue, textes interdits,
/// code de sortie.
pub fn verdict(scenario: &Scenario, output: &str, end: &RunEnd) -> Result<(), String> {
    if *end == RunEnd::TimedOut {
        return Err("délai dépassé".to_string());
    }
    if has_unexpected_panic(output, &scenario.expects) {
        return Err("panique inattendue dans la sortie".to_string());
    }
    if let Some(text) = scenario.forbids.iter().find(|t| output.contains(*t)) {
        return Err(format!("texte interdit présent : « {text} »"));
    }
    check_output(output, &scenario.expects)?;
    if let Some(expected) = scenario.exit_code
        && *end != RunEnd::Exited(expected)
    {
        return Err(format!("code de sortie attendu {expected}, obtenu {end:?}"));
    }
    Ok(())
}

/// Verdict de l'exécution d'inscription de `silex-testos` : message
/// `testos: registered` et sortie de QEMU avec le code de succès.
pub fn registration_verdict(output: &str, end: &RunEnd) -> Result<(), String> {
    if output.contains("testos: registered") && *end == RunEnd::Exited(EXIT_SUCCESS) {
        Ok(())
    } else {
        Err(format!(
            "phase d'inscription de silex-testos en échec (« testos: registered » \
             et code {EXIT_SUCCESS} attendus, obtenu {end:?})"
        ))
    }
}

/// Titre du menu de démarrage ; sert aussi de déclencheur à `input`.
pub const MENU_TITLE: &str = "Silex boot menu";

fn contains(text: &str) -> Expect {
    Expect::Contains(text.to_string())
}

/// Les scénarios de test, pour la version `version` du système.
pub fn scenarios(version: &str) -> Vec<Scenario> {
    vec![
        Scenario {
            name: "boot",
            kernel_features: &[],
            kernel_image: KernelImage::Built,
            expects: vec![
                contains(&format!("silex {version}")),
                Expect::UsableMib { min: 128, max: 256 },
                contains("paging: lower half unmapped"),
                contains("boot: ok"),
            ],
            exit_code: Some(EXIT_SUCCESS),
            forbids: &[MENU_TITLE, "memory: map truncated"],
            register_testos: false,
            input: None,
        },
        Scenario {
            name: "panic",
            kernel_features: &["selftest-panic"],
            kernel_image: KernelImage::Built,
            expects: vec![contains("panic: selftest")],
            exit_code: Some(EXIT_FAILURE),
            forbids: &[],
            register_testos: false,
            input: None,
        },
        Scenario {
            name: "corrupt-kernel",
            kernel_features: &[],
            kernel_image: KernelImage::Garbage,
            expects: vec![contains("boot: error: bad ELF magic")],
            exit_code: None,
            forbids: &[],
            register_testos: false,
            input: None,
        },
        Scenario {
            name: "menu-default",
            kernel_features: &[],
            kernel_image: KernelImage::Built,
            expects: vec![
                contains(MENU_TITLE),
                contains("2. Silex test OS"),
                contains("boot: ok"),
            ],
            exit_code: Some(EXIT_SUCCESS),
            forbids: &[],
            register_testos: true,
            input: None,
        },
        Scenario {
            name: "chainload",
            kernel_features: &[],
            kernel_image: KernelImage::Built,
            expects: vec![
                contains(MENU_TITLE),
                contains("2. Silex test OS"),
                contains("testos: started (options ok)"),
            ],
            exit_code: Some(EXIT_SUCCESS),
            forbids: &["boot: ok"],
            register_testos: true,
            input: Some("2"),
        },
        Scenario {
            name: "lowhalf",
            kernel_features: &["selftest-lowhalf"],
            kernel_image: KernelImage::Built,
            expects: vec![
                contains("paging: lower half unmapped"),
                contains("lowhalf: probing"),
            ],
            exit_code: Some(EXIT_TRIPLE_FAULT),
            forbids: &["lowhalf: STILL MAPPED", "boot: ok"],
            register_testos: false,
            input: None,
        },
        Scenario {
            name: "lowhalf-segment",
            kernel_features: &[],
            kernel_image: KernelImage::LowerHalfSegment,
            expects: vec![contains(
                "boot: error: cannot map kernel: segment below kernel base",
            )],
            exit_code: None,
            forbids: &["boot: ok"],
            register_testos: false,
            input: None,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contains(s: &str) -> Expect {
        Expect::Contains(s.to_string())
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
        assert!(verdict(boot, out, &RunEnd::Exited(EXIT_SUCCESS)).is_err());
    }

    #[test]
    fn expected_panic_is_not_unexpected() {
        let panic = scenarios("0.1.0")
            .into_iter()
            .find(|s| s.name == "panic")
            .unwrap();
        assert!(!has_unexpected_panic("panic: selftest\n", &panic.expects));
    }

    #[test]
    fn scenarios_embed_the_version() {
        let s = scenarios("9.9.9");
        assert!(matches!(&s[0].expects[0], Expect::Contains(t) if t == "silex 9.9.9"));
    }

    #[test]
    fn verdict_requires_the_expected_exit_code() {
        let boot = &scenarios("1.2.3")[0];
        let out = "silex 1.2.3\nmemory: 200 MiB usable\npaging: lower half unmapped\nboot: ok\n";
        assert!(verdict(boot, out, &RunEnd::Exited(EXIT_SUCCESS)).is_ok());
        assert!(verdict(boot, out, &RunEnd::Exited(EXIT_FAILURE)).is_err());
        assert!(verdict(boot, out, &RunEnd::TimedOut).is_err());
    }

    fn named(name: &str) -> Scenario {
        scenarios("1.2.3")
            .into_iter()
            .find(|s| s.name == name)
            .unwrap()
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
                "lowhalf",
                "lowhalf-segment"
            ]
        );
    }

    #[test]
    fn boot_scenario_forbids_a_truncated_memory_map() {
        let boot = named("boot");
        let out = "silex 1.2.3\nmemory: 200 MiB usable\nmemory: map truncated\n\
                   paging: lower half unmapped\nboot: ok\n";
        let err = verdict(&boot, out, &RunEnd::Exited(EXIT_SUCCESS)).unwrap_err();
        assert!(err.contains("memory: map truncated"), "{err}");
    }

    #[test]
    fn boot_scenario_requires_the_lower_half_to_be_unmapped() {
        let boot = named("boot");
        let out = "silex 1.2.3\nmemory: 200 MiB usable\nboot: ok\n";
        let err = verdict(&boot, out, &RunEnd::Exited(EXIT_SUCCESS)).unwrap_err();
        assert!(err.contains("paging: lower half unmapped"), "{err}");
    }

    #[test]
    fn lowhalf_scenario_expects_a_triple_fault_after_the_probe() {
        let s = named("lowhalf");
        assert_eq!(s.kernel_features, ["selftest-lowhalf"]);
        let out = "silex 1.2.3\npaging: lower half unmapped\nlowhalf: probing\n";
        assert!(verdict(&s, out, &RunEnd::Exited(EXIT_TRIPLE_FAULT)).is_ok());
        // La lecture a abouti : la moitié basse est encore projetée.
        let mapped = format!("{out}lowhalf: STILL MAPPED\n");
        let err = verdict(&s, &mapped, &RunEnd::Exited(EXIT_FAILURE)).unwrap_err();
        assert!(err.contains("STILL MAPPED"), "{err}");
        let booted = format!("{out}boot: ok\n");
        assert!(verdict(&s, &booted, &RunEnd::Exited(EXIT_TRIPLE_FAULT)).is_err());
        // Ni délai dépassé ni autre code de sortie.
        assert!(verdict(&s, out, &RunEnd::TimedOut).is_err());
        assert!(verdict(&s, out, &RunEnd::Exited(EXIT_SUCCESS)).is_err());
        let unprobed = "silex 1.2.3\npaging: lower half unmapped\n";
        assert!(verdict(&s, unprobed, &RunEnd::Exited(EXIT_TRIPLE_FAULT)).is_err());
    }

    #[test]
    fn chainload_scenario_forbids_boot_ok() {
        let s = named("chainload");
        assert!(s.register_testos);
        assert_eq!(s.input, Some("2"));
        let out = "Silex boot menu\n  2. Silex test OS\ntestos: started (options ok)\n";
        assert!(verdict(&s, out, &RunEnd::Exited(EXIT_SUCCESS)).is_ok());
        let missing = "Silex boot menu\n  2. Silex test OS\ntestos: started (options MISSING)\n";
        assert!(verdict(&s, missing, &RunEnd::Exited(EXIT_SUCCESS)).is_err());
        let with_kernel = format!("{out}boot: ok\n");
        let err = verdict(&s, &with_kernel, &RunEnd::Exited(EXIT_SUCCESS)).unwrap_err();
        assert!(err.contains("boot: ok"), "{err}");
    }

    #[test]
    fn menu_default_scenario_registers_testos_without_input() {
        let s = named("menu-default");
        assert!(s.register_testos);
        assert_eq!(s.input, None);
        let out = "Silex boot menu\n  2. Silex test OS\nboot: ok\n";
        assert!(verdict(&s, out, &RunEnd::Exited(EXIT_SUCCESS)).is_ok());
    }

    #[test]
    fn boot_scenario_forbids_the_menu() {
        let boot = named("boot");
        let out = "silex 1.2.3\nmemory: 200 MiB usable\npaging: lower half unmapped\nboot: ok\n";
        assert!(verdict(&boot, out, &RunEnd::Exited(EXIT_SUCCESS)).is_ok());
        let with_menu = format!("Silex boot menu\n{out}");
        assert!(verdict(&boot, &with_menu, &RunEnd::Exited(EXIT_SUCCESS)).is_err());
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
        let out = "boot: error: cannot map kernel: segment below kernel base\n";
        assert!(verdict(&s, out, &RunEnd::Matched).is_ok());
        let bare = "boot: error: cannot map kernel\n";
        assert!(verdict(&s, bare, &RunEnd::Matched).is_err());
    }

    #[test]
    fn verdict_without_exit_code_accepts_a_match() {
        let s = scenarios("1.2.3")
            .into_iter()
            .find(|s| s.name == "corrupt-kernel")
            .unwrap();
        let out = "boot: error: bad ELF magic\n";
        assert!(verdict(&s, out, &RunEnd::Matched).is_ok());
        assert!(verdict(&s, "", &RunEnd::Matched).is_err());
    }
}
