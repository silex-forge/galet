//! Version de l'espace de travail : lecture, comparaison et commande
//! `bump`, qui la change partout où elle est écrite à la main.

use std::fmt;
use std::fs;
use std::io;
use std::path::Path;

/// Version `X.Y.Z` (trois nombres décimaux, sans suffixe), comparée nombre
/// par nombre.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub [u64; 3]);

impl Version {
    /// Lit `X.Y.Z` : trois nombres écrits en chiffres seuls, séparés par
    /// des points ; toute autre forme est une erreur qui la cite.
    pub fn parse(text: &str) -> Result<Self, String> {
        let invalid = || format!("version « {text} » invalide : X.Y.Z attendu (trois nombres)");
        let mut numbers = [0; 3];
        let mut parts = text.split('.');
        for number in &mut numbers {
            let part = parts.next().ok_or_else(invalid)?;
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return Err(invalid());
            }
            *number = part.parse().map_err(|_| invalid())?;
        }
        if parts.next().is_some() {
            return Err(invalid());
        }
        Ok(Self(numbers))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [major, minor, patch] = self.0;
        write!(f, "{major}.{minor}.{patch}")
    }
}

/// En-tête de la section du `Cargo.toml` racine qui porte la version.
const WORKSPACE_PACKAGE: &str = "[workspace.package]";
/// Début de la ligne de la version dans cette section.
const VERSION_KEY: &str = "version = \"";

/// Indice (dans `cargo_toml`) du début et de la fin de la valeur de
/// `version` dans la section `[workspace.package]`.
fn workspace_version_span(cargo_toml: &str) -> Result<(usize, usize), String> {
    let missing = || format!("ligne {VERSION_KEY}…\" absente de la section {WORKSPACE_PACKAGE}");
    let mut offset = 0;
    let mut in_section = false;
    for line in cargo_toml.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_section = trimmed == WORKSPACE_PACKAGE;
        } else if in_section && let Some(rest) = trimmed.strip_prefix(VERSION_KEY) {
            let start = offset + line.find(VERSION_KEY).ok_or_else(missing)? + VERSION_KEY.len();
            let len = rest.find('"').ok_or_else(missing)?;
            return Ok((start, start + len));
        }
        offset += line.len();
    }
    Err(missing())
}

/// Version de l'espace de travail, lue dans le `Cargo.toml` racine.
pub fn workspace_version(cargo_toml: &str) -> Result<Version, String> {
    let (start, end) = workspace_version_span(cargo_toml)?;
    Version::parse(&cargo_toml[start..end])
}

/// `cargo_toml` avec `version` pour version de l'espace de travail ; le
/// reste du fichier est inchangé.
pub fn set_workspace_version(cargo_toml: &str, version: Version) -> Result<String, String> {
    let (start, end) = workspace_version_span(cargo_toml)?;
    Ok(format!(
        "{}{version}{}",
        &cargo_toml[..start],
        &cargo_toml[end..]
    ))
}

/// Refuse une nouvelle version qui n'est pas strictement supérieure à
/// l'actuelle.
pub fn check_bump(current: Version, new: Version) -> Result<(), String> {
    if new > current {
        Ok(())
    } else {
        Err(format!(
            "version {new} refusée : elle doit être supérieure à la version actuelle {current}"
        ))
    }
}

/// Élément qui porte la version d'une page du manuel.
pub const MANUAL_VERSION_OPEN: &str = "<span class=\"version\">";
const SPAN_CLOSE: &str = "</span>";

/// `html` (page du manuel) dont l'unique `<span class="version">` contient
/// désormais `version`.
pub fn set_manual_version(html: &str, version: Version) -> Result<String, String> {
    let mut found = html.match_indices(MANUAL_VERSION_OPEN);
    let (Some((at, _)), None) = (found.next(), found.next()) else {
        return Err(format!(
            "la page doit contenir exactement un élément {MANUAL_VERSION_OPEN}"
        ));
    };
    let start = at + MANUAL_VERSION_OPEN.len();
    let len = html[start..]
        .find(SPAN_CLOSE)
        .ok_or_else(|| format!("{MANUAL_VERSION_OPEN} sans {SPAN_CLOSE}"))?;
    Ok(format!(
        "{}{version}{}",
        &html[..start],
        &html[start + len..]
    ))
}

/// Début de la ligne d'état du README, suivi de la version.
const README_STATE: &str = "**État : ";

