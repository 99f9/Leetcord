//! Minimal x86_64 inline detour engine with RIP-relative LEA relocation.
//! Zero external dependencies.

#![allow(dead_code)]

use std::ffi::c_void;
use std::ptr;

const PAGE_EXECUTE_READWRITE: u32 = 0x40;
const MEM_COMMIT: u32 = 0x1000;
const MEM_RESERVE: u32 = 0x2000;

#[link(name = "kernel32")]
extern "system" {
    fn VirtualProtect(addr: *mut c_void, size: usize, new_prot: u32, old_prot: *mut u32) -> i32;
    fn VirtualAlloc(addr: *mut c_void, size: usize, alloc_type: u32, prot: u32) -> *mut c_void;
    fn FlushInstructionCache(h_proc: isize, base: *const c_void, size: usize) -> i32;
    fn GetCurrentProcess() -> isize;
}

pub struct HookResult {
    pub trampoline: usize,
    pub stolen_len: usize,
}

/// Decode the length of a single x86_64 instruction (subset covering MSVC/LLVM Rust prologues).
pub unsafe fn insn_len(p: *const u8) -> Option<usize> {
    let mut i = 0usize;

    // Legacy prefixes
    while matches!(*p.add(i), 0x66 | 0x67 | 0xF0 | 0xF2 | 0xF3 | 0x2E | 0x3E) {
        i += 1;
        if i > 4 {
            return None;
        }
    }

    // Optional REX prefix
    let mut rex = 0u8;
    if (*p.add(i) & 0xF0) == 0x40 {
        rex = *p.add(i);
        i += 1;
    }
    let rex_w = (rex & 0x08) != 0;

    let op = *p.add(i);
    i += 1;

    match op {
        // push/pop reg, nop, ret
        0x50..=0x5F | 0x90 | 0xC3 => Some(i),
        // push imm8
        0x6A => Some(i + 1),
        // push imm32
        0x68 => Some(i + 4),
        // mov reg, imm32 / movabs reg, imm64
        0xB8..=0xBF => Some(i + if rex_w { 8 } else { 4 }),
        // mov r8, imm8
        0xB0..=0xB7 => Some(i + 1),
        // Two-byte opcode 0F xx
        0x0F => {
            let op2 = *p.add(i);
            i += 1;
            match op2 {
                // movzx / movsx / movups / movaps / movdqa / imul / cmovcc
                0x10 | 0x11 | 0x28 | 0x29 | 0x40..=0x4F | 0xAF | 0xB6 | 0xB7 | 0xBE | 0xBF => {
                    modrm_len(p, i)
                }
                // jcc rel32
                0x80..=0x8F => Some(i + 4),
                _ => None,
            }
        }
        // ALU r/m, imm8 (e.g. sub rsp, 0x28; add rcx, 8)
        0x83 => modrm_len(p, i).map(|n| n + 1),
        // ALU r/m, imm32 (e.g. sub rsp, 0x8f8)
        0x81 => modrm_len(p, i).map(|n| n + 4),
        // mov r/m, imm32 (e.g. mov qword ptr [rbp], -2)
        0xC7 => modrm_len(p, i).map(|n| n + 4),
        // mov r/m8, imm8
        0xC6 => modrm_len(p, i).map(|n| n + 1),
        // mov / lea / add / sub / xor / cmp / test / and / or with ModR/M
        0x00..=0x03
        | 0x08..=0x0B
        | 0x20..=0x23
        | 0x28..=0x2B
        | 0x30..=0x33
        | 0x38..=0x3B
        | 0x63
        | 0x84..=0x8B
        | 0x8D => modrm_len(p, i),
        // call/jmp rel32 (cannot safely copy raw without relocation)
        0xE8 | 0xE9 => None,
        _ => None,
    }
}

unsafe fn modrm_len(p: *const u8, mut i: usize) -> Option<usize> {
    let modrm = *p.add(i);
    i += 1;
    let md = modrm >> 6;
    let rm = modrm & 7;

    if md != 3 && rm == 4 {
        // SIB byte
        let sib = *p.add(i);
        i += 1;
        let base = sib & 7;
        if md == 0 && base == 5 {
            i += 4;
        }
    }

    match md {
        0 => {
            if rm == 5 {
                i += 4; // RIP-relative disp32
            }
        }
        1 => i += 1,
        2 => i += 4,
        _ => {}
    }

    Some(i)
}

