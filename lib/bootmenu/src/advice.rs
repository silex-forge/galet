//! Ce que le chargeur dit à la personne devant l'écran quand Silex ne peut
//! pas démarrer : ce qui se passe, en une phrase, et quoi faire. La ligne
//! `boot: error: …` reste, pour qui lit le journal.

use core::fmt;

/// Ce qui empêche Silex de démarrer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    /// Le fichier du noyau manque.
    KernelMissing,
    /// Le fichier du noyau ne se lit pas jusqu'au bout.
    KernelUnreadable,
    /// L'image de démarrage ne se lit pas jusqu'au bout.
    BootImageUnreadable,
    /// Le fichier du noyau est refusé (ELF mal formé, segment refusé).
    KernelDamaged,
    /// Le micrologiciel n'a plus de mémoire à donner.
    NoMemory,
    /// Le noyau ne peut pas être projeté en mémoire.
    CannotMap,
    /// Pagination à cinq niveaux, que Silex ne gère pas.
    FiveLevelPaging,
    /// Processeur sans protection contre l'exécution (NX).
    NoExecuteOff,
}

impl Trouble {
    /// Tous, pour les essais.
    pub const ALL: [Self; 8] = [
        Self::KernelMissing,
        Self::KernelUnreadable,
        Self::BootImageUnreadable,
        Self::KernelDamaged,
        Self::NoMemory,
        Self::CannotMap,
        Self::FiveLevelPaging,
        Self::NoExecuteOff,
    ];
}

/// Invite sous une erreur : elle reste à l'écran jusqu'à une touche.
pub const RETURN_PROMPT: &str = "Appuyez sur une touche pour revenir au menu.";

/// Ce qui se passe, puis quoi faire : deux phrases pour l'écran.
#[must_use]
pub const fn advice(trouble: Trouble) -> (&'static str, &'static str) {
    match trouble {
        Trouble::KernelMissing => (
            "Silex n'est pas sur ce disque : le fichier \\silex\\kernel.elf manque.",
            "Que faire : r\u{e9}installez Silex, ou d\u{e9}marrez depuis la cl\u{e9} d'installation.",
        ),
        Trouble::KernelUnreadable => (
            "Le disque n'a pas laiss\u{e9} lire le noyau de Silex jusqu'au bout.",
            "Que faire : r\u{e9}essayez ; si l'erreur revient, refaites la cl\u{e9} ou r\u{e9}installez Silex, \
             le support est peut-\u{ea}tre ab\u{ee}m\u{e9}.",
        ),
        Trouble::BootImageUnreadable => (
            "Le disque n'a pas laiss\u{e9} lire le fichier \\silex\\boot.img jusqu'au bout.",
            "Que faire : r\u{e9}essayez ; si l'erreur revient, refaites la cl\u{e9} ou r\u{e9}installez Silex, \
             le support est peut-\u{ea}tre ab\u{ee}m\u{e9}.",
        ),
        Trouble::KernelDamaged => (
            "Le fichier du noyau est ab\u{ee}m\u{e9}, ou ce n'est pas un noyau de Silex.",
            "Que faire : r\u{e9}installez Silex, ou d\u{e9}marrez depuis la cl\u{e9} d'installation.",
        ),
        Trouble::NoMemory => (
            "Le micrologiciel n'a plus assez de m\u{e9}moire libre pour charger Silex.",
            "Que faire : \u{e9}teignez la machine, rallumez-la et r\u{e9}essayez.",
        ),
        Trouble::CannotMap => (
            "Le noyau de Silex ne peut pas \u{ea}tre mis en place en m\u{e9}moire sur cette machine.",
            "Que faire : rien ne se r\u{e8}gle d'ici ; notez la ligne boot: error ci-dessus \
             et signalez-la.",
        ),
        Trouble::FiveLevelPaging => (
            "Le micrologiciel a mis le processeur en pagination \u{e0} cinq niveaux, que Silex ne g\u{e8}re pas.",
            "Que faire : dans les r\u{e9}glages du micrologiciel, d\u{e9}sactivez la pagination \
             \u{e0} cinq niveaux (5-level paging, LA57) si l'option existe.",
        ),
        Trouble::NoExecuteOff => (
            "Ce processeur ne prot\u{e8}ge pas la m\u{e9}moire contre l'ex\u{e9}cution, ou cette protection est \u{e9}teinte.",
            "Que faire : dans les r\u{e9}glages du micrologiciel, activez NX (aussi nomm\u{e9} XD \
             ou Execute Disable) ; sans cette protection, Silex ne d\u{e9}marre pas.",
        ),
    }
}

