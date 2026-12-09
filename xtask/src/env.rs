//! Lecture des variables d'environnement `BASALTE_*`.

use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use crate::ovmf::Ovmf;
use crate::parallel::ENV_TEST_JOBS;

/// Valeur textuelle de la variable `name`, lue brute (`raw`, comme la rend
/// `std::env::var_os`) : absente → `None` ; une valeur qui n'est pas de
/// l'Unicode valide est une erreur qui nomme la variable, jamais confondue
/// avec une variable absente.
pub fn text(name: &str, raw: Option<OsString>) -> Result<Option<String>, String> {
    raw.map(|value| {
        value.into_string().map_err(|value| {
            format!("{name} n'est pas de l'Unicode valide ({value:?}) : valeur refusée")
        })
    })
    .transpose()
}

/// [`text`] appliqué à la variable `name` de l'environnement du processus.
pub fn var(name: &str) -> Result<Option<String>, String> {
    text(name, std::env::var_os(name))
}

/// [`qemu_settings`] appliqué à l'environnement du processus et à son
/// système de fichiers.
pub fn process_qemu_settings(with_timeout: bool) -> Result<QemuSettings, String> {
    qemu_settings(&|k| std::env::var_os(k), &|p| p.exists(), with_timeout)
}

/// Réglages d'une commande qui lance QEMU, lus et validés en une fois
/// avant toute compilation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QemuSettings {
    /// Micrologiciel (`BASALTE_OVMF_CODE`, `BASALTE_OVMF_VARS` ou chemins connus).
    pub ovmf: Ovmf,
    /// `BASALTE_NO_KVM=1` : émulation imposée.
    pub tcg_forced: bool,
    /// `BASALTE_TEST_TIMEOUT`, si la commande le lit (`test`).
    pub timeout: Option<Duration>,
    /// `BASALTE_TEST_JOBS`, si la commande le lit (`test`) et qu'elle est
    /// définie et non vide ; `None` : nombre de tâches par défaut.
    pub jobs: Option<usize>,
}

