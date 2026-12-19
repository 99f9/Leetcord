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
                // SSE/AVX loads/stores, multi-byte NOP (0F 1F), endbr64 (F3 0F 1E FA),
                // movaps/movups/movdqa/movdqu/movd/movq/xorps/pxor, cmovcc, setcc, imul, movzx/movsx
                0x10..=0x17
                | 0x1E
                | 0x1F
                | 0x28..=0x2F
                | 0x40..=0x4F
                | 0x57
                | 0x6E
                | 0x6F
                | 0x7E
                | 0x7F
                | 0x90..=0x9F
                | 0xAF
                | 0xB6
                | 0xB7
                | 0xBE
                | 0xBF
                | 0xD6
                | 0xEF => modrm_len(p, i),
                // jcc rel32
                0x80..=0x8F => Some(i + 4),
                _ => None,
            }
        }
        // cmp/test al, imm8
        0x3C | 0xA8 => Some(i + 1),
        // cmp/test eax, imm32
        0x3D | 0xA9 => Some(i + 4),
        // ALU r/m8, imm8; ALU r/m, imm8; shift r/m, imm8
        0x80 | 0x83 | 0xC0 | 0xC1 => modrm_len(p, i).map(|n| n + 1),
        // ALU r/m, imm32 (e.g. sub rsp, 0x8f8)
        0x81 => modrm_len(p, i).map(|n| n + 4),
        // shift r/m, 1 / cl
        0xD0..=0xD3 => modrm_len(p, i),
        // Group 3 byte (test r/m8, imm8 when /0 or /1; not/neg/mul/div otherwise)
        0xF6 => {
            let reg = (*p.add(i) >> 3) & 7;
            modrm_len(p, i).map(|n| if reg <= 1 { n + 1 } else { n })
        }
        // Group 3 word/dword/qword (test r/m, imm32 when /0 or /1; not/neg/mul/div otherwise)
        0xF7 => {
            let reg = (*p.add(i) >> 3) & 7;
            modrm_len(p, i).map(|n| if reg <= 1 { n + 4 } else { n })
        }
        // Group 5: inc/dec/push r/m (exclude indirect call/jmp /2../5)
        0xFF => {
            let reg = (*p.add(i) >> 3) & 7;
            if matches!(reg, 0 | 1 | 6) {
                modrm_len(p, i)
            } else {
                None
            }
        }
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
        // call rel32 (relocated cleanly via RIP-indirect call in trampoline)
        0xE8 => Some(i + 4),
        // jmp rel32 (cannot safely copy raw without relocation)
        0xE9 => None,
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

/// Dry-run check that at least 14 prologue bytes of `code` can be decoded and safely relocated
/// into a trampoline (used by the Auto-Offset Finder and tests without touching page protection).
pub fn can_hook_slice(code: &[u8]) -> bool {
    if code.len() < 14 {
        return false;
    }
    let mut stolen = 0usize;
    while stolen < 14 {
        let rem = code.len() - stolen;
        if rem == 0 {
            return false;
        }
        let Some(len) = (unsafe { insn_len(code.as_ptr().add(stolen)) }) else {
            return false;
        };
        if len == 0 || stolen + len > code.len() {
            return false;
        }
        let s = &code[stolen..stolen + len];
        // Check for RIP-relative instructions that we cannot relocate
        if is_unrelocatable_rip_insn(s) {
            return false;
        }
        stolen += len;
    }
    true
}

fn is_relocatable_rip_lea(s: &[u8]) -> bool {
    s.len() == 7 && (s[0] == 0x48 || s[0] == 0x4C) && s[1] == 0x8D && (s[2] & 0xC7) == 0x05
}

fn is_relocatable_rip_mov64(s: &[u8]) -> bool {
    s.len() == 7 && (s[0] == 0x48 || s[0] == 0x4C) && s[1] == 0x8B && (s[2] & 0xC7) == 0x05
}

fn is_relocatable_call_rel32(s: &[u8]) -> bool {
    s.len() == 5 && s[0] == 0xE8
}

