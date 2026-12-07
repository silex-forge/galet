//! Construction de la ligne de commande QEMU.

use std::path::Path;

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

    /// Arguments à passer à `qemu-system-x86_64`.
    pub fn args(&self) -> Vec<String> {
        let mut args = vec!["-machine".to_string(), "q35".to_string()];
        if self.kvm {
            args.extend(["-cpu", "host", "-accel", "kvm"].map(String::from));
        } else {
            args.extend(["-cpu", "max"].map(String::from));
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
            "isa-debug-exit,iobase=0xf4,iosize=0x04".to_string(),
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
            "-cpu max",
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
        assert!(a.contains("-cpu host") && a.contains("-accel kvm"));
        assert!(!a.contains("-cpu max"));
    }

    #[test]
    fn qemu_memory_is_configurable() {
        assert!(cmd().memory_mib(512).args().join(" ").contains("-m 512M"));
    }
}
