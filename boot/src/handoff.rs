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

/// Coupe les interruptions, active `EFER.NXE` et `CR0.WP`, charge `root`
/// dans `CR3`, place `rsp = KERNEL_STACK_TOP` puis une adresse de retour
/// nulle (`rsp % 16 == 8`, comme après un `call`), `rdi = boot_info` et
/// saute à `entry`.
///
/// # Safety
///
/// `root` doit projeter `entry` (exécutable), la pile du noyau sous
/// `KERNEL_STACK_TOP`, le `BootInfo` à `boot_info`, et le code du chargeur
/// à l'identique ; les services de démarrage doivent être quittés.
pub unsafe fn enter_kernel(root: PhysAddr, entry: u64, boot_info: u64) -> ! {
    // SAFETY: garanti par l'appelant (voir `# Safety`). Le bloc ne revient
    // jamais : écraser `rax`, `rcx` et `rdx` est sans conséquence.
    unsafe {
        asm!(
            "cli",
            // EFER.NXE (bit 11) : sinon le bit NX des entrées est réservé.
            "mov ecx, 0xC0000080",
            "rdmsr",
            "or eax, 1 << 11",
            "wrmsr",
            // CR0.WP (bit 16) : les pages en lecture seule le sont aussi au niveau 0.
            "mov rax, cr0",
            "or rax, 1 << 16",
            "mov cr0, rax",
            "mov cr3, r8",
            "mov rsp, r9",
            "push 0",
            "jmp r10",
            // Registres imposés : aucune entrée dans `rax`, `rcx` ou `rdx`.
            in("r8") root.as_u64(),
            in("r9") KERNEL_STACK_TOP,
            in("r10") entry,
            in("rdi") boot_info,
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
