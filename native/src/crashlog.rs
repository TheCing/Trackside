//! Heaven — crash detector. Installs a last-chance unhandled-exception filter that, when the
//! game crashes, writes `trackside-crash.log` with the exception code, the faulting address, WHICH
//! module that address is in (ours = `trackside.dll`, the game = `GameAssembly.dll`, …) and
//! the last "breadcrumb" — the hook that was executing. That pinpoints which feature crashed.
//!
//! The breadcrumb is a single cheap atomic the risky hooks stamp on entry (no I/O on the hot
//! path), so the only cost during normal play is one relaxed store per hooked call.

#![allow(dead_code)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
    GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
};

// Minimal SEH structs (manual FFI — avoids depending on windows-sys's Diagnostics module layout).
#[repr(C)]
struct ExceptionRecord {
    code: u32,
    flags: u32,
    record: *mut ExceptionRecord,
    address: *mut c_void,
    num_params: u32,
    info: [usize; 15], // repr(C) pads `num_params` so this lands at offset 32, matching Win32
}
#[repr(C)]
struct ExceptionPointers {
    record: *mut ExceptionRecord,
    context: *mut c_void,
}
type TopFilter = Option<unsafe extern "system" fn(*const ExceptionPointers) -> i32>;
#[link(name = "kernel32")]
extern "system" {
    fn SetUnhandledExceptionFilter(filter: TopFilter) -> TopFilter;
}

static BREADCRUMB: AtomicU32 = AtomicU32::new(0);

/// Stamp the current execution point (called on entry to risky hooks). Cheap relaxed store.
#[inline]
pub fn crumb(code: u32) {
    BREADCRUMB.store(code, Ordering::Relaxed);
}

// ── granular string breadcrumb ──────────────────────────────────────────────────
// A `&'static str` (which lives forever) stored as (ptr,len) so hot hooks can stamp a precise step
// with zero allocation. Instrumented hooks set it on entry to each risky step and to "idle:<hook>" on
// exit — so the crash log shows the EXACT step (and whether we crashed INSIDE a hook or after it).
static CRUMB_PTR: AtomicUsize = AtomicUsize::new(0);
static CRUMB_LEN: AtomicUsize = AtomicUsize::new(0);

#[inline]
pub fn step(s: &'static str) {
    // Whoever bumps the step counter IS the main thread by definition - record it so the hang
    // watchdog can suspend and sample the right thread rather than guessing.
    MAIN_TID.store(unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }, Ordering::Relaxed);
    CRUMB_PTR.store(s.as_ptr() as usize, Ordering::Relaxed);
    CRUMB_LEN.store(s.len(), Ordering::Relaxed);
    STEP_SEQ.fetch_add(1, Ordering::Relaxed);
}

/// Monotonic count of step() calls — the hang watchdog's heartbeat. The tween pump stamps steps
/// every frame, so a stalled counter means the game's main thread is stuck.
static STEP_SEQ: AtomicUsize = AtomicUsize::new(0);

pub fn step_seq() -> usize {
    STEP_SEQ.load(Ordering::Relaxed)
}

/// The most recent step string (best-effort; for the hang watchdog's report).
pub fn last_step() -> String {
    let (p, l) = (CRUMB_PTR.load(Ordering::Relaxed), CRUMB_LEN.load(Ordering::Relaxed));
    if p == 0 || l == 0 || l > 128 {
        return "?".into();
    }
    unsafe {
        std::str::from_utf8(std::slice::from_raw_parts(p as *const u8, l))
            .unwrap_or("?")
            .to_string()
    }
}

/// Render-thread heartbeat, bumped once per overlay frame.
///
/// The main-thread watchdog stayed silent through a hardlock, which was itself the clue: the
/// game's logic thread was fine and the RENDER thread was stuck (the overlay draws there). A
/// freeze with a live main thread is invisible to a main-thread-only watchdog, so both are
/// tracked and reported separately.
static FRAME_SEQ: AtomicUsize = AtomicUsize::new(0);

static UI_PTR: AtomicUsize = AtomicUsize::new(0);
static UI_LEN: AtomicUsize = AtomicUsize::new(0);

/// Breadcrumb for the RENDER thread (overlay drawing). Separate from the main-thread crumb so a
/// frozen screen can be located precisely, every frame, forever — the previous panel trace only
/// covered 3 frames and so went dark exactly when the hang happened.
#[inline]
pub fn ui_step(s: &'static str) {
    UI_PTR.store(s.as_ptr() as usize, Ordering::Relaxed);
    UI_LEN.store(s.len(), Ordering::Relaxed);
}

