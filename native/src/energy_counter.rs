//! energy_counter — JP-style `<current> / <max>` energy numbers anchored over Global's energy bar.
//!
//! Scope: ONLY the outlined `<current> / <max>` text overlay. No custom energy bar, no floating
//! delta popups, no max-up flash/chevrons, and no special color when energy is 0.
//!
//! Driven directly by Global's verified IL2CPP surface (`Gallop.SingleModeMainViewHpGauge` and
//! `Gallop.PartsSingleModeCommonHeader`), with `response_hook` (`chara_info.vital`/`max_vital`)
//! acting strictly as a cold-start seed before the live gauge initializes.

#![allow(static_mut_refs, dead_code)]

use core::ffi::c_void;
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use retour::RawDetour;
use serde::{Deserialize, Serialize};

use crate::il2cpp;

const DUR_PLAY: f32 = 0.23; // SingleModeMainViewHpGauge.GAUGE_ANIMATION_DURATION
const DUR_EXEC: f32 = 0.33; // SingleModeMainViewHpGauge.GAUGE_EXEC_ANIMATION_DURATION

const DEFAULT_SIZE: f32 = 1.0;
const DEFAULT_OFFSET_X: f32 = 0.0;
const DEFAULT_OFFSET_Y: f32 = 0.009; // straddle the bottom rim of the energy bar capsule
const DEFAULT_FALLBACK_X: f32 = 0.485;
const DEFAULT_FALLBACK_Y: f32 = 0.145;

fn log(msg: &str) {
    crate::tools::log(&format!("[energy] {msg}"));
}

// ── State machine (IL2CPP-free for unit testing) ────────────────────────────────

#[derive(Debug, Clone, Copy)]
enum DisplayMode {
    Idle,
    Preview { target: i32 },
    Animating { from: f32, to: f32, started: Instant, duration_s: f32 },
}

#[derive(Debug, Clone)]
struct EnergyState {
    actual_hp: i32,
    max_hp: i32,
    initialized: bool,
    mode: DisplayMode,
}

impl Default for EnergyState {
    fn default() -> Self {
        Self {
            actual_hp: 0,
            max_hp: 100,
            initialized: false,
            mode: DisplayMode::Idle,
        }
    }
}

impl EnergyState {
    fn on_setup(&mut self, hp: i32, max_hp: i32) {
        let m = max_hp.max(1);
        self.max_hp = m;
        self.actual_hp = hp.clamp(0, m);
        self.initialized = true;
        self.mode = DisplayMode::Idle;
    }

    fn on_packet_seed(&mut self, vital: i32, max_vital: i32) {
        if !self.initialized && max_vital > 0 {
            self.on_setup(vital, max_vital);
        }
    }

    fn on_set_value(&mut self, value: i32) {
        self.actual_hp = value.clamp(0, self.max_hp);
        self.initialized = true;
        self.mode = DisplayMode::Idle;
    }

    fn on_preview(&mut self, before_hp: i32, after_hp: i32) {
        self.actual_hp = before_hp.clamp(0, self.max_hp);
        self.initialized = true;
        if after_hp != before_hp {
            self.mode = DisplayMode::Preview {
                target: after_hp.clamp(0, self.max_hp),
            };
        } else {
            self.mode = DisplayMode::Idle;
        }
    }

    fn on_play_exec(&mut self, main: i32, pre: i32, now: Instant, tempo: f32) {
        let to = main.clamp(0, self.max_hp);
        let from = pre.clamp(0, self.max_hp);
        self.actual_hp = to;
        self.initialized = true;
        if from == to {
            self.mode = DisplayMode::Idle;
        } else {
            self.mode = DisplayMode::Animating {
                from: from as f32,
                to: to as f32,
                started: now,
                duration_s: (DUR_EXEC / tempo.max(1.0)).max(0.03),
            };
        }
    }

    fn on_play_value(&mut self, before: i32, after: i32, now: Instant, tempo: f32) {
        let from = before.clamp(0, self.max_hp);
        let to = after.clamp(0, self.max_hp);
        self.actual_hp = to;
        self.initialized = true;
        if from == to {
            self.mode = DisplayMode::Idle;
        } else {
            self.mode = DisplayMode::Animating {
                from: from as f32,
                to: to as f32,
                started: now,
                duration_s: (DUR_PLAY / tempo.max(1.0)).max(0.03),
            };
        }
    }

    fn on_play_max(&mut self, new_max: i32) {
        let m = new_max.max(1);
        self.max_hp = m;
        self.actual_hp = self.actual_hp.clamp(0, m);
        self.initialized = true;
        if let DisplayMode::Preview { target } = self.mode {
            self.mode = DisplayMode::Preview { target: target.clamp(0, m) };
        }
    }

    fn clear_preview(&mut self) {
        if matches!(self.mode, DisplayMode::Preview { .. }) {
            self.mode = DisplayMode::Idle;
        }
    }

    fn displayed_at(&mut self, now: Instant) -> (i32, i32) {
        match self.mode {
            DisplayMode::Idle => (self.actual_hp, self.max_hp),
            DisplayMode::Preview { target } => (target.clamp(0, self.max_hp), self.max_hp),
            DisplayMode::Animating { from, to, started, duration_s } => {
                let t = (now.saturating_duration_since(started).as_secs_f32() / duration_s).clamp(0.0, 1.0);
                if t >= 1.0 {
                    self.mode = DisplayMode::Idle;
                    (self.actual_hp, self.max_hp)
                } else {
                    let e = 1.0 - (1.0 - t).powi(3);
                    let v = (from + (to - from) * e).round() as i32;
                    (v.clamp(0, self.max_hp), self.max_hp)
                }
            }
        }
    }
}

static STATE: OnceLock<Mutex<EnergyState>> = OnceLock::new();
fn state() -> &'static Mutex<EnergyState> {
    STATE.get_or_init(|| Mutex::new(EnergyState::default()))
}

// ── Persistence ─────────────────────────────────────────────────────────────────

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
struct Cfg {
    enabled: bool,
    size: f32,
    offset_x: f32,
    offset_y: f32,
    fallback_x: f32,
    fallback_y: f32,
}

impl Default for Cfg {
    fn default() -> Self {
        Self {
            enabled: true,
            size: DEFAULT_SIZE,
            offset_x: DEFAULT_OFFSET_X,
            offset_y: DEFAULT_OFFSET_Y,
            fallback_x: DEFAULT_FALLBACK_X,
            fallback_y: DEFAULT_FALLBACK_Y,
        }
    }
}

fn cfg_path() -> std::path::PathBuf {
    crate::paths::dll_dir().join("trackside_energy_counter.json")
}

static ENABLED: AtomicBool = AtomicBool::new(true);
static EDIT: AtomicBool = AtomicBool::new(false);
static SIZE_BITS: AtomicU32 = AtomicU32::new(0x3f80_0000); // 1.0f32
static OFFSET_X_BITS: AtomicU32 = AtomicU32::new(0);
static OFFSET_Y_BITS: AtomicU32 = AtomicU32::new(0x3c13_74bc); // ~0.009f32
static FALLBACK_X_BITS: AtomicU32 = AtomicU32::new(0x3ef8_51ec); // ~0.485f32
static FALLBACK_Y_BITS: AtomicU32 = AtomicU32::new(0x3e14_7ae1); // ~0.145f32
static CFG_LOADED: AtomicBool = AtomicBool::new(false);
static RESET_WIN_POS: AtomicBool = AtomicBool::new(false);

#[inline]
fn f_load(a: &AtomicU32) -> f32 {
    f32::from_bits(a.load(Ordering::Relaxed))
}
#[inline]
fn f_store(a: &AtomicU32, v: f32) {
    a.store(v.to_bits(), Ordering::Relaxed);
}

