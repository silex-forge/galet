//! Vérification du manuel HTML (`docs/manual/`) : version affichée, liens
//! internes résolus, aucune ressource externe.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::Path;

use crate::version::MANUAL_VERSION_OPEN;

/// Dossier du manuel, relatif à la racine du dépôt.
pub const MANUAL_DIR: &str = "docs/manual";

/// Une balise ouvrante : nom (en minuscules) et attributs (nom en
/// minuscules, valeur sans guillemets, entités laissées telles quelles).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    pub name: String,
    pub attributes: Vec<(String, String)>,
}

impl Tag {
    fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

/// Balises ouvrantes de `html`, dans l'ordre. Les commentaires, la
/// déclaration `<!DOCTYPE>` et les balises fermantes sont sautés. Le texte
/// d'un HTML bien formé n'a pas de `<` littéral (il est écrit `&lt;`) :
/// un exemple de code cité n'est donc jamais pris pour une balise.
pub fn tags(html: &str) -> Vec<Tag> {
    let mut found = Vec::new();
    let mut rest = html;
    while let Some(at) = rest.find('<') {
        rest = &rest[at + 1..];
        if let Some(comment) = rest.strip_prefix("!--") {
            rest = comment.find("-->").map_or("", |end| &comment[end + 3..]);
            continue;
        }
        let name_len = rest
            .find(|c: char| !c.is_ascii_alphanumeric())
            .unwrap_or(rest.len());
        if name_len == 0 {
            // `</…>`, `<!…>` : rien à lire.
            continue;
        }
        let name = rest[..name_len].to_ascii_lowercase();
        rest = &rest[name_len..];
        let mut attributes = Vec::new();
        loop {
            rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '/');
            if rest.is_empty() || rest.starts_with('>') {
                break;
            }
            let key_len = rest
                .find(|c: char| c.is_ascii_whitespace() || matches!(c, '=' | '>' | '/'))
                .unwrap_or(rest.len());
            let key = rest[..key_len].to_ascii_lowercase();
            rest = rest[key_len..].trim_start();
            let mut value = String::new();
            if let Some(after) = rest.strip_prefix('=') {
                let after = after.trim_start();
                let (text, tail) = match after.chars().next() {
                    Some(quote @ ('"' | '\'')) => {
                        let inner = &after[1..];
                        let end = inner.find(quote).unwrap_or(inner.len());
                        (&inner[..end], inner.get(end + 1..).unwrap_or(""))
                    }
                    _ => {
                        let end = after
                            .find(|c: char| c.is_ascii_whitespace() || c == '>')
                            .unwrap_or(after.len());
                        (&after[..end], &after[end..])
                    }
                };
                value = text.to_string();
                rest = tail;
            }
            if key.is_empty() {
                // Caractère inattendu : on l'ignore pour avancer.
                rest = rest.get(1..).unwrap_or("");
                continue;
            }
            attributes.push((key, value));
        }
        found.push(Tag { name, attributes });
    }
    found
}

/// Vrai si `url` désigne une ressource hors du manuel : `http:`, `https:`
/// ou relative au protocole (`//hôte/…`).
fn is_external(url: &str) -> bool {
    let url = url.trim().trim_matches(|c| c == '"' || c == '\'');
    let lower = url.to_ascii_lowercase();
    lower.starts_with("http:") || lower.starts_with("https:") || lower.starts_with("//")
}

/// Valeurs des `url(…)` et `@import` d'une feuille de style (ou d'un
/// attribut `style`).
fn css_urls(css: &str) -> Vec<&str> {
    let mut urls = Vec::new();
    for (at, _) in css.match_indices("url(") {
        let inner = &css[at + 4..];
        urls.push(&inner[..inner.find(')').unwrap_or(inner.len())]);
    }
    for (at, _) in css.match_indices("@import") {
        let inner = css[at + 7..].trim_start();
        if !inner.starts_with("url(") {
            urls.push(&inner[..inner.find(';').unwrap_or(inner.len())]);
        }
    }
    urls
}

/// Vrai si `target` est une page du manuel désignée relativement :
/// `<page>.html`, sans dossier ni schéma.
fn is_relative_page(target: &str) -> bool {
    target.ends_with(".html") && !target.contains(['/', ':', '\\']) && target.len() > ".html".len()
}