pub fn last_ui_step() -> String {
    let (p, l) = (UI_PTR.load(Ordering::Relaxed), UI_LEN.load(Ordering::Relaxed));
    if p == 0 || l == 0 || l > 128 {
        return "?".into();
    }
    unsafe {
        std::str::from_utf8(std::slice::from_raw_parts(p as *const u8, l))
            .unwrap_or("?")
            .to_string()
    }
}

#[inline]
pub fn frame_tick() {
    // Same for the overlay/render thread.
    RENDER_TID.store(unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }, Ordering::Relaxed);
    FRAME_SEQ.fetch_add(1, Ordering::Relaxed);
}

/// Watchdog for HANGS — the gap in our diagnostics. Crashes dump the breadcrumb, but a frozen
/// main thread dumps nothing: three hardlocks in a row gave zero data. This thread watches the
/// step counter (bumped every frame by the tween pump); if it stops advancing for 8 s while the
/// process lives, it logs the LAST step reached — turning "hardlock, no data" into a named
/// location, exactly what the per-call step markers did for access violations.

// ── stack capture at stall time ──────────────────────────────────────────────
// The breadcrumbs name a LOCATION but not a CAUSE, and across four hangs they named four different
// panels - because they record whatever was drawing, not what is blocked. This walks the actual
// stalled threads instead: suspend, RtlVirtualUnwind the real call chain, resolve each frame to
// module+offset. When BOTH threads are down it sweeps every thread in the process, because the
// main/render pair kept showing two VICTIMS queued on someone else's wait.

/// OS thread ids, recorded by the same markers the watchdog already watches.
pub(crate) static MAIN_TID: AtomicU32 = AtomicU32::new(0);
pub(crate) static RENDER_TID: AtomicU32 = AtomicU32::new(0);

/// Resolve an address to `module+0xoffset`, or a bare hex address if it is not in a known module.
unsafe fn describe_addr(addr: usize) -> String {
    use windows_sys::Win32::System::LibraryLoader::{
        GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
        GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    };
    let mut h = std::ptr::null_mut();
    let ok = GetModuleHandleExW(
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        addr as *const u16,
        &mut h,
    );
    if ok == 0 || h.is_null() {
        return format!("{addr:#x}");
    }
    let mut buf = [0u16; 260];
    let n = GetModuleFileNameW(h, buf.as_mut_ptr(), buf.len() as u32) as usize;
    let full = String::from_utf16_lossy(&buf[..n]);
    let name = full.rsplit(std::path::MAIN_SEPARATOR).next().unwrap_or("?").to_string();
    format!("{name}+{:#x}", addr - h as usize)
}

// x64 unwind, manual FFI in this file's style. Exported by kernel32 (forwarded to ntdll).
extern "system" {
    fn RtlLookupFunctionEntry(
        control_pc: u64,
        image_base: *mut u64,
        history: *mut c_void,
    ) -> *mut c_void;
    fn RtlVirtualUnwind(
        handler_type: u32,
        image_base: u64,
        control_pc: u64,
        function_entry: *mut c_void,
        context: *mut c_void,
        handler_data: *mut *mut c_void,
        establisher_frame: *mut u64,
        context_pointers: *mut c_void,
    ) -> *mut c_void;
}

const MAX_FRAMES: usize = 24;

extern "system" {
    fn NtQueryInformationThread(
        thread: *mut c_void,
        class: u32,
        info: *mut c_void,
        len: u32,
        ret_len: *mut u32,
    ) -> i32;
}

/// The thread's committed stack range [StackLimit, StackBase) from its TEB (NT_TIB at offset 0:
/// StackBase +0x8, StackLimit +0x10 on x64). None when anything along the way is unreadable.
unsafe fn thread_stack_bounds(h: *mut c_void) -> Option<(usize, usize)> {
    #[repr(C)]
    struct ThreadBasicInformation {
        exit_status: i32,
        teb: *mut c_void,
        client_id: [usize; 2],
        affinity: usize,
        priority: i32,
        base_priority: i32,
    }
    let mut tbi: ThreadBasicInformation = std::mem::zeroed();
    let st = NtQueryInformationThread(
        h,
        0, // ThreadBasicInformation
        &mut tbi as *mut _ as *mut c_void,
        std::mem::size_of::<ThreadBasicInformation>() as u32,
        std::ptr::null_mut(),
    );
    if st < 0 || tbi.teb.is_null() {
        return None;
    }
    let teb = tbi.teb as usize;
    let base = read_usize_guarded(teb + 0x8)?;
    let limit = read_usize_guarded(teb + 0x10)?;
    if limit < 0x10000 || base <= limit {
        return None;
    }
    Some((limit, base))
}

