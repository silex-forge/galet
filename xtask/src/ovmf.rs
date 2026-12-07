//! Localisation du micrologiciel OVMF (UEFI pour QEMU).

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

const ENV_CODE: &str = "SILEX_OVMF_CODE";
const ENV_VARS: &str = "SILEX_OVMF_VARS";

/// Couples (code, variables) connus, essayés après les variables d'environnement.
const KNOWN_PATHS: [(&str, &str); 2] = [
    (
        "/usr/share/edk2/x64/OVMF_CODE.4m.fd",
        "/usr/share/edk2/x64/OVMF_VARS.4m.fd",
    ),
    (
        "/usr/share/OVMF/OVMF_CODE_4M.fd",
        "/usr/share/OVMF/OVMF_VARS_4M.fd",
    ),
];

/// Fichiers du micrologiciel : code (lecture seule) et modèle de variables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ovmf {
    pub code: PathBuf,
    pub vars: PathBuf,
}

/// Aucun couple OVMF trouvé ; `searched` liste tous les chemins essayés.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OvmfNotFound {
    pub searched: Vec<PathBuf>,
}

impl fmt::Display for OvmfNotFound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "micrologiciel OVMF introuvable ; chemins essayés :")?;
        for path in &self.searched {
            writeln!(f, "  {}", path.display())?;
        }
        write!(
            f,
            "définir {ENV_CODE} et {ENV_VARS} pour indiquer un autre emplacement"
        )
    }
}

impl std::error::Error for OvmfNotFound {}

/// Cherche OVMF : variables d'environnement d'abord, chemins connus ensuite.
/// L'environnement (valeurs brutes, comme `std::env::var_os` : un chemin
/// qui n'est pas de l'Unicode valide reste un chemin) et le système de
/// fichiers sont injectés pour les tests.
pub fn locate_ovmf(
    env: &dyn Fn(&str) -> Option<OsString>,
    exists: &dyn Fn(&Path) -> bool,
) -> Result<Ovmf, OvmfNotFound> {
    let mut candidates: Vec<(PathBuf, PathBuf)> = Vec::new();
    if let (Some(code), Some(vars)) = (env(ENV_CODE), env(ENV_VARS)) {
        candidates.push((PathBuf::from(code), PathBuf::from(vars)));
    }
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
    Err(OvmfNotFound {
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
            "SILEX_OVMF_CODE" => Some(code.into()),
            "SILEX_OVMF_VARS" => Some(vars.into()),
            _ => None,
        }
    }

    #[test]
    fn locate_ovmf_takes_a_path_that_is_not_unicode() {
        use std::os::unix::ffi::OsStringExt;
        let code = OsString::from_vec(b"/x/c\xFFode.fd".to_vec());
        let env = |k: &str| match k {
            "SILEX_OVMF_CODE" => Some(code.clone()),
            "SILEX_OVMF_VARS" => Some(OsString::from("/x/vars.fd")),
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

    #[test]
    fn locate_ovmf_ignores_environment_when_files_are_missing() {
        let env = env_with("/x/code.fd", "/x/vars.fd");
        let exists = |p: &Path| {
            p == Path::new("/usr/share/edk2/x64/OVMF_CODE.4m.fd")
                || p == Path::new("/usr/share/edk2/x64/OVMF_VARS.4m.fd")
        };
        let ovmf = locate_ovmf(&env, &exists).unwrap();
        assert_eq!(ovmf.code, Path::new("/usr/share/edk2/x64/OVMF_CODE.4m.fd"));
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
    fn locate_ovmf_reports_searched_paths() {
        let e = locate_ovmf(&|_| None, &|_| false).unwrap_err();
        let msg = e.to_string();
        assert!(
            msg.contains("/usr/share/edk2/x64/OVMF_CODE.4m.fd") && msg.contains("SILEX_OVMF_CODE")
        );
        assert!(msg.contains("/usr/share/OVMF/OVMF_VARS_4M.fd") && msg.contains("SILEX_OVMF_VARS"));
    }
}
