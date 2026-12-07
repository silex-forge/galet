//! Registres de contrôle et passage de relais au noyau.

use core::arch::asm;

use silex_boot_info::KERNEL_STACK_TOP;
use silex_paging::PhysAddr;

/// Bits 12..=51 de `CR3` : adresse physique de la table racine.
const CR3_ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;

/// Table racine active (celle du firmware tant que le noyau n'est pas lancé).
pub fn current_root() -> PhysAddr {
    let cr3: u64;
    // SAFETY: lecture de `CR3`, sans effet de bord, permise au niveau 0 où
    // s'exécute une application UEFI.
    unsafe { asm!("mov {}, cr3", out(reg) cr3, options(nomem, nostack, preserves_flags)) };
    PhysAddr::new(cr3 & CR3_ADDR_MASK)
}

/// Valeur courante de `CR4`.
pub fn read_cr4() -> u64 {
    let cr4: u64;
    // SAFETY: lecture de `CR4`, sans effet de bord, permise au niveau 0 où
    // s'exécute une application UEFI.
    unsafe { asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack, preserves_flags)) };
    cr4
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
