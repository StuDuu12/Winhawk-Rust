//! Pure-Rust x86-64 inline function hooking & trampoline engine powered by `iced-x86`.
//!
//! Features:
//! - Executable trampoline slab allocator searching within ±2GB of target (`VirtualAlloc` near search)
//!   so 5-byte `E9 rel32` patches succeed even on short Windows prologues, falling back to
//!   14-byte `FF 25 00 00 00 00 <abs64>` when ±2GB is unavailable.
//! - Zero-register-clobbering, zero-flag-clobbering relay stub (`JMP QWORD PTR [RIP+0]`) with
//!   8-byte aligned target slot for atomic hook chaining across multiple mods.
//! - Exact x86-64 instruction relocation via `iced_x86::BlockEncoder` (RIP-relative memory operands,
//!   relative CALL/JMP/Jcc widening, and `RETURN_NEW_INSTRUCTION_OFFSETS` for thread RIP relocation).
//! - Thread suspension + `CONTEXT.Rip` relocation + `VirtualProtect` + `FlushInstructionCache`
//!   during `Wh_ApplyHookOperations` for atomic batch install & clean rollback on mod unload.

use crate::disasm::readable_bytes_at;
use iced_x86::{
    BlockEncoder, BlockEncoderOptions, Decoder, DecoderOptions, FlowControl, Instruction,
    InstructionBlock,
};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{copy_nonoverlapping, null_mut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::{CloseHandle, BOOL, FALSE, HANDLE, INVALID_HANDLE_VALUE, TRUE};
use windows_sys::Win32::System::Diagnostics::Debug::{
    FlushInstructionCache, GetThreadContext, SetThreadContext, CONTEXT,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
};
use windows_sys::Win32::System::Memory::{
    VirtualAlloc, VirtualProtect, VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, MEM_FREE,
    MEM_RESERVE, PAGE_EXECUTE_READWRITE,
};
use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, OpenThread, ResumeThread,
    SuspendThread, THREAD_GET_CONTEXT, THREAD_SET_CONTEXT, THREAD_SUSPEND_RESUME,
};

const SLAB_SIZE: usize = 65536; // 64 KiB
const SLOT_SIZE: usize = 128; // 128 bytes per hook slot (16B relay + 112B trampoline)
const SLOTS_PER_SLAB: usize = SLAB_SIZE / SLOT_SIZE;
const MAX_NEAR_DISTANCE: usize = 0x7E00_0000; // safely within ±2 GiB rel32
const REL32_PATCH_LEN: usize = 5;
const ABS64_PATCH_LEN: usize = 14;
const CONTEXT_CONTROL_AMD64: u32 = 0x0010_0001;

#[repr(C, align(16))]
struct AlignedContext {
    ctx: CONTEXT,
}

impl AlignedContext {
    fn new_control() -> Self {
        let mut ctx: CONTEXT = unsafe { zeroed() };
        ctx.ContextFlags = CONTEXT_CONTROL_AMD64;
        Self { ctx }
    }
}

struct TrampolineSlab {
    base: usize,
    used: [bool; SLOTS_PER_SLAB],
}

impl TrampolineSlab {
    fn alloc_slot(&mut self) -> Option<usize> {
        for (i, used) in self.used.iter_mut().enumerate() {
            if !*used {
                *used = true;
                return Some(self.base + i * SLOT_SIZE);
            }
        }
        None
    }
}

struct TrampolineAllocator {
    slabs: Vec<TrampolineSlab>,
    granularity: usize,
    min_addr: usize,
    max_addr: usize,
}

impl TrampolineAllocator {
    fn new() -> Self {
        let mut si: SYSTEM_INFO = unsafe { zeroed() };
        unsafe { GetSystemInfo(&mut si) };
        let gran = (si.dwAllocationGranularity as usize).max(65536);
        let min_addr = (si.lpMinimumApplicationAddress as usize).max(0x10000);
        let max_addr = si.lpMaximumApplicationAddress as usize;
        Self {
            slabs: Vec::new(),
            granularity: gran,
            min_addr,
            max_addr,
        }
    }

