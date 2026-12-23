//! Registres de contrôle et passage de relais au noyau.

use core::arch::asm;

use core::arch::x86_64::{__cpuid, __cpuid_count};
use core::time::Duration;

use basalte_boot_info::KERNEL_STACK_TOP;
use basalte_paging::{
    CPUID_EXTENDED_FEATURES, CPUID_NX, PhysAddr, root_from_cr3, supports_no_execute,
};
use basalte_tsc::{STALL_SAMPLES, STALL_US, tsc_hz_from_stall, tsc_hz_with_cpuid};

/// Compteur d'horodatage, lu après que les instructions précédentes sont
/// terminées (`lfence`, SDM vol. 2B, `RDTSC`).
pub fn read_tsc() -> u64 {
    let (low, high): (u32, u32);
    // SAFETY: `lfence` et `rdtsc` ne lisent ni n'écrivent la mémoire ni la
    // pile et ne changent pas les drapeaux ; `rdtsc` est permis au niveau 0
    // quel que soit `CR4.TSD`. Seuls `eax` et `edx` sont écrits.
    unsafe {
        asm!("lfence", "rdtsc", out("eax") low, out("edx") high, options(nomem, nostack, preserves_flags));
    }
    u64::from(high) << 32 | u64::from(low)
}

/// Fréquence du TSC donnée par `CPUID` (feuille 0x15), à transmettre au
/// noyau (`BootInfo::cpuid_tsc_hz`) ; 0 si `CPUID` ne la donne pas.
pub fn cpuid_tsc_hz() -> u64 {
    let cpuid = |leaf| {
        let r = __cpuid_count(leaf, 0);
        [r.eax, r.ebx, r.ecx, r.edx]
    };
    tsc_hz_with_cpuid(cpuid).unwrap_or(0)
}

/// Fréquence du TSC mesurée, à transmettre au noyau (`BootInfo::tsc_hz`),
/// toujours, même quand `CPUID` la donne (le noyau compare les deux) :
/// [`STALL_SAMPLES`] appels au service `Stall` de [`STALL_US`] µs, dont le
/// plus court est retenu ; 0 si la mesure échoue.
pub fn measured_tsc_hz() -> u64 {
    let mut deltas = [0; STALL_SAMPLES];
    for delta in &mut deltas {
        let start = read_tsc();
        uefi::boot::stall(Duration::from_micros(STALL_US));
        *delta = read_tsc().saturating_sub(start);
    }
    tsc_hz_from_stall(&deltas, STALL_US).unwrap_or(0)
}

/// Table racine active (celle du firmware tant que le noyau n'est pas lancé).
pub fn current_root() -> PhysAddr {
    let cr3: u64;
    // SAFETY: lecture de `CR3`, sans effet de bord, permise au niveau 0 où
    // s'exécute une application UEFI.
    unsafe { asm!("mov {}, cr3", out(reg) cr3, options(nomem, nostack, preserves_flags)) };
    root_from_cr3(cr3)
}

/// Valeur courante de `CR4`.
pub fn read_cr4() -> u64 {
    let cr4: u64;
    // SAFETY: lecture de `CR4`, sans effet de bord, permise au niveau 0 où
    // s'exécute une application UEFI.
    unsafe { asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack, preserves_flags)) };
    cr4
}

/// Vrai si le processeur offre le bit NX, que `enter_kernel` active
/// (`EFER.NXE`) : sans lui, l'écriture de `EFER` fauterait après la sortie
/// des services de démarrage, arrêt silencieux. Avec la fonctionnalité
/// `selftest-no-nx`, le bit `CPUID_NX` est retiré de l'`EDX` lu : seule
/// cette entrée change, la décision et le refus restent ceux de toute
/// exécution (scénario `no-nx` ; le processeur de QEMU offre toujours NX).
pub fn cpu_supports_no_execute() -> bool {
    let max_extended_leaf = __cpuid(0x8000_0000).eax;
    let edx = if max_extended_leaf >= CPUID_EXTENDED_FEATURES {
        __cpuid(CPUID_EXTENDED_FEATURES).edx
    } else {
        0
    };
    let edx = if cfg!(feature = "selftest-no-nx") {
        edx & !CPUID_NX
    } else {
        edx
    };
    supports_no_execute(max_extended_leaf, edx)
}