/// `readme` dont la ligne d'état (`**État : X.Y.Z — …`) porte `version`.
pub fn set_readme_version(readme: &str, version: Version) -> Result<String, String> {
    let missing = || format!("ligne d'état « {README_STATE}X.Y.Z — … » absente du README");
    let start = readme.find(README_STATE).ok_or_else(missing)? + README_STATE.len();
    let len = readme[start..].find(' ').ok_or_else(missing)?;
    Version::parse(&readme[start..start + len]).map_err(|_| missing())?;
    Ok(format!(
        "{}{version}{}",
        &readme[..start],
        &readme[start + len..]
    ))
}

/// Pages du manuel (`*.html`) de `dir`, triées ; aucune si `dir` n'existe pas.
pub fn manual_pages(dir: &Path) -> io::Result<Vec<std::path::PathBuf>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
    let mut pages = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "html") {
            pages.push(path);
        }
    }
    pages.sort();
    Ok(pages)
}

/// `cargo xtask bump <X.Y.Z>` dans le dépôt `root` : version du
/// `Cargo.toml` racine, `<span class="version">` de chaque page de
/// `docs/manual/` et ligne d'état du README. Refuse une version qui n'est
/// pas supérieure à l'actuelle. Tout est calculé avant la première
/// écriture : une erreur ne laisse aucun fichier à moitié changé. Ne touche
/// ni `CHANGELOG.md` ni `Cargo.lock` (le prochain appel de cargo met ce
/// dernier à jour).
pub fn bump(root: &Path, new: &str) -> Result<Vec<std::path::PathBuf>, String> {
    let new = Version::parse(new)?;
    let read = |path: &Path| {
        fs::read_to_string(path).map_err(|e| format!("lecture de {} : {e}", path.display()))
    };
    let cargo_toml = root.join("Cargo.toml");
    let cargo = read(&cargo_toml)?;
    check_bump(workspace_version(&cargo)?, new)?;
    let mut writes = vec![(cargo_toml, set_workspace_version(&cargo, new)?)];
    let readme = root.join("README.md");
    writes.push((readme.clone(), set_readme_version(&read(&readme)?, new)?));
    let pages = manual_pages(&root.join(crate::docs::MANUAL_DIR))
        .map_err(|e| format!("lecture du manuel : {e}"))?;
    for page in pages {
        let html = set_manual_version(&read(&page)?, new)
            .map_err(|e| format!("{} : {e}", page.display()))?;
        writes.push((page, html));
    }
    for (path, content) in &writes {
        fs::write(path, content).map_err(|e| format!("écriture de {} : {e}", path.display()))?;
    }
    Ok(writes.into_iter().map(|(path, _)| path).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARGO_TOML: &str = "[workspace]\nmembers = [\"xtask\"]\n\n\
        [workspace.package]\nversion = \"0.0.56\"\nedition = \"2024\"\n\n\
        [workspace.dependencies]\nfoo = { version = \"1.2.3\" }\n";

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    #[test]
    fn a_version_is_three_decimal_numbers() {
        assert_eq!(v("0.1.0"), Version([0, 1, 0]));
        assert_eq!(v("12.0.345"), Version([12, 0, 345]));
        assert_eq!(v("1.2.3").to_string(), "1.2.3");
        for bad in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "1.2.x",
            "v1.2.3",
            "1.2.3-rc1",
            " 1.2.3",
            "1..3",
            "1.+2.3",
        ] {
            let err = Version::parse(bad).unwrap_err();
            assert!(err.contains(bad) && err.contains("X.Y.Z"), "{bad} : {err}");
        }
    }

    #[test]
    fn versions_compare_number_by_number() {
        assert!(v("0.0.10") > v("0.0.9"));
        assert!(v("0.1.0") > v("0.0.56"));
        assert!(v("1.0.0") > v("0.99.99"));
        assert_eq!(v("0.1.0"), v("0.1.0"));
    }

    #[test]
    fn the_workspace_version_is_read_from_its_package_section() {
        assert_eq!(workspace_version(CARGO_TOML), Ok(v("0.0.56")));
        let err = workspace_version("[package]\nversion = \"1.0.0\"\n").unwrap_err();
        assert!(err.contains("[workspace.package]"), "{err}");
    }

    #[test]
    fn bumping_cargo_toml_changes_only_the_workspace_version() {
        let bumped = set_workspace_version(CARGO_TOML, v("0.1.0")).unwrap();
        assert_eq!(bumped, CARGO_TOML.replace("\"0.0.56\"", "\"0.1.0\""));
        assert!(bumped.contains("foo = { version = \"1.2.3\" }"));
    }

    #[test]
    fn a_version_not_above_the_current_one_is_refused() {
        for same_or_lower in ["0.0.56", "0.0.55", "0.0.9"] {
            let err = check_bump(v("0.0.56"), v(same_or_lower)).unwrap_err();
            assert!(
                err.contains(same_or_lower) && err.contains("0.0.56"),
                "{err}"
            );
        }
        assert_eq!(check_bump(v("0.0.56"), v("0.0.57")), Ok(()));
        assert_eq!(check_bump(v("0.0.56"), v("0.1.0")), Ok(()));
    }

    #[test]
    fn bumping_a_manual_page_changes_its_version_span() {
        let page = "<p><span class=\"sub\">Manuel</span>\n<span class=\"version\">0.0.56</span></p>\
                    <p>version 0.0.56 citée</p>";
        assert_eq!(
            set_manual_version(page, v("0.1.0")).unwrap(),
            page.replace(">0.0.56<", ">0.1.0<")
        );
        // Une page en retard est remise à jour aussi.
        let stale = page.replace(">0.0.56<", ">0.0.40<");
        assert_eq!(
            set_manual_version(&stale, v("0.1.0")).unwrap(),
            page.replace(">0.0.56<", ">0.1.0<")
        );
        let err = set_manual_version("<p>rien</p>", v("0.1.0")).unwrap_err();
        assert!(err.contains("<span class=\"version\">"), "{err}");
        let twice = format!("{page}{page}");
        assert!(set_manual_version(&twice, v("0.1.0")).is_err());
    }

    /// Dépôt minimal dans un dossier temporaire.
    fn repository(name: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("silex-xtask-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("docs/manual")).unwrap();
        fs::write(root.join("Cargo.toml"), CARGO_TOML).unwrap();
        fs::write(root.join("README.md"), "**État : 0.0.56 — jalon.** x\n").unwrap();
        fs::write(root.join("CHANGELOG.md"), "## 0.0.56\n").unwrap();
        fs::write(root.join("Cargo.lock"), "version = \"0.0.56\"\n").unwrap();
        for page in ["a.html", "b.html"] {
            fs::write(
                root.join("docs/manual").join(page),
                "<span class=\"version\">0.0.56</span>",
            )
            .unwrap();
        }
        fs::write(root.join("docs/manual/style.css"), "/* 0.0.56 */").unwrap();
        root
    }

    #[test]
    fn bump_changes_every_handwritten_version_and_nothing_else() {
        let root = repository("bump");
        let written = bump(&root, "0.1.0").unwrap();
        assert_eq!(written.len(), 4);
        let read = |p: &str| fs::read_to_string(root.join(p)).unwrap();
        assert_eq!(workspace_version(&read("Cargo.toml")), Ok(v("0.1.0")));
        assert!(read("README.md").starts_with("**État : 0.1.0 — "));
        for page in ["a.html", "b.html"] {
            assert_eq!(
                read(&format!("docs/manual/{page}")),
                "<span class=\"version\">0.1.0</span>"
            );
        }
        assert_eq!(read("CHANGELOG.md"), "## 0.0.56\n");
        assert_eq!(read("Cargo.lock"), "version = \"0.0.56\"\n");
        assert_eq!(read("docs/manual/style.css"), "/* 0.0.56 */");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_refused_bump_writes_nothing() {
        let root = repository("bump-refused");
        let err = bump(&root, "0.0.56").unwrap_err();
        assert!(err.contains("supérieure"), "{err}");
        assert!(bump(&root, "x").is_err());
        // Une page sans version : erreur, et aucun fichier changé.
        fs::write(root.join("docs/manual/c.html"), "<p></p>").unwrap();
        let err = bump(&root, "0.1.0").unwrap_err();
        assert!(err.contains("c.html"), "{err}");
        let cargo = fs::read_to_string(root.join("Cargo.toml")).unwrap();
        assert_eq!(workspace_version(&cargo), Ok(v("0.0.56")));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn bumping_the_readme_changes_its_state_line() {
        let readme = "# Silex\n\n**État : 0.0.56 — jalon 1.1 en cours.** Silex démarre.\n\
                      Version 0.0.56 ailleurs.\n";
        assert_eq!(
            set_readme_version(readme, v("0.1.0")).unwrap(),
            readme.replacen("0.0.56", "0.1.0", 1)
        );
        let err = set_readme_version("# Silex\n", v("0.1.0")).unwrap_err();
        assert!(err.contains("État"), "{err}");
    }
}
