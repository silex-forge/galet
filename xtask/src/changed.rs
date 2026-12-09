//! `check --changed` : plan des seules vérifications que les fichiers
//! modifiés peuvent toucher, décidé par une fonction pure de la liste des
//! chemins modifiés et des manifestes de l'espace de travail.

use std::fs;
use std::path::Path;

/// Paquet du noyau.
pub const KERNEL: &str = "basalte-kernel";
/// Paquet du chargeur.
pub const BOOT: &str = "basalte-boot";
/// Paquet de l'application de test qui joue « l'autre système ».
pub const TESTOS: &str = "basalte-testos";
/// Bibliothèque des programmes (jalon 1.5).
pub const USER_SYS: &str = "basalte-sys";
/// `init` de test, dans l'image de démarrage.
pub const USER_INIT: &str = "basalte-init";
/// `init` de l'archive `dist`, dans son image de démarrage.
pub const USER_DIST_INIT: &str = "basalte-dist-init";
/// Paquet de l'outillage (le banc de test QEMU compris).
pub const XTASK: &str = "xtask";

/// Dossiers des crates de l'espace de travail hors `lib/*`.
const BINARY_DIRS: [&str; 7] = [
    "kernel",
    "boot",
    "test/testos",
    "user/sys",
    "user/init",
    "user/dist-init",
    "xtask",
];

/// Ce qu'un manifeste `Cargo.toml` dit d'un paquet : son nom et les noms
/// de toutes ses dépendances (normales, de test, de construction, par
/// cible).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub name: String,
    pub deps: Vec<String>,
}

/// Une crate de l'espace de travail : son dossier relatif à la racine
/// (`lib/elf`, `kernel`…) et son manifeste.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub dir: String,
    pub manifest: Manifest,
}

/// Les vérifications à lancer. `fmt` tourne toujours.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    /// `Some(chemin)` : ce chemin modifié touche tout (manifeste racine,
    /// `Cargo.lock`, `rust-toolchain.toml`, `.cargo/`, `xtask/`) ; le plan
    /// est alors le `check` complet et les autres champs sont ignorés.
    pub everything: Option<String>,
    /// Paquets testés (et passés à clippy) sur l'hôte, triés : crates
    /// `lib/*` modifiées, celles qui en dépendent, et `xtask` s'il en
    /// dépend ou si `.github/` a changé.
    pub host: Vec<String>,
    /// Paquets testés sous Miri, triés : les crates `lib/*` de `host`.
    pub miri: Vec<String>,
    pub clippy_kernel: bool,
    pub clippy_boot: bool,
    pub clippy_testos: bool,
    /// Vérification du manuel : un fichier de `docs/manual/` a changé.
    pub docs: bool,
    /// Tous les scénarios QEMU sauf les lents.
    pub qemu: bool,
}

/// Vrai si la section `header` (sans crochets) liste des dépendances :
/// `dependencies`, `dev-dependencies`, `build-dependencies`, éventuellement
/// précédée de `target.<cfg>.`.
fn is_dependency_table(header: &str) -> bool {
    let last = header.rsplit('.').next().unwrap_or(header);
    let table = if header.starts_with("target.") {
        last
    } else {
        header
    };
    matches!(
        table,
        "dependencies" | "dev-dependencies" | "build-dependencies"
    )
}

/// Manifeste lu dans le texte d'un `Cargo.toml` : le `name` de
/// `[package]`, et chaque clé des tables de dépendances
/// (`nom = …`, `nom.workspace = true`) ou chaque table
/// `[dependencies.nom]`, dans l'ordre du fichier. Lecture ligne à ligne,
/// suffisante pour les manifestes de ce dépôt (pas de tableau en ligne
/// réparti sur plusieurs lignes dans une table de dépendances).
pub fn parse_manifest(text: &str) -> Manifest {
    let mut name = String::new();
    let mut deps = Vec::new();
    let mut section = String::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(header) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = header.trim().to_string();
            // `[dependencies.nom]` : la table d'une seule dépendance.
            if let Some((table, dep)) = section.rsplit_once('.')
                && is_dependency_table(table)
            {
                deps.push(dep.to_string());
            }
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if section == "package" && key == "name" {
            name = value.trim().trim_matches('"').to_string();
        } else if is_dependency_table(&section) {
            let dep = key.split('.').next().unwrap_or(key);
            deps.push(dep.trim_matches('"').to_string());
        }
    }
    Manifest { name, deps }
}

