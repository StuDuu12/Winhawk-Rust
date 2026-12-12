//! `InternalWh_Disasm` implementation using `iced-x86` (Intel syntax).

use crate::abi::WH_DISASM_RESULT;
use iced_x86::{Decoder, DecoderOptions, Formatter, IntelFormatter};
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use windows_sys::Win32::Foundation::{BOOL, FALSE, TRUE};
use windows_sys::Win32::System::Memory::{
    VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_EXECUTE, PAGE_EXECUTE_READ,
    PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_NOACCESS, PAGE_READONLY,
    PAGE_READWRITE, PAGE_WRITECOPY,
};

const MAX_X64_INSTR_LEN: usize = 15;

fn is_readable_protect(protect: u32) -> bool {
    if (protect & PAGE_GUARD) != 0 || (protect & PAGE_NOACCESS) != 0 {
        return false;
    }
    let base = protect & 0xFF;
    matches!(
        base,
        PAGE_READONLY
            | PAGE_READWRITE
            | PAGE_WRITECOPY
            | PAGE_EXECUTE
            | PAGE_EXECUTE_READ
            | PAGE_EXECUTE_READWRITE
            | PAGE_EXECUTE_WRITECOPY
    )
}

/// Safely determine how many readable bytes (up to `max_bytes`) exist starting at `addr`.
pub(crate) unsafe fn readable_bytes_at(addr: usize, max_bytes: usize) -> usize {
    if addr == 0 || max_bytes == 0 {
        return 0;
    }
    let mut total = 0usize;
    let mut cur = addr;
    while total < max_bytes {
        let mut mbi: MEMORY_BASIC_INFORMATION = zeroed();
        let ret = VirtualQuery(
            cur as *const c_void,
            &mut mbi,
            size_of::<MEMORY_BASIC_INFORMATION>(),
        );
        if ret == 0 || mbi.State != MEM_COMMIT || !is_readable_protect(mbi.Protect) {
            break;
        }
        let region_end = (mbi.BaseAddress as usize).saturating_add(mbi.RegionSize);
        if region_end <= cur {
            break;
        }
        let avail = region_end - cur;
        let take = avail.min(max_bytes - total);
        total += take;
        cur = cur.saturating_add(take);
    }
    total
}

/// Disassemble a single x86-64 instruction at `address` into `result`.
pub unsafe fn disasm_one(address: *mut c_void, result: *mut WH_DISASM_RESULT) -> BOOL {
    if address.is_null() || result.is_null() {
        return FALSE;
    }

    let addr = address as usize;
    let readable = readable_bytes_at(addr, MAX_X64_INSTR_LEN);
    if readable == 0 {
        return FALSE;
    }

    let bytes = std::slice::from_raw_parts(address as *const u8, readable);
    let mut decoder = Decoder::with_ip(64, bytes, addr as u64, DecoderOptions::NONE);
    let instr = decoder.decode();
    if instr.is_invalid() || instr.len() == 0 {
        return FALSE;
    }

    let mut formatter = IntelFormatter::new();
    let mut text = String::with_capacity(64);
    formatter.format(&instr, &mut text);

    let out = &mut *result;
    out.length = instr.len();
    out.text = [0u8; 96];

    let raw = text.as_bytes();
    let copy_len = raw.len().min(out.text.len() - 1);
    out.text[..copy_len].copy_from_slice(&raw[..copy_len]);
    out.text[copy_len] = 0;

    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    #[test]
    fn test_disasm_known_x64_instructions() {
        // 48 83 EC 28 -> sub rsp, 28h
        let code: [u8; 8] = [0x48, 0x83, 0xEC, 0x28, 0x31, 0xC0, 0xC3, 0x90];
        let mut res = WH_DISASM_RESULT {
            length: 0,
            text: [0; 96],
        };
        let ok = unsafe { disasm_one(code.as_ptr() as *mut c_void, &mut res) };
        assert_eq!(ok, TRUE);
        assert_eq!(res.length, 4);
        let txt = unsafe { CStr::from_ptr(res.text.as_ptr() as *const i8) }
            .to_str()
            .unwrap();
        assert!(
            txt.contains("sub") && txt.contains("rsp"),
            "unexpected disasm: {}",
            txt
        );

        // Next instruction: 31 C0 -> xor eax, eax
        let ok2 = unsafe { disasm_one(code.as_ptr().add(4) as *mut c_void, &mut res) };
        assert_eq!(ok2, TRUE);
        assert_eq!(res.length, 2);
        let txt2 = unsafe { CStr::from_ptr(res.text.as_ptr() as *const i8) }
            .to_str()
            .unwrap();
        assert!(
            txt2.contains("xor") && txt2.contains("eax"),
            "unexpected disasm: {}",
            txt2
        );
    }

    #[test]
    fn test_disasm_null_safety() {
        let mut res = WH_DISASM_RESULT {
            length: 0,
            text: [0; 96],
        };
        assert_eq!(unsafe { disasm_one(std::ptr::null_mut(), &mut res) }, FALSE);
    }
}
