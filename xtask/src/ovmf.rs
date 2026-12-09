//! Localisation du micrologiciel OVMF (UEFI pour QEMU).

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

const ENV_CODE: &str = "BASALTE_OVMF_CODE";
const ENV_VARS: &str = "BASALTE_OVMF_VARS";

/// Couples (code, variables) connus, essayés dans cet ordre en l'absence
/// des variables d'environnement : Arch Linux (`edk2-ovmf`), Debian et
/// Ubuntu (`ovmf`), Fedora (`edk2-ovmf`, chemins non vérifiés sur une
/// machine Fedora).
const KNOWN_PATHS: [(&str, &str); 3] = [
    (
        "/usr/share/edk2/x64/OVMF_CODE.4m.fd",
        "/usr/share/edk2/x64/OVMF_VARS.4m.fd",
    ),
    (
        "/usr/share/OVMF/OVMF_CODE_4M.fd",
        "/usr/share/OVMF/OVMF_VARS_4M.fd",
    ),
    (
        "/usr/share/edk2/ovmf/OVMF_CODE.fd",
        "/usr/share/edk2/ovmf/OVMF_VARS.fd",
    ),
];

/// Fichiers du micrologiciel : code (lecture seule) et modèle de variables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ovmf {
    pub code: PathBuf,
    pub vars: PathBuf,
}