/// Vrai si `path` est dans le dossier `dir` (ou est ce dossier).
fn is_under(path: &str, dir: &str) -> bool {
    path.strip_prefix(dir)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Vrai si un changement de `path` touche tout l'espace de travail.
fn touches_everything(path: &str) -> bool {
    matches!(path, "Cargo.toml" | "Cargo.lock" | "rust-toolchain.toml")
        || is_under(path, ".cargo")
        || is_under(path, "xtask")
}

/// Plan de `check --changed` pour les chemins `changed` (relatifs à la
/// racine) dans l'espace de travail `members` :
/// - un chemin qui touche tout (voir [`Plan::everything`]) donne le `check`
///   complet ;
/// - les crates modifiées sont celles dont le dossier contient un chemin ;
///   les crates touchées sont celles-là et, de proche en proche, celles qui
///   dépendent d'une crate touchée (d'après leurs manifestes, dépendances
///   de test comprises) ;
/// - tests et clippy sur l'hôte : les crates `lib/*` touchées, et `xtask`
///   s'il est touché ; Miri : les crates `lib/*` touchées ;
/// - clippy du noyau, du chargeur, de `basalte-testos` : s'il est touché ;
/// - scénarios QEMU (tous sauf les lents) : si le noyau, le chargeur,
///   `basalte-testos` ou `xtask` est touché ;
/// - manuel : si un chemin est dans `docs/manual/` ;
/// - tests et clippy de `xtask` sur l'hôte : aussi si un chemin est dans
///   `.github/` (un test compare le workflow à `MIRI_TOOLCHAIN`).
///
/// Tout autre chemin (Markdown, licences…) ne demande que `fmt`.
pub fn plan(changed: &[String], members: &[Member]) -> Plan {
    if let Some(path) = changed.iter().find(|p| touches_everything(p)) {
        return Plan {
            everything: Some(path.clone()),
            ..Plan::default()
        };
    }
    let mut touched: Vec<&str> = members
        .iter()
        .filter(|m| changed.iter().any(|p| is_under(p, &m.dir)))
        .map(|m| m.manifest.name.as_str())
        .collect();
    loop {
        let more: Vec<&str> = members
            .iter()
            .map(|m| m.manifest.name.as_str())
            .filter(|name| !touched.contains(name))
            .filter(|name| {
                members
                    .iter()
                    .find(|m| m.manifest.name == *name)
                    .is_some_and(|m| {
                        m.manifest
                            .deps
                            .iter()
                            .any(|d| touched.contains(&d.as_str()))
                    })
            })
            .collect();
        if more.is_empty() {
            break;
        }
        touched.extend(more);
    }
    let is_touched = |name: &str| touched.contains(&name);
    let mut miri: Vec<String> = members
        .iter()
        .filter(|m| m.dir.starts_with("lib/") && is_touched(&m.manifest.name))
        .map(|m| m.manifest.name.clone())
        .collect();
    miri.sort();
    let mut host = miri.clone();
    // Les tests de `xtask` lisent aussi le workflow d'intégration continue.
    if is_touched(XTASK) || changed.iter().any(|p| is_under(p, ".github")) {
        host.push(XTASK.to_string());
        host.sort();
    }
    Plan {
        everything: None,
        host,
        miri,
        // Les programmes sont vérifiés avec le noyau (même cible).
        clippy_kernel: [KERNEL, USER_SYS, USER_INIT, USER_DIST_INIT]
            .iter()
            .any(|n| is_touched(n)),
        clippy_boot: is_touched(BOOT),
        clippy_testos: is_touched(TESTOS),
        docs: changed.iter().any(|p| is_under(p, "docs/manual")),
        qemu: [
            KERNEL,
            BOOT,
            TESTOS,
            USER_SYS,
            USER_INIT,
            USER_DIST_INIT,
            XTASK,
        ]
        .iter()
        .any(|n| is_touched(n)),
    }
}

/// `items` séparés par des virgules, ou `none` s'il n'y en a pas.
fn list_or(items: &[String], none: &str) -> String {
    if items.is_empty() {
        none.to_string()
    } else {
        items.join(", ")
    }
}

/// Lignes décrivant `plan` pour `changed` fichiers modifiés, affichées
/// avant de l'exécuter.
pub fn describe(plan: &Plan, changed: usize) -> Vec<String> {
    if changed == 0 {
        return vec!["aucun fichier modifié : seul fmt est lancé".to_string()];
    }
    let files = if changed == 1 {
        "1 fichier modifié".to_string()
    } else {
        format!("{changed} fichiers modifiés")
    };
    if let Some(path) = &plan.everything {
        return vec![format!(
            "{files} ; {path} touche tout : plan = cargo xtask check complet"
        )];
    }
    let targets: Vec<String> = [
        (plan.clippy_kernel, "noyau"),
        (plan.clippy_boot, "chargeur"),
        (plan.clippy_testos, "basalte-testos"),
    ]
    .iter()
    .filter(|(on, _)| *on)
    .map(|(_, name)| (*name).to_string())
    .collect();
    let yes_no = |on: bool| if on { "oui" } else { "non" };
    vec![
        format!("{files} ; plan :"),
        "  fmt : toujours".to_string(),
        format!(
            "  clippy et tests sur l'hôte : {}",
            list_or(&plan.host, "aucun")
        ),
        format!("  Miri : {}", list_or(&plan.miri, "aucun")),
        format!("  clippy des cibles : {}", list_or(&targets, "aucune")),
        format!("  docs : {}", yes_no(plan.docs)),
        format!(
            "  scénarios QEMU : {}",
            if plan.qemu {
                "tous sauf les lents"
            } else {
                "aucun"
            }
        ),
    ]
}

/// Lignes non vides de `git <args>` lancé à la racine `root`.
fn git_lines(root: &Path, args: &[&str]) -> Result<Vec<String>, String> {
    let output = std::process::Command::new("git")
        .current_dir(root)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("git introuvable : {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "git {} : {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect())
}

/// Chemins modifiés dans l'arbre de travail de `root` par rapport à
/// `reference` (`git diff --name-only --no-renames`, ancien et nouveau nom
/// d'un renommage), plus les fichiers non suivis et non ignorés ; triés,
/// sans doublon.
pub fn changed_files(root: &Path, reference: &str) -> Result<Vec<String>, String> {
    let mut paths = git_lines(
        root,
        &["diff", "--name-only", "--no-renames", reference, "--"],
    )?;
    paths.extend(git_lines(
        root,
        &["ls-files", "--others", "--exclude-standard"],
    )?);
    paths.sort();
    paths.dedup();
    Ok(paths)
}

/// Crates de l'espace de travail de `root` : chaque `lib/*` puis le noyau,
/// le chargeur, `basalte-testos` et `xtask`, d'après leurs manifestes.
pub fn members(root: &Path, lib_dirs: &[String]) -> Result<Vec<Member>, String> {
    let dirs = lib_dirs
        .iter()
        .map(|d| format!("lib/{d}"))
        .chain(BINARY_DIRS.iter().map(|d| (*d).to_string()));
    let mut members = Vec::new();
    for dir in dirs {
        let path = root.join(&dir).join("Cargo.toml");
        if !path.is_file() {
            continue;
        }
        let text = fs::read_to_string(&path).map_err(|e| format!("{} : {e}", path.display()))?;
        members.push(Member {
            dir,
            manifest: parse_manifest(&text),
        });
    }
    Ok(members)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// L'espace de travail du dépôt au moment de l'écriture de ces tests,
    /// réduit à ses dépendances internes.
    fn workspace() -> Vec<Member> {
        let member = |dir: &str, name: &str, deps: &[&str]| Member {
            dir: dir.to_string(),
            manifest: Manifest {
                name: name.to_string(),
                deps: deps.iter().map(|d| (*d).to_string()).collect(),
            },
        };
        vec![
            member("lib/arch", "basalte-arch", &[]),
            member("lib/boot-info", "basalte-boot-info", &["basalte-arch"]),
            member("lib/bootmenu", "basalte-bootmenu", &[]),
            member("lib/elf", "basalte-elf", &["basalte-arch"]),
            member(
                "lib/paging",
                "basalte-paging",
                &["basalte-arch", "basalte-boot-info"],
            ),
            member("lib/uart16550", "basalte-uart16550", &[]),
            member(
                "kernel",
                KERNEL,
                &[
                    "basalte-arch",
                    "basalte-boot-info",
                    "basalte-paging",
                    "basalte-uart16550",
                ],
            ),
            member(
                "boot",
                BOOT,
                &[
                    "basalte-arch",
                    "basalte-boot-info",
                    "basalte-bootmenu",
                    "basalte-elf",
                    "basalte-paging",
                    "uefi",
                ],
            ),
            member(
                "test/testos",
                TESTOS,
                &["basalte-arch", "basalte-bootmenu", "uefi"],
            ),
            member(
                "xtask",
                XTASK,
                &[
                    "basalte-arch",
                    "basalte-boot-info",
                    "basalte-bootmenu",
                    "basalte-elf",
                ],
            ),
        ]
    }

    fn plan_for(paths: &[&str]) -> Plan {
        let changed: Vec<String> = paths.iter().map(|p| (*p).to_string()).collect();
        plan(&changed, &workspace())
    }

    #[test]
    fn a_manifest_gives_its_name_and_every_kind_of_dependency() {
        let manifest = parse_manifest(
            "[package]\nname = \"basalte-paging\"\nversion.workspace = true\n\n\
             [dependencies]\nbasalte-arch = { path = \"../arch\" }\n\
             # commentaire = \"x\"\n\n\
             [dev-dependencies]\nbasalte-boot-info = { path = \"../boot-info\" }\n\n\
             [build-dependencies.basalte-elf]\npath = \"../elf\"\n\n\
             [target.'cfg(unix)'.dependencies]\nuefi.workspace = true\n\n\
             [features]\nselftest = []\n\n[lints]\nworkspace = true\n",
        );
        assert_eq!(manifest.name, "basalte-paging");
        assert_eq!(
            manifest.deps,
            ["basalte-arch", "basalte-boot-info", "basalte-elf", "uefi"]
        );
    }

    #[test]
    fn nothing_changed_runs_fmt_only_and_says_so() {
        let plan = plan_for(&[]);
        assert_eq!(plan, Plan::default());
        let text = describe(&plan, 0).join("\n");
        assert!(text.contains("aucun fichier modifié"), "{text}");
        assert!(text.contains("fmt"), "{text}");
    }

    #[test]
    fn a_manual_change_checks_the_manual_only() {
        let plan = plan_for(&["docs/manual/dev.html", "docs/manual/style.css"]);
        assert_eq!(
            plan,
            Plan {
                docs: true,
                ..Plan::default()
            }
        );
    }

    #[test]
    fn markdown_and_other_documents_need_nothing_but_fmt() {
        let plan = plan_for(&[
            "README.md",
            "CHANGELOG.md",
            "docs/dependencies.md",
            "LICENSE-MIT",
        ]);
        assert_eq!(plan, Plan::default());
    }

    #[test]
    fn a_leaf_lib_crate_tests_itself_and_what_links_it() {
        let plan = plan_for(&["lib/uart16550/src/lib.rs"]);
        assert_eq!(
            plan,
            Plan {
                host: vec!["basalte-uart16550".to_string()],
                miri: vec!["basalte-uart16550".to_string()],
                clippy_kernel: true,
                qemu: true,
                ..Plan::default()
            }
        );
    }

    #[test]
    fn a_lib_crate_with_dependents_tests_them_all_through_the_manifests() {
        // `basalte-boot-info` : `basalte-paging` en dépend (pour ses tests),
        // le noyau, le chargeur et `xtask` aussi.
        let plan = plan_for(&["lib/boot-info/src/lib.rs"]);
        assert_eq!(plan.host, ["basalte-boot-info", "basalte-paging", "xtask"]);
        assert_eq!(plan.miri, ["basalte-boot-info", "basalte-paging"]);
        assert!(plan.clippy_kernel && plan.clippy_boot && !plan.clippy_testos);
        assert!(plan.qemu && !plan.docs && plan.everything.is_none());

        let arch = plan_for(&["lib/arch/Cargo.toml"]);
        assert_eq!(
            arch.miri,
            [
                "basalte-arch",
                "basalte-boot-info",
                "basalte-elf",
                "basalte-paging"
            ]
        );
        assert!(arch.host.contains(&"xtask".to_string()));
        assert!(arch.clippy_kernel && arch.clippy_boot && arch.clippy_testos);
    }

    #[test]
    fn a_kernel_change_lints_the_kernel_and_runs_the_scenarios() {
        let plan = plan_for(&["kernel/src/main.rs", "kernel/build.rs"]);
        assert_eq!(
            plan,
            Plan {
                clippy_kernel: true,
                qemu: true,
                ..Plan::default()
            }
        );
    }

    #[test]
    fn a_loader_or_testos_change_lints_it_and_runs_the_scenarios() {
        let boot = plan_for(&["boot/src/menu.rs"]);
        assert!(boot.clippy_boot && boot.qemu && !boot.clippy_kernel && boot.host.is_empty());
        let testos = plan_for(&["test/testos/src/main.rs"]);
        assert!(testos.clippy_testos && testos.qemu && !testos.clippy_boot);
    }

    #[test]
    fn a_workflow_change_runs_the_xtask_host_tests_that_read_it() {
        let plan = plan_for(&[".github/workflows/ci.yml"]);
        assert_eq!(
            plan,
            Plan {
                host: vec![XTASK.to_string()],
                ..Plan::default()
            }
        );
    }

    #[test]
    fn an_xtask_change_selects_everything() {
        let plan = plan_for(&["README.md", "xtask/src/scenario.rs"]);
        assert_eq!(plan.everything.as_deref(), Some("xtask/src/scenario.rs"));
    }

    #[test]
    fn a_workspace_manifest_or_toolchain_change_selects_everything() {
        for path in [
            "Cargo.toml",
            "Cargo.lock",
            "rust-toolchain.toml",
            ".cargo/config.toml",
        ] {
            assert_eq!(plan_for(&[path]).everything.as_deref(), Some(path));
        }
        let text = describe(&plan_for(&["Cargo.lock"]), 1).join("\n");
        assert!(
            text.contains("Cargo.lock") && text.contains("complet"),
            "{text}"
        );
    }

    #[test]
    fn a_path_only_resembling_a_crate_dir_selects_nothing() {
        assert_eq!(
            plan_for(&["lib/elf-notes.md", "kernelnotes.txt"]),
            Plan::default()
        );
    }

    #[test]
    fn the_description_names_each_part_of_the_plan() {
        let text = describe(&plan_for(&["lib/uart16550/src/lib.rs"]), 1).join("\n");
        for part in ["1 fichier", "basalte-uart16550", "noyau", "QEMU"] {
            assert!(text.contains(part), "{part} : {text}");
        }
        let docs = describe(&plan_for(&["docs/manual/dev.html"]), 1).join("\n");
        assert!(
            docs.contains("docs : oui") && docs.contains("QEMU : aucun"),
            "{docs}"
        );
    }

    #[test]
    fn the_real_workspace_dependencies_are_read_from_its_manifests() {
        let root = crate::check::workspace_root();
        let libs = crate::check::lib_crates(&root.join("lib"));
        let members = members(&root, &libs).unwrap();
        let plan = plan(&["lib/arch/src/lib.rs".to_string()], &members);
        // Toutes les crates `lib/*` qui dépendent de `basalte-arch`, lues dans
        // leurs manifestes.
        for member in &members {
            let dependent = member.manifest.deps.iter().any(|d| d == "basalte-arch");
            if member.dir.starts_with("lib/") && dependent {
                assert!(plan.miri.contains(&member.manifest.name), "{}", member.dir);
            }
        }
        assert!(plan.qemu);
    }
}