fn is_unrelocatable_rip_insn(s: &[u8]) -> bool {
    if is_relocatable_rip_lea(s)
        || is_relocatable_rip_mov64(s)
        || is_relocatable_call_rel32(s)
    {
        return false;
    }
    // Skip legacy prefixes and optional REX to check for RIP-relative ModR/M (`mod=00, rm=101`)
    let mut i = 0usize;
    while i < s.len() && matches!(s[i], 0x66 | 0x67 | 0xF0 | 0xF2 | 0xF3 | 0x2E | 0x3E) {
        i += 1;
    }
    if i < s.len() && (s[i] & 0xF0) == 0x40 {
        i += 1;
    }
    if i >= s.len() {
        return false;
    }
    let op = s[i];
    if op == 0x0F {
        // jcc rel32 (`0F 80..8F`) or 2-byte ModRM with RIP-rel
        if i + 1 < s.len() && matches!(s[i + 1], 0x80..=0x8F) {
            return true;
        }
        return i + 2 < s.len() && (s[i + 2] & 0xC7) == 0x05;
    }
    if matches!(
        op,
        0x00..=0x03
            | 0x08..=0x0B
            | 0x20..=0x23
            | 0x28..=0x2B
            | 0x30..=0x33
            | 0x38..=0x3B
            | 0x63
            | 0x80
            | 0x81
            | 0x83..=0x8B
            | 0x8D
            | 0xC0
            | 0xC1
            | 0xC6
            | 0xC7
            | 0xD0..=0xD3
            | 0xF6
            | 0xF7
            | 0xFF
    ) {
        return i + 1 < s.len() && (s[i + 1] & 0xC7) == 0x05;
    }
    false
}