/// Value of the frame register named in a function's UNWIND_INFO, if it uses one (0 = none).
/// RtlVirtualUnwind rebuilds Rsp from that register for frame-pointer functions, so a stale or
/// garbage value there is a read anywhere - the 2026-12-01 crash read address 0x78 that way.
unsafe fn frame_register_value(image_base: u64, fentry: *mut c_void, ctx: &windows_sys::Win32::System::Diagnostics::Debug::CONTEXT) -> Option<Option<u64>> {
    // RUNTIME_FUNCTION { BeginAddress, EndAddress, UnwindData } (RVAs)
    // Each read goes through the guarded 8-byte read of the aligned word that holds it (a 4-aligned
    // u32 and a single byte never straddle two words).
    let a = fentry as usize + 8;
    let unwind_rva = (read_usize_guarded(a & !7)? >> ((a & 7) * 8)) as u32;
    let b = image_base as usize + unwind_rva as usize + 3; // UNWIND_INFO byte 3: FrameRegister | FrameOffset
    let byte3 = (read_usize_guarded(b & !7)? >> ((b & 7) * 8)) as u8;
    let reg = byte3 & 0x0F;
    Some(match reg {
        0 => None,
        1 => Some(ctx.Rcx),
        2 => Some(ctx.Rdx),
        3 => Some(ctx.Rbx),
        4 => Some(ctx.Rsp),
        5 => Some(ctx.Rbp),
        6 => Some(ctx.Rsi),
        7 => Some(ctx.Rdi),
        8 => Some(ctx.R8),
        9 => Some(ctx.R9),
        10 => Some(ctx.R10),
        11 => Some(ctx.R11),
        12 => Some(ctx.R12),
        13 => Some(ctx.R13),
        14 => Some(ctx.R14),
        _ => Some(ctx.R15),
    })
}

/// Capture `tid`'s call stack: suspend, grab the context, RESUME, then unwind the copy.
///
/// Two lessons are load-bearing here:
///   * v1 SCANNED the stack for module-shaped values. Scans return stale frames from dead calls -
///     phantom frames once sent a whole hang investigation at an innocent DLL. RtlVirtualUnwind
///     walks the real chain.
///   * NOTHING may allocate or take a lock while the target is suspended - see the resume comment
///     inside. Raw addresses go into a caller-provided array; strings happen after this returns.
unsafe fn walk_thread(tid: u32, frames: &mut [usize; MAX_FRAMES]) -> usize {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Diagnostics::Debug::{
        GetThreadContext, CONTEXT, CONTEXT_FULL_AMD64,
    };
    use windows_sys::Win32::System::Threading::{
        OpenThread, ResumeThread, SuspendThread, THREAD_GET_CONTEXT, THREAD_QUERY_INFORMATION,
        THREAD_SUSPEND_RESUME,
    };
    if tid == 0 {
        return 0;
    }
    let h = OpenThread(THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION, 0, tid);
    if h.is_null() {
        return 0;
    }
    if SuspendThread(h) == u32::MAX {
        CloseHandle(h);
        return 0;
    }
    // CONTEXT must be 16-byte aligned on x64 or GetThreadContext fails silently.
    #[repr(align(16))]
    struct Aligned(CONTEXT);
    let mut a = Aligned(std::mem::zeroed());
    a.0.ContextFlags = CONTEXT_FULL_AMD64;
    let got = GetThreadContext(h, &mut a.0) != 0;

    // RESUME BEFORE UNWINDING. RtlLookupFunctionEntry takes ntdll's dynamic function-table lock,
    // which IL2CPP also takes when it registers JIT unwind data. Unwinding while threads are
    // suspended can therefore block on a lock held BY a thread we just froze - the watchdog would
    // deadlock with its victims still suspended, converting a transient stall into the permanent
    // hang it exists to diagnose. That window is far wider under Wine, where field reports come
    // from. Everything below works on a COPY of the context, so the thread runs free.
    ResumeThread(h);
    // The thread runs on while we unwind its old context, so every stack read below can land on
    // a frame that no longer exists. RtlVirtualUnwind has no fault guard: on 2026-12-01 it read
    // address 0x78 and took the game down during a normal 5 s career load. Every step is kept
    // inside the thread's own committed stack, which stays mapped, so the worst case is a wrong
    // frame or an early stop, never a crash.
    let bounds = thread_stack_bounds(h);
    CloseHandle(h);
    if !got {
        return 0;
    }
    let Some((lo, hi)) = bounds else { return 0 };
    let in_stack = |v: u64| (v as usize) >= lo && (v as usize) < hi.saturating_sub(16);

    let ctx = &mut a.0;
    let mut n = 0usize;
    while n < MAX_FRAMES && ctx.Rip > 0x10000 && in_stack(ctx.Rsp) {
        frames[n] = ctx.Rip as usize;
        n += 1;
        let prev_rsp = ctx.Rsp;
        let mut image_base: u64 = 0;
        let fentry = RtlLookupFunctionEntry(ctx.Rip, &mut image_base, std::ptr::null_mut());
        if !fentry.is_null() {
            // A frame-pointer function is unwound from that register, not Rsp - check it too.
            match frame_register_value(image_base, fentry, ctx) {
                None => break,
                Some(Some(v)) if !in_stack(v) => break,
                _ => {}
            }
        }
        if fentry.is_null() {
            // Leaf function: the return address is at Rsp. The thread is running again, so this
            // read can race - fault-guard it and stop cleanly rather than crash the watchdog.
            match read_usize_guarded(ctx.Rsp as usize) {
                Some(v) => {
                    ctx.Rip = v as u64;
                    ctx.Rsp += 8;
                }
                None => break,
            }
        } else {
            let mut handler_data: *mut c_void = std::ptr::null_mut();
            let mut establisher: u64 = 0;
            RtlVirtualUnwind(
                0,
                image_base,
                ctx.Rip,
                fentry,
                ctx as *mut CONTEXT as *mut c_void,
                &mut handler_data,
                &mut establisher,
                std::ptr::null_mut(),
            );
        }
        // A real unwind only ever moves up the stack; anything else is a stale frame.
        if ctx.Rsp <= prev_rsp {
            break;
        }
    }
    n
}

