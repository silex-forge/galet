//! Captures d'écran des scénarios du menu graphique : lecture des images
//! PPM écrites par `screendump`, menu attendu rendu sur l'hôte par
//! `galet-gfx` (le même code que dans le chargeur, à la même taille), et
//! comparaison au pixel près.

use std::fs;
use std::path::Path;

use galet_bootmenu::testos;
use galet_gfx::{
    DIAGNOSTIC_LABEL, GfxMenu, GopFormat, SILEX_LABEL_MAX, TICKS_PER_SECOND, TIMEOUT_SECONDS,
    silex_label,
};

use crate::scenario::{Scenario, Screen, shot_path};

/// Une image : largeur, hauteur, pixels `0x00RRGGBB` ligne après ligne.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u32>,
}

/// Lit un PPM binaire (`P6`, 255 niveaux) : l'en-tête que QEMU écrit,
/// commentaires `#` compris.
pub fn read_ppm(bytes: &[u8]) -> Result<Image, String> {
    let mut fields = Vec::new();
    let mut at = 0;
    while fields.len() < 4 {
        while at < bytes.len() && bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        if bytes.get(at) == Some(&b'#') {
            while at < bytes.len() && bytes[at] != b'\n' {
                at += 1;
            }
            continue;
        }
        let start = at;
        while at < bytes.len() && !bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        if start == at {
            return Err("en-tête PPM tronqué".to_string());
        }
        fields.push(String::from_utf8_lossy(&bytes[start..at]).into_owned());
    }
    // Un seul blanc entre l'en-tête et les pixels.
    at += 1;
    if fields[0] != "P6" || fields[3] != "255" {
        return Err(format!(
            "PPM non pris en charge : {} {}",
            fields[0], fields[3]
        ));
    }
    let number = |s: &str| {
        s.parse::<usize>()
            .map_err(|_| format!("dimension PPM « {s} »"))
    };
    let (width, height) = (number(&fields[1])?, number(&fields[2])?);
    let len = width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(3))
        .ok_or("PPM trop grand")?;
    let data = bytes
        .get(at..)
        .filter(|d| d.len() == len)
        .ok_or_else(|| format!("PPM de {width}×{height} : {len} octets de pixels attendus"))?;
    let pixels = data
        .chunks_exact(3)
        .map(|p| u32::from(p[0]) << 16 | u32::from(p[1]) << 8 | u32::from(p[2]))
        .collect();
    Ok(Image {
        width,
        height,
        pixels,
    })
}

/// Écrit `image` en PPM binaire.
pub fn write_ppm(path: &Path, image: &Image) -> std::io::Result<()> {
    let mut out = format!("P6\n{} {}\n255\n", image.width, image.height).into_bytes();
    for p in &image.pixels {
        out.extend([(p >> 16) as u8, (p >> 8) as u8, *p as u8]);
    }
    fs::write(path, out)
}

/// Libellés du menu des scénarios graphiques : Silex (à la version du
/// noyau), `galet-testos`, puis le diagnostic.
pub fn labels(version: &str) -> [String; 3] {
    let mut buf = [0; SILEX_LABEL_MAX];
    [
        silex_label(version, &mut buf).to_string(),
        testos::DESCRIPTION.to_string(),
        DIAGNOSTIC_LABEL.to_string(),
    ]
}

/// Le menu attendu à l'écran (`screen`), rendu sur l'hôte à la taille de
/// la capture.
pub fn expected(
    screen: &Screen,
    version: &str,
    width: usize,
    height: usize,
) -> Result<Image, String> {
    let labels = labels(version);
    let labels = [labels[0].as_str(), labels[1].as_str(), labels[2].as_str()];
    let fail = |e| format!("menu attendu : {e:?}");
    let mut menu =
        GfxMenu::new(&labels, 0, TIMEOUT_SECONDS, width, height, screen.theme).map_err(fail)?;
    menu.set_screen_note(screen.note);
    for &(scan, unicode) in screen.keys {
        menu.key(scan, unicode).map_err(fail)?;
    }
    for _ in 0..screen.seconds * TICKS_PER_SECOND {
        menu.tick().map_err(fail)?;
    }
    let mut pixels = vec![0; width * height];
    menu.render(&mut pixels, width, GopFormat::Bgrx)
        .map_err(fail)?;
    Ok(Image {
        width,
        height,
        pixels,
    })
}