/// Lit et valide toutes les variables `BASALTE_*` d'une commande qui lance
/// QEMU (`run`, `test`, et `check` pour son étape `qemu-test`) :
/// `BASALTE_NO_KVM`, `BASALTE_OVMF_CODE`/`BASALTE_OVMF_VARS` et, si
/// `with_timeout` (commandes qui lancent les scénarios), `BASALTE_TEST_TIMEOUT`
/// et `BASALTE_TEST_JOBS`. Toutes les erreurs sont rendues ensemble, une par
/// ligne.
pub fn qemu_settings(
    env: &dyn Fn(&str) -> Option<OsString>,
    exists: &dyn Fn(&Path) -> bool,
    with_timeout: bool,
) -> Result<QemuSettings, String> {
    let mut errors = Vec::new();
    let tcg_forced = text(crate::qemu::ENV_NO_KVM, env(crate::qemu::ENV_NO_KVM))
        .and_then(|value| crate::qemu::tcg_forced(value.as_deref()))
        .map_err(|err| errors.push(err))
        .ok();
    let timeout = if with_timeout {
        text(crate::ENV_TEST_TIMEOUT, env(crate::ENV_TEST_TIMEOUT))
            .and_then(|value| crate::parse_timeout(value.as_deref()))
            .map(Some)
            .map_err(|err| errors.push(err))
            .ok()
    } else {
        Some(None)
    };
    let jobs = if with_timeout {
        text(ENV_TEST_JOBS, env(ENV_TEST_JOBS))
            .and_then(|value| match value.as_deref() {
                None | Some("") => Ok(None),
                Some(raw) => crate::parallel::parse_jobs(ENV_TEST_JOBS, raw).map(Some),
            })
            .map_err(|err| errors.push(err))
            .ok()
    } else {
        Some(None)
    };
    let ovmf = crate::ovmf::locate_ovmf(env, exists)
        .map_err(|err| errors.push(err.to_string()))
        .ok();
    match (ovmf, tcg_forced, timeout, jobs) {
        (Some(ovmf), Some(tcg_forced), Some(timeout), Some(jobs)) if errors.is_empty() => {
            Ok(QemuSettings {
                ovmf,
                tcg_forced,
                timeout,
                jobs,
            })
        }
        _ => Err(errors.join("\n")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::os::unix::ffi::OsStringExt;
    use std::path::PathBuf;

    /// Environnement fait de `pairs`, OVMF d'Arch seul présent.
    fn settings(pairs: &[(&str, &[u8])], with_timeout: bool) -> Result<QemuSettings, String> {
        let map: HashMap<String, OsString> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), OsString::from_vec(v.to_vec())))
            .collect();
        let exists = |p: &Path| p.starts_with("/usr/share/edk2/x64");
        qemu_settings(&|k| map.get(k).cloned(), &exists, with_timeout)
    }

    #[test]
    fn valid_settings_are_read_at_once() {
        let s = settings(
            &[("BASALTE_NO_KVM", b"1"), ("BASALTE_TEST_TIMEOUT", b"90")],
            true,
        )
        .unwrap();
        assert!(s.tcg_forced);
        assert_eq!(s.timeout, Some(Duration::from_secs(90)));
        assert_eq!(
            s.ovmf.code,
            PathBuf::from("/usr/share/edk2/x64/OVMF_CODE.4m.fd")
        );
        let s = settings(&[], true).unwrap();
        assert!(!s.tcg_forced);
        assert_eq!(s.timeout, Some(Duration::from_secs(60)));
        assert_eq!(s.jobs, None);
    }

    #[test]
    fn the_number_of_jobs_is_read_with_the_timeout() {
        let s = settings(&[("BASALTE_TEST_JOBS", b"3")], true).unwrap();
        assert_eq!(s.jobs, Some(3));
        // Vide : comme absente, le défaut.
        assert_eq!(
            settings(&[("BASALTE_TEST_JOBS", b"")], true).unwrap().jobs,
            None
        );
        // Lue seulement par les commandes qui lancent les scénarios.
        assert_eq!(
            settings(&[("BASALTE_TEST_JOBS", b"x")], false)
                .unwrap()
                .jobs,
            None
        );
        for bad in [&b"0"[..], b"two", b"-1", b" 2", &[0xFF]] {
            let err = settings(&[("BASALTE_TEST_JOBS", bad)], true).unwrap_err();
            assert!(err.contains("BASALTE_TEST_JOBS"), "{err}");
        }
    }

    #[test]
    fn every_bad_variable_is_reported_together() {
        let err = settings(
            &[
                ("BASALTE_NO_KVM", b"yes"),
                ("BASALTE_TEST_TIMEOUT", b"0"),
                ("BASALTE_TEST_JOBS", b"0"),
                ("BASALTE_OVMF_CODE", b"/x/code.fd"),
            ],
            true,
        )
        .unwrap_err();
        for name in [
            "BASALTE_NO_KVM",
            "BASALTE_TEST_TIMEOUT",
            "BASALTE_TEST_JOBS",
            "BASALTE_OVMF_CODE",
            "BASALTE_OVMF_VARS",
        ] {
            assert!(err.contains(name), "{name} : {err}");
        }
        assert_eq!(err.lines().count(), 4, "{err}");
    }

    #[test]
    fn a_non_unicode_setting_is_refused() {
        let err = settings(&[("BASALTE_NO_KVM", &[b'1', 0xFF])], false).unwrap_err();
        assert!(
            err.contains("BASALTE_NO_KVM") && err.contains("Unicode"),
            "{err}"
        );
        let err = settings(&[("BASALTE_TEST_TIMEOUT", &[0xFF])], true).unwrap_err();
        assert!(err.contains("BASALTE_TEST_TIMEOUT"), "{err}");
    }

    #[test]
    fn the_timeout_is_read_only_by_the_commands_that_use_it() {
        let s = settings(&[("BASALTE_TEST_TIMEOUT", b"abc")], false).unwrap();
        assert_eq!(s.timeout, None);
        assert!(settings(&[("BASALTE_TEST_TIMEOUT", b"abc")], true).is_err());
    }

    #[test]
    fn an_absent_variable_is_none() {
        assert_eq!(text("BASALTE_X", None), Ok(None));
    }

    #[test]
    fn a_unicode_value_is_kept_as_is() {
        assert_eq!(
            text("BASALTE_X", Some(OsString::from("1"))),
            Ok(Some("1".to_string()))
        );
        assert_eq!(
            text("BASALTE_X", Some(OsString::new())),
            Ok(Some(String::new()))
        );
    }

    #[test]
    fn a_non_unicode_value_is_an_error_naming_the_variable() {
        let raw = OsString::from_vec(vec![b'1', 0xFF]);
        let err = text("BASALTE_NO_KVM", Some(raw)).unwrap_err();
        assert!(
            err.contains("BASALTE_NO_KVM") && err.contains("Unicode"),
            "{err}"
        );
    }
}