fn load_cfg() {
    if CFG_LOADED.swap(true, Ordering::Relaxed) {
        return;
    }
    let cfg = std::fs::read_to_string(cfg_path())
        .ok()
        .and_then(|s| serde_json::from_str::<Cfg>(&s).ok())
        .unwrap_or_default();
    ENABLED.store(cfg.enabled, Ordering::Relaxed);
    f_store(&SIZE_BITS, cfg.size.clamp(0.5, 2.5));
    f_store(&OFFSET_X_BITS, cfg.offset_x.clamp(-0.5, 0.5));
    f_store(&OFFSET_Y_BITS, cfg.offset_y.clamp(-0.5, 0.5));
    f_store(&FALLBACK_X_BITS, cfg.fallback_x.clamp(0.0, 1.0));
    f_store(&FALLBACK_Y_BITS, cfg.fallback_y.clamp(0.0, 1.0));
}

fn save_cfg() {
    let cfg = Cfg {
        enabled: ENABLED.load(Ordering::Relaxed),
        size: f_load(&SIZE_BITS),
        offset_x: f_load(&OFFSET_X_BITS),
        offset_y: f_load(&OFFSET_Y_BITS),
        fallback_x: f_load(&FALLBACK_X_BITS),
        fallback_y: f_load(&FALLBACK_Y_BITS),
    };
    if let Ok(json) = serde_json::to_string_pretty(&cfg) {
        let _ = std::fs::write(cfg_path(), json);
    }
}

pub fn is_enabled() -> bool {
    load_cfg();
    ENABLED.load(Ordering::Relaxed)
}

pub fn set_enabled(on: bool) {
    load_cfg();
    ENABLED.store(on, Ordering::Relaxed);
    save_cfg();
}

pub fn edit_mode() -> bool {
    EDIT.load(Ordering::Relaxed)
}

pub fn set_edit_mode(on: bool) {
    load_cfg();
    EDIT.store(on, Ordering::Relaxed);
    if !on {
        save_cfg();
    }
}

pub fn size() -> f32 {
    load_cfg();
    f_load(&SIZE_BITS).clamp(0.5, 2.5)
}

pub fn set_size(sz: f32) {
    load_cfg();
    f_store(&SIZE_BITS, sz.clamp(0.5, 2.5));
    save_cfg();
}

pub fn reset_position() {
    load_cfg();
    f_store(&OFFSET_X_BITS, DEFAULT_OFFSET_X);
    f_store(&OFFSET_Y_BITS, DEFAULT_OFFSET_Y);
    f_store(&FALLBACK_X_BITS, DEFAULT_FALLBACK_X);
    f_store(&FALLBACK_Y_BITS, DEFAULT_FALLBACK_Y);
    f_store(&SIZE_BITS, DEFAULT_SIZE);
    RESET_WIN_POS.store(true, Ordering::Relaxed);
    save_cfg();
}

// ── Live state / visibility / projection atoms ──────────────────────────────────

static MOCK_MODE: AtomicBool = AtomicBool::new(false);
static GAUGE_IN: AtomicBool = AtomicBool::new(false);
static HEADER_VISIBLE: AtomicBool = AtomicBool::new(false);
static GAUGE_LIVE: AtomicBool = AtomicBool::new(false);
static DIALOG_OPEN: AtomicBool = AtomicBool::new(false);
static AUTO_VALID: AtomicBool = AtomicBool::new(false);
static AUTO_LOGGED: AtomicBool = AtomicBool::new(false);
static AUTO_U_BITS: AtomicU32 = AtomicU32::new(0);
static AUTO_V_BITS: AtomicU32 = AtomicU32::new(0);

static GAUGE_INST: AtomicUsize = AtomicUsize::new(0);
static HEADER_INST: AtomicUsize = AtomicUsize::new(0);
static UI_MGR_INST: AtomicUsize = AtomicUsize::new(0);

pub fn active() -> bool {
    GAUGE_LIVE.load(Ordering::Relaxed)
}

pub fn note_packet_vital(vital: i32, max_vital: i32) {
    if max_vital <= 0 {
        return;
    }
    if let Ok(mut st) = state().lock() {
        st.on_packet_seed(vital, max_vital);
    }
}

/// Preview-host helper: active only when `TRACKSIDE_ENERGY_MOCK=1`.
pub fn mock_for_preview() {
    if std::env::var("TRACKSIDE_ENERGY_MOCK").as_deref() == Ok("1") {
        load_cfg();
        MOCK_MODE.store(true, Ordering::Relaxed);
        GAUGE_IN.store(true, Ordering::Relaxed);
        HEADER_VISIBLE.store(true, Ordering::Relaxed);
        GAUGE_LIVE.store(true, Ordering::Relaxed);
        AUTO_VALID.store(false, Ordering::Relaxed);
        if let Ok(mut st) = state().lock() {
            st.on_setup(80, 100);
        }
    }
}

// ── IL2CPP classes, offsets, and cached method pointers ─────────────────────────

static K_HP_GAUGE: AtomicUsize = AtomicUsize::new(0);
static K_COMMON_HEADER: AtomicUsize = AtomicUsize::new(0);
static K_UI_MGR: AtomicUsize = AtomicUsize::new(0);

static OFF_CACHED_PTR: AtomicUsize = AtomicUsize::new(0x10);
static OFF_HP: AtomicUsize = AtomicUsize::new(0);
static OFF_MAX_HP: AtomicUsize = AtomicUsize::new(0);
static OFF_IS_IN: AtomicUsize = AtomicUsize::new(0);
static OFF_HP_GAUGE_FLASH: AtomicUsize = AtomicUsize::new(0);
static OFF_PROG_BAR_MAIN: AtomicUsize = AtomicUsize::new(0);
static OFF_HEADER_CANVAS: AtomicUsize = AtomicUsize::new(0);
static OFF_UI_BLIT_CAM: AtomicUsize = AtomicUsize::new(0);