/// Install a 14-byte absolute jump (`FF 25 00 00 00 00 <detour_addr64>`) at `target`,
/// returning a callable trampoline executing the stolen instructions (relocating RIP-relative
/// `LEA reg, [rip + disp32]` and `MOV reg, [rip + disp32]`).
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
    let mut data_tail = 128usize;

    for (off, len) in insns {
        let src = target_ptr.add(off);
        let slice = std::slice::from_raw_parts(src, len);
        // Relocate RIP-relative LEA: `48/4C 8D <modrm=(reg<<3)|5> <disp32>` -> `movabs reg, abs_addr`
        if is_relocatable_rip_lea(slice) {
            let b0 = slice[0];
            let reg = (slice[2] >> 3) & 7;
            let disp = ptr::read_unaligned(src.add(3) as *const i32);
            let rip_next = (target + off + 7) as i64;
            let abs_addr = rip_next.wrapping_add(disp as i64) as u64;
            let mov_rex = if b0 == 0x4C { 0x49u8 } else { 0x48u8 };
            *tp.add(out) = mov_rex;
            *tp.add(out + 1) = 0xB8 + reg;
            ptr::write_unaligned(tp.add(out + 2) as *mut u64, abs_addr);
            out += 10;
        } else if is_relocatable_rip_mov64(slice) {
            // Relocate RIP-relative MOV: `48/4C 8B <modrm=(reg<<3)|5> <disp32>`
            // -> `movabs reg, abs_addr; mov reg, [reg]`
            let b0 = slice[0];
            let reg = (slice[2] >> 3) & 7;
            let disp = ptr::read_unaligned(src.add(3) as *const i32);
            let rip_next = (target + off + 7) as i64;
            let abs_addr = rip_next.wrapping_add(disp as i64) as u64;
            let hi = b0 == 0x4C;
            *tp.add(out) = if hi { 0x49 } else { 0x48 };
            *tp.add(out + 1) = 0xB8 + reg;
            ptr::write_unaligned(tp.add(out + 2) as *mut u64, abs_addr);
            out += 10;
            // `mov reg, [reg]` (REX.W | REX.R | REX.B when r8..r15)
            *tp.add(out) = if hi { 0x4D } else { 0x48 };
            *tp.add(out + 1) = 0x8B;
            if reg == 4 {
                // rsp/r12 requires SIB byte `0x24`
                *tp.add(out + 2) = (reg << 3) | 4;
                *tp.add(out + 3) = 0x24;
                out += 4;
            } else if reg == 5 {
                // rbp/r13 requires mod=01 + disp8=0
                *tp.add(out + 2) = 0x40 | (reg << 3) | 5;
                *tp.add(out + 3) = 0x00;
                out += 4;
            } else {
                *tp.add(out + 2) = (reg << 3) | reg;
                out += 3;
            }
        } else if is_relocatable_call_rel32(slice) {
            // Relocate `E8 <rel32>` (e.g. `call __chkstk`) -> `FF 15 <disp32>` pointing to an
            // embedded 8-byte absolute target slot at the tail of the trampoline (preserves all
            // registers and flags identically).
            if data_tail < out + 6 + 14 + 8 {
                return Err(format!("trampoline overflow relocating call at 0x{:x}", target + off));
            }
            let rel = ptr::read_unaligned(src.add(1) as *const i32);
            let abs_target = ((target + off + 5) as i64).wrapping_add(rel as i64) as u64;
            data_tail -= 8;
            ptr::write_unaligned(tp.add(data_tail) as *mut u64, abs_target);
            let disp = (data_tail as i32) - ((out + 6) as i32);
            *tp.add(out) = 0xFF;
            *tp.add(out + 1) = 0x15;
            ptr::write_unaligned(tp.add(out + 2) as *mut i32, disp);
            out += 6;
        } else {
            if is_unrelocatable_rip_insn(slice) {
                return Err(format!("unrelocatable RIP-relative instruction at 0x{:x}", target + off));
            }
            ptr::copy_nonoverlapping(src, tp.add(out), len);
            out += len;
        }
    }

    if out + 14 > data_tail {
        return Err(format!("trampoline overflow at 0x{target:x}"));
    }

    // Jump back to target + stolen
    let resume = (target + stolen) as u64;
    *tp.add(out) = 0xFF;
    *tp.add(out + 1) = 0x25;
    ptr::write_unaligned(tp.add(out + 2) as *mut u32, 0);
    ptr::write_unaligned(tp.add(out + 6) as *mut u64, resume);
    FlushInstructionCache(GetCurrentProcess(), tramp, 128);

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_swisstable_movdqa_prologue() {
        // Exact prologue of `v2_section_contains_key` on Phoenix 2.0.102020/102028/101989
        let prologue: [u8; 24] = [
            0x41, 0x57, // push r15
            0x41, 0x56, // push r14
            0x41, 0x54, // push r12
            0x56, // push rsi
            0x57, // push rdi
            0x53, // push rbx
            0x48, 0x83, 0xEC, 0x58, // sub rsp, 0x58
            0x66, 0x44, 0x0F, 0x7F, 0x44, 0x24, 0x40, // movdqa [rsp+0x40], xmm8
            0x66, 0x0F, 0x7F, 0x7C,
        ];
        assert!(can_hook_slice(&prologue));
    }

    #[test]
    fn allows_relocatable_rip_mov_and_lea_and_rejects_rip_store() {
        let ok_mov: [u8; 16] = [
            0x48, 0x83, 0xEC, 0x28, // sub rsp, 0x28
            0x48, 0x8B, 0x05, 0x11, 0x22, 0x33, 0x00, // mov rax, [rip+...]
            0x48, 0x85, 0xC0, // test rax, rax
            0x90, 0x90,
        ];
        assert!(can_hook_slice(&ok_mov));

        let bad_rip_store: [u8; 16] = [
            0x48, 0x83, 0xEC, 0x28, // sub rsp, 0x28
            0x48, 0x89, 0x05, 0x11, 0x22, 0x33, 0x00, // mov [rip+...], rax
            0x48, 0x85, 0xC0, 0x90, 0x90,
        ];
        assert!(!can_hook_slice(&bad_rip_store));
    }

    #[test]
    fn decodes_endbr64_multibyte_nop_and_alu_imm8() {
        let code: [u8; 20] = [
            0xF3, 0x0F, 0x1E, 0xFA, // endbr64
            0x0F, 0x1F, 0x44, 0x00, 0x00, // nop dword ptr [rax+rax+0]
            0x80, 0xE1, 0x1C, // and cl, 0x1c
            0x80, 0xF9, 0x04, // cmp cl, 4
            0x90, 0x90, 0x90, 0x90, 0x90,
        ];
        assert!(can_hook_slice(&code));
    }
}