/// Unwind the FAULTING thread from the context Windows hands the exception filter.
///
/// Without this a jump into garbage tells us only the garbage address — `<unknown> + 0xffff1bba`,
/// with no way to know who jumped there. The first frame after the fault is the caller, which for
/// a corrupted trampoline names the hook that owns it. Works on a COPY: the real context must be
/// left alone in case another filter in the chain wants to act on it.
unsafe fn walk_context(ctx_in: *const c_void, frames: &mut [usize; MAX_FRAMES]) -> usize {
    use windows_sys::Win32::System::Diagnostics::Debug::CONTEXT;
    if ctx_in.is_null() {
        return 0;
    }
    // Same 16-byte alignment requirement as the watchdog's capture — an unaligned CONTEXT is what
    // made stack captures come back empty the first time round.
    #[repr(align(16))]
    struct Aligned(CONTEXT);
    let mut a = Aligned(std::ptr::read(ctx_in as *const CONTEXT));
    let ctx = &mut a.0;
    let mut n = 0usize;
    while n < MAX_FRAMES && ctx.Rip > 0x10000 && ctx.Rsp > 0x10000 {
        frames[n] = ctx.Rip as usize;
        n += 1;
        let mut image_base: u64 = 0;
        let fentry = RtlLookupFunctionEntry(ctx.Rip, &mut image_base, std::ptr::null_mut());
        if fentry.is_null() {
            // No unwind data — a leaf, or (the interesting case) an address that is not code at
            // all. Either way the return address sits at Rsp.
            match read_usize_guarded(ctx.Rsp as usize) {
                Some(v) => {
                    ctx.Rip = v as u64;
                    ctx.Rsp += 8;
                }
                None => break,
            }
        } else {
            let mut handler_data: *mut c_void = std::ptr::null_mut();
            let mut establisher: u64 = 0;
            RtlVirtualUnwind(
                0,
                image_base,
                ctx.Rip,
                fentry,
                ctx as *mut CONTEXT as *mut c_void,
                &mut handler_data,
                &mut establisher,
                std::ptr::null_mut(),
            );
        }
    }
    n
}

