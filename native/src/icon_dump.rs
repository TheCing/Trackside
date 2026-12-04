//! In-process icon ripper — the offline path is dead (Global encrypts both the meta index
//! and the UnityFS block data), but while the game is SHOWING art, the decoded textures
//! are sitting in VRAM with their asset names intact. So:
//!
//!   main thread (pump, via ui_tempo's TweenManager detour):
//!     UnityEngine.Resources.FindObjectsOfTypeAll(typeof(Texture2D)) → walk every loaded
//!     texture, read name/size/native pointer, write an inventory log, queue matches.
//!   render thread (render_pump, called from HeavenOverlay::render):
//!     for each queued texture: CopyResource → staging → Map → save raw pixels to
//!     `trackside-icons/_dump/<name>_<W>x<H>.rgba`. The immediate context is single-
//!     threaded and lives on the render thread, so the readback MUST happen there.
//!
//! Curation into `trackside-icons/rank/<id>.rgba` etc. happens offline afterwards (the
//! inventory names the assets; a Python pass converts/resizes/renames).
//!
//! Trigger from the screen that shows the art you want: the career-complete screen has the
//! rank emblem loaded; the skill-learn screen has every shop skill icon loaded.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use once_cell::sync::Lazy;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Texture2D, D3D11_CPU_ACCESS_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_TYPELESS, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
    DXGI_FORMAT_BC1_TYPELESS, DXGI_FORMAT_BC1_UNORM, DXGI_FORMAT_BC1_UNORM_SRGB,
    DXGI_FORMAT_BC3_TYPELESS, DXGI_FORMAT_BC3_UNORM, DXGI_FORMAT_BC3_UNORM_SRGB,
    DXGI_FORMAT_R8G8B8A8_TYPELESS, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
};

use crate::il2cpp;
use crate::tools::log_to;

const LOG: &str = "trackside-icon-dump.txt";
const SCAN_LOG: &str = "trackside-scenario-scan.txt";

/// FNV-1a 64-bit — content hash for winner-render filenames (idempotent dedupe).
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

// ── crash fix: keep a queued texture's D3D resource alive across the main→render thread hop ─────
// pump() enumerates textures on the MAIN thread; render_pump() copies them on the RENDER thread a few
// frames later. On a static UI screen the textures sit still, so that's safe — but a live 3D scene
// (the Grand Concert finale) creates/destroys textures every frame, so a texture enumerated in pump()
// could be FREED before render_pump() copies it → use-after-free on the raw pointer → crash. Fix: take
// our own reference on the underlying D3D resource when we queue it (AddRef), and drop it after the
// copy (Release) — so a resource Unity frees mid-dump stays valid until we're done with it. The native
// ptr from GetNativeTexturePtr is an ID3D11Texture2D*, i.e. an IUnknown* — vtable[1]=AddRef, [2]=Release.
unsafe fn com_addref(p: usize) {
    if p == 0 {
        return;
    }
    let vt = *(p as *const *const usize);
    if vt.is_null() {
        return;
    }
    let f: extern "system" fn(usize) -> u32 = std::mem::transmute(*vt.add(1));
    f(p);
}
unsafe fn com_release(p: usize) {
    if p == 0 {
        return;
    }
    let vt = *(p as *const *const usize);
    if vt.is_null() {
        return;
    }
    let f: extern "system" fn(usize) -> u32 = std::mem::transmute(*vt.add(2));
    f(p);
}

/// Names we DON'T pull pixels for — pure noise, never art. Everything else that's *named* gets
/// dumped (curation is offline), so a new scenario like Grand Concert — whose icons are named
/// `tx_uTex_fl_singlemode_live_*` / `SingleModeScenarioLive_tex` / `dress_*`, matching no old
/// allow-list — comes through automatically instead of only surviving as a whole-screen RenderTexture.
/// Currently just TextMeshPro SDF font atlases, which load in bulk and aren't images.
const SKIP: [&str; 2] = ["sdf atlas", "sdf_atlas"];

static DUMP_REQUESTED: AtomicBool = AtomicBool::new(false);
// (name, width, height, native ptr, is_render_texture)
static QUEUE: Lazy<Mutex<Vec<(String, u32, u32, usize, bool)>>> = Lazy::new(|| Mutex::new(Vec::new()));
static STATUS: Lazy<Mutex<String>> = Lazy::new(|| Mutex::new(String::new()));
// Winner content-hashes saved THIS process. We dedup against this, NOT the filesystem — a stale
// winner_<hash>.png left over from an earlier build/manual export must never shadow a real save.
static WINNER_SEEN: Lazy<Mutex<std::collections::HashSet<u64>>> =
    Lazy::new(|| Mutex::new(std::collections::HashSet::new()));