/// OVMF introuvable, ou désigné à tort par l'environnement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OvmfError {
    /// Aucun couple connu trouvé ; `searched` liste tous les chemins essayés.
    NotFound { searched: Vec<PathBuf> },
    /// Une seule des deux variables est définie.
    Incomplete {
        set: &'static str,
        unset: &'static str,
    },
    /// Les variables désignent des fichiers absents : (variable, chemin).
    Missing(Vec<(&'static str, PathBuf)>),
}

impl fmt::Display for OvmfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound { searched } => {
                writeln!(f, "micrologiciel OVMF introuvable ; chemins essayés :")?;
                for path in searched {
                    writeln!(f, "  {}", path.display())?;
                }
                write!(
                    f,
                    "définir {ENV_CODE} et {ENV_VARS} pour indiquer un autre emplacement"
                )
            }
            Self::Incomplete { set, unset } => write!(
                f,
                "{set} est définie mais pas {unset} : définir les deux, ou aucune"
            ),
            Self::Missing(missing) => {
                for (i, (name, path)) in missing.iter().enumerate() {
                    if i > 0 {
                        writeln!(f)?;
                    }
                    write!(f, "{name} désigne un fichier absent : {}", path.display())?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for OvmfError {}

/// Cherche OVMF. Si `BASALTE_OVMF_CODE` et `BASALTE_OVMF_VARS` sont définies,
/// elles seules comptent : un fichier absent est une erreur qui le nomme,
/// jamais remplacé en silence par un chemin connu ; une seule des deux
/// définie est une erreur aussi. Sinon, le premier couple connu dont les
/// deux fichiers existent. L'environnement (valeurs brutes, comme
/// `std::env::var_os` : un chemin qui n'est pas de l'Unicode valide reste
/// un chemin) et le système de fichiers sont injectés pour les tests.
pub fn locate_ovmf(
    env: &dyn Fn(&str) -> Option<OsString>,
    exists: &dyn Fn(&Path) -> bool,
) -> Result<Ovmf, OvmfError> {
    match (env(ENV_CODE), env(ENV_VARS)) {
        (Some(code), Some(vars)) => {
            let (code, vars) = (PathBuf::from(code), PathBuf::from(vars));
            let missing: Vec<_> = [(ENV_CODE, &code), (ENV_VARS, &vars)]
                .into_iter()
                .filter(|(_, path)| !exists(path))
                .map(|(name, path)| (name, path.clone()))
                .collect();
            return if missing.is_empty() {
                Ok(Ovmf { code, vars })
            } else {
                Err(OvmfError::Missing(missing))
            };
        }
        (Some(_), None) => {
            return Err(OvmfError::Incomplete {
                set: ENV_CODE,
                unset: ENV_VARS,
            });
        }
        (None, Some(_)) => {
            return Err(OvmfError::Incomplete {
                set: ENV_VARS,
                unset: ENV_CODE,
            });
        }
        (None, None) => {}
    }
    let mut candidates: Vec<(PathBuf, PathBuf)> = Vec::new();
    candidates.extend(
        KNOWN_PATHS
            .iter()
            .map(|(code, vars)| (PathBuf::from(code), PathBuf::from(vars))),
    );
    if let Some((code, vars)) = candidates
        .iter()
        .find(|(code, vars)| exists(code) && exists(vars))
    {
        return Ok(Ovmf {
            code: code.clone(),
            vars: vars.clone(),
        });
    }
    Err(OvmfError::NotFound {
        searched: candidates
            .into_iter()
            .flat_map(|(code, vars)| [code, vars])
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_with(code: &'static str, vars: &'static str) -> impl Fn(&str) -> Option<OsString> {
        move |k| match k {
            "BASALTE_OVMF_CODE" => Some(code.into()),
            "BASALTE_OVMF_VARS" => Some(vars.into()),
            _ => None,
        }
    }

    #[test]
    fn locate_ovmf_takes_a_path_that_is_not_unicode() {
        use std::os::unix::ffi::OsStringExt;
        let code = OsString::from_vec(b"/x/c\xFFode.fd".to_vec());
        let env = |k: &str| match k {
            "BASALTE_OVMF_CODE" => Some(code.clone()),
            "BASALTE_OVMF_VARS" => Some(OsString::from("/x/vars.fd")),
            _ => None,
        };
        let ovmf = locate_ovmf(&env, &|_| true).unwrap();
        assert_eq!(ovmf.code, PathBuf::from(code.clone()));
        assert_eq!(ovmf.vars, Path::new("/x/vars.fd"));
    }

    #[test]
    fn locate_ovmf_prefers_environment() {
        let env = env_with("/x/code.fd", "/x/vars.fd");
        let ovmf = locate_ovmf(&env, &|_| true).unwrap();
        assert_eq!(ovmf.code, Path::new("/x/code.fd"));
        assert_eq!(ovmf.vars, Path::new("/x/vars.fd"));
    }

    /// Seuls les chemins connus d'Arch existent.
    fn only_arch(p: &Path) -> bool {
        p == Path::new("/usr/share/edk2/x64/OVMF_CODE.4m.fd")
            || p == Path::new("/usr/share/edk2/x64/OVMF_VARS.4m.fd")
    }

    #[test]
    fn a_missing_file_named_by_the_environment_is_an_error() {
        // Les chemins connus existent : ils ne remplacent jamais en silence
        // ceux que l'environnement impose.
        let env = env_with("/x/code.fd", "/usr/share/edk2/x64/OVMF_VARS.4m.fd");
        let err = locate_ovmf(&env, &only_arch).unwrap_err().to_string();
        assert!(
            err.contains("BASALTE_OVMF_CODE") && err.contains("/x/code.fd"),
            "{err}"
        );
        assert!(!err.contains("BASALTE_OVMF_VARS"), "{err}");
        let env = env_with("/x/code.fd", "/x/vars.fd");
        let err = locate_ovmf(&env, &only_arch).unwrap_err().to_string();
        assert!(
            err.contains("/x/code.fd") && err.contains("/x/vars.fd"),
            "{err}"
        );
    }

    #[test]
    fn a_single_ovmf_variable_is_an_error() {
        for (set, unset) in [
            ("BASALTE_OVMF_CODE", "BASALTE_OVMF_VARS"),
            ("BASALTE_OVMF_VARS", "BASALTE_OVMF_CODE"),
        ] {
            let env = move |k: &str| {
                (k == set).then(|| OsString::from("/usr/share/edk2/x64/OVMF_CODE.4m.fd"))
            };
            let err = locate_ovmf(&env, &only_arch).unwrap_err().to_string();
            assert!(err.contains(set) && err.contains(unset), "{err}");
        }
    }

    #[test]
    fn locate_ovmf_falls_back_to_known_paths() {
        let exists = |p: &Path| {
            p == Path::new("/usr/share/OVMF/OVMF_CODE_4M.fd")
                || p == Path::new("/usr/share/OVMF/OVMF_VARS_4M.fd")
        };
        let ovmf = locate_ovmf(&|_| None, &exists).unwrap();
        assert_eq!(ovmf.code, Path::new("/usr/share/OVMF/OVMF_CODE_4M.fd"));
        assert_eq!(ovmf.vars, Path::new("/usr/share/OVMF/OVMF_VARS_4M.fd"));
    }

    #[test]
    fn locate_ovmf_knows_the_fedora_paths() {
        let exists = |p: &Path| {
            p == Path::new("/usr/share/edk2/ovmf/OVMF_CODE.fd")
                || p == Path::new("/usr/share/edk2/ovmf/OVMF_VARS.fd")
        };
        let ovmf = locate_ovmf(&|_| None, &exists).unwrap();
        assert_eq!(ovmf.code, Path::new("/usr/share/edk2/ovmf/OVMF_CODE.fd"));
        assert_eq!(ovmf.vars, Path::new("/usr/share/edk2/ovmf/OVMF_VARS.fd"));
    }

    #[test]
    fn locate_ovmf_reports_searched_paths() {
        let e = locate_ovmf(&|_| None, &|_| false).unwrap_err();
        let msg = e.to_string();
        assert!(
            msg.contains("/usr/share/edk2/x64/OVMF_CODE.4m.fd")
                && msg.contains("BASALTE_OVMF_CODE")
        );
        assert!(
            msg.contains("/usr/share/OVMF/OVMF_VARS_4M.fd") && msg.contains("BASALTE_OVMF_VARS")
        );
    }
}