/// Problèmes du manuel `files` (nom de fichier, contenu) pour la version
/// `version`, une phrase par problème, dans l'ordre des fichiers puis des
/// balises ; vide s'il est cohérent :
/// - chaque page `.html` contient `<span class="version">version</span>` ;
/// - chaque lien `<a href>` vise une page `.html` relative du manuel
///   (éventuellement suivie de `#ancre`) qui existe, et dont l'ancre est un
///   `id` de cette page, ou bien une adresse externe `http(s)://` ;
/// - aucune autre balise ne charge quoi que ce soit d'externe (`src`,
///   `href` de `<link>`, `url(…)` d'un attribut `style`), un `<link href>`
///   local désigne un fichier du manuel ; la feuille de style ne charge
///   rien d'externe (`url(…)`, `@import`).
pub fn check_manual(files: &[(String, String)], version: &str) -> Vec<String> {
    let names: BTreeSet<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
    let pages: BTreeMap<&str, Vec<Tag>> = files
        .iter()
        .filter(|(name, _)| name.ends_with(".html"))
        .map(|(name, html)| (name.as_str(), tags(html)))
        .collect();
    let ids: BTreeMap<&str, BTreeSet<&str>> = pages
        .iter()
        .map(|(name, tags)| {
            let ids = tags.iter().filter_map(|t| t.attribute("id")).collect();
            (*name, ids)
        })
        .collect();
    let mut problems = Vec::new();
    for (name, content) in files {
        let Some(tags) = pages.get(name.as_str()) else {
            for url in css_urls(content) {
                if is_external(url) {
                    problems.push(format!("{name} : ressource externe {url}"));
                }
            }
            continue;
        };
        if !content.contains(&format!("{MANUAL_VERSION_OPEN}{version}</span>")) {
            problems.push(format!(
                "{name} : {MANUAL_VERSION_OPEN}{version}</span> absent (version de l'espace de travail)"
            ));
        }
        for tag in tags {
            for (key, value) in &tag.attributes {
                let link = tag.name == "a" && key == "href";
                if link {
                    if is_external(value) {
                        continue;
                    }
                    let (page, anchor) = value
                        .split_once('#')
                        .map_or((value.as_str(), None), |(p, a)| (p, Some(a)));
                    if !is_relative_page(page) {
                        problems.push(format!(
                            "{name} : lien « {value} » : ni page .html relative du manuel ni adresse http(s)"
                        ));
                    } else if !pages.contains_key(page) {
                        problems.push(format!("{name} : lien « {value} » : page {page} absente"));
                    } else if let Some(anchor) = anchor
                        && !ids[page].contains(anchor)
                    {
                        problems.push(format!(
                            "{name} : lien « {value} » : aucun id « {anchor} » dans {page}"
                        ));
                    }
                } else if matches!(key.as_str(), "src" | "href" | "srcset" | "data" | "poster")
                    && is_external(value)
                {
                    problems.push(format!(
                        "{name} : ressource externe <{} {key}=\"{value}\">",
                        tag.name
                    ));
                } else if key == "style" {
                    for url in css_urls(value) {
                        if is_external(url) {
                            problems.push(format!("{name} : ressource externe {url} (style)"));
                        }
                    }
                } else if tag.name == "link" && key == "href" && !names.contains(value.as_str()) {
                    problems.push(format!("{name} : <link href=\"{value}\"> : fichier absent"));
                }
            }
        }
    }
    problems
}

/// Fichiers du manuel de `dir` (nom, contenu), triés par nom ; `None` si
/// le dossier n'existe pas.
pub fn read_manual(dir: &Path) -> io::Result<Option<Vec<(String, String)>>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            let name = entry.file_name().to_string_lossy().into_owned();
            files.push((name, fs::read_to_string(entry.path())?));
        }
    }
    files.sort();
    Ok(Some(files))
}