/// Does this RenderTexture look like the Champions Meeting winner photo? The winner composites into
/// a large, near-square, NON-power-of-two RenderTarget (816x862 on the reference device). We match
/// that shape rather than a hardcoded size so a different resolution/screen doesn't silently miss —
/// while excluding the power-of-two scratch/temp RTs (1024x1024, 256x256, 2048x2048…) and the
/// wide/tall screenshot RTs (1920x1080, 1440x1920, 720x960…).
fn is_winner_like(w: u32, h: u32, is_rt: bool) -> bool {
    if !is_rt || w < 700 || h < 700 {
        return false;
    }
    let (lo, hi) = if w <= h { (w, h) } else { (h, w) };
    // Near-square: long side no more than 1.25x the short side (816x862 = 1.056; a full-screen
    // portrait like 1440x1920 = 1.33 is excluded).
    if hi * 100 > lo * 125 {
        return false;
    }
    // Exclude power-of-two squares (scratch/temp buffers are almost always pow2).
    !(w == h && w.is_power_of_two())
}

pub fn status() -> String {
    STATUS.lock().map(|s| s.clone()).unwrap_or_default()
}
fn set_status(s: impl Into<String>) {
    if let Ok(mut g) = STATUS.lock() {
        *g = s.into();
    }
}

/// UI: harvest every loaded texture matching the icon patterns.
pub fn request_dump() {
    DUMP_REQUESTED.store(true, Ordering::Relaxed);
    set_status("Dumping\u{2026} (open the screen that shows the art you want first)");
}

/// Call a 0-arg instance method returning i32 (get_width / get_height).
unsafe fn call_i32(obj: *mut c_void, m: il2cpp::Method) -> i32 {
    if obj.is_null() || m.is_null() {
        return 0;
    }
    let p = il2cpp::method_pointer(m);
    if p.is_null() {
        return 0;
    }
    let f: extern "C" fn(*mut c_void, *const c_void) -> i32 = std::mem::transmute(p);
    f(obj, m as *const c_void)
}

/// Call a 0-arg instance method returning a pointer-sized value (GetNativeTexturePtr).
unsafe fn call_ptr(obj: *mut c_void, m: il2cpp::Method) -> usize {
    if obj.is_null() || m.is_null() {
        return 0;
    }
    let p = il2cpp::method_pointer(m);
    if p.is_null() {
        return 0;
    }
    let f: extern "C" fn(*mut c_void, *const c_void) -> usize = std::mem::transmute(p);
    f(obj, m as *const c_void)
}

/// Call UnityEngine.Object.get_name → String.
unsafe fn obj_name(obj: *mut c_void, m: il2cpp::Method) -> String {
    if obj.is_null() || m.is_null() {
        return String::new();
    }
    let p = il2cpp::method_pointer(m);
    if p.is_null() {
        return String::new();
    }
    let f: extern "C" fn(*mut c_void, *const c_void) -> *mut c_void = std::mem::transmute(p);
    il2cpp::read_string(f(obj, m as *const c_void))
}

/// Resolve a 1-arg enumerator for "all loaded objects of type": managed method if it
/// survived stripping, else Unity's internal-call implementation (icalls aren't stripped).
unsafe fn resolve_find_all() -> (il2cpp::Method, *const c_void) {
    for (class, name) in [
        ("UnityEngine.Resources", "FindObjectsOfTypeAll"),
        ("UnityEngine.ResourcesAPIInternal", "FindObjectsOfTypeAll"),
        ("UnityEngine.ResourcesAPI", "FindObjectsOfTypeAll"),
    ] {
        let k = il2cpp::class(class);
        if !k.is_null() {
            let m = il2cpp::method(k, name, 1);
            if !m.is_null() {
                return (m, std::ptr::null());
            }
        }
    }
    for sig in [
        "UnityEngine.ResourcesAPIInternal::FindObjectsOfTypeAll",
        "UnityEngine.Resources::FindObjectsOfTypeAll",
    ] {
        let ic = il2cpp::resolve_icall(sig);
        if !ic.is_null() {
            return (std::ptr::null(), ic);
        }
    }
    (std::ptr::null(), std::ptr::null())
}