/// Largeur des adresses physiques du processeur, en bits (`CPUID`
/// 0x8000_0008) ; 36 si la feuille manque.
pub fn physical_address_bits() -> u32 {
    if __cpuid(0x8000_0000).eax >= 0x8000_0008 {
        __cpuid(0x8000_0008).eax & 0xFF
    } else {
        36
    }
}

/// État du processeur laissé par le micrologiciel, pour la ligne
/// `boot: cpu:` d'un démarrage de diagnostic : `CR0`, `CR4`, `EFER`,
/// `IA32_APIC_BASE`, `IA32_PAT` et `IA32_MTRR_DEF_TYPE`. Un registre que
/// `CPUID.01h:EDX` ne déclare pas (APIC bit 9, MTRR bit 12, PAT bit 16)
/// n'est pas lu, et vaut 0 : `rdmsr` y lèverait `#GP(0)`. Tout processeur
/// x86_64 réel les porte ; seule une machine virtuelle dépouillée peut ne
/// pas les déclarer.
pub fn cpu_state() -> [u64; 6] {
    let (cr0, cr4): (u64, u64);
    // SAFETY: lecture de `CR0` et `CR4`, sans effet de bord, au niveau 0.
    unsafe {
        asm!("mov {}, cr0", out(reg) cr0, options(nomem, nostack, preserves_flags));
        asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack, preserves_flags));
    }
    let features = __cpuid(1).edx;
    let msr = |index: u32, present: bool| {
        if !present {
            return 0;
        }
        let (low, high): (u32, u32);
        // SAFETY: lecture d'un registre présent, au niveau 0, sans effet de
        // bord : `EFER` existe en mode long (où tourne le chargeur), les
        // trois autres sont déclarés par `CPUID.01h:EDX` (`present`).
        unsafe {
            asm!("rdmsr", in("ecx") index, out("eax") low, out("edx") high, options(nomem, nostack, preserves_flags));
        }
        u64::from(high) << 32 | u64::from(low)
    };
    let has = |bit: u32| features & (1 << bit) != 0;
    [
        cr0,
        cr4,
        msr(0xC000_0080, true),
        msr(0x1B, has(9)),
        msr(0x277, has(16)),
        msr(0x2FF, has(12)),
    ]
}

/// Pavé que [`enter_kernel`] peint une fois les tables du noyau chargées,
/// par la fenêtre du tampon d'image qu'elles portent : adresse virtuelle
/// du premier pixel, côté en pixels, octets d'une ligne à la suivante,
/// valeur du pixel.
#[derive(Clone, Copy)]
pub struct KernelMark {
    pub first: u64,
    pub side: u64,
    pub pitch: u64,
    pub pixel: u32,
}