/// Les lettres sans accent de `c` (une ligature en donne deux), pour un
/// écran ou un libellé qui n'a que l'ASCII ; `None` pour tout autre
/// caractère, qui reste lui-même. Lettres du français, et quelques
/// voisines d'Europe de l'Ouest.
pub(crate) const fn plain(c: char) -> Option<&'static str> {
    Some(match c {
        '\u{e0}' | '\u{e1}' | '\u{e2}' | '\u{e4}' => "a",
        '\u{e7}' => "c",
        '\u{e8}' | '\u{e9}' | '\u{ea}' | '\u{eb}' => "e",
        '\u{ed}' | '\u{ee}' | '\u{ef}' => "i",
        '\u{f1}' => "n",
        '\u{f3}' | '\u{f4}' | '\u{f6}' => "o",
        '\u{f9}' | '\u{fa}' | '\u{fb}' | '\u{fc}' => "u",
        '\u{ff}' => "y",
        '\u{e6}' => "ae",
        '\u{153}' => "oe",
        '\u{df}' => "ss",
        '\u{c0}' | '\u{c1}' | '\u{c2}' | '\u{c4}' => "A",
        '\u{c7}' => "C",
        '\u{c8}' | '\u{c9}' | '\u{ca}' | '\u{cb}' => "E",
        '\u{cd}' | '\u{ce}' | '\u{cf}' => "I",
        '\u{d1}' => "N",
        '\u{d3}' | '\u{d4}' | '\u{d6}' => "O",
        '\u{d9}' | '\u{da}' | '\u{db}' | '\u{dc}' => "U",
        '\u{178}' => "Y",
        '\u{c6}' => "AE",
        '\u{152}' => "OE",
        _ => return None,
    })
}

/// `text` tel que l'écran sait l'écrire : avec ses accents, ou sans si la
/// console du micrologiciel ne les a pas (`accents` faux).
#[derive(Debug, Clone, Copy)]
pub struct Spoken<'a> {
    /// Le texte, avec ses accents.
    pub text: &'a str,
    /// Vrai si l'écran sait écrire les accents.
    pub accents: bool,
}

impl fmt::Display for Spoken<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.accents {
            return f.write_str(self.text);
        }
        self.text.chars().try_for_each(|c| match plain(c) {
            Some(letters) => f.write_str(letters),
            None => fmt::Write::write_char(f, c),
        })
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::format;
    use std::string::String;
    use std::vec::Vec;

    #[test]
    fn every_trouble_says_what_happens_and_what_to_do() {
        let mut seen = Vec::new();
        for trouble in Trouble::ALL {
            let (what, todo) = advice(trouble);
            for sentence in [what, todo] {
                assert!(sentence.len() > 20, "{trouble:?}: {sentence:?}");
                assert!(sentence.ends_with('.'), "{trouble:?}: {sentence:?}");
                // Une ligne d'un écran de 100 colonnes, deux au plus.
                assert!(sentence.chars().count() <= 200, "{trouble:?}: {sentence:?}");
            }
            assert!(todo.starts_with("Que faire : "), "{trouble:?}: {todo:?}");
            assert!(!seen.contains(&what), "{trouble:?} repeats another");
            seen.push(what);
        }
    }

    #[test]
    fn the_sentences_name_what_the_person_can_look_for() {
        assert!(
            advice(Trouble::KernelMissing)
                .0
                .contains("\\silex\\kernel.elf")
        );
        assert!(
            advice(Trouble::BootImageUnreadable)
                .0
                .contains("\\silex\\boot.img")
        );
        assert!(advice(Trouble::NoExecuteOff).1.contains("NX"));
        assert!(advice(Trouble::NoMemory).1.contains("rallumez"));
    }

    #[test]
    fn a_screen_without_accents_gets_plain_letters_and_nothing_else_changes() {
        let spoken = |text, accents| format!("{}", Spoken { text, accents });
        assert_eq!(
            spoken("d\u{e9}j\u{e0} l\u{e0}, gar\u{e7}on : \u{c9}chap", true),
            "d\u{e9}j\u{e0} l\u{e0}, gar\u{e7}on : \u{c9}chap"
        );
        assert_eq!(
            spoken("d\u{e9}j\u{e0} l\u{e0}, gar\u{e7}on : \u{c9}chap", false),
            "deja la, garcon : Echap"
        );
        assert_eq!(
            spoken(
                "o\u{f9} \u{ea}tre s\u{fb}r, na\u{ef}f, t\u{f4}t, \u{e8}re",
                false
            ),
            "ou etre sur, naif, tot, ere"
        );
        // Tout ce que le chargeur dit s'écrit sans accent en ASCII pur.
        let mut all = String::from(RETURN_PROMPT);
        for trouble in Trouble::ALL {
            let (what, todo) = advice(trouble);
            all.push_str(what);
            all.push_str(todo);
        }
        assert!(spoken(&all, false).is_ascii(), "{}", spoken(&all, false));
        assert_eq!(spoken(&all, true), all);
    }

    /// Audit 5.5 : les capitales accentuées et les ligatures du français
    /// (et quelques lettres voisines) ont leur forme sans accent.
    #[test]
    fn capitals_and_ligatures_get_plain_letters_too() {
        let spoken = |text| {
            format!(
                "{}",
                Spoken {
                    text,
                    accents: false
                }
            )
        };
        assert_eq!(
            spoken(
                "\u{c0}\u{c2}\u{c4}\u{c7}\u{c8}\u{c9}\u{ca}\u{cb}\u{ce}\u{cf}\u{d4}\u{d6}\u{d9}\u{db}\u{dc}\u{178}"
            ),
            "AAACEEEEIIOOUUUY"
        );
        assert_eq!(
            spoken("\u{152}uvre, c\u{153}ur, \u{e6}, \u{c6}, \u{ff}"),
            "OEuvre, coeur, ae, AE, y"
        );
        assert_eq!(spoken("\u{f1}\u{e1}\u{ed}\u{f3}\u{fa}\u{df}"), "naiouss");
    }
}