/// One-shot diagnostic (runs on each dump): log every class whose name hints at the Grand Concert
/// (scenario-live) finale, so we can identify the exact ViewController to hook for the SuperSkip
/// freeze guard — the analogue of SingleModeConfirmCompleteViewController for goal-complete. Uses
/// il2cpp::find_classes (metadata-only, main-thread-safe); needs no particular screen to be open.
fn log_scenario_diag() {
    let mut s = String::from("==== SCENARIO / LIVE / FINALE CLASS SCAN ====\n");
    for needle in ["ScenarioLive", "GrandLive", "Finale", "SingleModeScenario", "LiveViewController"] {
        let hits = il2cpp::find_classes(needle);
        s.push_str(&format!("\n-- '{needle}' ({} classes) --\n", hits.len()));
        for (full, k) in &hits {
            let parent = il2cpp::class_full_name(il2cpp::class_parent(*k));
            s.push_str(&format!("  {full}   <- {parent}\n"));
        }
    }
    // Dump the methods of the finale-flow classes (REAL names from the first scan) so we can pick the
    // earliest safe arm point for the event-skip freeze guard (RegisterDownload / BeginView on a
    // ViewController, or the open/setup on a dialog/phase).
    let mut targets: Vec<(String, il2cpp::Class)> = Vec::new();
    for pat in [
        "ScenarioLiveTop",             // SingleModeScenarioLiveTopController (+ GrandLive3DController)
        "GrandLive",                   // PhaseGrandLiveIn / PhaseGrandLive / PhaseAfterGrandLive
        "LiveViewController",          // Gallop.LiveViewController (the live player)
        "ScenarioLiveConfirmComplete", // DialogSingleModeScenarioLiveConfirmComplete
        "ScenarioLiveLiveResult",      // DialogSingleModeScenarioLiveLiveResult (rewards)
    ] {
        targets.extend(il2cpp::find_classes(pat));
    }
    for (full, k) in targets {
        s.push_str(&format!("\n== methods: {full} ==\n"));
        for m in il2cpp::class_methods(k) {
            s.push_str(&format!("   fn {m}\n"));
        }
    }
    log_to(SCAN_LOG, &s);
}

const SPRITE_MANIFEST: &str = "sprites_manifest.json";

/// UnityEngine.Rect (4 f32, x/y bottom-left origin + width/height) — the layout a boxed Rect stores.
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