    fn alloc_slot_near(&mut self, target: usize) -> Result<(usize, bool), String> {
        // 1. Try existing slabs within ±MAX_NEAR_DISTANCE of target
        for slab in &mut self.slabs {
            if slab.base.abs_diff(target) <= MAX_NEAR_DISTANCE {
                if let Some(slot) = slab.alloc_slot() {
                    if slot.abs_diff(target) <= MAX_NEAR_DISTANCE {
                        return Ok((slot, true));
                    }
                }
            }
        }

        // 2. Search for free region within ±MAX_NEAR_DISTANCE
        if let Some(base) = self.virtual_alloc_near(target) {
            let mut slab = TrampolineSlab {
                base,
                used: [false; SLOTS_PER_SLAB],
            };
            let slot = slab.alloc_slot().unwrap();
            self.slabs.push(slab);
            return Ok((slot, true));
        }

        // 3. Fallback: allocate anywhere (will use 14-byte abs64 patch)
        for slab in &mut self.slabs {
            if let Some(slot) = slab.alloc_slot() {
                return Ok((slot, false));
            }
        }
        let ptr = unsafe {
            VirtualAlloc(
                null_mut(),
                SLAB_SIZE,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_EXECUTE_READWRITE,
            )
        };
        if ptr.is_null() {
            return Err("VirtualAlloc failed for fallback trampoline slab".to_string());
        }
        let mut slab = TrampolineSlab {
            base: ptr as usize,
            used: [false; SLOTS_PER_SLAB],
        };
        let slot = slab.alloc_slot().unwrap();
        self.slabs.push(slab);
        Ok((slot, false))
    }

    fn virtual_alloc_near(&self, target: usize) -> Option<usize> {
        let low_bound = target.saturating_sub(MAX_NEAR_DISTANCE).max(self.min_addr);
        let high_bound = target
            .saturating_add(MAX_NEAR_DISTANCE)
            .min(self.max_addr.saturating_sub(SLAB_SIZE));
        let gran = self.granularity;

        // Search upward from target
        let mut addr = align_up(target, gran);
        while addr <= high_bound {
            let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { zeroed() };
            let ret = unsafe {
                VirtualQuery(
                    addr as *const c_void,
                    &mut mbi,
                    size_of::<MEMORY_BASIC_INFORMATION>(),
                )
            };
            if ret == 0 {
                break;
            }
            if mbi.State == MEM_FREE {
                let try_addr = align_up(addr, gran);
                if try_addr <= high_bound
                    && try_addr + SLAB_SIZE <= (mbi.BaseAddress as usize) + mbi.RegionSize
                {
                    let p = unsafe {
                        VirtualAlloc(
                            try_addr as *const c_void,
                            SLAB_SIZE,
                            MEM_COMMIT | MEM_RESERVE,
                            PAGE_EXECUTE_READWRITE,
                        )
                    };
                    if !p.is_null() {
                        return Some(p as usize);
                    }
                }
            }
            let next = (mbi.BaseAddress as usize).saturating_add(mbi.RegionSize);
            if next <= addr {
                break;
            }
            addr = align_up(next, gran);
        }

        // Search downward from target
        let mut addr = align_down(target.saturating_sub(gran), gran);
        while addr >= low_bound {
            let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { zeroed() };
            let ret = unsafe {
                VirtualQuery(
                    addr as *const c_void,
                    &mut mbi,
                    size_of::<MEMORY_BASIC_INFORMATION>(),
                )
            };
            if ret == 0 {
                break;
            }
            if mbi.State == MEM_FREE {
                let region_base = mbi.BaseAddress as usize;
                let region_end = region_base.saturating_add(mbi.RegionSize);
                let try_addr = align_down(region_end.saturating_sub(SLAB_SIZE), gran);
                if try_addr >= region_base && try_addr >= low_bound {
                    let p = unsafe {
                        VirtualAlloc(
                            try_addr as *const c_void,
                            SLAB_SIZE,
                            MEM_COMMIT | MEM_RESERVE,
                            PAGE_EXECUTE_READWRITE,
                        )
                    };
                    if !p.is_null() {
                        return Some(p as usize);
                    }
                }
            }
            let base = mbi.BaseAddress as usize;
            if base <= low_bound || base < gran {
                break;
            }
            addr = align_down(base.saturating_sub(gran), gran);
        }

        None
    }
}

fn align_up(v: usize, align: usize) -> usize {
    (v.saturating_add(align - 1)) & !(align - 1)
}

fn align_down(v: usize, align: usize) -> usize {
    v & !(align - 1)
}

#[derive(Clone, Debug)]
struct HookLink {
    mod_ptr: usize,
    hook_fn: usize,
    p_original_fn: usize,
}

