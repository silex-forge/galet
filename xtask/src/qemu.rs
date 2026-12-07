//! Construction de la ligne de commande QEMU.

use std::path::Path;

use silex_boot_info::QEMU_EXIT_PORT;

/// Variable d'environnement qui, à `1`, impose TCG même si KVM est utilisable.
pub const ENV_NO_KVM: &str = "SILEX_NO_KVM";

/// Faut-il accélérer par KVM ? `no_kvm` est la valeur de `SILEX_NO_KVM` :
/// absente, vide ou `0` laisse KVM s'il est utilisable (`kvm_usable`), `1`
/// impose TCG ; toute autre valeur est une erreur (jamais ignorée en silence).
pub fn use_kvm(no_kvm: Option<&str>, kvm_usable: bool) -> Result<bool, String> {
    match no_kvm {
        None | Some("" | "0") => Ok(kvm_usable),
        Some("1") => Ok(false),
        Some(other) => Err(format!(
            "{ENV_NO_KVM} vaut « {other} » : seules les valeurs 1 (TCG imposé) \
             et 0 ou vide (KVM si disponible) sont admises"
        )),
    }
}

/// Commande QEMU ; ne lance rien, produit seulement les arguments.
#[derive(Debug, Clone)]
pub struct QemuCommand {
    ovmf_code: String,
    ovmf_vars_copy: String,
    esp_dir: String,
    memory_mib: u32,
    headless: bool,
    kvm: bool,
}

impl QemuCommand {
    pub fn new(ovmf_code: &Path, ovmf_vars_copy: &Path, esp_dir: &Path) -> Self {
        Self {
            ovmf_code: ovmf_code.display().to_string(),
            ovmf_vars_copy: ovmf_vars_copy.display().to_string(),
            esp_dir: esp_dir.display().to_string(),
            memory_mib: 256,
            headless: true,
            kvm: false,
        }
    }

    // Prévu par l'interface ; pas encore appelé hors tests (défaut 256 Mio).
    #[allow(dead_code)]
    pub fn memory_mib(mut self, mib: u32) -> Self {
        self.memory_mib = mib;
        self
    }

    pub fn headless(mut self, yes: bool) -> Self {
        self.headless = yes;
        self
    }

    pub fn kvm(mut self, yes: bool) -> Self {
        self.kvm = yes;
        self
    }

    /// Arguments à passer à `qemu-system-x86_64`. La pagination à 5 niveaux
    /// (`la57`) n'est jamais offerte : un micrologiciel qui l'activerait
    /// ferait refuser le démarrage par le chargeur (`unsupported paging
    /// mode`), et `-cpu max` (TCG) l'offre par défaut.
    pub fn args(&self) -> Vec<String> {
        let mut args = vec!["-machine".to_string(), "q35".to_string()];
        if self.kvm {
            args.extend(["-cpu", "host,la57=off", "-accel", "kvm"].map(String::from));
        } else {
            args.extend(["-cpu", "max,la57=off"].map(String::from));
        }
        args.extend([
            "-m".to_string(),
            format!("{}M", self.memory_mib),
            "-drive".to_string(),
            format!("if=pflash,format=raw,readonly=on,file={}", self.ovmf_code),
            "-drive".to_string(),
            format!("if=pflash,format=raw,file={}", self.ovmf_vars_copy),
            "-drive".to_string(),
            format!("format=raw,file=fat:rw:{}", self.esp_dir),
            "-serial".to_string(),
            "stdio".to_string(),
            "-device".to_string(),
            format!("isa-debug-exit,iobase={QEMU_EXIT_PORT:#x},iosize=0x04"),
            "-no-reboot".to_string(),
        ]);
        if self.headless {
            args.extend(["-display", "none"].map(String::from));
        }
        args
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd() -> QemuCommand {
        QemuCommand::new(Path::new("c"), Path::new("v"), Path::new("esp"))
    }

    #[test]
    fn qemu_args_are_headless_q35_with_exit_device() {
        let a = cmd().args().join(" ");
        for needle in [
            "-machine q35",
            "-cpu max,la57=off",
            "-m 256M",
            "-display none",
            "-serial stdio",
            "-no-reboot",
            "isa-debug-exit,iobase=0xf4,iosize=0x04",
            "file=fat:rw:esp",
            "readonly=on,file=c",
            "if=pflash,format=raw,file=v",
        ] {
            assert!(a.contains(needle), "{needle} absent de {a}");
        }
        assert!(!a.contains("kvm"));
    }

    #[test]
    fn qemu_window_mode_drops_display_none() {
        assert!(
            !cmd()
                .headless(false)
                .args()
                .contains(&"-display".to_string())
        );
    }

    #[test]
    fn qemu_kvm_adds_accel_and_host_cpu() {
        let a = cmd().kvm(true).args().join(" ");
        assert!(a.contains("-cpu host,la57=off") && a.contains("-accel kvm"));
        assert!(!a.contains("-cpu max"));
    }

    #[test]
    fn five_level_paging_is_never_offered() {
        for kvm in [false, true] {
            let args = cmd().kvm(kvm).args();
            let cpu = args.iter().position(|a| a == "-cpu").unwrap();
            assert!(args[cpu + 1].ends_with(",la57=off"), "{args:?}");
        }
    }

    #[test]
    fn silex_no_kvm_forces_tcg() {
        assert_eq!(use_kvm(None, true), Ok(true));
        assert_eq!(use_kvm(None, false), Ok(false));
        assert_eq!(use_kvm(Some("1"), true), Ok(false));
        assert_eq!(use_kvm(Some("1"), false), Ok(false));
        assert_eq!(use_kvm(Some("0"), true), Ok(true));
        assert_eq!(use_kvm(Some(""), true), Ok(true));
    }

    #[test]
    fn silex_no_kvm_rejects_other_values() {
        for value in ["yes", "2", " 1"] {
            let err = use_kvm(Some(value), true).unwrap_err();
            assert!(err.contains("SILEX_NO_KVM") && err.contains(value), "{err}");
        }
    }

    #[test]
    fn qemu_memory_is_configurable() {
        assert!(cmd().memory_mib(512).args().join(" ").contains("-m 512M"));
    }
}