/// Minimal JSON string literal (escape the manifest-relevant cases; sprite names can hold anything).
fn json_str(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// Enumerate loaded UnityEngine.Sprite objects and record, per atlas texture, each sprite's name +
/// textureRect — so an offline slicer can cut NAMED individual icons out of the dumped atlas .rgba
/// instead of blind alpha-islands. textureRect is read via runtime_invoke (boxed Rect, unboxed at
/// +0x10) to avoid the raw 16-byte struct-return ABI; get_texture is a plain pointer getter. Writes a
/// manifest to _dump/sprites_manifest.json. Main-thread only (boxing allocates) — called from pump().
fn dump_sprites() {
    unsafe {
        let sprite_k = il2cpp::class("UnityEngine.Sprite");
        let obj_k = il2cpp::class("UnityEngine.Object");
        if sprite_k.is_null() || obj_k.is_null() {
            return;
        }
        let get_name = il2cpp::method(obj_k, "get_name", 0);
        let get_texture = il2cpp::method(sprite_k, "get_texture", 0);
        let get_rect = il2cpp::method(sprite_k, "get_textureRect", 0);
        if get_name.is_null() || get_texture.is_null() || get_rect.is_null() {
            log_to(SCAN_LOG, "[sprites] method resolution failed (get_name/get_texture/get_textureRect)");
            return;
        }
        let get_tex_ptr = il2cpp::method_pointer(get_texture);
        if get_tex_ptr.is_null() {
            return;
        }
        let (find_all_m, find_all_ic) = resolve_find_all();
        let type_obj = il2cpp::type_object(sprite_k);
        if type_obj.is_null() || (find_all_m.is_null() && find_all_ic.is_null()) {
            return;
        }
        let arr = if !find_all_m.is_null() {
            il2cpp::runtime_invoke(find_all_m, std::ptr::null_mut(), &mut [type_obj])
        } else {
            let f: extern "C" fn(*mut c_void) -> *mut c_void = std::mem::transmute(find_all_ic);
            f(type_obj)
        };
        if arr.is_null() {
            return;
        }
        let count = *((arr as usize + 0x18) as *const i32);
        let dir = crate::paths::local_dir_migrated("trackside-icons", "heaven-icons").join("_dump");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(SPRITE_MANIFEST);
        // ACCUMULATE across dumps/screens: load the existing manifest, merge this screen's sprites in
        // (keyed atlas -> sprite name, latest rect wins), write the union. So you can stack many dumps
        // (even across game restarts — the file persists) and slice ONCE at the end. Delete
        // sprites_manifest.json to start a fresh library.
        let mut merged: std::collections::BTreeMap<String, std::collections::BTreeMap<String, Rect>> = Default::default();
        if let Ok(txt) = std::fs::read_to_string(&path) {
            if let Ok(serde_json::Value::Object(obj)) = serde_json::from_str::<serde_json::Value>(&txt) {
                for (atlas, arr) in obj {
                    if let serde_json::Value::Array(items) = arr {
                        let m = merged.entry(atlas).or_default();
                        for it in items {
                            let nm = it.get("name").and_then(|v| v.as_str()).unwrap_or("");
                            if nm.is_empty() {
                                continue;
                            }
                            let g = |k: &str| it.get(k).and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                            m.insert(nm.to_string(), Rect { x: g("x"), y: g("y"), w: g("w"), h: g("h") });
                        }
                    }
                }
            }
        }
        let before: usize = merged.values().map(|v| v.len()).sum();
        for i in 0..count.clamp(0, 200_000) as usize {
            let sp = *((arr as usize + 0x20 + i * 8) as *const *mut c_void);
            if sp.is_null() {
                continue;
            }
            let name = obj_name(sp, get_name);
            if name.is_empty() {
                continue;
            }
            // atlas texture — plain pointer-returning getter (no struct ABI)
            let f: extern "C" fn(*mut c_void, *const c_void) -> *mut c_void = std::mem::transmute(get_tex_ptr);
            let tex = f(sp, get_texture as *const c_void);
            if tex.is_null() {
                continue;
            }
            let atlas = obj_name(tex, get_name);
            if atlas.is_empty() {
                continue;
            }
            // textureRect — boxed via runtime_invoke, unbox the 4 f32 after the object header (0x10)
            let boxed = il2cpp::runtime_invoke(get_rect, sp, &mut []);
            if boxed.is_null() {
                continue;
            }
            let r = *((boxed as usize + 0x10) as *const Rect);
            if !(r.w.is_finite() && r.h.is_finite() && r.w > 0.0 && r.h > 0.0 && r.w < 1.0e5 && r.h < 1.0e5) {
                continue;
            }
            merged.entry(atlas).or_default().insert(name, r);
        }
        // write the union: { "<atlas>": [ {name,x,y,w,h}, ... ], ... }
        let mut js = String::from("{\n");
        for (ai, (atlas, sprites)) in merged.iter().enumerate() {
            if ai > 0 {
                js.push_str(",\n");
            }
            js.push_str(&format!("  {}: [\n", json_str(atlas)));
            for (si, (nm, r)) in sprites.iter().enumerate() {
                js.push_str(&format!(
                    "    {{\"name\": {}, \"x\": {}, \"y\": {}, \"w\": {}, \"h\": {}}}{}\n",
                    json_str(nm), r.x, r.y, r.w, r.h,
                    if si + 1 < sprites.len() { "," } else { "" }
                ));
            }
            js.push_str("  ]");
        }
        js.push_str("\n}\n");
        let total: usize = merged.values().map(|v| v.len()).sum();
        match std::fs::write(&path, js.as_bytes()) {
            Ok(()) => log_to(SCAN_LOG, &format!("[sprites] +{} new this dump; manifest now {} atlas(es), {total} sprites -> _dump/{SPRITE_MANIFEST}", total.saturating_sub(before), merged.len())),
            Err(e) => log_to(SCAN_LOG, &format!("[sprites] manifest write failed: {e}")),
        }
    }
}

/// Main-thread pump: enumerate textures, log the inventory, queue matches for readback.
pub fn pump() {
    if !DUMP_REQUESTED.swap(false, Ordering::Relaxed) {
        return;
    }
    unsafe {
        let tex_k = il2cpp::class("UnityEngine.Texture2D");
        let obj_k = il2cpp::class("UnityEngine.Object");
        if tex_k.is_null() || obj_k.is_null() {
            set_status("UnityEngine classes not found (dump aborted)");
            return;
        }
        let (find_all_m, find_all_ic) = resolve_find_all();
        let get_name = il2cpp::method(obj_k, "get_name", 0);
        // width/height/GetNativeTexturePtr all live on the base UnityEngine.Texture, so resolving
        // there works for Texture2D AND RenderTexture.
        let texture_k = il2cpp::class("UnityEngine.Texture");
        let get_w = il2cpp::method(texture_k, "get_width", 0);
        let get_h = il2cpp::method(texture_k, "get_height", 0);
        let get_native = il2cpp::method(texture_k, "GetNativeTexturePtr", 0);
        let native_ic = if get_native.is_null() {
            il2cpp::resolve_icall("UnityEngine.Texture::GetNativeTexturePtr")
        } else {
            std::ptr::null()
        };
        // Diagnose precisely instead of one vague status: name what's missing and dump the
        // candidate classes' real method lists to the log for the next wiring pass.
        let missing_find = find_all_m.is_null() && find_all_ic.is_null();
        let missing_native = get_native.is_null() && native_ic.is_null();
        if missing_find || get_name.is_null() || missing_native {
            let mut diag = format!(
                "RESOLUTION FAILED: find_all={} get_name={} native_ptr={}\n",
                !missing_find,
                !get_name.is_null(),
                !missing_native
            );
            for cname in ["UnityEngine.Resources", "UnityEngine.ResourcesAPIInternal", "UnityEngine.Texture", "UnityEngine.Object"] {
                let k = il2cpp::class(cname);
                diag.push_str(&format!("\n-- {cname} (found: {})\n", !k.is_null()));
                if !k.is_null() {
                    for m in il2cpp::class_methods(k) {
                        diag.push_str(&format!("   fn {m}\n"));
                    }
                }
            }
            log_to(LOG, &diag);
            set_status("Resolution failed — details in trackside-logs/trackside-icon-dump.txt");
            return;
        }
        let mut inv = String::from("==== TEXTURE INVENTORY ====\n");
        let mut queued = 0;
        // FindObjectsOfTypeAll can return the same named atlas more than once; dedupe (name,size) so
        // we don't queue/write it twice.
        let mut seen: std::collections::HashSet<(String, u32, u32)> = std::collections::HashSet::new();
        // Two passes: Texture2D (icon patterns only) and RenderTexture (rip ALL — these are the
        // game's live render captures, e.g. the Twinkle Monthly Extra winner photo, few in number
        // and often unnamed, so we can't filter by name). RenderTexture is a SIBLING of Texture2D
        // under UnityEngine.Texture, so a Texture2D-only enumeration never sees it.
        for (cname, rip_all) in [("UnityEngine.Texture2D", false), ("UnityEngine.RenderTexture", true)] {
            let k = il2cpp::class(cname);
            if k.is_null() {
                inv.push_str(&format!("\n-- {cname}: class not found --\n"));
                continue;
            }
            let type_obj = il2cpp::type_object(k);
            if type_obj.is_null() {
                continue;
            }
            let arr = if !find_all_m.is_null() {
                il2cpp::runtime_invoke(find_all_m, std::ptr::null_mut(), &mut [type_obj])
            } else {
                let f: extern "C" fn(*mut c_void) -> *mut c_void = std::mem::transmute(find_all_ic);
                f(type_obj)
            };
            if arr.is_null() {
                continue;
            }
            // IL2CPP array: max_length @0x18, elements @0x20 (8-byte refs).
            let count = *((arr as usize + 0x18) as *const i32);
            inv.push_str(&format!("\n-- {cname} ({count}) --\n"));
            for i in 0..count.clamp(0, 65536) as usize {
                let tex = *((arr as usize + 0x20 + i * 8) as *const *mut c_void);
                if tex.is_null() {
                    continue;
                }
                let mut name = obj_name(tex, get_name);
                // Skip unnamed Texture2Ds (asset noise); KEEP unnamed RenderTextures (the winner
                // capture is often unnamed) — give them a filesystem-safe placeholder.
                if name.is_empty() {
                    if !rip_all {
                        continue;
                    }
                    name = format!("RenderTexture_{i}");
                }
                let w = call_i32(tex, get_w) as u32;
                let h = call_i32(tex, get_h) as u32;
                inv.push_str(&format!("{name}\t{w}x{h}{}\n", if rip_all { "\t[RT]" } else { "" }));
                // Rip every named Texture2D and every RenderTexture (curation is offline), minus known
                // noise (SDF font atlases). RTs get a bigger cap (a screen capture > an icon); the 4096
                // Texture2D cap admits the big UI atlases (e.g. Common_tex 4096x2048) the old 2048 cap
                // dropped.
                let max = if rip_all { 8192 } else { 4096 };
                let noise = {
                    let l = name.to_lowercase();
                    SKIP.iter().any(|p| l.contains(p))
                };
                if !noise && w > 0 && h > 0 && w <= max && h <= max && seen.insert((name.clone(), w, h)) {
                    let native = if !get_native.is_null() {
                        call_ptr(tex, get_native)
                    } else {
                        // Instance icall ABI: plain native fn taking `this`.
                        let f: extern "C" fn(*mut c_void) -> usize = std::mem::transmute(native_ic);
                        f(tex)
                    };
                    if native != 0 {
                        if let Ok(mut q) = QUEUE.lock() {
                            // Hold a D3D ref until render_pump copies it (see com_addref) so a
                            // texture Unity frees before then can't be use-after-free'd.
                            com_addref(native);
                            // `rip_all` is the RenderTexture pass — the winner is an RT.
                            q.push((name, w, h, native, rip_all));
                            queued += 1;
                        }
                    }
                }
            }
        }
        log_to(LOG, &inv);
        log_scenario_diag();
        dump_sprites();
        set_status(format!("{queued} textures queued \u{2014} pixels land next frames in trackside-icons/_dump/"));
    }
}

// ── BC1 / BC3 block decompression (the game's UI art is DXT-compressed) ────────

/// Expand the two RGB565 endpoints of a BC1-style colour block into the 4-colour palette.
fn bc_palette(c0: u16, c1: u16, four_color: bool) -> [[u8; 4]; 4] {
    let e = |c: u16| {
        [
            (((c >> 11) & 31) as u32 * 255 / 31) as u8,
            (((c >> 5) & 63) as u32 * 255 / 63) as u8,
            ((c & 31) as u32 * 255 / 31) as u8,
            255,
        ]
    };
    let (p0, p1) = (e(c0), e(c1));
    let mix = |a: u8, b: u8, num: u32, den: u32| (((a as u32) * num + (b as u32) * (den - num)) / den) as u8;
    if four_color || c0 > c1 {
        [
            p0,
            p1,
            [mix(p0[0], p1[0], 2, 3), mix(p0[1], p1[1], 2, 3), mix(p0[2], p1[2], 2, 3), 255],
            [mix(p0[0], p1[0], 1, 3), mix(p0[1], p1[1], 1, 3), mix(p0[2], p1[2], 1, 3), 255],
        ]
    } else {
        [
            p0,
            p1,
            [mix(p0[0], p1[0], 1, 2), mix(p0[1], p1[1], 1, 2), mix(p0[2], p1[2], 1, 2), 255],
            [0, 0, 0, 0], // BC1 punch-through transparent
        ]
    }
}

/// Decode one 4x4 colour block (8 bytes, BC1 layout) into `px`.
fn decode_color_block(b: &[u8], four_color: bool, px: &mut [[u8; 4]; 16]) {
    let c0 = u16::from_le_bytes([b[0], b[1]]);
    let c1 = u16::from_le_bytes([b[2], b[3]]);
    let pal = bc_palette(c0, c1, four_color);
    let idx = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
    for i in 0..16 {
        px[i] = pal[((idx >> (i * 2)) & 3) as usize];
    }
}

/// Decode one BC3 block (16 bytes): 8-byte interpolated alpha + BC1 colour (always 4-colour).
fn decode_bc3_block(b: &[u8], px: &mut [[u8; 4]; 16]) {
    decode_color_block(&b[8..16], true, px);
    let (a0, a1) = (b[0] as u32, b[1] as u32);
    // 16 3-bit alpha indices packed little-endian across 6 bytes.
    let bits = u64::from_le_bytes([b[2], b[3], b[4], b[5], b[6], b[7], 0, 0]);
    for i in 0..16 {
        let code = ((bits >> (i * 3)) & 7) as u32;
        let a = match code {
            0 => a0,
            1 => a1,
            c if a0 > a1 => ((8 - c) * a0 + (c - 1) * a1) / 7,
            6 => 0,
            7 => 255,
            c => ((6 - c) * a0 + (c - 1) * a1) / 5,
        };
        px[i][3] = a as u8;
    }
}

/// Decode a full BC1/BC3 mapped surface into a tightly-packed RGBA buffer.
fn decode_bc_surface(data: *const u8, row_pitch: u32, w: u32, h: u32, bc3: bool) -> Vec<u8> {
    let block_bytes = if bc3 { 16 } else { 8 };
    let blocks_w = (w as usize + 3) / 4;
    let mut out = vec![0u8; (w * h * 4) as usize];
    let mut px = [[0u8; 4]; 16];
    for by in 0..(h as usize + 3) / 4 {
        let row = unsafe { data.add(by * row_pitch as usize) };
        for bx in 0..blocks_w {
            let block = unsafe { std::slice::from_raw_parts(row.add(bx * block_bytes), block_bytes) };
            if bc3 {
                decode_bc3_block(block, &mut px);
            } else {
                decode_color_block(block, false, &mut px);
            }
            for i in 0..16 {
                let (x, y) = (bx * 4 + i % 4, by * 4 + i / 4);
                if x < w as usize && y < h as usize {
                    let o = (y * w as usize + x) * 4;
                    out[o..o + 4].copy_from_slice(&px[i]);
                }
            }
        }
    }
    out
}

/// Render-thread pump: staging-copy queued textures and write raw pixels to disk.
/// A few per frame keeps the frame-time hit invisible.
pub fn render_pump() {
    let batch: Vec<(String, u32, u32, usize, bool)> = {
        let Ok(mut q) = QUEUE.lock() else { return };
        if q.is_empty() {
            return;
        }
        let n = q.len().min(8); // drain a few more per frame → shorter live-alive window
        q.drain(..n).collect()
    };
    let (Some(device), Some(context)) = (crate::intro_player::device(), crate::intro_player::context()) else {
        set_status("No captured D3D11 device (banner build required)");
        // Release the refs we took in pump() for everything we'll never copy (batch + the rest).
        unsafe {
            for (_, _, _, native, _) in &batch {
                com_release(*native);
            }
            if let Ok(mut q) = QUEUE.lock() {
                for (_, _, _, native, _) in q.drain(..) {
                    com_release(native);
                }
            }
        }
        return;
    };
    let dir = crate::paths::local_dir_migrated("trackside-icons", "heaven-icons").join("_dump");
    let _ = std::fs::create_dir_all(&dir);
    for (name, w, h, native, is_rt) in batch {
        unsafe {
            let src: ID3D11Texture2D = std::mem::transmute_copy(&native);
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            src.GetDesc(&mut desc);
            // Multisampled render targets can't be CopyResource'd to a non-MSAA staging texture.
            // Rare for a display capture (usually already resolved), so log & skip rather than add
            // a resolve pass for now — the log tells us if we ever need one.
            if desc.SampleDesc.Count > 1 {
                log_to(LOG, &format!("SKIP {name} — MSAA x{} (needs resolve)", desc.SampleDesc.Count));
                continue; // `src` drops here → releases the ref we took in pump()
            }
            // Plain 32-bit reads directly; BC1/BC3 (the game's usual UI compression) decode
            // on the CPU. Anything else (BC7 etc.) is logged so we know what to add.
            #[derive(Clone, Copy, PartialEq)]
            enum Fmt {
                Rgba,
                Bgra,
                Bc1,
                Bc3,
            }
            let fmt = match desc.Format {
                // TYPELESS variants are the same byte layout as UNORM — RenderTextures report
                // these (the game's camera captures come through as R8G8B8A8_TYPELESS).
                DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB | DXGI_FORMAT_R8G8B8A8_TYPELESS => Fmt::Rgba,
                DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB | DXGI_FORMAT_B8G8R8A8_TYPELESS => Fmt::Bgra,
                DXGI_FORMAT_BC1_UNORM | DXGI_FORMAT_BC1_UNORM_SRGB | DXGI_FORMAT_BC1_TYPELESS => Fmt::Bc1,
                DXGI_FORMAT_BC3_UNORM | DXGI_FORMAT_BC3_UNORM_SRGB | DXGI_FORMAT_BC3_TYPELESS => Fmt::Bc3,
                _ => {
                    log_to(LOG, &format!("SKIP {name} — format {:?}", desc.Format));
                    continue; // `src` drops → releases our ref
                }
            };
            let mut sdesc = desc;
            sdesc.Usage = D3D11_USAGE_STAGING;
            sdesc.BindFlags = 0;
            sdesc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            sdesc.MiscFlags = 0;
            sdesc.MipLevels = 1;
            sdesc.ArraySize = 1;
            let mut staging: Option<ID3D11Texture2D> = None;
            if device.CreateTexture2D(&sdesc, None, Some(&mut staging)).is_err() {
                continue; // `src` drops → releases our ref
            }
            let Some(staging) = staging else {
                continue; // `src` drops → releases our ref
            };
            context.CopySubresourceRegion(&staging, 0, 0, 0, 0, &src, 0, None);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            if context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).is_ok() {
                let out = match fmt {
                    Fmt::Bc1 => decode_bc_surface(mapped.pData as *const u8, mapped.RowPitch, w, h, false),
                    Fmt::Bc3 => decode_bc_surface(mapped.pData as *const u8, mapped.RowPitch, w, h, true),
                    Fmt::Rgba | Fmt::Bgra => {
                        let mut out = Vec::with_capacity((w * h * 4) as usize);
                        for row in 0..h {
                            let rp = (mapped.pData as usize + (row * mapped.RowPitch) as usize) as *const u8;
                            let line = std::slice::from_raw_parts(rp, (w * 4) as usize);
                            if fmt == Fmt::Rgba {
                                out.extend_from_slice(line);
                            } else {
                                for px in line.chunks_exact(4) {
                                    out.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
                                }
                            }
                        }
                        out
                    }
                };
                context.Unmap(&staging, 0);
                let safe: String = name.chars().map(|c| if c.is_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
                // .rgba feeds the rank-icon curation script (which expects the raw bottom-up D3D
                // rows); .png is for eyeballing, so flip it top-down here.
                let _ = std::fs::write(dir.join(format!("{safe}_{w}x{h}.rgba")), &out);
                let stride = (w * 4) as usize;
                let mut flipped = Vec::with_capacity(out.len());
                for row in (0..h as usize).rev() {
                    flipped.extend_from_slice(&out[row * stride..row * stride + stride]);
                }
                let png = crate::png::encode_rgba(w as u32, h as u32, &flipped);
                let _ = std::fs::write(dir.join(format!("{safe}_{w}x{h}.png")), &png);
                // Champions Meeting "Twinkle Monthly Extra" winner render: the game composites it
                // into a large, near-square, non-power-of-two RenderTarget (816x862 on the reference
                // device). Copy those, full-size, to a clean trackside-winners/ folder. The game
                // double-buffers it (several identical RTs per dump), so we dedup by content hash —
                // but against WINNER_SEEN (this process), NOT the filesystem, so a stale/manual
                // winner_<hash>.png can never shadow a real save. Every winner-like RT is logged with
                // its save/skip decision, so a dump is self-diagnosing.
                if is_winner_like(w, h, is_rt) {
                    let hash = fnv1a(&flipped);
                    let fresh = WINNER_SEEN.lock().map(|mut s| s.insert(hash)).unwrap_or(true);
                    if fresh {
                        let wdir = crate::paths::local_dir_migrated("trackside-winners", "trackside-winners");
                        if std::fs::create_dir_all(&wdir).is_ok() {
                            let wpath = wdir.join(format!("winner_{hash:016x}.png"));
                            // Unconditional write (filename is the content hash, so this is
                            // idempotent) — overwrites any stale file of the same name with the
                            // correct pixels instead of skipping it.
                            match std::fs::write(&wpath, &png) {
                                Ok(()) => log_to(LOG, &format!("WINNER saved -> trackside-winners/winner_{hash:016x}.png ({name} {w}x{h})")),
                                Err(e) => log_to(LOG, &format!("WINNER write FAILED ({name} {w}x{h}): {e}")),
                            }
                        } else {
                            log_to(LOG, &format!("WINNER dir create FAILED for {name} {w}x{h}"));
                        }
                    } else {
                        log_to(LOG, &format!("winner-like {name} {w}x{h} — dupe of one already saved this session, skipped"));
                    }
                } else if is_rt && w >= 700 && h >= 700 {
                    // Large RT that DIDN'T qualify — log why, so if a real winner is ever missed we
                    // can see its actual shape and adjust is_winner_like().
                    log_to(LOG, &format!("RT {name} {w}x{h} not winner-like (aspect/pow2 filtered)"));
                }
            }
            // `src` drops at the end of this iteration → releases the ref we took in pump()
            // (com_addref), balancing it. The game keeps its own ref while the texture is live, so
            // the D3D resource survives until BOTH drop it.
        }
    }
    let remaining = QUEUE.lock().map(|q| q.len()).unwrap_or(0);
    if remaining == 0 {
        set_status("Dump complete \u{2014} see trackside-icons/_dump/ + trackside-logs/trackside-icon-dump.txt");
    }
}