struct TargetHook {
    target: usize,
    original_bytes: Vec<u8>,
    patch_bytes: Vec<u8>,
    /// Relay entry address (`slot_base + 2`), so `relay_addr + 6` is 8-byte aligned.
    relay_addr: usize,
    /// Relocated trampoline entry (`slot_base + 16`).
    trampoline_addr: usize,
    /// True if using 5-byte `E9 rel32` -> relay; false if using 14-byte direct `FF 25` at target.
    near: bool,
    /// Mapping of `(orig_offset, tramp_offset)` for each relocated instruction.
    ip_map: Vec<(usize, usize)>,
    is_patched: bool,
    active_chain: Vec<HookLink>,
    pending_adds: Vec<HookLink>,
    pending_removes: Vec<usize>,
}

struct HookManager {
    allocator: TrampolineAllocator,
    targets: HashMap<usize, TargetHook>,
}

impl HookManager {
    fn new() -> Self {
        Self {
            allocator: TrampolineAllocator::new(),
            targets: HashMap::new(),
        }
    }
}

static HOOK_MANAGER: OnceLock<Mutex<HookManager>> = OnceLock::new();

fn manager() -> &'static Mutex<HookManager> {
    HOOK_MANAGER.get_or_init(|| Mutex::new(HookManager::new()))
}

/// Emit `FF 25 00 00 00 00 <abs64>` (14 bytes: `jmp qword ptr [rip + 0]`).
fn encode_abs64_jmp(dest: u64) -> [u8; 14] {
    let mut buf = [0u8; 14];
    buf[0] = 0xFF;
    buf[1] = 0x25;
    buf[2..6].copy_from_slice(&0u32.to_le_bytes());
    buf[6..14].copy_from_slice(&dest.to_le_bytes());
    buf
}

