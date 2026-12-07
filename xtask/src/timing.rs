//! Durées mesurées par `xtask` : celle de chaque étape de `check`, de
//! chaque scénario, et le tableau `==> durées` qui termine `check`.

use std::cmp::Reverse;
use std::time::Duration;

/// Durée lisible : secondes avec un chiffre après la virgule (`12,3 s`).
pub fn seconds(duration: Duration) -> String {
    let tenths = duration.as_millis().div_ceil(100);
    format!("{},{} s", tenths / 10, tenths % 10)
}

/// Lignes du tableau `==> durées` : une ligne par étape, de la plus
/// coûteuse à la moins coûteuse (à égalité, dans l'ordre d'exécution),
/// noms alignés à gauche et durées à droite, puis la durée totale `total`
/// (le temps écoulé de toute la commande, pas la somme des étapes).
pub fn table(durations: &[(&str, Duration)], total: Duration) -> Vec<String> {
    const TOTAL: &str = "total";
    let mut sorted: Vec<(&str, Duration)> = durations.to_vec();
    // Tri stable : l'ordre d'exécution départage les égalités.
    sorted.sort_by_key(|(_, duration)| Reverse(*duration));
    sorted.push((TOTAL, total));
    let name_width = sorted
        .iter()
        .map(|(name, _)| name.chars().count())
        .max()
        .unwrap_or(0);
    let texts: Vec<String> = sorted.iter().map(|(_, d)| seconds(*d)).collect();
    let time_width = texts.iter().map(|t| t.chars().count()).max().unwrap_or(0);
    let mut lines = vec!["==> durées".to_string()];
    lines.extend(
        sorted
            .iter()
            .zip(&texts)
            .map(|((name, _), text)| format!("  {name:<name_width$}  {text:>time_width$}")),
    );
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    #[test]
    fn a_duration_is_written_in_seconds_with_one_decimal() {
        assert_eq!(seconds(ms(0)), "0,0 s");
        assert_eq!(seconds(ms(12_300)), "12,3 s");
        assert_eq!(seconds(ms(80_000)), "80,0 s");
        // Arrondi vers le haut : une étape mesurée n'affiche jamais 0,0 s.
        assert_eq!(seconds(ms(1)), "0,1 s");
        assert_eq!(seconds(ms(1_250)), "1,3 s");
    }

    #[test]
    fn the_table_lists_the_steps_from_the_most_to_the_least_costly_then_the_total() {
        let lines = table(
            &[
                ("fmt", ms(100)),
                ("miri", ms(80_000)),
                ("clippy-host", ms(500)),
            ],
            ms(81_000),
        );
        assert_eq!(
            lines,
            [
                "==> durées",
                "  miri         80,0 s",
                "  clippy-host   0,5 s",
                "  fmt           0,1 s",
                "  total        81,0 s",
            ]
        );
    }

    #[test]
    fn equal_durations_keep_the_order_of_execution() {
        let lines = table(&[("b", ms(1_000)), ("a", ms(1_000))], ms(2_000));
        assert_eq!(lines[1..3], ["  b      1,0 s", "  a      1,0 s"]);
    }

    #[test]
    fn a_table_without_steps_still_gives_the_total() {
        assert_eq!(table(&[], ms(300)), ["==> durées", "  total  0,3 s"]);
    }
}
