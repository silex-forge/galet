//! Version de l'espace de travail : lecture, comparaison et commande
//! `bump`, qui la change partout où elle est écrite à la main.

use std::fmt;
use std::fs;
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

/// Valeur entre guillemets qui suit `key` (`name = "`, par exemple) au
/// début de `line` (espaces de tête ignorés) : `(début, fin)` dans `line`.
fn quoted_value(line: &str, key: &str) -> Option<(usize, usize)> {
    let start = line.find(key)? + key.len();
    if !line[..start].trim_start().starts_with(key) {
        return None;
    }
    let len = line[start..].find('"')?;
    Some((start, start + len))
}

/// Dossiers des membres de l'espace de travail : la liste `members = [...]`
/// de la section `[workspace]` du `Cargo.toml` racine.
pub fn workspace_members(cargo_toml: &str) -> Result<Vec<&str>, String> {
    let missing = || "liste members = [...] absente de la section [workspace]".to_string();
    let mut in_section = false;
    let mut offset = 0;
    for line in cargo_toml.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && !trimmed.starts_with("[\"") {
            in_section = trimmed == "[workspace]";
        } else if in_section && trimmed.starts_with("members = [") {
            let open = offset + line.find('[').ok_or_else(missing)? + 1;
            let len = cargo_toml[open..].find(']').ok_or_else(missing)?;
            return Ok(cargo_toml[open..open + len]
                .split('"')
                .skip(1)
                .step_by(2)
                .collect());
        }
        offset += line.len();
    }
    Err(missing())
}

/// Nom du paquet d'un `Cargo.toml` de membre (`name` de sa section
/// `[package]`).
pub fn package_name(manifest: &str) -> Result<&str, String> {
    let mut in_section = false;
    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_section = trimmed == "[package]";
        } else if in_section && let Some((start, end)) = quoted_value(line, NAME_KEY) {
            return Ok(&line[start..end]);
        }
    }
    Err("ligne name = \"…\" absente de la section [package]".to_string())
}

/// Noms des paquets de l'espace de travail du dépôt `root`, dont
/// `cargo_toml` est le `Cargo.toml` racine.
pub fn workspace_package_names(root: &Path, cargo_toml: &str) -> Result<Vec<String>, String> {
    workspace_members(cargo_toml)?
        .into_iter()
        .map(|member| {
            let path = root.join(member).join("Cargo.toml");
            let manifest = fs::read_to_string(&path)
                .map_err(|e| format!("lecture de {} : {e}", path.display()))?;
            package_name(&manifest)
                .map(str::to_string)
                .map_err(|e| format!("{} : {e}", path.display()))
        })
        .collect()
}

const NAME_KEY: &str = "name = \"";

/// Paquets du verrou : nom et position `(début, fin)` de la valeur de leur
/// `version`, dans l'ordre du fichier.
fn lock_packages(lock: &str) -> Vec<(&str, (usize, usize))> {
    let mut packages = Vec::new();
    let mut in_package = false;
    let mut name = None;
    let mut offset = 0;
    for line in lock.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && !trimmed.starts_with("[\"") {
            in_package = trimmed == "[[package]]";
            name = None;
        } else if in_package {
            if let Some((start, end)) = quoted_value(line, NAME_KEY) {
                name = Some(&line[start..end]);
            } else if let (Some(found), Some((start, end))) =
                (name, quoted_value(line, VERSION_KEY))
            {
                packages.push((found, (offset + start, offset + end)));
            }
        }
        offset += line.len();
    }
    packages
}

/// Position de la version de chacun des paquets `members` dans le verrou ;
/// erreur si l'un n'y est pas exactement une fois.
fn member_spans(lock: &str, members: &[&str]) -> Result<Vec<(usize, usize)>, String> {
    let packages = lock_packages(lock);
    members
        .iter()
        .map(|member| {
            let mut found = packages.iter().filter(|(name, _)| name == member);
            match (found.next(), found.next()) {
                (Some((_, span)), None) => Ok(*span),
                (None, _) => Err(format!("paquet « {member} » absent de Cargo.lock")),
                (Some(_), Some(_)) => Err(format!(
                    "paquet « {member} » présent plusieurs fois dans Cargo.lock"
                )),
            }
        })
        .collect()
}