/// Build the trampoline and patch bytes for `target` without modifying `target`'s code bytes yet.
unsafe fn build_target_hook(
    allocator: &mut TrampolineAllocator,
    target: usize,
    initial_hook_fn: usize,
) -> Result<TargetHook, String> {
    let readable = readable_bytes_at(target, 64);
    if readable < REL32_PATCH_LEN {
        return Err(format!(
            "Target 0x{:x} has insufficient readable bytes ({})",
            target, readable
        ));
    }

    let (slot_base, near) = allocator.alloc_slot_near(target)?;
    let patch_len = if near {
        REL32_PATCH_LEN
    } else {
        ABS64_PATCH_LEN
    };
    if readable < patch_len {
        return Err(format!(
            "Target 0x{:x} has only {} readable bytes, need {}",
            target, readable, patch_len
        ));
    }

    let target_slice = std::slice::from_raw_parts(target as *const u8, readable);
    let mut decoder = Decoder::with_ip(64, target_slice, target as u64, DecoderOptions::NONE);

    let mut instructions: Vec<Instruction> = Vec::new();
    let mut orig_offsets: Vec<usize> = Vec::new();
    let mut stolen_len = 0usize;
    let mut ended_with_terminator = false;

    while stolen_len < patch_len {
        if !decoder.can_decode() {
            return Err(format!(
                "Cannot decode enough instructions at target 0x{:x}",
                target
            ));
        }
        let instr = decoder.decode();
        if instr.is_invalid() || instr.len() == 0 {
            return Err(format!(
                "Invalid x86-64 instruction at 0x{:x}",
                target + stolen_len
            ));
        }
        orig_offsets.push(stolen_len);
        stolen_len += instr.len();
        let fc = instr.flow_control();
        instructions.push(instr);

        if matches!(
            fc,
            FlowControl::Return | FlowControl::UnconditionalBranch | FlowControl::IndirectBranch
        ) && stolen_len < patch_len
        {
            // Check if the remaining bytes up to patch_len are INT3 (0xCC) or NOP (0x90) padding.
            let pad = &target_slice[stolen_len..patch_len];
            if pad.iter().all(|&b| b == 0xCC || b == 0x90) {
                stolen_len = patch_len;
                ended_with_terminator = true;
                break;
            } else {
                return Err(format!(
                    "Function at 0x{:x} terminates after {} bytes before patch size {}",
                    target, stolen_len, patch_len
                ));
            }
        }
    }

    let original_bytes = target_slice[..stolen_len].to_vec();

    // Slot layout (128 bytes):
    //   slot_base + 0..2   : [0x90, 0x90] (alignment padding so relay_addr + 6 is 8-byte aligned)
    //   slot_base + 2..16  : relay stub `FF 25 00 00 00 00 <u64 hook_fn>`
    //   slot_base + 16..128: relocated prologue + `FF 25 00 00 00 00 <u64 (target + stolen_len)>`
    let relay_addr = slot_base + 2;
    let trampoline_addr = slot_base + 16;
    let max_trampoline_bytes = SLOT_SIZE - 16;

    // Relocate stolen instructions into `trampoline_addr` using iced-x86 BlockEncoder.
    let block = InstructionBlock::new(&instructions, trampoline_addr as u64);
    let encoded = BlockEncoder::encode(
        64,
        block,
        BlockEncoderOptions::RETURN_NEW_INSTRUCTION_OFFSETS,
    )
    .map_err(|e| format!("BlockEncoder failed for 0x{:x}: {}", target, e))?;

    let jump_back_len = if ended_with_terminator { 0 } else { 14 };
    if encoded.code_buffer.len() + jump_back_len > max_trampoline_bytes {
        return Err(format!(
            "Relocated trampoline for 0x{:x} exceeded slot size ({} bytes)",
            target,
            encoded.code_buffer.len() + jump_back_len
        ));
    }

    // Build IP relocation map
    let mut ip_map = Vec::with_capacity(orig_offsets.len());
    for (orig_off, new_off) in orig_offsets
        .iter()
        .zip(encoded.new_instruction_offsets.iter())
    {
        if *new_off != u32::MAX {
            ip_map.push((*orig_off, *new_off as usize));
        }
    }

    // Write slot contents
    let slot_ptr = slot_base as *mut u8;
    std::ptr::write_bytes(slot_ptr, 0xCC, SLOT_SIZE);

    // Alignment bytes before relay
    *slot_ptr = 0x90;
    *slot_ptr.add(1) = 0x90;

    // Relay stub at slot_base + 2
    let relay_bytes = encode_abs64_jmp(initial_hook_fn as u64);
    copy_nonoverlapping(relay_bytes.as_ptr(), relay_addr as *mut u8, 14);

    // Relocated instructions at slot_base + 16
    copy_nonoverlapping(
        encoded.code_buffer.as_ptr(),
        trampoline_addr as *mut u8,
        encoded.code_buffer.len(),
    );
    if !ended_with_terminator {
        let jmp_back = encode_abs64_jmp((target + stolen_len) as u64);
        copy_nonoverlapping(
            jmp_back.as_ptr(),
            (trampoline_addr + encoded.code_buffer.len()) as *mut u8,
            14,
        );
    }

    FlushInstructionCache(GetCurrentProcess(), slot_base as *const c_void, SLOT_SIZE);

    // Build target patch bytes
    let mut patch_bytes = vec![0x90u8; stolen_len];
    if near {
        let rel = (relay_addr as isize) - ((target + 5) as isize);
        let rel32 = i32::try_from(rel)
            .map_err(|_| format!("Relay offset out of i32 range for 0x{:x}", target))?;
        patch_bytes[0] = 0xE9;
        patch_bytes[1..5].copy_from_slice(&rel32.to_le_bytes());
    } else {
        let abs = encode_abs64_jmp(initial_hook_fn as u64);
        patch_bytes[..14].copy_from_slice(&abs);
    }

    Ok(TargetHook {
        target,
        original_bytes,
        patch_bytes,
        relay_addr,
        trampoline_addr,
        near,
        ip_map,
        is_patched: false,
        active_chain: Vec::new(),
        pending_adds: Vec::new(),
        pending_removes: Vec::new(),
    })
}

/// Atomically update the 8-byte aligned destination pointer inside the relay stub.
unsafe fn update_relay_target(relay_addr: usize, dest_fn: usize) {
    let slot = (relay_addr + 6) as *const AtomicU64;
    debug_assert_eq!((relay_addr + 6) % 8, 0);
    (*slot).store(dest_fn as u64, Ordering::Release);
    FlushInstructionCache(GetCurrentProcess(), relay_addr as *const c_void, 14);
}