/// Coupe les interruptions, active `EFER.NXE` et `CR0.WP`, charge `root`
/// dans `CR3` (TLB entier vidé, traductions globales comprises), peint
/// `mark` (s'il y en a un) par les tables du noyau, place
/// `rsp = KERNEL_STACK_TOP` puis une adresse de retour nulle
/// (`rsp % 16 == 8`, comme après un `call`), `rbp = 0`, `rdi = boot_info`
/// et saute à `entry`. Avec la fonctionnalité `selftest-marks-halt`, s'arrête au lieu
/// de sauter : l'écran garde les jalons du chargeur (scénario
/// `handoff-marks`).
///
/// # Safety
///
/// `root` doit projeter `entry` (exécutable), la pile du noyau sous
/// `KERNEL_STACK_TOP`, le `BootInfo` à `boot_info`, le code du chargeur
/// à l'identique et, inscriptibles, les `side` lignes de `side` pixels de
/// `mark` ; les services de démarrage doivent être quittés.
pub unsafe fn enter_kernel(
    root: PhysAddr,
    entry: u64,
    boot_info: u64,
    mark: Option<KernelMark>,
) -> ! {
    let mark = mark.unwrap_or(KernelMark {
        first: 0,
        side: 0,
        pitch: 0,
        pixel: 0,
    });
    // SAFETY: garanti par l'appelant (voir `# Safety`). Le bloc ne revient
    // jamais : écraser `rax`, `rcx`, `rdx`, `rdi` et `rbp` est sans
    // conséquence. Le code qui s'exécute entre les deux écritures de `CR4`
    // est projeté à l'identique par les deux tables (racine du
    // micrologiciel, puis `root`, dont la moitié basse en est la copie).
    unsafe {
        asm!(
            "cli",
            "cld",
            // EFER.NXE (bit 11) : sinon le bit NX des entrées est réservé.
            "mov ecx, 0xC0000080",
            "rdmsr",
            "or eax, 1 << 11",
            "wrmsr",
            // CR0.WP (bit 16) : les pages en lecture seule le sont aussi au niveau 0.
            "mov rax, cr0",
            "or rax, 1 << 16",
            "mov cr0, rax",
            // CR4.PGE (bit 7) effacé le temps de charger CR3 : `mov cr3` ne
            // retire pas du TLB les traductions globales qu'un micrologiciel
            // aurait posées ; effacer PGE les retire toutes (SDM vol. 3A,
            // 4.10.4.1), puis la valeur du micrologiciel revient.
            "mov rax, cr4",
            "mov rcx, rax",
            "btr rax, 7",
            "mov cr4, rax",
            "mov cr3, r8",
            "mov cr4, rcx",
            // Jalon : `r12` lignes de `r12` pixels `r14d` à partir de `r11`,
            // `r13` octets d'une ligne à la suivante ; rien si `r12` est nul.
            "mov rdx, r12",
            "test rdx, rdx",
            "jz 3f",
            "mov eax, r14d",
            "2:",
            "mov rdi, r11",
            "mov rcx, r12",
            "rep stosd",
            "add r11, r13",
            "dec rdx",
            "jnz 2b",
            "3:",
            "test r15, r15",
            "jz 5f",
            "4:",
            "hlt",
            "jmp 4b",
            "5:",
            "mov rdi, rsi",
            "mov rsp, r9",
            "push 0",
            // Aucun cadre appelant : un parcours de pile par `rbp` dans le
            // noyau s'arrête là, au lieu de lire la pile du micrologiciel.
            "xor ebp, ebp",
            "jmp r10",
            // Registres imposés : aucune entrée dans `rax`, `rcx`, `rdx` ou `rdi`.
            in("r8") root.as_u64(),
            in("r9") KERNEL_STACK_TOP,
            in("r10") entry,
            in("r11") mark.first,
            in("r12") mark.side,
            in("r13") mark.pitch,
            in("r14") u64::from(mark.pixel),
            in("r15") u64::from(cfg!(feature = "selftest-marks-halt")),
            in("rsi") boot_info,
            options(noreturn),
        )
    }
}

/// Arrête définitivement le processeur.
pub fn halt() -> ! {
    loop {
        // SAFETY: `cli; hlt` ne touche ni la mémoire ni la pile.
        unsafe { asm!("cli", "hlt", options(nomem, nostack)) };
    }
}

/// Écrit `bytes` sur COM1 par ses ports, sans le micrologiciel : trace des
/// constructions de test après la sortie des services de démarrage (le
/// micrologiciel a déjà réglé le port). Attente bornée par octet.
#[cfg(feature = "test-build")]
pub fn com1_write(bytes: &[u8]) {
    for &byte in bytes {
        for _ in 0..100_000 {
            let status: u8;
            // SAFETY: lecture du registre d'état de ligne de COM1 (0x3FD),
            // sans effet sur la mémoire ni la pile.
            unsafe {
                asm!("in al, dx", in("dx") 0x3FDu16, out("al") status, options(nomem, nostack))
            };
            if status & 0x20 != 0 {
                break;
            }
        }
        // SAFETY: écriture d'un octet dans le registre d'émission de COM1
        // (0x3F8), sans effet sur la mémoire ni la pile.
        unsafe { asm!("out dx, al", in("dx") 0x3F8u16, in("al") byte, options(nomem, nostack)) };
    }
}