/// `lock` (texte de `Cargo.lock`) où les paquets `members`, ceux de
/// l'espace de travail, portent `version` ; tout le reste est inchangé,
/// paquets tiers ou étrangers de même version compris.
pub fn set_lock_versions(lock: &str, members: &[&str], version: Version) -> Result<String, String> {
    let mut spans = member_spans(lock, members)?;
    spans.sort_unstable();
    let mut out = String::with_capacity(lock.len());
    let mut copied = 0;
    for (start, end) in spans {
        out.push_str(&lock[copied..start]);
        out.push_str(&version.to_string());
        copied = end;
    }
    out.push_str(&lock[copied..]);
    Ok(out)
}

/// En-têtes datés du README : `{}` tient la place de la version.
const README_HEADERS: &[(&str, &str)] =
    &[("| | Galet ", " | GRUB 2 |"), ("## Limites connues (", ")")];
/// En-têtes datés du manuel (`docs/manuel.md`).
const MANUAL_HEADERS: &[(&str, &str)] =
    &[("# Manuel de Galet (", ")"), ("| | Galet ", " | GRUB 2 |")];

/// `text` dont chaque en-tête de `headers` (avant, après la version) qui
/// porte la version `old` porte `new` ; le reste ne change pas.
fn set_headers(text: &str, old: Version, new: Version, headers: &[(&str, &str)]) -> String {
    headers
        .iter()
        .fold(text.to_string(), |text, (before, after)| {
            text.replace(
                &format!("{before}{old}{after}"),
                &format!("{before}{new}{after}"),
            )
        })
}