/// Read a usize from a possibly-unmapped address without faulting the process.
///
/// Needed because unwinding now happens with the target thread RUNNING (see walk_thread): its
/// stack can be reused under us, so a leaf-frame read may land on freed or guard memory. A
/// diagnostic must never be the thing that crashes the game.
unsafe fn read_usize_guarded(addr: usize) -> Option<usize> {
    use windows_sys::Win32::System::Memory::{
        VirtualQuery, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_NOACCESS,
    };
    if addr < 0x10000 || addr % 8 != 0 {
        return None;
    }
    let mut mbi: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
    let n = VirtualQuery(
        addr as *const c_void,
        &mut mbi,
        std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
    );
    if n == 0 || mbi.State != 0x1000 {
        return None; // not MEM_COMMIT
    }
    if mbi.Protect & (PAGE_GUARD | PAGE_NOACCESS) != 0 || mbi.Protect == 0 {
        return None;
    }
    Some(std::ptr::read_unaligned(addr as *const usize))
}


unsafe fn dump_thread(label: &str, tid: u32) {
    let mut frames = [0usize; MAX_FRAMES];
    let n = walk_thread(tid, &mut frames);
    if n == 0 {
        crate::tools::log(&format!("[watchdog] {label} stack (tid {tid}): <capture failed>"));
        return;
    }
    let body: Vec<String> = frames[..n].iter().map(|&a| describe_addr(a)).collect();
    crate::tools::log(&format!("[watchdog] {label} stack (tid {tid}): {}", body.join(" <- ")));
}

