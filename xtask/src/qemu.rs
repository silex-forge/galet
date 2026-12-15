//! Construction de la ligne de commande QEMU.

use std::path::Path;

use basalte_arch::qemu;

/// Variable d'environnement qui, à `1`, impose TCG même si KVM est utilisable.
pub const ENV_NO_KVM: &str = "GALET_NO_KVM";

/// Faut-il accélérer par KVM ? Oui s'il est utilisable (`kvm_usable`) et
/// que l'émulation n'est pas imposée (`tcg_forced`, voir [`tcg_forced`]).
pub const fn use_kvm(tcg_forced: bool, kvm_usable: bool) -> bool {
    kvm_usable && !tcg_forced
}

/// Vrai si `no_kvm`, valeur de `GALET_NO_KVM`, impose l'émulation (`1`) ;
/// faux si elle est absente, vide ou `0` ; toute autre valeur est une
/// erreur qui la cite (jamais ignorée en silence).
pub fn tcg_forced(no_kvm: Option<&str>) -> Result<bool, String> {
    match no_kvm {
        None | Some("" | "0") => Ok(false),
        Some("1") => Ok(true),
        Some(other) => Err(format!(
            "{ENV_NO_KVM} vaut « {other} » : seules les valeurs 1 (TCG imposé) \
             et 0 ou vide (KVM si disponible) sont admises"
        )),
    }
}

/// Mémoire de la machine virtuelle par défaut, en Mio : celle de `run` et
/// de tous les scénarios sauf `big-memory` (leurs bornes
/// `memory: <n> MiB usable` en dépendent) ; `QemuCommand::memory_mib` en
/// choisit une autre.
pub const MEMORY_MIB: u32 = 256;

/// Commande QEMU ; ne lance rien, produit seulement les arguments.
#[derive(Debug, Clone)]
pub struct QemuCommand {
    ovmf_code: String,
    ovmf_vars_copy: String,
    esp_dir: String,
    headless: bool,
    kvm: bool,
    memory_mib: u32,
    cpu_flags: &'static [&'static str],
    machine_flags: &'static [&'static str],
    monitor: bool,
    vga: bool,
    vga_memory_mib: Option<u32>,
    second_display: bool,
    reboots: bool,
    esp_image: bool,
}

impl QemuCommand {
    pub fn new(ovmf_code: &Path, ovmf_vars_copy: &Path, esp_dir: &Path) -> Self {
        Self {
            ovmf_code: ovmf_code.display().to_string(),
            ovmf_vars_copy: ovmf_vars_copy.display().to_string(),
            esp_dir: esp_dir.display().to_string(),
            headless: true,
            kvm: false,
            memory_mib: MEMORY_MIB,
            cpu_flags: &[],
            machine_flags: &[],
            monitor: false,
            vga: true,
            vga_memory_mib: None,
            second_display: false,
            reboots: false,
            esp_image: false,
        }
    }

    /// Vrai : l'ESP donnée est un fichier image, vrai disque ; sinon un
    /// dossier, que QEMU présente en disque FAT (`fat:rw:`).
    pub fn esp_image(mut self, yes: bool) -> Self {
        self.esp_image = yes;
        self
    }

    /// Vrai : une réinitialisation de la machine la redémarre (pas de
    /// `-no-reboot`).
    pub fn reboots(mut self, yes: bool) -> Self {
        self.reboots = yes;
        self
    }

    /// Carte VGA standard (GOP d'OVMF, menu graphique), ou aucune
    /// (`-vga none` : pas de GOP, menu texte).
    pub fn vga(mut self, yes: bool) -> Self {
        self.vga = yes;
        self
    }

    /// Moniteur de QEMU multiplexé sur le port série (`-serial mon:stdio`) :
    /// `Ctrl-A c` écrit sur l'entrée bascule vers lui et en revient (le
    /// scénario `nmi-user` y envoie `nmi`).
    /// Mémoire vidéo de la VGA, en Mio (`vgamem_mb`) : OVMF n'offre que
    /// les modes qui y tiennent, la liste des modes du GOP en dépend ;
    /// `None` : celle de QEMU (16 Mio).
    pub fn vga_memory_mib(mut self, mib: Option<u32>) -> Self {
        self.vga_memory_mib = mib;
        self
    }