/// Pixels qui diffèrent, et le premier (x, y).
pub fn differences(actual: &Image, expected: &Image) -> (usize, Option<(usize, usize)>) {
    if (actual.width, actual.height) != (expected.width, expected.height) {
        // Tailles différentes : aucun pixel ne se compare, tous diffèrent.
        let count = actual.pixels.len().max(expected.pixels.len());
        return (count, (count > 0).then_some((0, 0)));
    }
    let mut first = None;
    let mut count = 0;
    for (i, (a, e)) in actual.pixels.iter().zip(&expected.pixels).enumerate() {
        if a & 0x00ff_ffff != e & 0x00ff_ffff {
            count += 1;
            first = first.or(Some((i % actual.width.max(1), i / actual.width.max(1))));
        }
    }
    (count, first)
}

/// Taille au plus d'une capture relue : en-tête et pixels d'un écran de
/// `MAX_WIDTH` × `MAX_HEIGHT` (le chargeur ne choisit aucun mode plus grand).
pub const MAX_PPM_BYTES: u64 =
    64 + 3 * (galet_gfx::MAX_WIDTH as u64) * (galet_gfx::MAX_HEIGHT as u64);

/// Compare chaque capture de `scenario` au menu attendu ; une capture qui
/// diffère laisse l'image attendue à côté (`<nom>.attendu.ppm`). Chaque
/// capture est relue comme fichier ordinaire borné
/// (`build::read_regular_bounded`), dans un dossier vidé avant le scénario
/// (`build::fresh_dir`) : absente ou périmée, le scénario échoue.
pub fn verify(scenario: &Scenario, version: &str) -> Result<(), String> {
    for shot in &scenario.shots {
        let path = shot_path(scenario.name, shot.name);
        let bytes = crate::build::read_regular_bounded(&path, MAX_PPM_BYTES)
            .map_err(|e| format!("capture {} : {e}", path.display()))?;
        let actual = read_ppm(&bytes).map_err(|e| format!("capture {} : {e}", shot.name))?;
        if let Some(refused) = shot.screen.exit_marks {
            shows_exit_marks(&actual, refused)
                .map_err(|e| format!("capture {} : {e}", shot.name))?;
        }
        if shot.screen.lines {
            shows_lines(&actual).map_err(|e| format!("capture {} : {e}", shot.name))?;
        }
        if shot.screen.band {
            shows_band(&actual).map_err(|e| format!("capture {} : {e}", shot.name))?;
            continue;
        }
        if shot.screen.marks {
            shows_marks(&actual).map_err(|e| format!("capture {} : {e}", shot.name))?;
            continue;
        }
        let want = expected(&shot.screen, version, actual.width, actual.height)?;
        let (count, first) = differences(&actual, &want);
        if count > 0 {
            let _ = write_ppm(&path.with_extension("attendu.ppm"), &want);
            return Err(format!(
                "capture {} ({}×{}) : {count} pixels diffèrent du menu attendu, le premier en {:?} ({})",
                shot.name,
                actual.width,
                actual.height,
                first,
                path.display()
            ));
        }
    }
    Ok(())
}

/// Vérifie que `image` porte des lignes écrites par le chargeur lui-même
/// (`galet_gfx::console_line`) : au moins deux cents pixels du gris plein
/// de son texte, sur fond noir en haut à gauche.
pub fn shows_lines(image: &Image) -> Result<(), String> {
    let text = image
        .pixels
        .iter()
        .filter(|&&p| p & 0x00ff_ffff == galet_gfx::CONSOLE_TEXT)
        .count();
    if text < 200 {
        return Err(format!(
            "pas de lignes du chargeur à l'écran ({text} pixels de son texte)"
        ));
    }
    if image.pixels.first().is_some_and(|p| p & 0x00ff_ffff != 0) {
        return Err("les lignes du chargeur ne sont pas sur fond noir".to_string());
    }
    Ok(())
}