/// Sample one thread's top frames repeatedly and report whether it MOVES.
///
/// A single stack sample cannot tell the two hang shapes apart, and they need opposite fixes:
///   * frozen  - the thread is genuinely blocked, and whatever it waits on is the bug;
///   * moving  - the thread is running fine and our step marker is simply not being reached,
///               i.e. the game stopped calling the hook we pump from. Nothing is deadlocked.
/// Every previous investigation of this hang read one sample of MAIN parked in a message-wait and
/// argued about which it was. Eight samples over ~1.2s settles it in the log instead.
unsafe fn probe_liveness(label: &str, tid: u32) -> bool {
    const SAMPLES: usize = 8;
    let mut tops: Vec<usize> = Vec::with_capacity(SAMPLES);
    let mut depths: Vec<usize> = Vec::with_capacity(SAMPLES);
    for _ in 0..SAMPLES {
        let mut frames = [0usize; MAX_FRAMES];
        let n = walk_thread(tid, &mut frames);
        if n > 0 {
            tops.push(frames[0]);
            depths.push(n);
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
    if tops.is_empty() {
        crate::tools::log(&format!("[watchdog] {label} liveness (tid {tid}): <no samples>"));
        return false;
    }
    let distinct_tops = {
        let mut v = tops.clone();
        v.sort_unstable();
        v.dedup();
        v.len()
    };
    let distinct_depths = {
        let mut v = depths.clone();
        v.sort_unstable();
        v.dedup();
        v.len()
    };
    // Depth changing is the stronger signal: a spin inside one function keeps the same top frame
    // but a thread doing real work moves up and down the stack.
    let running = distinct_tops > 1 || distinct_depths > 1;
    let verdict = if running {
        "RUNNING (stack moves - the pump is not being called; this is NOT a deadlock)"
    } else {
        "FROZEN (identical stack every sample - genuinely blocked)"
    };
    crate::tools::log(&format!(
        "[watchdog] {label} liveness (tid {tid}): {} samples, {distinct_tops} distinct top frames, {distinct_depths} distinct depths -> {verdict}",
        tops.len()
    ));
    crate::tools::log(&format!("[watchdog] {label} top frame now: {}", describe_addr(tops[tops.len() - 1])));
    running
}

/// Dump EVERY thread in the process. The main/render pair kept showing two VICTIMS - render queued
/// on a d3d11 internal wait, main queued behind render - while whichever thread actually holds the
/// resource was never in the picture. The culprit can only hide if we do not look at it.
unsafe fn dump_all_threads() {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
    // ToolHelp is behind a windows-sys feature we don't enable; manual FFI, per this file's style.
    #[repr(C)]
    struct ThreadEntry32 {
        dw_size: u32,
        cnt_usage: u32,
        th32_thread_id: u32,
        th32_owner_process_id: u32,
        tp_base_pri: i32,
        tp_delta_pri: i32,
        dw_flags: u32,
    }
    extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut c_void;
        fn Thread32First(snap: *mut c_void, entry: *mut ThreadEntry32) -> i32;
        fn Thread32Next(snap: *mut c_void, entry: *mut ThreadEntry32) -> i32;
    }
    const TH32CS_SNAPTHREAD: u32 = 0x0000_0004;
    const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;

    let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
    if snap == INVALID_HANDLE_VALUE {
        crate::tools::log("[watchdog] all-threads: snapshot failed");
        return;
    }
    let (pid, me) = (GetCurrentProcessId(), GetCurrentThreadId());
    let mut te: ThreadEntry32 = std::mem::zeroed();
    te.dw_size = std::mem::size_of::<ThreadEntry32>() as u32;
    let mut shown = 0usize;
    let mut ok = Thread32First(snap, &mut te);
    while ok != 0 && shown < 64 {
        if te.th32_owner_process_id == pid && te.th32_thread_id != me {
            let mut frames = [0usize; MAX_FRAMES];
            let n = walk_thread(te.th32_thread_id, &mut frames);
            if n > 0 {
                let body: Vec<String> = frames[..n].iter().map(|&a| describe_addr(a)).collect();
                let line = body.join(" <- ");
                // Flag the interesting ones so the culprit jumps out of ~40 lines of parked
                // threadpool waits: anything touching the D3D runtime or our own code.
                let mark = if line.contains("d3d11") || line.contains("dxgi") || line.contains("trackside") {
                    " ***"
                } else {
                    ""
                };
                crate::tools::log(&format!("[watchdog] thread {}{mark}: {line}", te.th32_thread_id));
                shown += 1;
            }
        }
        ok = Thread32Next(snap, &mut te);
    }
    CloseHandle(snap);
    crate::tools::log(&format!("[watchdog] all-threads dump complete ({shown} threads)"));
}

pub fn spawn_hang_watchdog() {
    std::thread::spawn(|| {
        let (mut last_main, mut last_frame) = (0usize, 0usize);
        let (mut rep_main, mut rep_frame) = (false, false);
        let mut rep_all = false;
        // MAIN was still moving when sampled: a long load (a new career's first story took ~5 s
        // on 2026-12-01), not a hang. Render stalls with it because Present is not called.
        let mut main_running = false;
        loop {
            // 1 s poll (~2 s to report). The first version polled every 8 s and reported nothing
            // in practice: someone watching a frozen screen kills the game well inside that
            // window. A hang watchdog has to beat the user's patience, not a network timeout.
            std::thread::sleep(std::time::Duration::from_millis(2500));
            let now_main = step_seq();
            let now_frame = FRAME_SEQ.load(Ordering::Relaxed);

            if now_main == last_main && now_main != 0 {
                if !rep_main {
                    rep_main = true;
                    crate::tools::log(&format!(
                        "[watchdog] MAIN THREAD STALLED — no step for ~5s; last step: '{}' (seq {})",
                        last_step(),
                        now_main
                    ));
                    unsafe {
                        let tid = MAIN_TID.load(Ordering::Relaxed);
                        dump_thread("MAIN", tid);
                        main_running = probe_liveness("MAIN", tid);
                    }
                }
            } else {
                rep_main = false;
            }

            if now_frame == last_frame && now_frame != 0 {
                if !rep_frame {
                    rep_frame = true;
                    crate::tools::log(&format!(
                        "[watchdog] RENDER THREAD STALLED — no overlay frame for ~5s (frame {});                          last UI step: '{}'; main thread {}",
                        now_frame,
                        last_ui_step(),
                        if now_main == last_main { "ALSO stalled" } else { "still running" }
                    ));
                    // The stack below has no symbols and detour trampolines break its unwind info,
                    // so "no trackside frames" proves nothing. This marker does: it says whether
                    // the render thread is in our draw code, in the game's Present, or was never
                    // handed another frame at all.
                    {
                        use hudhook::hooks::dx11::{present_stage_name, PRESENT_STAGE};
                        let stage = PRESENT_STAGE.load(Ordering::Relaxed);
                        crate::tools::log(&format!(
                            "[watchdog] RENDER position: {}",
                            present_stage_name(stage)
                        ));
                    }
                    unsafe { dump_thread("RENDER", RENDER_TID.load(Ordering::Relaxed)) };
                }
            } else {
                rep_frame = false;
            }

            // Both down at once means the two dumps above are showing VICTIMS - the holder of
            // whatever they are queued on is some third thread. Sweep them all, once per episode.
            if rep_main && rep_frame && !rep_all {
                rep_all = true;
                if main_running {
                    crate::tools::log("[watchdog] all-threads dump skipped (MAIN is running: a long load, not a hang)");
                } else {
                    unsafe { dump_all_threads() };
                }
            } else if !rep_main && !rep_frame {
                rep_all = false;
            }

            last_main = now_main;
            last_frame = now_frame;
        }
    });
}

fn crumb_name(c: u32) -> &'static str {
    match c {
        0 => "none (crashed outside our hooks)",
        1 => "boot: graphics::install",
        2 => "boot: display::install",
        3 => "boot: display::install_window",
        4 => "boot: cyspring::install",
        11 => "display::on_get_width (Gallop.Screen.get_Width)",
        12 => "display::on_get_height (Gallop.Screen.get_Height)",
        13 => "display::on_set_resolution (UnityEngine.Screen.SetResolution)",
        14 => "display::on_resize_ui (UIManager.ChangeResizeUIForPC)",
        15 => "display::apply_ui_scale (CanvasScaler array)",
        16 => "display::recreate_RT (CreateRenderTextureFromScreen)",
        21 => "graphics::on_apply_quality (ApplyGraphicsQuality)",
        31 => "cyspring::on_init (CySpringController.Init)",
        _ => "?",
    }
}