/// `cargo xtask bump <X.Y.Z>` dans le dépôt `root` : version du
/// `Cargo.toml` racine, version des paquets de l'espace de travail dans
/// `Cargo.lock`, ligne d'état et en-têtes datés du README et du manuel
/// (`docs/manuel.md`, s'il existe). Refuse une version qui n'est
/// pas supérieure à l'actuelle. Tout est calculé avant la première écriture :
/// une erreur ne laisse aucun fichier à moitié changé. Ne touche pas
/// `CHANGELOG.md`.
pub fn bump(root: &Path, new: &str) -> Result<Vec<std::path::PathBuf>, String> {
    let new = Version::parse(new)?;
    let read = |path: &Path| {
        fs::read_to_string(path).map_err(|e| format!("lecture de {} : {e}", path.display()))
    };
    let cargo_toml = root.join("Cargo.toml");
    let cargo = read(&cargo_toml)?;
    check_bump(workspace_version(&cargo)?, new)?;
    let names = workspace_package_names(root, &cargo)?;
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let cargo_lock = root.join("Cargo.lock");
    let lock = set_lock_versions(&read(&cargo_lock)?, &names, new)?;
    let mut writes = vec![
        (cargo_toml, set_workspace_version(&cargo, new)?),
        (cargo_lock, lock),
    ];
    let old = workspace_version(&cargo)?;
    let readme = root.join("README.md");
    let readme_text = set_readme_version(&read(&readme)?, new)?;
    writes.push((readme, set_headers(&readme_text, old, new, README_HEADERS)));
    let manual = root.join("docs/manuel.md");
    if manual.exists() {
        let text = read(&manual)?;
        writes.push((manual, set_headers(&text, old, new, MANUAL_HEADERS)));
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

    /// `Cargo.lock` : deux paquets de l'espace de travail (`xtask` et
    /// `basalte-arch`), un paquet tiers et un paquet local étranger à
    /// l'espace de travail, tous deux à la même version que lui.
    const CARGO_LOCK: &str = "# This file is automatically @generated by Cargo.\n\
        version = 4\n\n\
        [[package]]\nname = \"foo\"\nversion = \"0.0.56\"\n\
        source = \"registry+https://github.com/rust-lang/crates.io-index\"\n\n\
        [[package]]\nname = \"basalte-arch\"\nversion = \"0.0.56\"\n\n\
        [[package]]\nname = \"basalte-archive\"\nversion = \"0.0.56\"\n\n\
        [[package]]\nname = \"xtask\"\nversion = \"0.0.56\"\ndependencies = [\n \"basalte-arch\",\n]\n";

    const MEMBERS: [&str; 2] = ["xtask", "basalte-arch"];

    /// Versions que le verrou donne aux paquets `members`, dans leur ordre.
    fn lock_versions(lock: &str, members: &[&str]) -> Result<Vec<Version>, String> {
        member_spans(lock, members)?
            .into_iter()
            .map(|(start, end)| Version::parse(&lock[start..end]))
            .collect()
    }

    #[test]
    fn bumping_the_lock_changes_only_the_workspace_packages() {
        let bumped = set_lock_versions(CARGO_LOCK, &MEMBERS, v("0.1.0")).unwrap();
        let expected = CARGO_LOCK
            .replace(
                "name = \"basalte-arch\"\nversion = \"0.0.56\"",
                "name = \"basalte-arch\"\nversion = \"0.1.0\"",
            )
            .replace(
                "name = \"xtask\"\nversion = \"0.0.56\"",
                "name = \"xtask\"\nversion = \"0.1.0\"",
            );
        assert_eq!(bumped, expected);
        assert_eq!(lock_versions(&bumped, &MEMBERS), Ok(vec![v("0.1.0"); 2]));
        // Un membre absent du verrou : erreur qui le nomme.
        let err = set_lock_versions(CARGO_LOCK, &["basalte-kernel"], v("0.1.0")).unwrap_err();
        assert!(err.contains("basalte-kernel"), "{err}");
    }

    #[test]
    fn workspace_package_names_come_from_the_members_manifests() {
        let cargo = "[workspace]\nresolver = \"3\"\nmembers = [\n    \"xtask\",\n    \"lib/arch\",\n]\n\
                     default-members = [\"xtask\"]\n";
        assert_eq!(workspace_members(cargo), Ok(vec!["xtask", "lib/arch"]));
        assert!(workspace_members("[workspace]\n").is_err());
        let manifest = "[package]\nname = \"basalte-arch\"\nversion.workspace = true\n\n\
                        [dependencies]\nname = \"x\"\n";
        assert_eq!(package_name(manifest), Ok("basalte-arch"));
        assert!(package_name("[lib]\nname = \"x\"\n").is_err());
    }

    #[test]
    fn the_xtask_alias_refuses_a_stale_lock() {
        // Sans `--locked`, le premier `cargo xtask …` récrirait en silence
        // un `Cargo.lock` en retard (cargo met à jour la version des
        // paquets locaux) ; avec, il échoue avant de compiler. Les étapes de
        // `check` passent aussi `--locked`.
        let config =
            fs::read_to_string(crate::check::workspace_root().join(".cargo/config.toml")).unwrap();
        assert!(
            config.contains("\nxtask = \"run --locked -p xtask --\"\n"),
            "{config}"
        );
    }

    /// Dépôt minimal dans un dossier temporaire.
    fn repository(name: &str) -> std::path::PathBuf {
        let root = crate::build::scratch_dir(name);
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("xtask")).unwrap();
        fs::write(root.join("Cargo.toml"), CARGO_TOML).unwrap();
        fs::write(
            root.join("xtask/Cargo.toml"),
            "[package]\nname = \"xtask\"\n",
        )
        .unwrap();
        fs::write(
            root.join("README.md"),
            "**État : 0.0.56 — jalon.** x\n```text\nsilex 0.0.56\n```\n",
        )
        .unwrap();
        fs::write(root.join("CHANGELOG.md"), "## 0.0.56\n").unwrap();
        fs::write(root.join("Cargo.lock"), CARGO_LOCK).unwrap();
        root
    }

    #[test]
    fn bump_changes_every_handwritten_version_and_nothing_else() {
        let root = repository("bump");
        let written = bump(&root, "0.1.0").unwrap();
        assert_eq!(written.len(), 3);
        let read = |p: &str| fs::read_to_string(root.join(p)).unwrap();
        assert_eq!(workspace_version(&read("Cargo.toml")), Ok(v("0.1.0")));
        assert_eq!(
            read("README.md"),
            "**État : 0.1.0 — jalon.** x\n```text\nsilex 0.0.56\n```\n"
        );
        assert_eq!(read("CHANGELOG.md"), "## 0.0.56\n");
        // Verrou : seul le paquet de l'espace de travail (`xtask`) change.
        assert_eq!(
            read("Cargo.lock"),
            CARGO_LOCK.replace(
                "name = \"xtask\"\nversion = \"0.0.56\"",
                "name = \"xtask\"\nversion = \"0.1.0\""
            )
        );
        fs::remove_dir_all(root).unwrap();
    }

    /// Audit 6.4 : les en-têtes datés du README (tableau Galet / GRUB,
    /// « Limites connues ») et du manuel (titre, même tableau) suivent la
    /// version ; une autre mention de l'ancienne version reste.
    #[test]
    fn bump_changes_the_versioned_headers_of_the_readme_and_the_manual() {
        let root = repository("bump-headers");
        fs::write(
            root.join("README.md"),
            "**État : 0.0.56 — jalon.** x\n| | Galet 0.0.56 | GRUB 2 |\n\
             ## Limites connues (0.0.56)\ndepuis 0.0.56\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("docs")).unwrap();
        fs::write(
            root.join("docs/manuel.md"),
            "# Manuel de Galet (0.0.56)\n| | Galet 0.0.56 | GRUB 2 |\ndepuis 0.0.56\n",
        )
        .unwrap();
        let written = bump(&root, "0.1.0").unwrap();
        assert_eq!(written.len(), 4);
        let read = |p: &str| fs::read_to_string(root.join(p)).unwrap();
        assert_eq!(
            read("README.md"),
            "**État : 0.1.0 — jalon.** x\n| | Galet 0.1.0 | GRUB 2 |\n\
             ## Limites connues (0.1.0)\ndepuis 0.0.56\n"
        );
        assert_eq!(
            read("docs/manuel.md"),
            "# Manuel de Galet (0.1.0)\n| | Galet 0.1.0 | GRUB 2 |\ndepuis 0.0.56\n"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_refused_bump_writes_nothing() {
        let root = repository("bump-refused");
        let err = bump(&root, "0.0.56").unwrap_err();
        assert!(err.contains("supérieure"), "{err}");
        assert!(bump(&root, "x").is_err());
        // Un README sans ligne d'état : erreur, et aucun fichier changé.
        fs::write(root.join("README.md"), "# Galet\n").unwrap();
        let err = bump(&root, "0.1.0").unwrap_err();
        assert!(err.contains("État"), "{err}");
        let cargo = fs::read_to_string(root.join("Cargo.toml")).unwrap();
        assert_eq!(workspace_version(&cargo), Ok(v("0.0.56")));
        assert_eq!(
            fs::read_to_string(root.join("Cargo.lock")).unwrap(),
            CARGO_LOCK
        );
        // Un verrou sans le paquet d'un membre : erreur, rien d'écrit.
        fs::write(root.join("README.md"), "**État : 0.0.56 — jalon.** x\n").unwrap();
        fs::write(root.join("Cargo.lock"), "version = 4\n").unwrap();
        let err = bump(&root, "0.1.0").unwrap_err();
        assert!(err.contains("xtask"), "{err}");
        let cargo = fs::read_to_string(root.join("Cargo.toml")).unwrap();
        assert_eq!(workspace_version(&cargo), Ok(v("0.0.56")));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn bumping_the_readme_changes_its_state_line() {
        let readme = "# Basalte\n\n**État : 0.0.56 — jalon 1.1 en cours.** Basalte démarre.\n\
                      Version 0.0.56 ailleurs.\n";
        assert_eq!(
            set_readme_version(readme, v("0.1.0")).unwrap(),
            readme.replacen("0.0.56", "0.1.0", 1)
        );
        let err = set_readme_version("# Basalte\n", v("0.1.0")).unwrap_err();
        assert!(err.contains("État"), "{err}");
    }

    #[test]
    fn every_member_inherits_the_repository_and_the_minimum_rust_version() {
        let root = crate::check::workspace_root();
        let cargo = fs::read_to_string(root.join("Cargo.toml")).unwrap();
        assert!(
            cargo.contains("\nrepository = \"https://github.com/silex-forge/galet\"\n"),
            "{cargo}"
        );
        // La version minimale de Rust est celle de la chaîne figée.
        let toolchain = fs::read_to_string(root.join("rust-toolchain.toml")).unwrap();
        let channel = toolchain
            .lines()
            .find_map(|l| l.strip_prefix("channel = \""))
            .and_then(|rest| rest.strip_suffix('"'))
            .unwrap();
        let minor = channel.rsplit_once('.').unwrap().0;
        assert!(
            cargo.contains(&format!("\nrust-version = \"{minor}\"\n")),
            "{minor} : {cargo}"
        );
        for member in workspace_members(&cargo).unwrap() {
            let manifest = fs::read_to_string(root.join(member).join("Cargo.toml")).unwrap();
            for line in [
                "repository.workspace = true",
                "rust-version.workspace = true",
            ] {
                assert!(manifest.lines().any(|l| l == line), "{member} : {line}");
            }
        }
    }
}
