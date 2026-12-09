//! Appels à git : fichiers modifiés de l'arbre de travail (refus de
//! `dist` sur un arbre modifié).

use std::path::Path;

/// Lignes non vides de `git <args>` lancé à la racine `root`.
pub fn git_lines(root: &Path, args: &[&str]) -> Result<Vec<String>, String> {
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
