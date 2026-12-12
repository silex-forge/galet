//! Version du noyau, lue dans le fichier que le chargeur va démarrer : le
//! noyau de Basalte porte sa bannière d'un seul tenant, `silex X.Y.Z`
//! suivi d'une fin de ligne. Le fichier vient du disque : il est lu comme
//! des octets hostiles, la version n'est rendue que bornée et faite de
//! trois nombres décimaux, et rien d'autre n'en est tiré.

/// Octets au plus d'une version rendue (`99999.99999.99999` : 17).
pub const KERNEL_VERSION_MAX: usize = 17;
/// Octets au plus du fichier parcourus ; au-delà, la version est ignorée.
pub const KERNEL_SCAN_MAX: usize = 16 << 20;

/// Début de la bannière du noyau.
const BANNER: &[u8] = b"silex ";

/// Version du noyau `image` : le texte `X.Y.Z` qui suit `silex ` et que
/// termine une fin de ligne, trois nombres décimaux de un à cinq chiffres
/// sans zéro de tête. `None` si la bannière manque, si deux bannières
/// donnent deux versions, ou si le fichier dépasse [`KERNEL_SCAN_MAX`].
pub fn kernel_version(image: &[u8]) -> Option<&str> {
    version_within(image, KERNEL_SCAN_MAX)
}

/// [`kernel_version`] pour un fichier d'au plus `max` octets.
fn version_within(image: &[u8], max: usize) -> Option<&str> {
    if image.len() > max {
        return None;
    }
    let mut found: Option<&str> = None;
    let mut rest = image;
    while let Some(at) = rest.windows(BANNER.len()).position(|w| w == BANNER) {
        rest = rest.get(at + BANNER.len()..)?;
        if let Some(version) = version_at(rest) {
            if found.is_some_and(|known| known != version) {
                return None;
            }
            found = Some(version);
        }
    }
    found
}

/// `X.Y.Z` au début de `bytes`, terminé par une fin de ligne.
fn version_at(bytes: &[u8]) -> Option<&str> {
    let window = bytes.get(..bytes.len().min(KERNEL_VERSION_MAX + 1))?;
    let end = window.iter().position(|&b| b == b'\n')?;
    let text = core::str::from_utf8(window.get(..end)?).ok()?;
    let mut numbers = 0;
    for number in text.split('.') {
        let digits = number.as_bytes();
        let well_formed = (1..=5).contains(&digits.len())
            && digits.iter().all(u8::is_ascii_digit)
            && (digits.len() == 1 || digits.first() != Some(&b'0'));
        if !well_formed {
            return None;
        }
        numbers += 1;
    }
    (numbers == 3).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec;
    use std::vec::Vec;

    fn image(parts: &[&[u8]]) -> Vec<u8> {
        let mut image = vec![0x7F, b'E', b'L', b'F', 0, 0xFF, 0xAA];
        for part in parts {
            image.extend_from_slice(part);
            image.extend_from_slice(&[0, 1, 2, 0xC3]);
        }
        image
    }

    #[test]
    fn the_banner_of_the_kernel_gives_its_version() {
        assert_eq!(kernel_version(&image(&[b"silex 0.6.19\n"])), Some("0.6.19"));
        assert_eq!(kernel_version(b"silex 1.0.0\n"), Some("1.0.0"));
        assert_eq!(
            kernel_version(&image(&[b"panic: ", b"silex 12.345.6789\nmemory: "])),
            Some("12.345.6789")
        );
        assert_eq!(
            kernel_version(b"silex 99999.99999.99999\n").map(str::len),
            Some(KERNEL_VERSION_MAX)
        );
    }

    #[test]
    fn without_a_well_formed_banner_there_is_no_version() {
        for bad in [
            &b""[..],
            b"silex ",
            b"silex 0.6.19",
            b"silex 0.6\n",
            b"silex 0.6.19.1\n",
            b"silex 0.6.x\n",
            b"silex 01.6.19\n",
            b"silex 0.06.19\n",
            b"silex .6.19\n",
            b"silex 0..19\n",
            b"silex 0.6.\n",
            b"silex 0.6.19 \n",
            b"silex 0.6.19\r\n",
            b"silex 123456.0.0\n",
            b"silex 0.6.19-rc1\n",
            b"Silex 0.6.19\n",
            b"silex\t0.6.19\n",
            b"silex {}\n",
            b"silex \xC3\xA9.1.2\n",
        ] {
            assert_eq!(kernel_version(bad), None, "{:?}", core::str::from_utf8(bad));
            assert_eq!(kernel_version(&image(&[bad])), None);
        }
    }

    #[test]
    fn a_malformed_banner_does_not_hide_the_real_one() {
        let kernel = image(&[
            b"silex boot menu",
            b"silex 0.x\n",
            b"silex 0.6.19\n",
            b"silex ",
        ]);
        assert_eq!(kernel_version(&kernel), Some("0.6.19"));
    }

    #[test]
    fn two_different_versions_give_none_and_the_same_twice_gives_it() {
        let twice = image(&[b"silex 0.6.19\n", b"silex 0.6.19\n"]);
        assert_eq!(kernel_version(&twice), Some("0.6.19"));
        let two = image(&[b"silex 0.6.19\n", b"silex 9.9.9\n"]);
        assert_eq!(kernel_version(&two), None);
    }

    #[test]
    fn a_file_over_the_bound_is_not_scanned() {
        let mut file = vec![0u8; 51];
        file.extend_from_slice(b"silex 0.6.19\n");
        assert_eq!(version_within(&file, 64), Some("0.6.19"));
        assert_eq!(version_within(&file, 63), None);
        assert_eq!(version_within(&[], 0), None);
    }

    #[test]
    #[cfg_attr(miri, ignore = "16 Mio parcourus : trop long sous Miri")]
    fn an_oversized_file_is_not_scanned() {
        let mut big = vec![0u8; KERNEL_SCAN_MAX - 13];
        big.extend_from_slice(b"silex 0.6.19\n");
        assert_eq!(kernel_version(&big), Some("0.6.19"));
        big.push(0);
        assert_eq!(kernel_version(&big), None);
    }
}