/// Safely overwrite executable code bytes with `VirtualProtect` + `FlushInstructionCache`.
/// Zero heap allocation — safe to invoke inside the microsecond thread-freeze window!
#[inline]
unsafe fn patch_memory_noalloc(addr: usize, bytes_ptr: *const u8, bytes_len: usize) -> bool {
    let mut old_protect: u32 = 0;
    let ok = VirtualProtect(
        addr as *const c_void,
        bytes_len,
        PAGE_EXECUTE_READWRITE,
        &mut old_protect,
    );
    if ok == 0 {
        return false;
    }

    let dst = addr as *mut u8;
    for i in 0..bytes_len {
        std::ptr::write_volatile(dst.add(i), *bytes_ptr.add(i));
    }

    let mut tmp: u32 = 0;
    VirtualProtect(addr as *const c_void, bytes_len, old_protect, &mut tmp);
    FlushInstructionCache(GetCurrentProcess(), addr as *const c_void, bytes_len);
    true
}

/// Pre-computed zero-allocation code patch operation executed during the microsecond freeze window.
#[derive(Copy, Clone)]
struct CodePatchOp {
    target: usize,
    bytes_ptr: *const u8,
    bytes_len: usize,
    trampoline_addr: usize,
    relay_addr: usize,
    near: bool,
    ip_map_ptr: *const (usize, usize),
    ip_map_len: usize,
    installing: bool,
    succeeded: bool,
}

/// Two-phase RAII thread freezer:
/// 1. `prepare_other_threads()` opens thread handles BEFORE any thread is suspended (all snapshot,
///    `OpenThread`, and `Vec` allocations happen outside the freeze window).
/// 2. `suspend_all()` suspends pre-opened threads for the microsecond code-patch window only.
/// 3. `resume_all()` immediately resumes all suspended threads; `Drop` closes handles after resume.
struct ThreadFreezer {
    handles: Vec<HANDLE>,
    suspended_flags: Vec<bool>,
    is_suspended: bool,
}

impl ThreadFreezer {
    unsafe fn prepare_other_threads() -> Self {
        let mut handles = Vec::with_capacity(32);
        let pid = GetCurrentProcessId();
        let current_tid = GetCurrentThreadId();

        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            return Self {
                handles,
                suspended_flags: Vec::new(),
                is_suspended: false,
            };
        }

        let mut te: THREADENTRY32 = zeroed();
        te.dwSize = size_of::<THREADENTRY32>() as u32;