fn write_crash(msg: &str) {
    use std::fs::OpenOptions;
    use std::io::Write;
    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(crate::paths::log_file("trackside-crash.log"))
    {
        let _ = writeln!(f, "{msg}");
    }
}

/// Resolve which loaded module an address belongs to → (file name, offset from module base).
unsafe fn module_for(addr: usize) -> (String, usize) {
    let mut hmod: HMODULE = std::ptr::null_mut();
    let ok = GetModuleHandleExW(
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        addr as *const u16,
        &mut hmod,
    );
    if ok == 0 || hmod.is_null() {
        return ("<unknown>".into(), addr);
    }
    let mut buf = [0u16; 260];
    let n = GetModuleFileNameW(hmod, buf.as_mut_ptr(), buf.len() as u32) as usize;
    let path = String::from_utf16_lossy(&buf[..n.min(buf.len())]);
    let name = path.rsplit(['\\', '/']).next().unwrap_or(&path).to_string();
    (name, addr.wrapping_sub(hmod as usize))
}

unsafe extern "system" fn handler(info: *const ExceptionPointers) -> i32 {
    const CONTINUE_SEARCH: i32 = 0; // let Windows / WER crash normally after we log
    if info.is_null() {
        return CONTINUE_SEARCH;
    }
    let rec = (*info).record;
    if rec.is_null() {
        return CONTINUE_SEARCH;
    }
    let code = (*rec).code;
    let addr = (*rec).address as usize;
    let (module, off) = module_for(addr);
    let bc = BREADCRUMB.load(Ordering::Relaxed);
    // granular string step (if any hook stamped one)
    let cp = CRUMB_PTR.load(Ordering::Relaxed);
    let cl = CRUMB_LEN.load(Ordering::Relaxed);
    let step_str: String = if cp != 0 && cl > 0 && cl < 256 {
        std::str::from_utf8(std::slice::from_raw_parts(cp as *const u8, cl))
            .unwrap_or("<bad>")
            .to_string()
    } else {
        "(none)".into()
    };

    let mut extra = String::new();
    // 0xC0000005 = access violation → record read/write/execute + the bad data address.
    if code == 0xC000_0005 && (*rec).num_params >= 2 {
        let kind = match (*rec).info[0] {
            0 => "read",
            1 => "write",
            8 => "execute",
            _ => "?",
        };
        let at = (*rec).info[1];
        extra = format!("\n  access violation: {kind} at 0x{at:016x}");
    }

    // Write the primary record FIRST and unwind afterwards, even though one block would read
    // better. RtlLookupFunctionEntry takes ntdll's dynamic function-table lock, which IL2CPP also
    // takes — the watchdog already had to be restructured around that. If we fault while that lock
    // is held, unwinding here DEADLOCKS, and doing it first would trade every crash record we
    // currently get for a hang with no log at all. The stack is a bonus; the record is not.
    write_crash(&format!(
        "\n=== CRASH ===\n  code   : 0x{code:08x}\n  at     : 0x{addr:016x}  ({module} + 0x{off:x})\n  hook   : [{bc}] {}\n  step   : {step_str}{extra}",
        crumb_name(bc)
    ));

    // Who jumped here? For a corrupted trampoline the faulting address is meaningless garbage and
    // the CALLER is the whole answer.
    let mut frames = [0usize; MAX_FRAMES];
    let n = walk_context((*info).context, &mut frames);
    if n == 0 {
        write_crash("  stack  : (unavailable)\n=============");
    } else {
        let mut s = String::from("  stack  : ");
        for (i, f) in frames[..n].iter().enumerate() {
            let (m, o) = module_for(*f);
            if i > 0 {
                s.push_str(" <- ");
            }
            s.push_str(&format!("{m}+0x{o:x}"));
        }
        s.push_str("\n=============");
        write_crash(&s);
    }
    // Hand the exception to whoever we displaced — normally Unity's handler, which writes the
    // module list and its own stack walk to Player.log. Only one top-level filter can be
    // installed, so without this chaining, arming ours DELETES the game's crash report; both are
    // worth having (ours knows the breadcrumb, Unity's knows the managed side).
    let prev = PREV_FILTER.load(Ordering::Relaxed);
    if prev != 0 {
        let f: unsafe extern "system" fn(*const ExceptionPointers) -> i32 = std::mem::transmute(prev);
        return f(info);
    }
    CONTINUE_SEARCH
}