// Method pointers + MethodInfo* (for direct calls on the main thread).
static M_COMP_GET_GO_FN: AtomicUsize = AtomicUsize::new(0);
static M_COMP_GET_GO_MI: AtomicUsize = AtomicUsize::new(0);
static M_COMP_GET_TF_FN: AtomicUsize = AtomicUsize::new(0);
static M_COMP_GET_TF_MI: AtomicUsize = AtomicUsize::new(0);
static M_GO_ACTIVE_FN: AtomicUsize = AtomicUsize::new(0);
static M_GO_ACTIVE_MI: AtomicUsize = AtomicUsize::new(0);
static M_GO_GET_TF_FN: AtomicUsize = AtomicUsize::new(0);
static M_GO_GET_TF_MI: AtomicUsize = AtomicUsize::new(0);
static M_TF_GET_POS_FN: AtomicUsize = AtomicUsize::new(0);
static M_TF_GET_POS_MI: AtomicUsize = AtomicUsize::new(0);
static M_BAR_GET_COMP_FN: AtomicUsize = AtomicUsize::new(0);
static M_BAR_GET_COMP_MI: AtomicUsize = AtomicUsize::new(0);
static M_FLASH_GET_ROOT_FN: AtomicUsize = AtomicUsize::new(0);
static M_FLASH_GET_ROOT_MI: AtomicUsize = AtomicUsize::new(0);
static M_CANVAS_GET_CAM_FN: AtomicUsize = AtomicUsize::new(0);
static M_CANVAS_GET_CAM_MI: AtomicUsize = AtomicUsize::new(0);
static M_CAM_WTV_FN: AtomicUsize = AtomicUsize::new(0);
static M_CAM_WTV_MI: AtomicUsize = AtomicUsize::new(0);
static M_CAM_RECT_FN: AtomicUsize = AtomicUsize::new(0);
static M_CAM_RECT_MI: AtomicUsize = AtomicUsize::new(0);
static M_IS_DLG_FN: AtomicUsize = AtomicUsize::new(0);
static M_IS_DLG_MI: AtomicUsize = AtomicUsize::new(0);
static M_FIND_OBJECTS_MI: AtomicUsize = AtomicUsize::new(0);

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Vec3 {
    x: f32,
    y: f32,
    z: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

#[inline]
unsafe fn is_unity_alive(obj: *mut c_void) -> bool {
    if obj.is_null() {
        return false;
    }
    let off = OFF_CACHED_PTR.load(Ordering::Relaxed);
    let ptr = *((obj as *const u8).add(off) as *const usize);
    ptr != 0
}

#[inline]
unsafe fn read_i32_field(obj: *mut c_void, off_atom: &AtomicUsize) -> Option<i32> {
    let off = off_atom.load(Ordering::Relaxed);
    if obj.is_null() || off == 0 {
        return None;
    }
    Some(*((obj as *const u8).add(off) as *const i32))
}

#[inline]
unsafe fn read_bool_field(obj: *mut c_void, off_atom: &AtomicUsize) -> Option<bool> {
    let off = off_atom.load(Ordering::Relaxed);
    if obj.is_null() || off == 0 {
        return None;
    }
    Some(*((obj as *const u8).add(off) as *const u8) != 0)
}

#[inline]
unsafe fn read_ptr_field(obj: *mut c_void, off_atom: &AtomicUsize) -> *mut c_void {
    let off = off_atom.load(Ordering::Relaxed);
    if obj.is_null() || off == 0 {
        return std::ptr::null_mut();
    }
    *((obj as *const u8).add(off) as *const *mut c_void)
}

#[inline]
unsafe fn call_obj0(this: *mut c_void, fn_atom: &AtomicUsize, mi_atom: &AtomicUsize) -> *mut c_void {
    let f = fn_atom.load(Ordering::Relaxed);
    let m = mi_atom.load(Ordering::Relaxed);
    if this.is_null() || f == 0 || m == 0 {
        return std::ptr::null_mut();
    }
    let g: unsafe extern "C" fn(*mut c_void, *const c_void) -> *mut c_void = std::mem::transmute(f);
    g(this, m as *const c_void)
}

#[inline]
unsafe fn call_bool0(this: *mut c_void, fn_atom: &AtomicUsize, mi_atom: &AtomicUsize) -> bool {
    let f = fn_atom.load(Ordering::Relaxed);
    let m = mi_atom.load(Ordering::Relaxed);
    if this.is_null() || f == 0 || m == 0 {
        return false;
    }
    let g: unsafe extern "C" fn(*mut c_void, *const c_void) -> bool = std::mem::transmute(f);
    g(this, m as *const c_void)
}

// ── Detour trampolines & storage ────────────────────────────────────────────────

static TR_SETUP0: AtomicUsize = AtomicUsize::new(0);
static D_SETUP0: OnceLock<RawDetour> = OnceLock::new();
static TR_SETUP2: AtomicUsize = AtomicUsize::new(0);
static D_SETUP2: OnceLock<RawDetour> = OnceLock::new();
static TR_SET_VAL: AtomicUsize = AtomicUsize::new(0);
static D_SET_VAL: OnceLock<RawDetour> = OnceLock::new();
static TR_PREVIEW: AtomicUsize = AtomicUsize::new(0);
static D_PREVIEW: OnceLock<RawDetour> = OnceLock::new();
static TR_PLAY_EXEC: AtomicUsize = AtomicUsize::new(0);
static D_PLAY_EXEC: OnceLock<RawDetour> = OnceLock::new();
static TR_PLAY1: AtomicUsize = AtomicUsize::new(0);
static D_PLAY1: OnceLock<RawDetour> = OnceLock::new();
static TR_PLAY5: AtomicUsize = AtomicUsize::new(0);
static D_PLAY5: OnceLock<RawDetour> = OnceLock::new();
static TR_PLAY_MAX: AtomicUsize = AtomicUsize::new(0);
static D_PLAY_MAX: OnceLock<RawDetour> = OnceLock::new();
static TR_PLAY_IN: AtomicUsize = AtomicUsize::new(0);
static D_PLAY_IN: OnceLock<RawDetour> = OnceLock::new();
static TR_PLAY_IN_END: AtomicUsize = AtomicUsize::new(0);
static D_PLAY_IN_END: OnceLock<RawDetour> = OnceLock::new();
static TR_PLAY_OUT: AtomicUsize = AtomicUsize::new(0);
static D_PLAY_OUT: OnceLock<RawDetour> = OnceLock::new();

static TR_HDR_VIS: AtomicUsize = AtomicUsize::new(0);
static D_HDR_VIS: OnceLock<RawDetour> = OnceLock::new();
static TR_HDR_IN: AtomicUsize = AtomicUsize::new(0);
static D_HDR_IN: OnceLock<RawDetour> = OnceLock::new();
static TR_HDR_OUT: AtomicUsize = AtomicUsize::new(0);
static D_HDR_OUT: OnceLock<RawDetour> = OnceLock::new();

thread_local! {
    static PLAY_DEPTH: Cell<u32> = const { Cell::new(0) };
}

#[inline]
fn is_hp_gauge(this: *mut c_void) -> bool {
    let k = K_HP_GAUGE.load(Ordering::Relaxed) as il2cpp::Class;
    !this.is_null() && !k.is_null() && il2cpp::object_is(this, k)
}

#[inline]
fn is_common_header(this: *mut c_void) -> bool {
    let k = K_COMMON_HEADER.load(Ordering::Relaxed) as il2cpp::Class;
    !this.is_null() && !k.is_null() && il2cpp::object_is(this, k)
}

unsafe extern "C" fn on_setup0(this: *mut c_void, mi: *const c_void) {
    let t = TR_SETUP0.load(Ordering::Relaxed);
    if t != 0 {
        let f: unsafe extern "C" fn(*mut c_void, *const c_void) = std::mem::transmute(t);
        f(this, mi);
    }
    if !is_hp_gauge(this) {
        return;
    }
    GAUGE_INST.store(this as usize, Ordering::Relaxed);
    if let Some(is_in) = read_bool_field(this, &OFF_IS_IN) {
        GAUGE_IN.store(is_in, Ordering::Relaxed);
    }
    if let (Some(hp), Some(max_hp)) = (read_i32_field(this, &OFF_HP), read_i32_field(this, &OFF_MAX_HP)) {
        if max_hp > 0 {
            if let Ok(mut st) = state().lock() {
                st.on_setup(hp, max_hp);
            }
        }
    }
}

unsafe extern "C" fn on_setup2(this: *mut c_void, hp: i32, max_hp: i32, mi: *const c_void) {
    let t = TR_SETUP2.load(Ordering::Relaxed);
    if t != 0 {
        let f: unsafe extern "C" fn(*mut c_void, i32, i32, *const c_void) = std::mem::transmute(t);
        f(this, hp, max_hp, mi);
    }
    if !is_hp_gauge(this) {
        return;
    }
    GAUGE_INST.store(this as usize, Ordering::Relaxed);
    if let Some(is_in) = read_bool_field(this, &OFF_IS_IN) {
        GAUGE_IN.store(is_in, Ordering::Relaxed);
    }
    let cur_hp = read_i32_field(this, &OFF_HP).unwrap_or(hp);
    let cur_max = read_i32_field(this, &OFF_MAX_HP).filter(|&v| v > 0).unwrap_or(max_hp);
    if cur_max > 0 {
        if let Ok(mut st) = state().lock() {
            st.on_setup(cur_hp, cur_max);
        }
    }
}

unsafe extern "C" fn on_set_value(this: *mut c_void, value: i32, mi: *const c_void) {
    let t = TR_SET_VAL.load(Ordering::Relaxed);
    if t != 0 {
        let f: unsafe extern "C" fn(*mut c_void, i32, *const c_void) = std::mem::transmute(t);
        f(this, value, mi);
    }
    if !is_hp_gauge(this) {
        return;
    }
    GAUGE_INST.store(this as usize, Ordering::Relaxed);
    let v = read_i32_field(this, &OFF_HP).unwrap_or(value);
    if let Ok(mut st) = state().lock() {
        if let Some(m) = read_i32_field(this, &OFF_MAX_HP) {
            if m > 0 {
                st.max_hp = m;
            }
        }
        st.on_set_value(v);
    }
}

unsafe extern "C" fn on_preview(this: *mut c_void, before_hp: i32, after_hp: i32, mi: *const c_void) {
    let t = TR_PREVIEW.load(Ordering::Relaxed);
    if t != 0 {
        let f: unsafe extern "C" fn(*mut c_void, i32, i32, *const c_void) = std::mem::transmute(t);
        f(this, before_hp, after_hp, mi);
    }
    if !is_hp_gauge(this) {
        return;
    }
    GAUGE_INST.store(this as usize, Ordering::Relaxed);
    if let Ok(mut st) = state().lock() {
        if let Some(m) = read_i32_field(this, &OFF_MAX_HP) {
            if m > 0 {
                st.max_hp = m;
            }
        }
        st.on_preview(before_hp, after_hp);
    }
}

unsafe extern "C" fn on_play_exec(this: *mut c_void, main: i32, pre: i32, mi: *const c_void) {
    let t = TR_PLAY_EXEC.load(Ordering::Relaxed);
    if t != 0 {
        let f: unsafe extern "C" fn(*mut c_void, i32, i32, *const c_void) = std::mem::transmute(t);
        f(this, main, pre, mi);
    }
    if !is_hp_gauge(this) {
        return;
    }
    GAUGE_INST.store(this as usize, Ordering::Relaxed);
    let tempo = crate::ui_tempo::tempo();
    if let Ok(mut st) = state().lock() {
        if let Some(m) = read_i32_field(this, &OFF_MAX_HP) {
            if m > 0 {
                st.max_hp = m;
            }
        }
        st.on_play_exec(main, pre, Instant::now(), tempo);
    }
}

unsafe extern "C" fn on_play1(this: *mut c_void, value: i32, mi: *const c_void) {
    let valid = is_hp_gauge(this);
    let depth = PLAY_DEPTH.with(|d| d.get());
    let before = if valid && depth == 0 {
        read_i32_field(this, &OFF_HP).unwrap_or_else(|| {
            state().lock().map(|s| s.actual_hp).unwrap_or(0)
        })
    } else {
        0
    };
    if valid {
        PLAY_DEPTH.with(|d| d.set(depth + 1));
    }
    let t = TR_PLAY1.load(Ordering::Relaxed);
    if t != 0 {
        let f: unsafe extern "C" fn(*mut c_void, i32, *const c_void) = std::mem::transmute(t);
        f(this, value, mi);
    }
    if !valid {
        return;
    }
    PLAY_DEPTH.with(|d| d.set(depth));
    if depth == 0 {
        GAUGE_INST.store(this as usize, Ordering::Relaxed);
        let after = read_i32_field(this, &OFF_HP).unwrap_or(value);
        let tempo = crate::ui_tempo::tempo();
        if let Ok(mut st) = state().lock() {
            if let Some(m) = read_i32_field(this, &OFF_MAX_HP) {
                if m > 0 && m != st.max_hp {
                    st.on_play_max(m);
                }
            }
            st.on_play_value(before, after, Instant::now(), tempo);
        }
    }
}

unsafe extern "C" fn on_play5(
    this: *mut c_void,
    main: i32,
    pre: i32,
    heal: i32,
    add_heal: *mut c_void,
    add_cost: *mut c_void,
    mi: *const c_void,
) {
    let valid = is_hp_gauge(this);
    let depth = PLAY_DEPTH.with(|d| d.get());
    let before = if valid && depth == 0 {
        read_i32_field(this, &OFF_HP).unwrap_or_else(|| {
            state().lock().map(|s| s.actual_hp).unwrap_or(0)
        })
    } else {
        0
    };
    if valid {
        PLAY_DEPTH.with(|d| d.set(depth + 1));
    }
    let t = TR_PLAY5.load(Ordering::Relaxed);
    if t != 0 {
        let f: unsafe extern "C" fn(
            *mut c_void,
            i32,
            i32,
            i32,
            *mut c_void,
            *mut c_void,
            *const c_void,
        ) = std::mem::transmute(t);
        f(this, main, pre, heal, add_heal, add_cost, mi);
    }
    if !valid {
        return;
    }
    PLAY_DEPTH.with(|d| d.set(depth));
    if depth == 0 {
        GAUGE_INST.store(this as usize, Ordering::Relaxed);
        let after = read_i32_field(this, &OFF_HP).unwrap_or(main);
        let tempo = crate::ui_tempo::tempo();
        if let Ok(mut st) = state().lock() {
            if let Some(m) = read_i32_field(this, &OFF_MAX_HP) {
                if m > 0 && m != st.max_hp {
                    st.on_play_max(m);
                }
            }
            st.on_play_value(before, after, Instant::now(), tempo);
        }
    }
}

unsafe extern "C" fn on_play_max(this: *mut c_void, value: i32, play_anime: bool, mi: *const c_void) {
    let t = TR_PLAY_MAX.load(Ordering::Relaxed);
    if t != 0 {
        let f: unsafe extern "C" fn(*mut c_void, i32, bool, *const c_void) = std::mem::transmute(t);
        f(this, value, play_anime, mi);
    }
    if !is_hp_gauge(this) {
        return;
    }
    GAUGE_INST.store(this as usize, Ordering::Relaxed);
    let m = read_i32_field(this, &OFF_MAX_HP).filter(|&v| v > 0).unwrap_or(value);
    if m > 0 {
        if let Ok(mut st) = state().lock() {
            st.on_play_max(m);
        }
    }
}

unsafe extern "C" fn on_play_in(this: *mut c_void, mi: *const c_void) {
    let t = TR_PLAY_IN.load(Ordering::Relaxed);
    if t != 0 {
        let f: unsafe extern "C" fn(*mut c_void, *const c_void) = std::mem::transmute(t);
        f(this, mi);
    }
    if !is_hp_gauge(this) {
        return;
    }
    GAUGE_INST.store(this as usize, Ordering::Relaxed);
    GAUGE_IN.store(true, Ordering::Relaxed);
    refresh_idle_from_gauge(this);
}

unsafe extern "C" fn on_play_in_end(this: *mut c_void, mi: *const c_void) {
    let t = TR_PLAY_IN_END.load(Ordering::Relaxed);
    if t != 0 {
        let f: unsafe extern "C" fn(*mut c_void, *const c_void) = std::mem::transmute(t);
        f(this, mi);
    }
    if !is_hp_gauge(this) {
        return;
    }
    GAUGE_INST.store(this as usize, Ordering::Relaxed);
    GAUGE_IN.store(true, Ordering::Relaxed);
    refresh_idle_from_gauge(this);
}

unsafe fn refresh_idle_from_gauge(this: *mut c_void) {
    if let Ok(mut st) = state().lock() {
        if let Some(m) = read_i32_field(this, &OFF_MAX_HP) {
            if m > 0 {
                st.max_hp = m;
            }
        }
        if matches!(st.mode, DisplayMode::Idle) {
            if let Some(hp) = read_i32_field(this, &OFF_HP) {
                st.actual_hp = hp.clamp(0, st.max_hp);
                st.initialized = true;
            }
        }
    }
}

unsafe extern "C" fn on_play_out(this: *mut c_void, mi: *const c_void) {
    let t = TR_PLAY_OUT.load(Ordering::Relaxed);
    if t != 0 {
        let f: unsafe extern "C" fn(*mut c_void, *const c_void) = std::mem::transmute(t);
        f(this, mi);
    }
    if !is_hp_gauge(this) {
        return;
    }
    GAUGE_IN.store(false, Ordering::Relaxed);
    if let Ok(mut st) = state().lock() {
        st.clear_preview();
    }
}

unsafe extern "C" fn on_header_set_visible(this: *mut c_void, visible: bool, mi: *const c_void) {
    let t = TR_HDR_VIS.load(Ordering::Relaxed);
    if t != 0 {
        let f: unsafe extern "C" fn(*mut c_void, bool, *const c_void) = std::mem::transmute(t);
        f(this, visible, mi);
    }
    if !is_common_header(this) {
        return;
    }
    HEADER_INST.store(this as usize, Ordering::Relaxed);
    HEADER_VISIBLE.store(visible, Ordering::Relaxed);
    if !visible {
        if let Ok(mut st) = state().lock() {
            st.clear_preview();
        }
    }
}

unsafe extern "C" fn on_header_play_in(
    this: *mut c_void,
    header_title: *mut c_void,
    guide_id: i32,
    on_open_guide: *mut c_void,
    on_destroy_guide: *mut c_void,
    mi: *const c_void,
) {
    let t = TR_HDR_IN.load(Ordering::Relaxed);
    if t != 0 {
        let f: unsafe extern "C" fn(
            *mut c_void,
            *mut c_void,
            i32,
            *mut c_void,
            *mut c_void,
            *const c_void,
        ) = std::mem::transmute(t);
        f(this, header_title, guide_id, on_open_guide, on_destroy_guide, mi);
    }
    if !is_common_header(this) {
        return;
    }
    HEADER_INST.store(this as usize, Ordering::Relaxed);
    HEADER_VISIBLE.store(true, Ordering::Relaxed);
}

unsafe extern "C" fn on_header_play_out(
    this: *mut c_void,
    is_out_title: bool,
    clear_header_text: bool,
    mi: *const c_void,
) {
    let t = TR_HDR_OUT.load(Ordering::Relaxed);
    if t != 0 {
        let f: unsafe extern "C" fn(*mut c_void, bool, bool, *const c_void) = std::mem::transmute(t);
        f(this, is_out_title, clear_header_text, mi);
    }
    if !is_common_header(this) {
        return;
    }
    HEADER_VISIBLE.store(false, Ordering::Relaxed);
    if let Ok(mut st) = state().lock() {
        st.clear_preview();
    }
}

// ── Install ─────────────────────────────────────────────────────────────────────

fn cache_m(klass: il2cpp::Class, name: &str, argc: i32, fn_atom: &AtomicUsize, mi_atom: &AtomicUsize) {
    if klass.is_null() {
        return;
    }
    let m = il2cpp::method(klass, name, argc);
    if m.is_null() {
        return;
    }
    let p = il2cpp::method_pointer(m);
    if p.is_null() {
        return;
    }
    fn_atom.store(p as usize, Ordering::Relaxed);
    mi_atom.store(m as usize, Ordering::Relaxed);
}

pub fn install() -> String {
    if !il2cpp::ready() {
        let _ = il2cpp::init();
    }
    if !il2cpp::ready() {
        return "il2cpp not ready".into();
    }
    load_cfg();
    let mut notes = Vec::new();

    let k_gauge = il2cpp::class("Gallop.SingleModeMainViewHpGauge");
    if k_gauge.is_null() {
        return "SingleModeMainViewHpGauge not found".into();
    }
    K_HP_GAUGE.store(k_gauge as usize, Ordering::Relaxed);

    // Resolve field offsets dynamically (never hardcode across game updates).
    let k_obj = il2cpp::class("UnityEngine.Object");
    if let Some(off) = il2cpp::field_offset(k_obj, "m_CachedPtr") {
        OFF_CACHED_PTR.store(off, Ordering::Relaxed);
    }
    for (name, atom) in [
        ("_hp", &OFF_HP),
        ("_maxHp", &OFF_MAX_HP),
        ("_isIn", &OFF_IS_IN),
        ("_hpGauge", &OFF_HP_GAUGE_FLASH),
        ("_hpGaugeProgressBarMain", &OFF_PROG_BAR_MAIN),
    ] {
        if let Some(off) = il2cpp::field_offset(k_gauge, name) {
            atom.store(off, Ordering::Relaxed);
        } else {
            notes.push(format!("field:{name}:miss"));
        }
    }

    let k_hdr = il2cpp::class("Gallop.PartsSingleModeCommonHeader");
    if !k_hdr.is_null() {
        K_COMMON_HEADER.store(k_hdr as usize, Ordering::Relaxed);
        if let Some(off) = il2cpp::field_offset(k_hdr, "_canvas") {
            OFF_HEADER_CANVAS.store(off, Ordering::Relaxed);
        }
    } else {
        notes.push("hdr:noclass".into());
    }

    let k_uimgr = il2cpp::class("Gallop.UIManager");
    if !k_uimgr.is_null() {
        K_UI_MGR.store(k_uimgr as usize, Ordering::Relaxed);
        if let Some(off) = il2cpp::field_offset(k_uimgr, "_uiToFrameBufferBlitCamera") {
            OFF_UI_BLIT_CAM.store(off, Ordering::Relaxed);
        }
    }

    // Cache projection / visibility method handles for poll().
    let k_comp = il2cpp::class("UnityEngine.Component");
    let k_go = il2cpp::class("UnityEngine.GameObject");
    let k_tf = il2cpp::class("UnityEngine.Transform");
    let k_bar = il2cpp::class("AnimateToUnity.Utility.AnProgressBar");
    let k_flash = il2cpp::class("Gallop.FlashPlayer");
    let k_canvas = il2cpp::class("UnityEngine.Canvas");
    let k_cam = il2cpp::class("UnityEngine.Camera");
    let k_dm = il2cpp::class("Gallop.DialogManager");

    cache_m(k_comp, "get_gameObject", 0, &M_COMP_GET_GO_FN, &M_COMP_GET_GO_MI);
    cache_m(k_comp, "get_transform", 0, &M_COMP_GET_TF_FN, &M_COMP_GET_TF_MI);
    cache_m(k_go, "get_activeInHierarchy", 0, &M_GO_ACTIVE_FN, &M_GO_ACTIVE_MI);
    cache_m(k_go, "get_transform", 0, &M_GO_GET_TF_FN, &M_GO_GET_TF_MI);
    cache_m(k_tf, "get_position_Injected", 1, &M_TF_GET_POS_FN, &M_TF_GET_POS_MI);
    cache_m(k_bar, "get_Component", 0, &M_BAR_GET_COMP_FN, &M_BAR_GET_COMP_MI);
    cache_m(k_flash, "get_Root", 0, &M_FLASH_GET_ROOT_FN, &M_FLASH_GET_ROOT_MI);
    cache_m(k_canvas, "get_worldCamera", 0, &M_CANVAS_GET_CAM_FN, &M_CANVAS_GET_CAM_MI);
    cache_m(k_cam, "WorldToViewportPoint_Injected", 3, &M_CAM_WTV_FN, &M_CAM_WTV_MI);
    cache_m(k_cam, "get_rect_Injected", 1, &M_CAM_RECT_FN, &M_CAM_RECT_MI);
    cache_m(k_dm, "get_IsShowDialog", 0, &M_IS_DLG_FN, &M_IS_DLG_MI);

    let m_find = il2cpp::method_with_param_types(k_obj, "FindObjectsOfType", &["System.Type"]);
    if !m_find.is_null() {
        M_FIND_OBJECTS_MI.store(m_find as usize, Ordering::Relaxed);
    }

    // Install detours.
    unsafe {
        let mut try_hook = |cls: il2cpp::Class,
                            name: &str,
                            argc: i32,
                            detour: *const (),
                            tramp: &AtomicUsize,
                            keep: &OnceLock<RawDetour>,
                            tag: &str| {
            if cls.is_null() {
                return;
            }
            match il2cpp::hook_method(cls, name, argc, detour, tramp, keep) {
                Ok(()) => notes.push(format!("{tag}:ok")),
                Err(e) => notes.push(format!("{tag}:err({e})")),
            }
        };

        try_hook(k_gauge, "Setup", 0, on_setup0 as *const (), &TR_SETUP0, &D_SETUP0, "s0");
        try_hook(k_gauge, "Setup", 2, on_setup2 as *const (), &TR_SETUP2, &D_SETUP2, "s2");
        try_hook(k_gauge, "SetValue", 1, on_set_value as *const (), &TR_SET_VAL, &D_SET_VAL, "set");
        try_hook(k_gauge, "PreviewValue", 2, on_preview as *const (), &TR_PREVIEW, &D_PREVIEW, "prev");
        try_hook(k_gauge, "PlayValueOnTrainingExec", 2, on_play_exec as *const (), &TR_PLAY_EXEC, &D_PLAY_EXEC, "exec");
        try_hook(k_gauge, "PlayValue", 1, on_play1 as *const (), &TR_PLAY1, &D_PLAY1, "p1");
        try_hook(k_gauge, "PlayValue", 5, on_play5 as *const (), &TR_PLAY5, &D_PLAY5, "p5");
        try_hook(k_gauge, "PlayMaxValue", 2, on_play_max as *const (), &TR_PLAY_MAX, &D_PLAY_MAX, "max");
        try_hook(k_gauge, "PlayIn", 0, on_play_in as *const (), &TR_PLAY_IN, &D_PLAY_IN, "in");
        try_hook(k_gauge, "PlayInEnd", 0, on_play_in_end as *const (), &TR_PLAY_IN_END, &D_PLAY_IN_END, "ine");
        try_hook(k_gauge, "PlayOut", 0, on_play_out as *const (), &TR_PLAY_OUT, &D_PLAY_OUT, "out");

        try_hook(k_hdr, "SetVisible", 1, on_header_set_visible as *const (), &TR_HDR_VIS, &D_HDR_VIS, "hvis");
        try_hook(k_hdr, "PlayIn", 4, on_header_play_in as *const (), &TR_HDR_IN, &D_HDR_IN, "hin");
        try_hook(k_hdr, "PlayOut", 2, on_header_play_out as *const (), &TR_HDR_OUT, &D_HDR_OUT, "hout");
    }

    format!("energy: {}", notes.join(" "))
}

// ── Main-thread poll (called from ui_tempo::update_hook) ────────────────────────

unsafe fn find_ui_manager() -> *mut c_void {
    let cur = UI_MGR_INST.load(Ordering::Relaxed) as *mut c_void;
    if !cur.is_null() && is_unity_alive(cur) {
        return cur;
    }
    UI_MGR_INST.store(0, Ordering::Relaxed);
    let m_find = M_FIND_OBJECTS_MI.load(Ordering::Relaxed) as il2cpp::Method;
    let k_ui = K_UI_MGR.load(Ordering::Relaxed) as il2cpp::Class;
    if m_find.is_null() || k_ui.is_null() {
        return std::ptr::null_mut();
    }
    let ty = il2cpp::type_object(k_ui);
    if ty.is_null() {
        return std::ptr::null_mut();
    }
    let mut args = [ty];
    let arr = il2cpp::runtime_invoke(m_find, std::ptr::null_mut(), &mut args);
    if arr.is_null() {
        return std::ptr::null_mut();
    }
    let len = *((arr as *const u8).add(0x18) as *const usize);
    if len == 0 {
        return std::ptr::null_mut();
    }
    let first = *((arr as *const u8).add(0x20) as *const *mut c_void);
    if !first.is_null() && is_unity_alive(first) {
        UI_MGR_INST.store(first as usize, Ordering::Relaxed);
        return first;
    }
    std::ptr::null_mut()
}

unsafe fn resolve_bar_world_pos(gauge: *mut c_void) -> Option<Vec3> {
    // Prefer the main AnProgressBar component transform, then FlashPlayer root, then gauge itself.
    let tf = {
        let bar = read_ptr_field(gauge, &OFF_PROG_BAR_MAIN);
        let bar_comp = if !bar.is_null() {
            call_obj0(bar, &M_BAR_GET_COMP_FN, &M_BAR_GET_COMP_MI)
        } else {
            std::ptr::null_mut()
        };
        if !bar_comp.is_null() && is_unity_alive(bar_comp) {
            call_obj0(bar_comp, &M_COMP_GET_TF_FN, &M_COMP_GET_TF_MI)
        } else {
            let flash = read_ptr_field(gauge, &OFF_HP_GAUGE_FLASH);
            let root = if !flash.is_null() {
                call_obj0(flash, &M_FLASH_GET_ROOT_FN, &M_FLASH_GET_ROOT_MI)
            } else {
                std::ptr::null_mut()
            };
            if !root.is_null() && is_unity_alive(root) {
                call_obj0(root, &M_GO_GET_TF_FN, &M_GO_GET_TF_MI)
            } else {
                call_obj0(gauge, &M_COMP_GET_TF_FN, &M_COMP_GET_TF_MI)
            }
        }
    };
    if tf.is_null() || !is_unity_alive(tf) {
        return None;
    }
    let f = M_TF_GET_POS_FN.load(Ordering::Relaxed);
    let m = M_TF_GET_POS_MI.load(Ordering::Relaxed);
    if f == 0 || m == 0 {
        return None;
    }
    let mut out = Vec3::default();
    let g: unsafe extern "C" fn(*mut c_void, *mut Vec3, *const c_void) = std::mem::transmute(f);
    g(tf, &mut out, m as *const c_void);
    Some(out)
}

pub fn poll() {
    if !ENABLED.load(Ordering::Relaxed) || MOCK_MODE.load(Ordering::Relaxed) {
        return;
    }
    let gptr = GAUGE_INST.load(Ordering::Relaxed) as *mut c_void;
    if gptr.is_null() {
        GAUGE_LIVE.store(false, Ordering::Relaxed);
        return;
    }
    unsafe {
        if !is_unity_alive(gptr) {
            GAUGE_INST.store(0, Ordering::Relaxed);
            GAUGE_LIVE.store(false, Ordering::Relaxed);
            AUTO_VALID.store(false, Ordering::Relaxed);
            if let Ok(mut st) = state().lock() {
                st.clear_preview();
            }
            return;
        }
        let mut hptr = HEADER_INST.load(Ordering::Relaxed) as *mut c_void;
        if !hptr.is_null() && !is_unity_alive(hptr) {
            HEADER_INST.store(0, Ordering::Relaxed);
            hptr = std::ptr::null_mut();
        }

        let go = call_obj0(gptr, &M_COMP_GET_GO_FN, &M_COMP_GET_GO_MI);
        let active_in_hier = !go.is_null() && is_unity_alive(go) && call_bool0(go, &M_GO_ACTIVE_FN, &M_GO_ACTIVE_MI);
        let is_in = read_bool_field(gptr, &OFF_IS_IN).unwrap_or_else(|| GAUGE_IN.load(Ordering::Relaxed));
        GAUGE_IN.store(is_in, Ordering::Relaxed);
        let live = active_in_hier && is_in && HEADER_VISIBLE.load(Ordering::Relaxed);
        GAUGE_LIVE.store(live, Ordering::Relaxed);
        if !live {
            return;
        }

        // Sample DialogManager.get_IsShowDialog() for modal dimming.
        let df = M_IS_DLG_FN.load(Ordering::Relaxed);
        let dm = M_IS_DLG_MI.load(Ordering::Relaxed);
        if df != 0 && dm != 0 {
            let g: unsafe extern "C" fn(*const c_void) -> bool = std::mem::transmute(df);
            DIALOG_OPEN.store(g(dm as *const c_void), Ordering::Relaxed);
        }

        // Auto-anchor projection onto the viewport.
        let Some(pos) = resolve_bar_world_pos(gptr) else { return };
        if hptr.is_null() {
            return;
        }
        let canvas = read_ptr_field(hptr, &OFF_HEADER_CANVAS);
        if canvas.is_null() || !is_unity_alive(canvas) {
            return;
        }
        let cam = call_obj0(canvas, &M_CANVAS_GET_CAM_FN, &M_CANVAS_GET_CAM_MI);
        if cam.is_null() || !is_unity_alive(cam) {
            return;
        }
        let wtv_f = M_CAM_WTV_FN.load(Ordering::Relaxed);
        let wtv_m = M_CAM_WTV_MI.load(Ordering::Relaxed);
        if wtv_f == 0 || wtv_m == 0 {
            return;
        }
        let mut vp = Vec3::default();
        let wtv: unsafe extern "C" fn(*mut c_void, *const Vec3, i32, *mut Vec3, *const c_void) =
            std::mem::transmute(wtv_f);
        wtv(cam, &pos, 2 /* Mono */, &mut vp, wtv_m as *const c_void);

        let mut u = vp.x;
        let mut v = 1.0 - vp.y;

        let uimgr = find_ui_manager();
        if !uimgr.is_null() {
            let blit_cam = read_ptr_field(uimgr, &OFF_UI_BLIT_CAM);
            if !blit_cam.is_null() && is_unity_alive(blit_cam) {
                let rf = M_CAM_RECT_FN.load(Ordering::Relaxed);
                let rm = M_CAM_RECT_MI.load(Ordering::Relaxed);
                if rf != 0 && rm != 0 {
                    let mut rect = Rect::default();
                    let get_rect: unsafe extern "C" fn(*mut c_void, *mut Rect, *const c_void) =
                        std::mem::transmute(rf);
                    get_rect(blit_cam, &mut rect, rm as *const c_void);
                    if rect.w > 0.01 && rect.h > 0.01 {
                        u = rect.x + vp.x * rect.w;
                        v = 1.0 - (rect.y + vp.y * rect.h);
                    }
                }
            }
        }

        if u.is_finite() && v.is_finite() && (0.05..0.95).contains(&u) && (0.02..0.55).contains(&v) {
            f_store(&AUTO_U_BITS, u);
            f_store(&AUTO_V_BITS, v);
            AUTO_VALID.store(true, Ordering::Relaxed);
            if !AUTO_LOGGED.swap(true, Ordering::Relaxed) {
                crate::tools::debug(&format!("[energy] auto-anchor locked: u={u:.4} v={v:.4}"));
            }
        }
    }
}

// ── ImGui overlay rendering (numbers ONLY) ──────────────────────────────────────

pub(crate) fn draw_overlay(ui: &hudhook::imgui::Ui) {
    use hudhook::imgui::{Condition, StyleColor, StyleVar};
    use crate::overlay::VALUE_FONT;

    if !is_enabled() {
        return;
    }
    let edit = edit_mode();
    if !active() && !edit {
        return;
    }
    let [dw, dh] = ui.io().display_size;
    if dw < 1.0 || dh < 1.0 {
        return;
    }

    let (cur, max) = {
        let mut st = match state().lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        if !st.initialized && edit {
            (80, 100)
        } else {
            st.displayed_at(Instant::now())
        }
    };
    let text = format!("{cur} / {max}");

    let auto_ok = AUTO_VALID.load(Ordering::Relaxed);
    let (cx, cy) = if auto_ok {
        (
            (f_load(&AUTO_U_BITS) + f_load(&OFFSET_X_BITS)) * dw,
            (f_load(&AUTO_V_BITS) + f_load(&OFFSET_Y_BITS)) * dh,
        )
    } else {
        (
            f_load(&FALLBACK_X_BITS) * dw,
            f_load(&FALLBACK_Y_BITS) * dh,
        )
    };

    let scale = (dh / 1080.0).clamp(0.6, 2.5) * size();
    let alpha = if DIALOG_OPEN.load(Ordering::Relaxed) && !edit {
        0.50
    } else {
        1.0
    };
    let vfont = VALUE_FONT.with(|c| c.get());
    let pad = if edit { [10.0, 4.0] } else { [6.0, 4.0] };

    let reset_now = RESET_WIN_POS.swap(false, Ordering::Relaxed);
    let cond = if edit && !reset_now {
        Condition::FirstUseEver
    } else {
        Condition::Always
    };

    let _pd = ui.push_style_var(StyleVar::WindowPadding(pad));
    let _bs = ui.push_style_var(StyleVar::WindowBorderSize(if edit { 1.5 } else { 0.0 }));
    let _rnd = ui.push_style_var(StyleVar::WindowRounding(if edit { 8.0 } else { 0.0 }));
    let _cb = ui.push_style_color(
        StyleColor::Border,
        if edit { [1.0, 0.80, 0.25, 0.90] } else { [0.0, 0.0, 0.0, 0.0] },
    );
    let _cw = ui.push_style_color(
        StyleColor::WindowBg,
        if edit { [0.06, 0.05, 0.045, 0.55] } else { [0.0, 0.0, 0.0, 0.0] },
    );

    let mut w = ui
        .window("##energy_counter")
        .no_decoration()
        .draw_background(edit)
        .always_auto_resize(true)
        .save_settings(false)
        .focus_on_appearing(false)
        .position([cx, cy], cond)
        .position_pivot([0.5, 0.5])
        .movable(edit);
    if !edit {
        w = w.no_inputs();
    }

    w.build(|| {
        let _f = vfont.map(|f| ui.push_font(f));
        ui.set_window_font_scale(scale);
        let ts = ui.calc_text_size(&text);
        let cursor = ui.cursor_screen_pos();
        // Reserve exact layout box for auto-resize.
        ui.dummy(ts);

        let dl = ui.get_window_draw_list();
        let o = (1.6 * scale).clamp(1.0, 3.5);
        let d = o * 0.75;
        let outline_col = [0.290, 0.149, 0.086, alpha]; // #4A2616
        let shadow_col = [0.0, 0.0, 0.0, 0.35 * alpha];
        let text_col = [1.0, 1.0, 1.0, alpha]; // identical white at 0 energy

        // Subtle drop shadow + crisp 8-direction dark-brown outline.
        dl.add_text([cursor[0], cursor[1] + o + 1.0], shadow_col, &text);
        for [ox, oy] in [
            [-o, 0.0],
            [o, 0.0],
            [0.0, -o],
            [0.0, o],
            [-d, -d],
            [d, -d],
            [-d, d],
            [d, d],
        ] {
            dl.add_text([cursor[0] + ox, cursor[1] + oy], outline_col, &text);
        }
        dl.add_text(cursor, text_col, &text);

        if edit {
            let wp = ui.window_pos();
            let ws = ui.window_size();
            let ncx = (wp[0] + ws[0] * 0.5) / dw;
            let ncy = (wp[1] + ws[1] * 0.5) / dh;
            if auto_ok {
                f_store(&OFFSET_X_BITS, (ncx - f_load(&AUTO_U_BITS)).clamp(-0.5, 0.5));
                f_store(&OFFSET_Y_BITS, (ncy - f_load(&AUTO_V_BITS)).clamp(-0.5, 0.5));
            } else {
                f_store(&FALLBACK_X_BITS, ncx.clamp(0.0, 1.0));
                f_store(&FALLBACK_Y_BITS, ncy.clamp(0.0, 1.0));
            }
        }
    });

    if edit {
        let dl = ui.get_background_draw_list();
        let msg = "Energy counter: drag to align over the bar \u{2014} turn off Edit in the menu to save";
        let tw = ui.calc_text_size(msg)[0];
        dl.add_rect(
            [dw * 0.5 - tw * 0.5 - 12.0, 8.0],
            [dw * 0.5 + tw * 0.5 + 12.0, 32.0],
            [0.0, 0.0, 0.0, 0.72],
        )
        .filled(true)
        .rounding(6.0)
        .build();
        dl.add_text([dw * 0.5 - tw * 0.5, 12.0], [1.0, 0.95, 0.7, 1.0], msg);
    }
}

// ── Menu panel ──────────────────────────────────────────────────────────────────

pub(crate) fn draw_menu_panel(ui: &hudhook::imgui::Ui, w: f32) {
    use crate::overlay::{btn, help_icon, label_beside, pink_slider_f32, status_dot, toggle_row, DIM, GOOD, WARN};
    ui.dummy([0.0, 4.0]);
    if active() {
        status_dot(ui, GOOD, "Career bar active");
    } else {
        status_dot(ui, WARN, "Open a career");
    }
    ui.same_line();
    help_icon(
        ui,
        "Draws JP-style current / max energy numbers directly over the career energy bar. Tracks training hover previews, drain countdowns, Wit recovery, events, Rest/Recreation, and max energy changes.",
    );
    ui.dummy([0.0, 8.0]);

    let en = is_enabled();
    if toggle_row(ui, "##ec_on", "Show energy numbers", en, w) {
        set_enabled(!en);
    }
    let ed = edit_mode();
    if toggle_row(ui, "##ec_edit", "Edit \u{2014} drag to align", ed, w) {
        set_edit_mode(!ed);
    }
    if ed {
        ui.text_colored(DIM, "Drag the number onto the energy bar. Switch Edit off to save.");
    }
    ui.dummy([0.0, 4.0]);
    let mut sz = size();
    label_beside(ui, DIM, "Size", 20.0);
    ui.same_line_with_spacing(0.0, 12.0);
    if pink_slider_f32(ui, "##ec_size", 0.5, 2.5, &mut sz, w * 0.5) {
        set_size(sz);
    }
    ui.same_line();
    ui.text_colored(DIM, &format!("{sz:.2}x"));

    ui.dummy([0.0, 4.0]);
    if btn(ui, "##ec_reset", "Reset position") {
        reset_position();
    }

    if let Ok(mut st) = state().lock() {
        if st.initialized {
            let (cur, max) = st.displayed_at(Instant::now());
            let mode_lbl = if AUTO_VALID.load(Ordering::Relaxed) {
                "auto-anchored"
            } else {
                "manual position"
            };
            ui.dummy([0.0, 6.0]);
            ui.text_colored(DIM, &format!("Current: {cur} / {max}  ({mode_lbl})"));
        }
    }
}

// ── Unit tests ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn idle_and_setup() {
        let mut st = EnergyState::default();
        assert!(!st.initialized);
        st.on_setup(80, 100);
        assert!(st.initialized);
        assert_eq!(st.displayed_at(Instant::now()), (80, 100));
    }

    #[test]
    fn drain_training_preview_and_cancel() {
        let mut st = EnergyState::default();
        st.on_setup(80, 100);
        st.on_preview(80, 60);
        assert_eq!(st.displayed_at(Instant::now()), (60, 100));
        st.on_set_value(80);
        assert_eq!(st.displayed_at(Instant::now()), (80, 100));
    }

    #[test]
    fn drain_training_exec_countdown() {
        let mut st = EnergyState::default();
        st.on_setup(100, 104);
        let t0 = Instant::now();
        st.on_play_exec(79, 100, t0, 1.0);
        assert_eq!(st.displayed_at(t0), (100, 104));
        let mid = st.displayed_at(t0 + Duration::from_secs_f32(DUR_EXEC * 0.4));
        assert!(mid.0 > 79 && mid.0 < 100, "expected mid value between 79 and 100, got {}", mid.0);
        assert_eq!(st.displayed_at(t0 + Duration::from_secs_f32(DUR_EXEC + 0.05)), (79, 104));
    }

    #[test]
    fn wit_training_three_phase() {
        let mut st = EnergyState::default();
        st.on_setup(80, 100);
        // Hover preview
        st.on_preview(80, 90);
        assert_eq!(st.displayed_at(Instant::now()), (90, 100));
        // Cutscene revert
        st.on_set_value(80);
        assert_eq!(st.displayed_at(Instant::now()), (80, 100));
        // Post-cutscene recovery count-up
        let t0 = Instant::now();
        st.on_play_value(80, 90, t0, 1.0);
        let mid = st.displayed_at(t0 + Duration::from_secs_f32(DUR_PLAY * 0.35));
        assert!(mid.0 > 80 && mid.0 < 90, "expected mid value between 80 and 90, got {}", mid.0);
        assert_eq!(st.displayed_at(t0 + Duration::from_secs_f32(DUR_PLAY + 0.05)), (90, 100));
    }

    #[test]
    fn event_gain_and_loss_with_clamping() {
        let mut st = EnergyState::default();
        st.on_setup(95, 100);
        let t0 = Instant::now();
        st.on_play_value(95, 115, t0, 1.0);
        assert_eq!(st.displayed_at(t0 + Duration::from_secs(1)), (100, 100));

        let t1 = Instant::now();
        st.on_play_value(5, -10, t1, 1.0);
        assert_eq!(st.displayed_at(t1 + Duration::from_secs(1)), (0, 100));
    }

    #[test]
    fn max_energy_increase_updates_denominator_immediately() {
        let mut st = EnergyState::default();
        st.on_setup(85, 100);
        st.on_play_max(104);
        assert_eq!(st.displayed_at(Instant::now()), (85, 104));
        st.on_play_max(108);
        assert_eq!(st.displayed_at(Instant::now()), (85, 108));
    }

    #[test]
    fn rest_and_recreation_no_preview_then_recovery() {
        let mut st = EnergyState::default();
        st.on_setup(29, 104);
        // No PreviewValue call during confirm modal -> stays 29/104
        assert_eq!(st.displayed_at(Instant::now()), (29, 104));
        let t0 = Instant::now();
        st.on_play_value(29, 99, t0, 1.0);
        let mid = st.displayed_at(t0 + Duration::from_secs_f32(DUR_PLAY * 0.25));
        assert!(mid.0 > 29 && mid.0 < 99, "expected mid value between 29 and 99, got {}", mid.0);
        assert_eq!(st.displayed_at(t0 + Duration::from_secs_f32(DUR_PLAY + 0.05)), (99, 104));
    }

    #[test]
    fn zero_energy_and_packet_seed_does_not_override_live_gauge() {
        let mut st = EnergyState::default();
        st.on_packet_seed(60, 100);
        assert_eq!(st.displayed_at(Instant::now()), (60, 100));

        st.on_setup(0, 104);
        assert_eq!(st.displayed_at(Instant::now()), (0, 104));

        // Packet arriving later must not clobber live gauge value.
        st.on_packet_seed(55, 100);
        assert_eq!(st.displayed_at(Instant::now()), (0, 104));
    }
}