    /// Une seconde carte graphique (`bochs-display`, 16 Mio) après la
    /// VGA : OVMF publie alors plusieurs poignées GOP, une par carte et
    /// celle de sa console.
    pub const fn second_display(mut self, yes: bool) -> Self {
        self.second_display = yes;
        self
    }

    pub fn monitor(mut self, yes: bool) -> Self {
        self.monitor = yes;
        self
    }

    /// Mémoire de la machine virtuelle, en Mio.
    pub fn memory_mib(mut self, mib: u32) -> Self {
        self.memory_mib = mib;
        self
    }

    /// Propriétés ajoutées à la machine (`-machine q35,…`) :
    /// `smbios-entry-point-type=64` pour le scénario `smbios-3`.
    pub const fn machine_flags(mut self, flags: &'static [&'static str]) -> Self {
        self.machine_flags = flags;
        self
    }

    /// Propriétés ajoutées au modèle de processeur (`-cpu`), après
    /// `la57=off` : `x2apic=off` pour le scénario `no-x2apic`.
    pub fn cpu_flags(mut self, flags: &'static [&'static str]) -> Self {
        self.cpu_flags = flags;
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
    ///
    /// Réseau : la carte de QEMU par défaut apporte sa ROM de démarrage
    /// réseau, qu'OVMF essaie (PXE) après chaque option refusée. La carte
    /// est donc déclarée sans ROM (`romfile=` vide ; OVMF n'a pas de pilote
    /// propre pour l'`e1000e`), reliée à un réseau utilisateur isolé
    /// (`restrict=on` : aucun accès à l'extérieur). Pas de `-nic none` :
    /// mesuré avec QEMU 11.1 et KVM, sans moteur réseau la machine gèle au
    /// démarrage du micrologiciel dans un lancement sur quatre environ
    /// (débloquée par la seule connexion au moniteur : la boucle principale
    /// de QEMU attend), alors qu'avec ce réseau aucun gel en vingt essais.
    pub fn args(&self) -> Vec<String> {
        let mut machine = "q35".to_string();
        for flag in self.machine_flags {
            machine.push(',');
            machine.push_str(flag);
        }
        let mut args = vec!["-machine".to_string(), machine];
        let model = if self.kvm { "host" } else { "max" };
        let mut cpu = format!("{model},la57=off");
        for flag in self.cpu_flags {
            cpu.push(',');
            cpu.push_str(flag);
        }
        args.extend(["-cpu".to_string(), cpu]);
        if self.kvm {
            // Contrôleur d'interruptions partagé avec QEMU : avec celui du
            // noyau seul, KVM ne réveille parfois pas un processeur virtuel
            // endormi dans le menu.
            args.extend(["-accel", "kvm,kernel-irqchip=split"].map(String::from));
        }
        args.extend([
            "-m".to_string(),
            format!("{}M", self.memory_mib),
            "-drive".to_string(),
            format!("if=pflash,format=raw,readonly=on,file={}", self.ovmf_code),
            "-drive".to_string(),
            format!("if=pflash,format=raw,file={}", self.ovmf_vars_copy),
            "-drive".to_string(),
            if self.esp_image {
                format!("format=raw,file={}", self.esp_dir)
            } else {
                format!("format=raw,file=fat:rw:{}", self.esp_dir)
            },
            "-serial".to_string(),
            if self.monitor { "mon:stdio" } else { "stdio" }.to_string(),
            "-device".to_string(),
            format!("isa-debug-exit,iobase={:#x},iosize=0x04", qemu::EXIT_PORT),
            "-netdev".to_string(),
            "user,id=net0,restrict=on".to_string(),
            "-device".to_string(),
            "e1000e,netdev=net0,romfile=".to_string(),
        ]);
        // Sans `-no-reboot`, une réinitialisation relance la machine au
        // lieu d'arrêter QEMU (scénarios à deux démarrages enchaînés).
        if !self.reboots {
            args.push("-no-reboot".to_string());
        }
        if !self.vga {
            args.extend(["-vga", "none"].map(String::from));
        } else if let Some(mib) = self.vga_memory_mib {
            // La carte par défaut retirée et la même posée à la main : un
            // `-global VGA.…` suffit à QEMU pour ne plus créer la sienne.
            args.extend(["-vga", "none", "-device"].map(String::from));
            args.push(format!("VGA,vgamem_mb={mib}"));
        }
        if self.vga && self.second_display {
            args.extend(["-device", "bochs-display"].map(String::from));
        }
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
    fn the_memory_is_256_mib_unless_asked_otherwise() {
        let memory = |c: QemuCommand| {
            let args = c.args();
            let at = args.iter().position(|a| a == "-m").unwrap();
            args[at + 1].clone()
        };
        assert_eq!(memory(cmd()), "256M");
        assert_eq!(memory(cmd().memory_mib(8192)), "8192M");
    }

    #[test]
    fn cpu_flags_follow_la57_off_with_and_without_kvm() {
        let cpu = |c: QemuCommand| {
            let args = c.args();
            let at = args.iter().position(|a| a == "-cpu").unwrap();
            args[at + 1].clone()
        };
        assert_eq!(cpu(cmd()), "max,la57=off");
        assert_eq!(
            cpu(cmd().cpu_flags(&["x2apic=off"])),
            "max,la57=off,x2apic=off"
        );
        assert_eq!(
            cpu(cmd().kvm(true).cpu_flags(&["x2apic=off"])),
            "host,la57=off,x2apic=off"
        );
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
            "-netdev user,id=net0,restrict=on -device e1000e,netdev=net0,romfile=",
        ] {
            assert!(a.contains(needle), "{needle} absent de {a}");
        }
        assert!(!a.contains("kvm"));
        // Pas de « -nic none » : sans moteur réseau, QEMU (11.1, KVM) gèle
        // parfois au démarrage du micrologiciel (voir `args`). Une seule
        // carte : la carte par défaut n'est pas ajoutée en plus.
        assert!(!a.contains("-nic"), "{a}");
    }

    #[test]
    fn without_vga_there_is_no_display_card() {
        let joined = |c: QemuCommand| c.args().join(" ");
        assert!(joined(cmd().vga(false)).contains("-vga none"));
        assert!(!joined(cmd()).contains("-vga"));
    }

    #[test]
    fn the_video_memory_is_set_only_when_asked_and_only_with_a_card() {
        let joined = |cmd: QemuCommand| cmd.args().join(" ");
        assert!(!joined(cmd()).contains("vgamem_mb"));
        assert!(
            joined(cmd().vga_memory_mib(Some(8))).contains("-vga none -device VGA,vgamem_mb=8")
        );
        assert!(!joined(cmd().vga(false).vga_memory_mib(Some(8))).contains("vgamem_mb"));
        // Seconde carte : après la VGA, jamais sans elle.
        assert!(!joined(cmd()).contains("bochs-display"));
        assert!(
            joined(cmd().vga_memory_mib(Some(8)).second_display(true))
                .contains("-device VGA,vgamem_mb=8 -device bochs-display")
        );
        assert!(!joined(cmd().vga(false).second_display(true)).contains("bochs-display"));
        assert!(joined(cmd().kvm(true)).contains("-accel kvm,kernel-irqchip=split"));
        assert!(
            joined(cmd().machine_flags(&["smbios-entry-point-type=64"]))
                .contains("-machine q35,smbios-entry-point-type=64 ")
        );
        assert!(joined(cmd()).contains("-machine q35 "));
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
    fn galet_no_kvm_forces_tcg() {
        assert_eq!(tcg_forced(None), Ok(false));
        assert_eq!(tcg_forced(Some("0")), Ok(false));
        assert_eq!(tcg_forced(Some("")), Ok(false));
        assert_eq!(tcg_forced(Some("1")), Ok(true));
        assert!(use_kvm(false, true));
        assert!(!use_kvm(false, false));
        assert!(!use_kvm(true, true));
        assert!(!use_kvm(true, false));
    }

    #[test]
    fn galet_no_kvm_rejects_other_values() {
        for value in ["yes", "2", " 1"] {
            let err = tcg_forced(Some(value)).unwrap_err();
            assert!(err.contains("GALET_NO_KVM") && err.contains(value), "{err}");
        }
    }
}