        if Thread32First(snap, &mut te) != 0 {
            loop {
                if te.th32OwnerProcessID == pid && te.th32ThreadID != current_tid {
                    let h = OpenThread(
                        THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_SET_CONTEXT,
                        FALSE,
                        te.th32ThreadID,
                    );
                    if !h.is_null() {
                        handles.push(h);
                    }
                }
                if Thread32Next(snap, &mut te) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
        let suspended_flags = vec![false; handles.len()];
        Self {
            handles,
            suspended_flags,
            is_suspended: false,
        }
    }

    /// Enter microsecond-only freeze window (zero heap allocations).
    unsafe fn suspend_all(&mut self) {
        self.is_suspended = true;
        for (h, flag) in self.handles.iter().zip(self.suspended_flags.iter_mut()) {
            *flag = SuspendThread(*h) != u32::MAX;
        }
    }

    /// Exit microsecond-only freeze window immediately (zero heap allocations).
    unsafe fn resume_all(&mut self) {
        if !self.is_suspended {
            return;
        }
        for (h, flag) in self.handles.iter().zip(self.suspended_flags.iter_mut()) {
            if *flag {
                ResumeThread(*h);
                *flag = false;
            }
        }
        self.is_suspended = false;
    }

    unsafe fn relocate_threads_for_op(&self, op: &CodePatchOp) {
        let ip_map = std::slice::from_raw_parts(op.ip_map_ptr, op.ip_map_len);

        if op.installing {
            let start = op.target as u64;
            let end = (op.target + op.bytes_len) as u64;
            for (&h, &suspended) in self.handles.iter().zip(self.suspended_flags.iter()) {
                if !suspended {
                    continue;
                }
                let mut ctx = AlignedContext::new_control();
                if GetThreadContext(h, &mut ctx.ctx) != 0 {
                    let rip = ctx.ctx.Rip;
                    if rip >= start && rip < end {
                        let off = (rip - start) as usize;
                        if let Some(&(_, tramp_off)) = ip_map.iter().find(|&&(o, _)| o == off) {
                            ctx.ctx.Rip = (op.trampoline_addr + tramp_off) as u64;
                            SetThreadContext(h, &ctx.ctx);
                        }
                    }
                }
            }
        } else {
            let tramp_start = op.trampoline_addr as u64;
            let tramp_end = (op.trampoline_addr + SLOT_SIZE - 16) as u64;
            let relay = op.relay_addr as u64;
            for (&h, &suspended) in self.handles.iter().zip(self.suspended_flags.iter()) {
                if !suspended {
                    continue;
                }
                let mut ctx = AlignedContext::new_control();
                if GetThreadContext(h, &mut ctx.ctx) != 0 {
                    let rip = ctx.ctx.Rip;
                    if op.near && rip == relay {
                        ctx.ctx.Rip = op.target as u64;
                        SetThreadContext(h, &ctx.ctx);
                    } else if rip >= tramp_start && rip < tramp_end {
                        let tramp_off = (rip - tramp_start) as usize;
                        if let Some(&(orig_off, _)) = ip_map.iter().find(|&&(_, t)| t == tramp_off) {
                            ctx.ctx.Rip = (op.target + orig_off) as u64;
                            SetThreadContext(h, &ctx.ctx);
                        }
                    }
                }
            }
        }
    }
}

impl Drop for ThreadFreezer {
    fn drop(&mut self) {
        unsafe {
            self.resume_all();
            for &h in &self.handles {
                CloseHandle(h);
            }
        }
    }
}

/// Queue a function hook (`InternalWh_SetFunctionHook`).
/// Populates `*original_function` immediately with the trampoline/previous hook pointer,
/// while deferring code patching until `apply_hook_operations()`.
pub unsafe fn set_function_hook(
    mod_ptr: *mut c_void,
    target_function: *mut c_void,
    hook_function: *mut c_void,
    original_function: *mut *mut c_void,
) -> BOOL {
    if target_function.is_null() || hook_function.is_null() {
        return FALSE;
    }

    let target = target_function as usize;
    let hook = hook_function as usize;
    let mod_id = mod_ptr as usize;
    let p_orig = original_function as usize;

    let mut mgr = match manager().lock() {
        Ok(g) => g,
        Err(_) => return FALSE,
    };

    if !mgr.targets.contains_key(&target) {
        let built = match build_target_hook(&mut mgr.allocator, target, hook) {
            Ok(t) => t,
            Err(_) => return FALSE,
        };
        mgr.targets.insert(target, built);
    }

    let entry = mgr.targets.get_mut(&target).unwrap();

    // Prevent duplicate hook on same target by same mod (update hook if already queued)
    entry.pending_removes.retain(|&m| m != mod_id);
    if let Some(existing) = entry.pending_adds.iter_mut().find(|l| l.mod_ptr == mod_id) {
        existing.hook_fn = hook;
        existing.p_original_fn = p_orig;
        return TRUE;
    }

    // Provisional original pointer (re-verified and updated cleanly in apply_hook_operations)
    let provisional_orig = entry
        .pending_adds
        .last()
        .or_else(|| entry.active_chain.last())
        .map(|l| l.hook_fn)
        .unwrap_or(entry.trampoline_addr);

    if !original_function.is_null() {
        *original_function = provisional_orig as *mut c_void;
    }

    entry.pending_adds.push(HookLink {
        mod_ptr: mod_id,
        hook_fn: hook,
        p_original_fn: p_orig,
    });

    TRUE
}

/// Queue removal of a function hook (`InternalWh_RemoveFunctionHook`).
pub unsafe fn remove_function_hook(mod_ptr: *mut c_void, target_function: *mut c_void) -> BOOL {
    if target_function.is_null() {
        return FALSE;
    }
    let target = target_function as usize;
    let mod_id = mod_ptr as usize;

    let mut mgr = match manager().lock() {
        Ok(g) => g,
        Err(_) => return FALSE,
    };

    let Some(entry) = mgr.targets.get_mut(&target) else {
        return FALSE;
    };

    let mut found = false;
    let before = entry.pending_adds.len();
    entry.pending_adds.retain(|l| l.mod_ptr != mod_id);
    if entry.pending_adds.len() != before {
        found = true;
    }
    if entry.active_chain.iter().any(|l| l.mod_ptr == mod_id) {
        if !entry.pending_removes.contains(&mod_id) {
            entry.pending_removes.push(mod_id);
        }
        found = true;
    }

    if found {
        TRUE
    } else {
        FALSE
    }
}

/// Queue removal of ALL hooks owned by a specific mod (called during mod unload).
pub unsafe fn remove_all_hooks_for_mod(mod_ptr: *mut c_void) {
    let mod_id = mod_ptr as usize;
    if let Ok(mut mgr) = manager().lock() {
        for entry in mgr.targets.values_mut() {
            entry.pending_adds.retain(|l| l.mod_ptr != mod_id);
            if entry.active_chain.iter().any(|l| l.mod_ptr == mod_id)
                && !entry.pending_removes.contains(&mod_id)
            {
                entry.pending_removes.push(mod_id);
            }
        }
    }
}

/// Atomically apply all pending hook additions and removals (`InternalWh_ApplyHookOperations`).
///
/// Zero-stutter two-phase design:
/// - Phase A (threads running): mutates chains, relinks original pointers, encodes any 14-byte
///   fallback patches, atomically updates near relays (zero freeze when already patched!), and
///   pre-opens thread handles.
/// - Phase B (microsecond freeze window, zero heap allocations): suspends threads, relocates RIPs,
///   patches target code bytes + `FlushInstructionCache`, and immediately resumes all threads.
pub unsafe fn apply_hook_operations() -> BOOL {
    let mut mgr = match manager().lock() {
        Ok(g) => g,
        Err(_) => return FALSE,
    };

    let has_work = mgr
        .targets
        .values()
        .any(|e| !e.pending_adds.is_empty() || !e.pending_removes.is_empty());
    if !has_work {
        return TRUE;
    }

    // Phase A: Prepare all chain transitions, pointers, relays, and patch descriptors BEFORE
    // suspending any thread (zero heap allocations inside the freeze window!).
    let mut patch_ops: Vec<CodePatchOp> = Vec::new();

    for entry in mgr.targets.values_mut() {
        if entry.pending_adds.is_empty() && entry.pending_removes.is_empty() {
            continue;
        }

        if !entry.pending_removes.is_empty() {
            let removes = std::mem::take(&mut entry.pending_removes);
            entry
                .active_chain
                .retain(|link| !removes.contains(&link.mod_ptr));
        }

        if !entry.pending_adds.is_empty() {
            let adds = std::mem::take(&mut entry.pending_adds);
            for link in adds {
                if let Some(pos) = entry
                    .active_chain
                    .iter()
                    .position(|l| l.mod_ptr == link.mod_ptr)
                {
                    entry.active_chain[pos] = link;
                } else {
                    entry.active_chain.push(link);
                }
            }
        }

        // Relink original function pointers across the chain
        let mut prev = entry.trampoline_addr;
        for link in &entry.active_chain {
            if link.p_original_fn != 0 {
                *(link.p_original_fn as *mut *mut c_void) = prev as *mut c_void;
            }
            prev = link.hook_fn;
        }

        if let Some(head) = entry.active_chain.last() {
            let head_hook = head.hook_fn;
            if entry.near {
                // Atomic 8-byte relay store is safe & lock-free BEFORE freezing threads!
                update_relay_target(entry.relay_addr, head_hook);
                if !entry.is_patched {
                    patch_ops.push(CodePatchOp {
                        target: entry.target,
                        bytes_ptr: entry.patch_bytes.as_ptr(),
                        bytes_len: entry.patch_bytes.len(),
                        trampoline_addr: entry.trampoline_addr,
                        relay_addr: entry.relay_addr,
                        near: true,
                        ip_map_ptr: entry.ip_map.as_ptr(),
                        ip_map_len: entry.ip_map.len(),
                        installing: true,
                        succeeded: false,
                    });
                }
            } else {
                let abs = encode_abs64_jmp(head_hook as u64);
                entry.patch_bytes[..14].copy_from_slice(&abs);
                patch_ops.push(CodePatchOp {
                    target: entry.target,
                    bytes_ptr: entry.patch_bytes.as_ptr(),
                    bytes_len: entry.patch_bytes.len(),
                    trampoline_addr: entry.trampoline_addr,
                    relay_addr: entry.relay_addr,
                    near: false,
                    ip_map_ptr: entry.ip_map.as_ptr(),
                    ip_map_len: entry.ip_map.len(),
                    installing: true,
                    succeeded: false,
                });
            }
        } else if entry.is_patched {
            patch_ops.push(CodePatchOp {
                target: entry.target,
                bytes_ptr: entry.original_bytes.as_ptr(),
                bytes_len: entry.original_bytes.len(),
                trampoline_addr: entry.trampoline_addr,
                relay_addr: entry.relay_addr,
                near: entry.near,
                ip_map_ptr: entry.ip_map.as_ptr(),
                ip_map_len: entry.ip_map.len(),
                installing: false,
                succeeded: false,
            });
        }
    }

    // Fast path: if all updates were atomic relay swaps, ZERO threads are suspended!
    if patch_ops.is_empty() {
        return TRUE;
    }

    // Pre-snapshot & open thread handles while all threads are still running
    let mut freezer = ThreadFreezer::prepare_other_threads();

    // Phase B: Microsecond-only freeze window (ZERO heap allocations / drops!)
    freezer.suspend_all();
    for op in &mut patch_ops {
        freezer.relocate_threads_for_op(op);
        op.succeeded = patch_memory_noalloc(op.target, op.bytes_ptr, op.bytes_len);
    }
    freezer.resume_all();

    // Phase C: All threads are running again — close handles & record results
    drop(freezer);

    let mut all_ok = true;
    for op in &patch_ops {
        if op.succeeded {
            if let Some(entry) = mgr.targets.get_mut(&op.target) {
                entry.is_patched = op.installing;
            }
        } else {
            all_ok = false;
        }
    }

    if all_ok {
        TRUE
    } else {
        FALSE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicPtr;

    static ORIG_ADD_1: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
    static ORIG_ADD_2: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
    static GLOBAL_OFFSET: i64 = 100;

    // Non-inlined C ABI function that also uses a RIP-relative global load!
    #[inline(never)]
    extern "C" fn target_compute(a: i64, b: i64) -> i64 {
        let g = unsafe { std::ptr::read_volatile(&GLOBAL_OFFSET) };
        a.wrapping_add(b).wrapping_add(g)
    }

    extern "C" fn detour_add_1(a: i64, b: i64) -> i64 {
        let orig: extern "C" fn(i64, i64) -> i64 =
            unsafe { std::mem::transmute(ORIG_ADD_1.load(Ordering::Acquire)) };
        orig(a, b) + 1000
    }

    extern "C" fn detour_add_2(a: i64, b: i64) -> i64 {
        let orig: extern "C" fn(i64, i64) -> i64 =
            unsafe { std::mem::transmute(ORIG_ADD_2.load(Ordering::Acquire)) };
        orig(a, b) + 50000
    }

    #[test]
    fn test_inline_hook_trampoline_chain_and_unhook() {
        // Baseline before hooking
        assert_eq!(target_compute(10, 20), 130);

        let mod1 = 0x1001 as *mut c_void;
        let mod2 = 0x2002 as *mut c_void;
        let mut orig1: *mut c_void = null_mut();
        let mut orig2: *mut c_void = null_mut();

        unsafe {
            // Queue first hook
            assert_eq!(
                set_function_hook(
                    mod1,
                    target_compute as *mut c_void,
                    detour_add_1 as *mut c_void,
                    &mut orig1,
                ),
                TRUE
            );
            assert!(!orig1.is_null());
            ORIG_ADD_1.store(orig1, Ordering::Release);

            // Not applied yet -> still original!
            assert_eq!(target_compute(10, 20), 130);

            // Apply hook 1
            assert_eq!(apply_hook_operations(), TRUE);
            assert_eq!(target_compute(10, 20), 1130);

            // Chain second hook from mod2 onto the same target!
            assert_eq!(
                set_function_hook(
                    mod2,
                    target_compute as *mut c_void,
                    detour_add_2 as *mut c_void,
                    &mut orig2,
                ),
                TRUE
            );
            assert_eq!(apply_hook_operations(), TRUE);
            ORIG_ADD_2.store(orig2, Ordering::Release);
            assert_eq!(target_compute(10, 20), 51130);

            // Remove mod1 while mod2 remains active!
            assert_eq!(remove_function_hook(mod1, target_compute as *mut c_void), TRUE);
            assert_eq!(apply_hook_operations(), TRUE);
            // Update AtomicPtr from orig2 (re-linked to trampoline!)
            ORIG_ADD_2.store(orig2, Ordering::Release);
            assert_eq!(target_compute(10, 20), 50130);

            // Remove mod2 -> full rollback to original bytes!
            remove_all_hooks_for_mod(mod2);
            assert_eq!(apply_hook_operations(), TRUE);
            assert_eq!(target_compute(10, 20), 130);
        }
    }
}