/// `cargo xtask docs` : vérifie le manuel de `root` contre la version de
/// l'espace de travail ; sans `docs/manual/`, rien à vérifier.
pub fn run(root: &Path) -> Result<(), String> {
    let dir = root.join(MANUAL_DIR);
    let Some(files) = read_manual(&dir).map_err(|e| format!("lecture de {MANUAL_DIR} : {e}"))?
    else {
        println!("{MANUAL_DIR} absent : rien à vérifier");
        return Ok(());
    };
    let cargo = fs::read_to_string(root.join("Cargo.toml"))
        .map_err(|e| format!("lecture de Cargo.toml : {e}"))?;
    let version = crate::version::workspace_version(&cargo)?;
    let problems = check_manual(&files, &version.to_string());
    if problems.is_empty() {
        println!(
            "manuel vérifié : {} fichiers, version {version}",
            files.len()
        );
        Ok(())
    } else {
        for problem in &problems {
            eprintln!("{MANUAL_DIR}/{problem}");
        }
        Err(format!("{} problème(s) dans le manuel", problems.len()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VERSION: &str = "1.2.3";

    fn page(body: &str) -> String {
        format!(
            "<!DOCTYPE html>\n<html lang=\"fr\">\n<head>\n<link rel=\"stylesheet\" href=\"style.css\">\n\
             </head>\n<body>\n<span class=\"version\">{VERSION}</span>\n<!-- <a href=\"x\"> -->\n\
             {body}\n</body>\n</html>\n"
        )
    }

    /// Manuel de deux pages et une feuille de style.
    fn manual(a: &str, b: &str) -> Vec<(String, String)> {
        vec![
            ("a.html".to_string(), page(a)),
            ("b.html".to_string(), page(b)),
            (
                "style.css".to_string(),
                "body { color: #000; }\n".to_string(),
            ),
        ]
    }

    fn problems(files: &[(String, String)]) -> Vec<String> {
        check_manual(files, VERSION)
    }

    #[test]
    fn a_consistent_manual_has_no_problem() {
        let files = manual(
            "<h2 id=\"x\">X</h2><a href=\"b.html#y\">b</a><a href=\"b.html\">b</a>\
             <a href=\"https://rustup.rs\">rustup</a><pre><code>git clone https://example.org/r.git \
             &lt;a href=\"nulle-part.html\"&gt;</code></pre>",
            "<h2 id=\"y\">Y</h2><a href=\"a.html#x\">a</a><svg><path d=\"M0 0\"/></svg>",
        );
        assert_eq!(problems(&files), Vec::<String>::new());
    }

    #[test]
    fn every_page_must_show_the_workspace_version() {
        let mut files = manual("", "");
        files[1].1 = files[1].1.replace(VERSION, "1.2.2");
        let found = problems(&files);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].contains("b.html") && found[0].contains("1.2.3"),
            "{found:?}"
        );
    }

    #[test]
    fn a_link_to_a_missing_page_or_anchor_is_a_problem() {
        let files = manual(
            "<a href=\"c.html\">c</a><a href=\"b.html#absent\">b</a><a href=\"a.html#self\">a</a>",
            "",
        );
        let found = problems(&files);
        assert_eq!(found.len(), 3, "{found:?}");
        assert!(
            found[0].contains("a.html") && found[0].contains("c.html"),
            "{found:?}"
        );
        assert!(found[1].contains("b.html#absent"), "{found:?}");
        assert!(found[2].contains("a.html#self"), "{found:?}");
    }

    #[test]
    fn a_link_must_be_a_relative_html_page_or_an_external_address() {
        for bad in [
            "#ancre",
            "../README.md",
            "/abs.html",
            "style.css",
            "mailto:x@y.z",
            "file:///etc/passwd",
            "",
        ] {
            let files = manual(&format!("<a href=\"{bad}\">x</a>"), "");
            let found = problems(&files);
            assert_eq!(found.len(), 1, "{bad}: {found:?}");
            assert!(found[0].contains(&format!("« {bad} »")), "{found:?}");
        }
    }

    #[test]
    fn an_external_resource_is_a_problem() {
        for bad in [
            "<img src=\"https://example.org/i.png\" alt=\"\">",
            "<script src=\"http://example.org/s.js\"></script>",
            "<link rel=\"stylesheet\" href=\"https://example.org/s.css\">",
            "<link rel=\"preload\" href=\"//example.org/f.woff2\">",
            "<div style=\"background: url(https://example.org/i.png)\"></div>",
            "<iframe src=\"https://example.org\"></iframe>",
        ] {
            let found = problems(&manual(bad, ""));
            assert!(!found.is_empty(), "{bad}");
            assert!(
                found.iter().any(|p| p.contains("externe")),
                "{bad}: {found:?}"
            );
        }
    }

    #[test]
    fn a_local_stylesheet_must_exist() {
        let mut files = manual("", "");
        files.retain(|(name, _)| name != "style.css");
        let found = problems(&files);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found[0].contains("style.css"), "{found:?}");
    }

    #[test]
    fn the_stylesheet_loads_nothing_from_outside() {
        for bad in [
            "@import url(\"https://fonts.example.org/f.css\");",
            "@font-face { src: url(https://example.org/f.woff2); }",
            "body { background: url('//example.org/i.png'); }",
        ] {
            let mut files = manual("", "");
            files[2].1 = bad.to_string();
            let found = problems(&files);
            assert_eq!(found.len(), 1, "{bad}: {found:?}");
            assert!(
                found[0].contains("style.css") && found[0].contains("externe"),
                "{found:?}"
            );
        }
        // Une image embarquée (`data:`) n'est pas externe.
        let mut files = manual("", "");
        files[2].1 = "li::before { content: url(\"data:image/svg+xml,%3Csvg%3E\"); }".to_string();
        assert_eq!(problems(&files), Vec::<String>::new());
    }

    #[test]
    fn tags_are_read_with_their_quoted_attributes() {
        let tags =
            tags("<p class='a b' id=x>t</p><!-- <a href=\"no\"> --><br/><a\nhref=\"u.html\" >");
        let found: Vec<_> = tags
            .iter()
            .map(|t| (t.name.as_str(), t.attributes.clone()))
            .collect();
        assert_eq!(
            found,
            [
                (
                    "p",
                    vec![
                        ("class".to_string(), "a b".to_string()),
                        ("id".to_string(), "x".to_string())
                    ]
                ),
                ("br", vec![]),
                ("a", vec![("href".to_string(), "u.html".to_string())]),
            ]
        );
    }

    #[test]
    fn the_repository_manual_is_consistent() {
        let root = crate::check::workspace_root();
        let dir = root.join(MANUAL_DIR);
        let files = read_manual(&dir).unwrap().expect("docs/manual existe");
        let version = crate::version::workspace_version(
            &std::fs::read_to_string(root.join("Cargo.toml")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            check_manual(&files, &version.to_string()),
            Vec::<String>::new()
        );
    }
}