/// Vérifie que `image` porte en haut le bandeau d'erreur du chargeur
/// (`galet_gfx::error_band`) : ses huit premières lignes au fond du
/// bandeau sur toute la largeur, et du texte (au moins cinquante pixels du
/// blanc plein du texte) dans les cent premières.
pub fn shows_band(image: &Image) -> Result<(), String> {
    let rows = |count: usize| image.pixels.chunks(image.width.max(1)).take(count);
    let background = image.height >= 8
        && rows(8).all(|row| {
            row.iter()
                .all(|&p| p & 0x00ff_ffff == galet_gfx::BAND_BACKGROUND)
        });
    if !background {
        return Err("pas de bandeau d'erreur en haut de l'écran".to_string());
    }
    let text = rows(100)
        .flatten()
        .filter(|&&p| p & 0x00ff_ffff == galet_gfx::BAND_TEXT)
        .count();
    if text < 50 {
        return Err(format!(
            "bandeau d'erreur sans texte ({text} pixels blancs)"
        ));
    }
    Ok(())
}

/// Vérifie que `image` porte en bas à droite les cinq jalons du chargeur
/// (`galet_gfx::handoff_mark`), chacun plein de sa couleur, et que les
/// places du noyau sont restées noires.
pub fn shows_marks(image: &Image) -> Result<(), String> {
    for step in 0..galet_gfx::MARK_COLOURS.len() {
        let mark = galet_gfx::handoff_mark(image.width, image.height, step)
            .ok_or("écran trop petit pour les jalons")?;
        let want = if step <= galet_gfx::MARK_KERNEL_TABLES {
            galet_gfx::MARK_COLOURS[step]
        } else {
            0
        };
        for y in mark.y..mark.y + mark.side {
            for x in mark.x..mark.x + mark.side {
                let got = image.pixels[y * image.width + x] & 0x00ff_ffff;
                if got != want {
                    return Err(format!(
                        "jalon {step} : {got:#08x} en ({x}, {y}), {want:#08x} attendu"
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Vérifie que `image` porte, au-dessus des jalons, les petits pavés de
/// la sortie des services de démarrage (`galet_gfx::exit_mark`) : pour
/// chacune des `refused` premières tentatives, carte demandée, carte lue,
/// sortie demandée, refus ; pour la suivante (s'il y en a une), les trois
/// premiers sans le refus ; rien pour les autres.
pub fn shows_exit_marks(image: &Image, refused: usize) -> Result<(), String> {
    use galet_gfx::ExitStep::{ExitAsked, MapAsked, MapRead, Refused};
    for attempt in 1..=galet_gfx::EXIT_MARK_ATTEMPTS {
        for step in [MapAsked, MapRead, ExitAsked, Refused] {
            let mark = galet_gfx::exit_mark(image.width, image.height, attempt, step)
                .ok_or("écran trop petit pour les pavés de la sortie")?;
            let painted = attempt <= refused || (attempt == refused + 1 && step != Refused);
            let want = if painted { step.colour() } else { 0 };
            for y in mark.y..mark.y + mark.side {
                for x in mark.x..mark.x + mark.side {
                    let got = image.pixels[y * image.width + x] & 0x00ff_ffff;
                    if got != want {
                        return Err(format!(
                            "sortie, tentative {attempt}, case {} : {got:#08x} en ({x}, {y}), {want:#08x} attendu",
                            step.cell() + 1
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use galet_gfx::Theme;

    #[test]
    fn the_exit_marks_are_recognised_attempt_by_attempt() {
        use galet_gfx::ExitStep::{ExitAsked, MapAsked, MapFailed, MapRead, Refused};
        let (width, height) = (800, 600);
        let painted = |marks: &[(usize, galet_gfx::ExitStep)]| {
            let mut image = Image {
                width,
                height,
                pixels: vec![0; width * height],
            };
            let mut surface =
                galet_gfx::Surface::new(&mut image.pixels, width, width, height).unwrap();
            for &(attempt, step) in marks {
                galet_gfx::paint_exit_mark(&mut surface, GopFormat::Bgrx, attempt, step);
            }
            image
        };
        let accepted = [(1, MapAsked), (1, MapRead), (1, ExitAsked)];
        assert!(shows_exit_marks(&painted(&accepted), 0).is_ok());
        // Figé dans `ExitBootServices`, vu comme tel ; figé avant, dit.
        assert!(
            shows_exit_marks(&painted(&accepted[..2]), 0)
                .unwrap_err()
                .contains("case 3")
        );
        assert!(
            shows_exit_marks(&painted(&[]), 0)
                .unwrap_err()
                .contains("case 1")
        );
        // Carte refusée : la case 2 n'a pas la couleur d'une carte lue.
        let failed = [(1, MapAsked), (1, MapFailed)];
        assert!(
            shows_exit_marks(&painted(&failed), 0)
                .unwrap_err()
                .contains("case 2")
        );
        let mut all = Vec::new();
        for attempt in 1..=4 {
            all.extend([MapAsked, MapRead, ExitAsked, Refused].map(|step| (attempt, step)));
        }
        assert!(shows_exit_marks(&painted(&all), 4).is_ok());
        assert!(
            shows_exit_marks(&painted(&all), 0)
                .unwrap_err()
                .contains("tentative 1, case 4")
        );
        assert!(shows_exit_marks(&painted(&all[..11]), 2).is_ok());
        assert!(
            shows_exit_marks(&painted(&all[..11]), 3)
                .unwrap_err()
                .contains("tentative 3, case 4")
        );
        assert!(
            shows_exit_marks(&painted(&accepted), 4)
                .unwrap_err()
                .contains("tentative 1, case 4")
        );
    }

    #[test]
    fn a_qemu_ppm_is_read_with_comments_and_refused_when_truncated() {
        let mut ppm = b"P6\n# QEMU\n2 1\n255\n".to_vec();
        ppm.extend([1, 2, 3, 0xff, 0, 0x10]);
        let image = read_ppm(&ppm).unwrap();
        assert_eq!((image.width, image.height), (2, 1));
        assert_eq!(image.pixels, [0x010203, 0xff0010]);
        assert!(read_ppm(&ppm[..ppm.len() - 1]).is_err());
        assert!(read_ppm(b"P5\n1 1\n255\n\0").is_err());
        assert!(read_ppm(b"P6\n1").is_err());
        assert!(read_ppm(b"P6\n99999999999 99999999999\n255\n").is_err());
    }

    #[test]
    fn a_written_ppm_reads_back_and_differences_are_counted() {
        let dir = crate::build::scratch_dir("ppm");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.ppm");
        let image = Image {
            width: 3,
            height: 2,
            pixels: vec![1, 2, 3, 4, 5, 0x00ab_cdef],
        };
        write_ppm(&path, &image).unwrap();
        assert_eq!(read_ppm(&fs::read(&path).unwrap()).unwrap(), image);
        let _ = fs::remove_dir_all(&dir);
        let mut other = image.clone();
        assert_eq!(differences(&image, &other), (0, None));
        other.pixels[4] = 9;
        other.pixels[5] = 9;
        assert_eq!(differences(&image, &other), (2, Some((1, 1))));
    }

    /// Audit 6.2.5 : deux images de tailles différentes diffèrent toutes,
    /// même si les pixels communs sont égaux (`zip` s'arrêtait au plus court).
    #[test]
    fn images_of_different_sizes_differ_everywhere() {
        let small = Image {
            width: 2,
            height: 1,
            pixels: vec![1, 2],
        };
        let large = Image {
            width: 2,
            height: 2,
            pixels: vec![1, 2, 3, 4],
        };
        assert_eq!(differences(&small, &large), (4, Some((0, 0))));
        assert_eq!(differences(&large, &small), (4, Some((0, 0))));
    }

    #[test]
    fn the_error_band_is_recognised_only_with_its_background_and_its_text() {
        let (width, height) = (640, 400);
        let blank = Image {
            width,
            height,
            pixels: vec![0; width * height],
        };
        assert!(shows_band(&blank).is_err());
        let band = |lines: &[&str]| {
            let mut image = blank.clone();
            let mut surface =
                galet_gfx::Surface::new(&mut image.pixels, width, width, height).unwrap();
            galet_gfx::error_band(&mut surface, GopFormat::Bgrx, lines);
            image
        };
        assert!(shows_band(&band(&["Galet : panique du chargeur", "message"])).is_ok());
        assert!(shows_band(&band(&[""])).unwrap_err().contains("sans texte"));
        let mut torn = band(&["Galet : panique du chargeur"]);
        torn.pixels[3 * width + 7] = 0;
        assert!(shows_band(&torn).is_err());
        let tiny = Image {
            width: 4,
            height: 4,
            pixels: vec![galet_gfx::BAND_BACKGROUND; 16],
        };
        assert!(shows_band(&tiny).is_err());
    }

    #[test]
    fn the_loader_marks_are_recognised_only_all_five_and_without_the_kernel_ones() {
        let (width, height) = (800, 600);
        let painted = |steps: core::ops::Range<usize>| {
            let mut image = Image {
                width,
                height,
                pixels: vec![0; width * height],
            };
            let mut surface =
                galet_gfx::Surface::new(&mut image.pixels, width, width, height).unwrap();
            for step in steps {
                galet_gfx::paint_mark(&mut surface, GopFormat::Bgrx, step);
            }
            image
        };
        assert!(shows_marks(&painted(0..5)).is_ok());
        assert!(shows_marks(&painted(0..4)).unwrap_err().contains("jalon 4"));
        assert!(shows_marks(&painted(1..5)).unwrap_err().contains("jalon 0"));
        assert!(shows_marks(&painted(0..6)).unwrap_err().contains("jalon 5"));
        let mut torn = painted(0..5);
        torn.pixels[(height - 1) * width + width - 8 * 18 + 40] = 0;
        assert!(shows_marks(&torn).unwrap_err().contains("jalon 2"));
        let tiny = Image {
            width: 32,
            height: 4,
            pixels: vec![0; 128],
        };
        assert!(shows_marks(&tiny).is_err());
    }

    #[test]
    fn the_lines_of_the_loader_are_recognised_by_their_grey_on_black() {
        let mut image = Image {
            width: 100,
            height: 100,
            pixels: vec![0; 100 * 100],
        };
        assert!(shows_lines(&image).is_err(), "écran noir");
        image.pixels[500..700].fill(galet_gfx::CONSOLE_TEXT);
        assert!(shows_lines(&image).is_ok());
        image.pixels[699] = 0;
        assert!(shows_lines(&image).is_err(), "trop peu de texte");
        image.pixels[699] = galet_gfx::CONSOLE_TEXT;
        image.pixels[0] = 0x0012_3456;
        assert!(shows_lines(&image).is_err(), "fond du menu resté");
    }

    #[test]
    fn the_expected_menu_follows_keys_seconds_and_theme() {
        let still = |theme, keys, seconds| {
            expected(
                &Screen {
                    theme,
                    note: galet_gfx::ScreenNote::Silent,
                    keys,
                    seconds,
                    band: false,
                    marks: false,
                    exit_marks: None,
                    lines: false,
                },
                "0.0.0",
                640,
                400,
            )
            .unwrap()
        };
        let waiting = still(Theme::Dark, &[], 0);
        assert_ne!(waiting, still(Theme::Light, &[], 0));
        assert_ne!(waiting, still(Theme::Dark, &[], 1));
        assert_ne!(waiting, still(Theme::Dark, &[(0x02, 0)], 0));
        assert_eq!(waiting, still(Theme::Dark, &[], 0), "déterministe");
    }
}