/// Install a 14-byte absolute jump (`FF 25 00 00 00 00 <detour_addr64>`) at `target`,
/// returning a callable trampoline executing the stolen instructions (with RIP-relative
/// `LEA reg, [rip + disp32]` relocated to `movabs reg, target_va`).
pub unsafe fn install_hook(target: usize, detour: usize) -> Result<HookResult, String> {
    let target_ptr = target as *mut u8;
    let mut stolen = 0usize;
    let mut insns: Vec<(usize, usize)> = Vec::new();

    while stolen < 14 {
        let len = insn_len(target_ptr.add(stolen)).ok_or_else(|| {
            format!(
                "unsupported opcode 0x{:02x} at +{stolen} of 0x{target:x}",
                *target_ptr.add(stolen)
            )
        })?;
        insns.push((stolen, len));
        stolen += len;
    }

    let tramp = VirtualAlloc(ptr::null_mut(), 128, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE);
    if tramp.is_null() {
        return Err("VirtualAlloc failed for trampoline".into());
    }
    let tp = tramp as *mut u8;
    let mut out = 0usize;

    for (off, len) in insns {
        let src = target_ptr.add(off);
        let b0 = *src;
        // Relocate RIP-relative LEA: `48/4C 8D <modrm=(reg<<3)|5> <disp32>` (7 bytes)
        if len == 7 && (b0 == 0x48 || b0 == 0x4C) && *src.add(1) == 0x8D && (*src.add(2) & 0xC7) == 0x05 {
            let modrm = *src.add(2);
            let reg = (modrm >> 3) & 7;
            let disp = ptr::read_unaligned(src.add(3) as *const i32);
            let rip_next = (target + off + 7) as i64;
            let abs_addr = rip_next.wrapping_add(disp as i64) as u64;
            let mov_rex = if b0 == 0x4C { 0x49u8 } else { 0x48u8 };
            *tp.add(out) = mov_rex;
            *tp.add(out + 1) = 0xB8 + reg;
            ptr::write_unaligned(tp.add(out + 2) as *mut u64, abs_addr);
            out += 10;
        } else {
            // Guard against other unhandled RIP-relative instructions
            let has_rip = if (b0 & 0xF0) == 0x40 && len >= 6 {
                let op = *src.add(1);
                matches!(op, 0x8B | 0x89 | 0x8D | 0x39 | 0x3B) && (*src.add(2) & 0xC7) == 0x05
            } else {
                false
            };
            if has_rip {
                return Err(format!("unrelocatable RIP-relative instruction at 0x{:x}", target + off));
            }
            ptr::copy_nonoverlapping(src, tp.add(out), len);
            out += len;
        }
    }

    // Jump back to target + stolen
    let resume = (target + stolen) as u64;
    *tp.add(out) = 0xFF;
    *tp.add(out + 1) = 0x25;
    ptr::write_unaligned(tp.add(out + 2) as *mut u32, 0);
    ptr::write_unaligned(tp.add(out + 6) as *mut u64, resume);
    out += 14;
    FlushInstructionCache(GetCurrentProcess(), tramp, out);

    // Patch target prologue with 14-byte jump to detour + NOP sled
    let mut old_prot = 0u32;
    if VirtualProtect(target_ptr as *mut c_void, stolen, PAGE_EXECUTE_READWRITE, &mut old_prot) == 0 {
        return Err(format!("VirtualProtect failed at 0x{target:x}"));
    }
    *target_ptr = 0xFF;
    *target_ptr.add(1) = 0x25;
    ptr::write_unaligned(target_ptr.add(2) as *mut u32, 0);
    ptr::write_unaligned(target_ptr.add(6) as *mut u64, detour as u64);
    for k in 14..stolen {
        *target_ptr.add(k) = 0x90;
    }
    let mut dummy = 0u32;
    VirtualProtect(target_ptr as *mut c_void, stolen, old_prot, &mut dummy);
    FlushInstructionCache(GetCurrentProcess(), target_ptr as *const c_void, stolen);

    Ok(HookResult {
        trampoline: tramp as usize,
        stolen_len: stolen,
    })
}