/// The filter we displaced, so `handler` can chain to it. See the call site above.
static PREV_FILTER: AtomicUsize = AtomicUsize::new(0);

/// Install our filter, remembering the one it replaced (unless that is already ours).
fn arm() {
    unsafe {
        if let Some(prev) = SetUnhandledExceptionFilter(Some(handler)) {
            if prev as usize != handler as usize {
                PREV_FILTER.store(prev as usize, Ordering::Relaxed);
            }
        }
    }
}

/// Arm the crash detector. Re-armed a few times because the game's own crash handler
/// (Unity) installs later and would otherwise replace ours.
///
/// Process-once: the hachimi variant arms this from `hachimi_init` (before the engine boots, so an
/// early crash is still captured) and boot arms it again at step 4. Re-running the whole body would
/// stack a second re-arm thread and a second panic hook for no gain.
pub fn install() {
    static ARMED: AtomicBool = AtomicBool::new(false);
    if ARMED.swap(true, Ordering::SeqCst) {
        return;
    }
    arm();
    // Rust panics NEVER reach the SEH filter under panic=abort (the runtime __fastfails),
    // which is why panic crashes used to leave an empty log. A panic hook still runs first —
    // capture the message + location + last breadcrumb, THEN let the abort proceed.
    std::panic::set_hook(Box::new(|info| {
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "<unknown location>".into());
        let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "<non-string panic payload>".into()
        };
        let step = {
            let cp = CRUMB_PTR.load(Ordering::Relaxed);
            let cl = CRUMB_LEN.load(Ordering::Relaxed);
            if cp != 0 && cl > 0 && cl < 256 {
                unsafe {
                    std::str::from_utf8(std::slice::from_raw_parts(cp as *const u8, cl))
                        .unwrap_or("<bad>")
                        .to_string()
                }
            } else {
                "(none)".into()
            }
        };
        write_crash(&format!("RUST PANIC at {loc}\n  message: {msg}\n  last step: {step}"));
    }));
    write_crash("--- trackside crash detector armed ---");
    std::thread::spawn(|| {
        for delay in [2u64, 6, 12] {
            std::thread::sleep(std::time::Duration::from_secs(delay));
            arm();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU32};
    use std::sync::Arc;

    fn churn(depth: u32, acc: &mut u64) {
        let mut buf = [0u8; 64];
        buf[(depth % 64) as usize] = depth as u8;
        *acc = acc.wrapping_add(std::hint::black_box(buf)[(depth % 64) as usize] as u64);
        if depth > 0 {
            churn(depth - 1, acc);
        }
    }

    // The 2026-12-01 crash: unwinding a thread that keeps running. Walk a thread whose stack
    // grows and shrinks constantly, many times over; it must never fault.
    #[test]
    fn walking_a_running_thread_never_faults() {
        let stop = Arc::new(AtomicBool::new(false));
        let tid = Arc::new(AtomicU32::new(0));
        let (s2, t2) = (stop.clone(), tid.clone());
        let worker = std::thread::spawn(move || {
            t2.store(unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }, Ordering::SeqCst);
            let mut acc = 0u64;
            let mut i = 0u32;
            while !s2.load(Ordering::Relaxed) {
                churn(i % 200, &mut acc);
                i = i.wrapping_add(7);
            }
            acc
        });
        while tid.load(Ordering::SeqCst) == 0 {
            std::thread::yield_now();
        }
        let mut walked = 0;
        for _ in 0..5000 {
            let mut frames = [0usize; MAX_FRAMES];
            if unsafe { walk_thread(tid.load(Ordering::SeqCst), &mut frames) } > 0 {
                walked += 1;
            }
        }
        stop.store(true, Ordering::Relaxed);
        worker.join().unwrap();
        assert!(walked > 4000, "only {walked} of 5000 walks returned frames");
    }
}
