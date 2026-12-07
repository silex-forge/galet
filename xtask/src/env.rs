//! Lecture des variables d'environnement `SILEX_*`.

use std::ffi::OsString;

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

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;

    #[test]
    fn an_absent_variable_is_none() {
        assert_eq!(text("SILEX_X", None), Ok(None));
    }

    #[test]
    fn a_unicode_value_is_kept_as_is() {
        assert_eq!(
            text("SILEX_X", Some(OsString::from("1"))),
            Ok(Some("1".to_string()))
        );
        assert_eq!(
            text("SILEX_X", Some(OsString::new())),
            Ok(Some(String::new()))
        );
    }

    #[test]
    fn a_non_unicode_value_is_an_error_naming_the_variable() {
        let raw = OsString::from_vec(vec![b'1', 0xFF]);
        let err = text("SILEX_NO_KVM", Some(raw)).unwrap_err();
        assert!(
            err.contains("SILEX_NO_KVM") && err.contains("Unicode"),
            "{err}"
        );
    }
}
