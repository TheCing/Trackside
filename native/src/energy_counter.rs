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
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use retour::RawDetour;
use serde::{Deserialize, Serialize};

use crate::il2cpp;

const DUR_PLAY: f32 = 0.23; // SingleModeMainViewHpGauge.GAUGE_ANIMATION_DURATION
const DUR_EXEC: f32 = 0.33; // SingleModeMainViewHpGauge.GAUGE_EXEC_ANIMATION_DURATION

const DEFAULT_SIZE: f32 = 1.0;
const DEFAULT_OFFSET_X: f32 = 0.0;
const DEFAULT_OFFSET_Y: f32 = 0.0; // centered directly on the energy bar capsule
const DEFAULT_FALLBACK_X: f32 = 0.485;
const DEFAULT_FALLBACK_Y: f32 = 0.145;

fn log(msg: &str) {
    crate::tools::log(&format!("[energy] {msg}"));
}

// ── State machine (IL2CPP-free for unit testing) ────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreviewTone {
    Normal = 0,
    Loss = 1, // blue (training drains energy)
    Gain = 2, // orange (training recovers energy)
}

#[derive(Debug, Clone, Copy)]
enum DisplayMode {
    Idle,
    Preview { target: i32, tone: PreviewTone },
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
        if after_hp < before_hp {
            self.mode = DisplayMode::Preview {
                target: after_hp.clamp(0, self.max_hp),
                tone: PreviewTone::Loss,
            };
        } else if after_hp > before_hp {
            self.mode = DisplayMode::Preview {
                target: after_hp.clamp(0, self.max_hp),
                tone: PreviewTone::Gain,
            };
        } else {
            self.mode = DisplayMode::Idle;
        }
    }

    fn on_play5_values(
        &mut self,
        before: i32,
        after: i32,
        main: i32,
        pre: i32,
        heal: i32,
        now: Instant,
        tempo: f32,
    ) {
        if pre > main && pre > 0 && heal <= main {
            // Training drain preview: `pre` is before-HP, `main` is after-HP.
            self.actual_hp = pre.clamp(0, self.max_hp);
            self.initialized = true;
            self.mode = DisplayMode::Preview {
                target: main.clamp(0, self.max_hp),
                tone: PreviewTone::Loss,
            };
        } else if heal > main || (heal > 0 && heal >= self.max_hp && main >= self.max_hp) {
            // Training recovery preview (Wit, including full-energy Wit staying orange at max).
            self.actual_hp = main.clamp(0, self.max_hp);
            self.initialized = true;
            self.mode = DisplayMode::Preview {
                target: heal.clamp(0, self.max_hp),
                tone: PreviewTone::Gain,
            };
        } else {
            self.on_play_value(before, after, now, tempo);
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
        if let DisplayMode::Preview { target, tone } = self.mode {
            self.mode = DisplayMode::Preview {
                target: target.clamp(0, m),
                tone,
            };
        }
    }

    fn clear_preview(&mut self) {
        if matches!(self.mode, DisplayMode::Preview { .. }) {
            self.mode = DisplayMode::Idle;
        }
    }

    fn displayed_with_tone(&mut self, now: Instant) -> (i32, i32, PreviewTone) {
        match self.mode {
            DisplayMode::Idle => (self.actual_hp, self.max_hp, PreviewTone::Normal),
            DisplayMode::Preview { target, tone } => {
                (target.clamp(0, self.max_hp), self.max_hp, tone)
            }
            DisplayMode::Animating { from, to, started, duration_s } => {
                let t = (now.saturating_duration_since(started).as_secs_f32() / duration_s).clamp(0.0, 1.0);
                if t >= 1.0 {
                    self.mode = DisplayMode::Idle;
                    (self.actual_hp, self.max_hp, PreviewTone::Normal)
                } else {
                    let e = 1.0 - (1.0 - t).powi(3);
                    let v = (from + (to - from) * e).round() as i32;
                    (v.clamp(0, self.max_hp), self.max_hp, PreviewTone::Normal)
                }
            }
        }
    }

    fn displayed_at(&mut self, now: Instant) -> (i32, i32) {
        let (cur, max, _) = self.displayed_with_tone(now);
        (cur, max)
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
static SIZE_BITS: AtomicU32 = AtomicU32::new(0x3f80_0000); // 1.0f32
static OFFSET_X_BITS: AtomicU32 = AtomicU32::new(0);
static OFFSET_Y_BITS: AtomicU32 = AtomicU32::new(0x3c13_74bc); // ~0.009f32
static FALLBACK_X_BITS: AtomicU32 = AtomicU32::new(0x3ef8_51ec); // ~0.485f32
static FALLBACK_Y_BITS: AtomicU32 = AtomicU32::new(0x3e14_7ae1); // ~0.145f32
static CFG_LOADED: AtomicBool = AtomicBool::new(false);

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
    false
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

const BAR_CENTER_X_PX: f32 = 3.2;
const BAR_JP_OFFSET_Y_PX: f32 = -27.0;

static K_HP_GAUGE: AtomicUsize = AtomicUsize::new(0);
static K_COMMON_HEADER: AtomicUsize = AtomicUsize::new(0);
static K_UI_MGR: AtomicUsize = AtomicUsize::new(0);
static K_GO: AtomicUsize = AtomicUsize::new(0);
static K_RT: AtomicUsize = AtomicUsize::new(0);
static K_TEXT: AtomicUsize = AtomicUsize::new(0);
static K_TEXT_COMMON: AtomicUsize = AtomicUsize::new(0);
static K_CANVAS: AtomicUsize = AtomicUsize::new(0);

static OFF_CACHED_PTR: AtomicUsize = AtomicUsize::new(0x10);
static OFF_HP: AtomicUsize = AtomicUsize::new(0);
static OFF_MAX_HP: AtomicUsize = AtomicUsize::new(0);
static OFF_IS_IN: AtomicUsize = AtomicUsize::new(0);
static OFF_HP_GAUGE_FLASH: AtomicUsize = AtomicUsize::new(0);
static OFF_PROG_BAR_MAIN: AtomicUsize = AtomicUsize::new(0);
static OFF_HP_SORT_LAYER: AtomicUsize = AtomicUsize::new(0);
static OFF_HP_SORT_ORDER: AtomicUsize = AtomicUsize::new(0);
static OFF_HEADER_CANVAS: AtomicUsize = AtomicUsize::new(0);
static OFF_HDR_YM_TEXT: AtomicUsize = AtomicUsize::new(0);
static OFF_UI_BLIT_CAM: AtomicUsize = AtomicUsize::new(0);

// Native Unity UI Text instance tracking (accessed only on Unity's main thread inside poll()).
static NATIVE_ACTIVE: AtomicBool = AtomicBool::new(false);
static NATIVE_IS_TC: AtomicBool = AtomicBool::new(false);
static NATIVE_HEADER: AtomicUsize = AtomicUsize::new(0);
static NATIVE_GO: AtomicUsize = AtomicUsize::new(0);
static NATIVE_TF: AtomicUsize = AtomicUsize::new(0);
// [0..8] = pure white outline clones, [8] = rich-text foreground clone.
static NATIVE_TEXTS: [AtomicUsize; 9] = [
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
];
static NATIVE_LAST_CUR: AtomicI32 = AtomicI32::new(-1);
static NATIVE_LAST_MAX: AtomicI32 = AtomicI32::new(-1);
static NATIVE_LAST_FS: AtomicI32 = AtomicI32::new(-1);
static NATIVE_LAST_TONE: AtomicI32 = AtomicI32::new(-1);
static NATIVE_REAPPLY_FRAMES: AtomicI32 = AtomicI32::new(0);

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
static M_OBJ_INSTANTIATE_MI: AtomicUsize = AtomicUsize::new(0);
static M_GO_GET_COMP_MI: AtomicUsize = AtomicUsize::new(0);

// Native Unity UI creation & update method handles.
static M_GO_CTOR_MI: AtomicUsize = AtomicUsize::new(0);
static M_GO_ADD_COMP_MI: AtomicUsize = AtomicUsize::new(0);
static M_GO_SET_ACTIVE_FN: AtomicUsize = AtomicUsize::new(0);
static M_GO_SET_ACTIVE_MI: AtomicUsize = AtomicUsize::new(0);
static M_GO_GET_LAYER_FN: AtomicUsize = AtomicUsize::new(0);
static M_GO_GET_LAYER_MI: AtomicUsize = AtomicUsize::new(0);
static M_GO_SET_LAYER_FN: AtomicUsize = AtomicUsize::new(0);
static M_GO_SET_LAYER_MI: AtomicUsize = AtomicUsize::new(0);
static M_TF_SET_PARENT_FN: AtomicUsize = AtomicUsize::new(0);
static M_TF_SET_PARENT_MI: AtomicUsize = AtomicUsize::new(0);
static M_TF_LAST_SIBLING_FN: AtomicUsize = AtomicUsize::new(0);
static M_TF_LAST_SIBLING_MI: AtomicUsize = AtomicUsize::new(0);
static M_TF_SET_POS_FN: AtomicUsize = AtomicUsize::new(0);
static M_TF_SET_POS_MI: AtomicUsize = AtomicUsize::new(0);
static M_TF_GET_LPOS_FN: AtomicUsize = AtomicUsize::new(0);
static M_TF_GET_LPOS_MI: AtomicUsize = AtomicUsize::new(0);
static M_TF_SET_LPOS_FN: AtomicUsize = AtomicUsize::new(0);
static M_TF_SET_LPOS_MI: AtomicUsize = AtomicUsize::new(0);
static M_TF_SET_LSCALE_FN: AtomicUsize = AtomicUsize::new(0);
static M_TF_SET_LSCALE_MI: AtomicUsize = AtomicUsize::new(0);
static M_TF_GET_LSCALE_FN: AtomicUsize = AtomicUsize::new(0);
static M_TF_GET_LSCALE_MI: AtomicUsize = AtomicUsize::new(0);
static M_RT_ANCHOR_MIN_FN: AtomicUsize = AtomicUsize::new(0);
static M_RT_ANCHOR_MIN_MI: AtomicUsize = AtomicUsize::new(0);
static M_RT_ANCHOR_MAX_FN: AtomicUsize = AtomicUsize::new(0);
static M_RT_ANCHOR_MAX_MI: AtomicUsize = AtomicUsize::new(0);
static M_RT_PIVOT_FN: AtomicUsize = AtomicUsize::new(0);
static M_RT_PIVOT_MI: AtomicUsize = AtomicUsize::new(0);
static M_RT_SIZE_DELTA_FN: AtomicUsize = AtomicUsize::new(0);
static M_RT_SIZE_DELTA_MI: AtomicUsize = AtomicUsize::new(0);
static M_TEXT_SET_TEXT_FN: AtomicUsize = AtomicUsize::new(0);
static M_TEXT_SET_TEXT_MI: AtomicUsize = AtomicUsize::new(0);
static M_TEXT_SET_SIZE_FN: AtomicUsize = AtomicUsize::new(0);
static M_TEXT_SET_SIZE_MI: AtomicUsize = AtomicUsize::new(0);
static M_TEXT_SET_ALIGN_FN: AtomicUsize = AtomicUsize::new(0);
static M_TEXT_SET_ALIGN_MI: AtomicUsize = AtomicUsize::new(0);
static M_TEXT_SET_HOVER_FN: AtomicUsize = AtomicUsize::new(0);
static M_TEXT_SET_HOVER_MI: AtomicUsize = AtomicUsize::new(0);
static M_TEXT_SET_VOVER_FN: AtomicUsize = AtomicUsize::new(0);
static M_TEXT_SET_VOVER_MI: AtomicUsize = AtomicUsize::new(0);
static M_TEXT_SET_RICHTEXT_FN: AtomicUsize = AtomicUsize::new(0);
static M_TEXT_SET_RICHTEXT_MI: AtomicUsize = AtomicUsize::new(0);
static M_TC_SET_TEXT_FN: AtomicUsize = AtomicUsize::new(0);
static M_TC_SET_TEXT_MI: AtomicUsize = AtomicUsize::new(0);
static M_TC_IGNORE_PARENT_COLOR_FN: AtomicUsize = AtomicUsize::new(0);
static M_TC_IGNORE_PARENT_COLOR_MI: AtomicUsize = AtomicUsize::new(0);
static M_TC_SET_MUL_COLOR_MI: AtomicUsize = AtomicUsize::new(0);
static M_TC_SET_DEF_COLOR_MI: AtomicUsize = AtomicUsize::new(0);
static M_GRAPHIC_SET_COLOR_MI: AtomicUsize = AtomicUsize::new(0);
static M_GRAPHIC_SET_RAYCAST_FN: AtomicUsize = AtomicUsize::new(0);
static M_GRAPHIC_SET_RAYCAST_MI: AtomicUsize = AtomicUsize::new(0);
static M_CANVAS_IS_ROOT_FN: AtomicUsize = AtomicUsize::new(0);
static M_CANVAS_IS_ROOT_MI: AtomicUsize = AtomicUsize::new(0);
static M_CANVAS_GET_ORDER_FN: AtomicUsize = AtomicUsize::new(0);
static M_CANVAS_GET_ORDER_MI: AtomicUsize = AtomicUsize::new(0);
static M_CANVAS_SET_OVRSORT_FN: AtomicUsize = AtomicUsize::new(0);
static M_CANVAS_SET_OVRSORT_MI: AtomicUsize = AtomicUsize::new(0);
static M_CANVAS_SET_ORDER_FN: AtomicUsize = AtomicUsize::new(0);
static M_CANVAS_SET_ORDER_MI: AtomicUsize = AtomicUsize::new(0);
static M_CANVAS_SET_LAYER_FN: AtomicUsize = AtomicUsize::new(0);
static M_CANVAS_SET_LAYER_MI: AtomicUsize = AtomicUsize::new(0);

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Vec2 {
    x: f32,
    y: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Color {
    r: f32,
    g: f32,
    b: f32,
    a: f32,
}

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

static LAST_LOG_MAIN: AtomicI32 = AtomicI32::new(i32::MIN);
static LAST_LOG_PRE: AtomicI32 = AtomicI32::new(i32::MIN);
static LAST_LOG_HEAL: AtomicI32 = AtomicI32::new(i32::MIN);
static LAST_LOG_PREV_BEFORE: AtomicI32 = AtomicI32::new(i32::MIN);
static LAST_LOG_PREV_AFTER: AtomicI32 = AtomicI32::new(i32::MIN);

unsafe extern "C" fn on_preview(this: *mut c_void, before_hp: i32, after_hp: i32, mi: *const c_void) {
    let valid = is_hp_gauge(this);
    let depth = PLAY_DEPTH.with(|d| d.get());
    if valid {
        PLAY_DEPTH.with(|d| d.set(depth + 1));
    }
    let t = TR_PREVIEW.load(Ordering::Relaxed);
    if t != 0 {
        let f: unsafe extern "C" fn(*mut c_void, i32, i32, *const c_void) = std::mem::transmute(t);
        f(this, before_hp, after_hp, mi);
    }
    if !valid {
        return;
    }
    PLAY_DEPTH.with(|d| d.set(depth));
    GAUGE_INST.store(this as usize, Ordering::Relaxed);
    if before_hp != LAST_LOG_PREV_BEFORE.load(Ordering::Relaxed)
        || after_hp != LAST_LOG_PREV_AFTER.load(Ordering::Relaxed)
    {
        LAST_LOG_PREV_BEFORE.store(before_hp, Ordering::Relaxed);
        LAST_LOG_PREV_AFTER.store(after_hp, Ordering::Relaxed);
        crate::tools::debug(&format!("[energy] preview: before={before_hp} after={after_hp}"));
    }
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
    let valid = is_hp_gauge(this);
    let depth = PLAY_DEPTH.with(|d| d.get());
    if valid {
        PLAY_DEPTH.with(|d| d.set(depth + 1));
    }
    let t = TR_PLAY_EXEC.load(Ordering::Relaxed);
    if t != 0 {
        let f: unsafe extern "C" fn(*mut c_void, i32, i32, *const c_void) = std::mem::transmute(t);
        f(this, main, pre, mi);
    }
    if !valid {
        return;
    }
    PLAY_DEPTH.with(|d| d.set(depth));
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
            st.on_play5_values(before, after, main, pre, heal, Instant::now(), tempo);
        }
        if (pre > 0 || heal > 0)
            && (main != LAST_LOG_MAIN.load(Ordering::Relaxed)
                || pre != LAST_LOG_PRE.load(Ordering::Relaxed)
                || heal != LAST_LOG_HEAL.load(Ordering::Relaxed))
        {
            LAST_LOG_MAIN.store(main, Ordering::Relaxed);
            LAST_LOG_PRE.store(pre, Ordering::Relaxed);
            LAST_LOG_HEAL.store(heal, Ordering::Relaxed);
            log(&format!("play5: before={before} after={after} main={main} pre={pre} heal={heal}"));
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
        ("_defaultHpGaugeSortingLayerName", &OFF_HP_SORT_LAYER),
        ("_defaultHpGaugeSortingOrder", &OFF_HP_SORT_ORDER),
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
        if let Some(off) = il2cpp::field_offset(k_hdr, "_yearMonthHalfText") {
            OFF_HDR_YM_TEXT.store(off, Ordering::Relaxed);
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
    let k_rt = il2cpp::class("UnityEngine.RectTransform");
    let k_text = il2cpp::class("UnityEngine.UI.Text");
    let k_tc = il2cpp::class("Gallop.TextCommon");
    let k_graphic = il2cpp::class("UnityEngine.UI.Graphic");
    let k_bar = il2cpp::class("AnimateToUnity.Utility.AnProgressBar");
    let k_flash = il2cpp::class("Gallop.FlashPlayer");
    let k_canvas = il2cpp::class("UnityEngine.Canvas");
    let k_cam = il2cpp::class("UnityEngine.Camera");
    let k_dm = il2cpp::class("Gallop.DialogManager");

    K_GO.store(k_go as usize, Ordering::Relaxed);
    K_RT.store(k_rt as usize, Ordering::Relaxed);
    K_TEXT.store(k_text as usize, Ordering::Relaxed);
    K_TEXT_COMMON.store(k_tc as usize, Ordering::Relaxed);
    K_CANVAS.store(k_canvas as usize, Ordering::Relaxed);

    cache_m(k_comp, "get_gameObject", 0, &M_COMP_GET_GO_FN, &M_COMP_GET_GO_MI);
    cache_m(k_comp, "get_transform", 0, &M_COMP_GET_TF_FN, &M_COMP_GET_TF_MI);
    cache_m(k_go, "get_activeInHierarchy", 0, &M_GO_ACTIVE_FN, &M_GO_ACTIVE_MI);
    cache_m(k_go, "get_transform", 0, &M_GO_GET_TF_FN, &M_GO_GET_TF_MI);
    cache_m(k_go, "SetActive", 1, &M_GO_SET_ACTIVE_FN, &M_GO_SET_ACTIVE_MI);
    cache_m(k_go, "get_layer", 0, &M_GO_GET_LAYER_FN, &M_GO_GET_LAYER_MI);
    cache_m(k_go, "set_layer", 1, &M_GO_SET_LAYER_FN, &M_GO_SET_LAYER_MI);
    cache_m(k_tf, "get_position_Injected", 1, &M_TF_GET_POS_FN, &M_TF_GET_POS_MI);
    cache_m(k_tf, "set_position_Injected", 1, &M_TF_SET_POS_FN, &M_TF_SET_POS_MI);
    cache_m(k_tf, "get_localPosition_Injected", 1, &M_TF_GET_LPOS_FN, &M_TF_GET_LPOS_MI);
    cache_m(k_tf, "set_localPosition_Injected", 1, &M_TF_SET_LPOS_FN, &M_TF_SET_LPOS_MI);
    cache_m(k_tf, "set_localScale_Injected", 1, &M_TF_SET_LSCALE_FN, &M_TF_SET_LSCALE_MI);
    cache_m(k_tf, "get_lossyScale_Injected", 1, &M_TF_GET_LSCALE_FN, &M_TF_GET_LSCALE_MI);
    cache_m(k_tf, "SetParent", 2, &M_TF_SET_PARENT_FN, &M_TF_SET_PARENT_MI);
    cache_m(k_tf, "SetAsLastSibling", 0, &M_TF_LAST_SIBLING_FN, &M_TF_LAST_SIBLING_MI);
    cache_m(k_rt, "set_anchorMin_Injected", 1, &M_RT_ANCHOR_MIN_FN, &M_RT_ANCHOR_MIN_MI);
    cache_m(k_rt, "set_anchorMax_Injected", 1, &M_RT_ANCHOR_MAX_FN, &M_RT_ANCHOR_MAX_MI);
    cache_m(k_rt, "set_pivot_Injected", 1, &M_RT_PIVOT_FN, &M_RT_PIVOT_MI);
    cache_m(k_rt, "set_sizeDelta_Injected", 1, &M_RT_SIZE_DELTA_FN, &M_RT_SIZE_DELTA_MI);
    cache_m(k_text, "set_text", 1, &M_TEXT_SET_TEXT_FN, &M_TEXT_SET_TEXT_MI);
    cache_m(k_text, "set_fontSize", 1, &M_TEXT_SET_SIZE_FN, &M_TEXT_SET_SIZE_MI);
    cache_m(k_text, "set_alignment", 1, &M_TEXT_SET_ALIGN_FN, &M_TEXT_SET_ALIGN_MI);
    cache_m(k_text, "set_horizontalOverflow", 1, &M_TEXT_SET_HOVER_FN, &M_TEXT_SET_HOVER_MI);
    cache_m(k_text, "set_verticalOverflow", 1, &M_TEXT_SET_VOVER_FN, &M_TEXT_SET_VOVER_MI);
    cache_m(k_text, "set_supportRichText", 1, &M_TEXT_SET_RICHTEXT_FN, &M_TEXT_SET_RICHTEXT_MI);
    cache_m(k_tc, "set_text", 1, &M_TC_SET_TEXT_FN, &M_TC_SET_TEXT_MI);
    cache_m(k_tc, "set_IsIgnoreParentColor", 1, &M_TC_IGNORE_PARENT_COLOR_FN, &M_TC_IGNORE_PARENT_COLOR_MI);
    cache_m(k_graphic, "set_raycastTarget", 1, &M_GRAPHIC_SET_RAYCAST_FN, &M_GRAPHIC_SET_RAYCAST_MI);
    cache_m(k_canvas, "get_isRootCanvas", 0, &M_CANVAS_IS_ROOT_FN, &M_CANVAS_IS_ROOT_MI);
    cache_m(k_canvas, "get_sortingOrder", 0, &M_CANVAS_GET_ORDER_FN, &M_CANVAS_GET_ORDER_MI);
    cache_m(k_canvas, "set_overrideSorting", 1, &M_CANVAS_SET_OVRSORT_FN, &M_CANVAS_SET_OVRSORT_MI);
    cache_m(k_canvas, "set_sortingOrder", 1, &M_CANVAS_SET_ORDER_FN, &M_CANVAS_SET_ORDER_MI);
    cache_m(k_canvas, "set_sortingLayerName", 1, &M_CANVAS_SET_LAYER_FN, &M_CANVAS_SET_LAYER_MI);
    cache_m(k_bar, "get_Component", 0, &M_BAR_GET_COMP_FN, &M_BAR_GET_COMP_MI);
    cache_m(k_flash, "get_Root", 0, &M_FLASH_GET_ROOT_FN, &M_FLASH_GET_ROOT_MI);
    cache_m(k_canvas, "get_worldCamera", 0, &M_CANVAS_GET_CAM_FN, &M_CANVAS_GET_CAM_MI);
    cache_m(k_cam, "WorldToViewportPoint_Injected", 3, &M_CAM_WTV_FN, &M_CAM_WTV_MI);
    cache_m(k_cam, "get_rect_Injected", 1, &M_CAM_RECT_FN, &M_CAM_RECT_MI);
    cache_m(k_dm, "get_IsShowDialog", 0, &M_IS_DLG_FN, &M_IS_DLG_MI);

    if !k_go.is_null() {
        let m_ctor = il2cpp::method_with_param_types(k_go, ".ctor", &["System.String"]);
        if !m_ctor.is_null() {
            M_GO_CTOR_MI.store(m_ctor as usize, Ordering::Relaxed);
        }
        let m_add = il2cpp::method_with_param_types(k_go, "AddComponent", &["System.Type"]);
        if !m_add.is_null() {
            M_GO_ADD_COMP_MI.store(m_add as usize, Ordering::Relaxed);
        }
        let m_get = il2cpp::method_with_param_types(k_go, "GetComponent", &["System.Type"]);
        if !m_get.is_null() {
            M_GO_GET_COMP_MI.store(m_get as usize, Ordering::Relaxed);
        }
    }
    if !k_graphic.is_null() {
        let m = il2cpp::method(k_graphic, "set_color", 1);
        if !m.is_null() {
            M_GRAPHIC_SET_COLOR_MI.store(m as usize, Ordering::Relaxed);
        }
    }
    if !k_tc.is_null() {
        let mm = il2cpp::method_with_param_types(k_tc, "SetMulColor", &["UnityEngine.Color"]);
        if !mm.is_null() {
            M_TC_SET_MUL_COLOR_MI.store(mm as usize, Ordering::Relaxed);
        }
        let md = il2cpp::method_with_param_types(k_tc, "set_DefaultColor", &["UnityEngine.Color"]);
        if !md.is_null() {
            M_TC_SET_DEF_COLOR_MI.store(md as usize, Ordering::Relaxed);
        }
    }

    let m_find = il2cpp::method_with_param_types(k_obj, "FindObjectsOfType", &["System.Type"]);
    if !m_find.is_null() {
        M_FIND_OBJECTS_MI.store(m_find as usize, Ordering::Relaxed);
    }
    let m_inst = il2cpp::method_with_param_types(k_obj, "Instantiate", &["UnityEngine.Object"]);
    if !m_inst.is_null() {
        M_OBJ_INSTANTIATE_MI.store(m_inst as usize, Ordering::Relaxed);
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

unsafe fn clear_native_refs() {
    NATIVE_ACTIVE.store(false, Ordering::Relaxed);
    NATIVE_IS_TC.store(false, Ordering::Relaxed);
    NATIVE_HEADER.store(0, Ordering::Relaxed);
    NATIVE_GO.store(0, Ordering::Relaxed);
    NATIVE_TF.store(0, Ordering::Relaxed);
    for slot in &NATIVE_TEXTS {
        slot.store(0, Ordering::Relaxed);
    }
    NATIVE_LAST_CUR.store(-1, Ordering::Relaxed);
    NATIVE_LAST_MAX.store(-1, Ordering::Relaxed);
    NATIVE_LAST_FS.store(-1, Ordering::Relaxed);
    NATIVE_LAST_TONE.store(-1, Ordering::Relaxed);
    NATIVE_REAPPLY_FRAMES.store(0, Ordering::Relaxed);
}

unsafe fn apply_clone_color(text: *mut c_void, color: Color, is_tc: bool) {
    if text.is_null() || !is_unity_alive(text) {
        return;
    }
    let col_m = M_GRAPHIC_SET_COLOR_MI.load(Ordering::Relaxed) as il2cpp::Method;
    if !col_m.is_null() {
        let mut c = color;
        let mut args = [&mut c as *mut Color as *mut c_void];
        let _ = il2cpp::runtime_invoke(col_m, text, &mut args);
    }
    if is_tc {
        let ig_f = M_TC_IGNORE_PARENT_COLOR_FN.load(Ordering::Relaxed);
        let ig_m = M_TC_IGNORE_PARENT_COLOR_MI.load(Ordering::Relaxed);
        if ig_f != 0 && ig_m != 0 {
            let g: unsafe extern "C" fn(*mut c_void, bool, *const c_void) =
                std::mem::transmute(ig_f);
            g(text, true, ig_m as *const c_void);
        }
        let mul_m = M_TC_SET_MUL_COLOR_MI.load(Ordering::Relaxed) as il2cpp::Method;
        if !mul_m.is_null() {
            let mut c = color;
            let mut args = [&mut c as *mut Color as *mut c_void];
            let _ = il2cpp::runtime_invoke(mul_m, text, &mut args);
        }
        let def_m = M_TC_SET_DEF_COLOR_MI.load(Ordering::Relaxed) as il2cpp::Method;
        if !def_m.is_null() {
            let mut c = color;
            let mut args = [&mut c as *mut Color as *mut c_void];
            let _ = il2cpp::runtime_invoke(def_m, text, &mut args);
        }
    }
}

unsafe fn set_native_visible(visible: bool) {
    let hptr = HEADER_INST.load(Ordering::Relaxed) as *mut c_void;
    if hptr.is_null() || !is_unity_alive(hptr) || NATIVE_HEADER.load(Ordering::Relaxed) != hptr as usize {
        return;
    }
    let go = NATIVE_GO.load(Ordering::Relaxed) as *mut c_void;
    if go.is_null() || !is_unity_alive(go) {
        return;
    }
    let f = M_GO_SET_ACTIVE_FN.load(Ordering::Relaxed);
    let m = M_GO_SET_ACTIVE_MI.load(Ordering::Relaxed);
    if f != 0 && m != 0 {
        let g: unsafe extern "C" fn(*mut c_void, bool, *const c_void) = std::mem::transmute(f);
        g(go, visible, m as *const c_void);
    }
}

unsafe fn tf_get_vec3(tf: *mut c_void, fn_atom: &AtomicUsize, mi_atom: &AtomicUsize) -> Option<Vec3> {
    if tf.is_null() || !is_unity_alive(tf) {
        return None;
    }
    let f = fn_atom.load(Ordering::Relaxed);
    let m = mi_atom.load(Ordering::Relaxed);
    if f == 0 || m == 0 {
        return None;
    }
    let mut out = Vec3::default();
    let g: unsafe extern "C" fn(*mut c_void, *mut Vec3, *const c_void) = std::mem::transmute(f);
    g(tf, &mut out, m as *const c_void);
    Some(out)
}

unsafe fn tf_set_vec3(tf: *mut c_void, fn_atom: &AtomicUsize, mi_atom: &AtomicUsize, v: Vec3) {
    if tf.is_null() || !is_unity_alive(tf) {
        return;
    }
    let f = fn_atom.load(Ordering::Relaxed);
    let m = mi_atom.load(Ordering::Relaxed);
    if f != 0 && m != 0 {
        let g: unsafe extern "C" fn(*mut c_void, *const Vec3, *const c_void) =
            std::mem::transmute(f);
        g(tf, &v, m as *const c_void);
    }
}

unsafe fn call_rt_vec2(rt: *mut c_void, fn_atom: &AtomicUsize, mi_atom: &AtomicUsize, v: Vec2) {
    let f = fn_atom.load(Ordering::Relaxed);
    let m = mi_atom.load(Ordering::Relaxed);
    if f != 0 && m != 0 {
        let g: unsafe extern "C" fn(*mut c_void, *const Vec2, *const c_void) =
            std::mem::transmute(f);
        g(rt, &v, m as *const c_void);
    }
}

unsafe fn call_text_i32(text: *mut c_void, fn_atom: &AtomicUsize, mi_atom: &AtomicUsize, v: i32) {
    let f = fn_atom.load(Ordering::Relaxed);
    let m = mi_atom.load(Ordering::Relaxed);
    if f != 0 && m != 0 {
        let g: unsafe extern "C" fn(*mut c_void, i32, *const c_void) = std::mem::transmute(f);
        g(text, v, m as *const c_void);
    }
}

unsafe fn go_set_layer(go: *mut c_void, layer: i32) {
    let f = M_GO_SET_LAYER_FN.load(Ordering::Relaxed);
    let m = M_GO_SET_LAYER_MI.load(Ordering::Relaxed);
    if layer >= 0 && !go.is_null() && is_unity_alive(go) && f != 0 && m != 0 {
        let g: unsafe extern "C" fn(*mut c_void, i32, *const c_void) = std::mem::transmute(f);
        g(go, layer, m as *const c_void);
    }
}

unsafe fn go_get_layer(go: *mut c_void) -> i32 {
    let f = M_GO_GET_LAYER_FN.load(Ordering::Relaxed);
    let m = M_GO_GET_LAYER_MI.load(Ordering::Relaxed);
    if !go.is_null() && is_unity_alive(go) && f != 0 && m != 0 {
        let g: unsafe extern "C" fn(*mut c_void, *const c_void) -> i32 = std::mem::transmute(f);
        return g(go, m as *const c_void);
    }
    -1
}

unsafe fn tf_set_parent(child: *mut c_void, parent: *mut c_void, world_pos_stays: bool) {
    let f = M_TF_SET_PARENT_FN.load(Ordering::Relaxed);
    let m = M_TF_SET_PARENT_MI.load(Ordering::Relaxed);
    if !child.is_null() && !parent.is_null() && f != 0 && m != 0 {
        let g: unsafe extern "C" fn(*mut c_void, *mut c_void, bool, *const c_void) =
            std::mem::transmute(f);
        g(child, parent, world_pos_stays, m as *const c_void);
    }
}

unsafe fn ensure_native_text(gptr: *mut c_void, hptr: *mut c_void) -> bool {
    if hptr.is_null() || !is_unity_alive(hptr) {
        clear_native_refs();
        return false;
    }
    let cur_h = NATIVE_HEADER.load(Ordering::Relaxed);
    let go = NATIVE_GO.load(Ordering::Relaxed) as *mut c_void;
    let tf = NATIVE_TF.load(Ordering::Relaxed) as *mut c_void;
    let fg_text = NATIVE_TEXTS[8].load(Ordering::Relaxed) as *mut c_void;
    if cur_h == hptr as usize
        && !go.is_null()
        && is_unity_alive(go)
        && !tf.is_null()
        && is_unity_alive(tf)
        && !fg_text.is_null()
        && is_unity_alive(fg_text)
    {
        return true;
    }

    clear_native_refs();

    let hdr_canvas = read_ptr_field(hptr, &OFF_HEADER_CANVAS);
    let ym_text = read_ptr_field(hptr, &OFF_HDR_YM_TEXT);
    if hdr_canvas.is_null()
        || !is_unity_alive(hdr_canvas)
        || ym_text.is_null()
        || !is_unity_alive(ym_text)
    {
        return false;
    }
    let hdr_canvas_tf = call_obj0(hdr_canvas, &M_COMP_GET_TF_FN, &M_COMP_GET_TF_MI);
    let hdr_canvas_go = call_obj0(hdr_canvas, &M_COMP_GET_GO_FN, &M_COMP_GET_GO_MI);
    let ym_go = call_obj0(ym_text, &M_COMP_GET_GO_FN, &M_COMP_GET_GO_MI);
    if hdr_canvas_tf.is_null()
        || !is_unity_alive(hdr_canvas_tf)
        || hdr_canvas_go.is_null()
        || !is_unity_alive(hdr_canvas_go)
        || ym_go.is_null()
        || !is_unity_alive(ym_go)
    {
        return false;
    }

    let k_go = K_GO.load(Ordering::Relaxed) as il2cpp::Class;
    let k_text = K_TEXT.load(Ordering::Relaxed) as il2cpp::Class;
    let k_tc = K_TEXT_COMMON.load(Ordering::Relaxed) as il2cpp::Class;
    let k_canvas = K_CANVAS.load(Ordering::Relaxed) as il2cpp::Class;
    let m_ctor = M_GO_CTOR_MI.load(Ordering::Relaxed) as il2cpp::Method;
    let m_add = M_GO_ADD_COMP_MI.load(Ordering::Relaxed) as il2cpp::Method;
    let m_get = M_GO_GET_COMP_MI.load(Ordering::Relaxed) as il2cpp::Method;
    let m_inst = M_OBJ_INSTANTIATE_MI.load(Ordering::Relaxed) as il2cpp::Method;
    if k_go.is_null()
        || (k_text.is_null() && k_tc.is_null())
        || m_ctor.is_null()
        || m_add.is_null()
        || m_get.is_null()
        || m_inst.is_null()
    {
        return false;
    }

    let hdr_layer = go_get_layer(hdr_canvas_go);
    let mut hdr_order: i32 = -1;
    let go_f = M_CANVAS_GET_ORDER_FN.load(Ordering::Relaxed);
    let go_m = M_CANVAS_GET_ORDER_MI.load(Ordering::Relaxed);
    if go_f != 0 && go_m != 0 {
        let g: unsafe extern "C" fn(*mut c_void, *const c_void) -> i32 = std::mem::transmute(go_f);
        hdr_order = g(hdr_canvas, go_m as *const c_void);
    }

    // Create nested Canvas wrapper directly under PartsSingleModeCommonHeader._canvas so Unity
    // owns its teardown cleanly during scene unload (we never call Object.Destroy).
    let wrapper_go = il2cpp::object_new(k_go);
    if wrapper_go.is_null() {
        return false;
    }
    let name_str = il2cpp::new_string("TracksideEnergyCanvas");
    let mut ctor_args = [name_str];
    let _ = il2cpp::runtime_invoke(m_ctor, wrapper_go, &mut ctor_args);
    if !is_unity_alive(wrapper_go) {
        return false;
    }
    go_set_layer(wrapper_go, hdr_layer);

    let mut wrapper_tf = call_obj0(wrapper_go, &M_GO_GET_TF_FN, &M_GO_GET_TF_MI);
    if wrapper_tf.is_null() || !is_unity_alive(wrapper_tf) {
        return false;
    }
    tf_set_parent(wrapper_tf, hdr_canvas_tf, false);

    let mut sort_layer_name = String::new();
    let base_order = read_i32_field(gptr, &OFF_HP_SORT_ORDER).unwrap_or(500);
    let target_order = hdr_order.max(base_order) + 50;
    let mut wrapper_is_root = false;
    if !k_canvas.is_null() {
        let cv_ty = il2cpp::type_object(k_canvas);
        if !cv_ty.is_null() {
            let mut ac = [cv_ty];
            let cv = il2cpp::runtime_invoke(m_add, wrapper_go, &mut ac);
            if !cv.is_null() && is_unity_alive(cv) {
                let ov_f = M_CANVAS_SET_OVRSORT_FN.load(Ordering::Relaxed);
                let ov_m = M_CANVAS_SET_OVRSORT_MI.load(Ordering::Relaxed);
                if ov_f != 0 && ov_m != 0 {
                    let g: unsafe extern "C" fn(*mut c_void, bool, *const c_void) =
                        std::mem::transmute(ov_f);
                    g(cv, true, ov_m as *const c_void);
                }
                let layer_ptr = read_ptr_field(gptr, &OFF_HP_SORT_LAYER);
                if !layer_ptr.is_null() {
                    sort_layer_name = il2cpp::read_string(layer_ptr);
                    let ly_f = M_CANVAS_SET_LAYER_FN.load(Ordering::Relaxed);
                    let ly_m = M_CANVAS_SET_LAYER_MI.load(Ordering::Relaxed);
                    if ly_f != 0 && ly_m != 0 {
                        let g: unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_void) =
                            std::mem::transmute(ly_f);
                        g(cv, layer_ptr, ly_m as *const c_void);
                    }
                }
                let so_f = M_CANVAS_SET_ORDER_FN.load(Ordering::Relaxed);
                let so_m = M_CANVAS_SET_ORDER_MI.load(Ordering::Relaxed);
                if so_f != 0 && so_m != 0 {
                    let g: unsafe extern "C" fn(*mut c_void, i32, *const c_void) =
                        std::mem::transmute(so_f);
                    g(cv, target_order, so_m as *const c_void);
                }
                wrapper_is_root = call_bool0(cv, &M_CANVAS_IS_ROOT_FN, &M_CANVAS_IS_ROOT_MI);
            }
        }
    }

    // Re-fetch wrapper transform after AddComponent<Canvas> turns it into a RectTransform.
    wrapper_tf = call_obj0(wrapper_go, &M_GO_GET_TF_FN, &M_GO_GET_TF_MI);
    if wrapper_tf.is_null() || !is_unity_alive(wrapper_tf) {
        return false;
    }
    let ls_f = M_TF_LAST_SIBLING_FN.load(Ordering::Relaxed);
    let ls_m = M_TF_LAST_SIBLING_MI.load(Ordering::Relaxed);
    if ls_f != 0 && ls_m != 0 {
        let g: unsafe extern "C" fn(*mut c_void, *const c_void) = std::mem::transmute(ls_f);
        g(wrapper_tf, ls_m as *const c_void);
    }
    let mid = Vec2 { x: 0.5, y: 0.5 };
    call_rt_vec2(wrapper_tf, &M_RT_ANCHOR_MIN_FN, &M_RT_ANCHOR_MIN_MI, mid);
    call_rt_vec2(wrapper_tf, &M_RT_ANCHOR_MAX_FN, &M_RT_ANCHOR_MAX_MI, mid);
    call_rt_vec2(wrapper_tf, &M_RT_PIVOT_FN, &M_RT_PIVOT_MI, mid);
    tf_set_vec3(wrapper_tf, &M_TF_SET_LPOS_FN, &M_TF_SET_LPOS_MI, Vec3::default());
    tf_set_vec3(
        wrapper_tf,
        &M_TF_SET_LSCALE_FN,
        &M_TF_SET_LSCALE_MI,
        Vec3 { x: 1.0, y: 1.0, z: 1.0 },
    );

    let fs = (24.0 * size()).round().clamp(12.0, 64.0) as i32;
    let white = Color { r: 1.0, g: 1.0, b: 1.0, a: 1.0 };
    // 8-direction solid white outline behind 1 rich-text foreground clone.
    let offsets: [Vec3; 9] = [
        Vec3 { x: -2.0, y: -2.0, z: 0.0 },
        Vec3 { x: 2.0, y: -2.0, z: 0.0 },
        Vec3 { x: -2.0, y: 2.0, z: 0.0 },
        Vec3 { x: 2.0, y: 2.0, z: 0.0 },
        Vec3 { x: -2.4, y: 0.0, z: 0.0 },
        Vec3 { x: 2.4, y: 0.0, z: 0.0 },
        Vec3 { x: 0.0, y: -2.4, z: 0.0 },
        Vec3 { x: 0.0, y: 2.4, z: 0.0 },
        Vec3 { x: 0.0, y: 0.0, z: 0.0 },
    ];

    let mul_m = M_TC_SET_MUL_COLOR_MI.load(Ordering::Relaxed) as il2cpp::Method;
    let def_m = M_TC_SET_DEF_COLOR_MI.load(Ordering::Relaxed) as il2cpp::Method;
    let sa_f = M_GO_SET_ACTIVE_FN.load(Ordering::Relaxed);
    let sa_m = M_GO_SET_ACTIVE_MI.load(Ordering::Relaxed);
    let rc_f = M_GRAPHIC_SET_RAYCAST_FN.load(Ordering::Relaxed);
    let rc_m = M_GRAPHIC_SET_RAYCAST_MI.load(Ordering::Relaxed);
    let rt_f = M_TEXT_SET_RICHTEXT_FN.load(Ordering::Relaxed);
    let rt_m = M_TEXT_SET_RICHTEXT_MI.load(Ordering::Relaxed);

    let mut is_tc_any = false;
    let mut created_texts = [std::ptr::null_mut(); 9];
    for (i, offset) in offsets.iter().enumerate() {
        let mut inst_args = [ym_go];
        let cloned_go = il2cpp::runtime_invoke(m_inst, std::ptr::null_mut(), &mut inst_args);
        if cloned_go.is_null() || !is_unity_alive(cloned_go) {
            if sa_f != 0 && sa_m != 0 {
                let g: unsafe extern "C" fn(*mut c_void, bool, *const c_void) =
                    std::mem::transmute(sa_f);
                g(wrapper_go, false, sa_m as *const c_void);
            }
            return false;
        }
        let cloned_tf = call_obj0(cloned_go, &M_GO_GET_TF_FN, &M_GO_GET_TF_MI);
        if cloned_tf.is_null() || !is_unity_alive(cloned_tf) {
            if sa_f != 0 && sa_m != 0 {
                let g: unsafe extern "C" fn(*mut c_void, bool, *const c_void) =
                    std::mem::transmute(sa_f);
                g(wrapper_go, false, sa_m as *const c_void);
            }
            return false;
        }
        tf_set_parent(cloned_tf, wrapper_tf, false);
        go_set_layer(cloned_go, hdr_layer);
        if sa_f != 0 && sa_m != 0 {
            let g: unsafe extern "C" fn(*mut c_void, bool, *const c_void) =
                std::mem::transmute(sa_f);
            g(cloned_go, true, sa_m as *const c_void);
        }

        let mut is_tc = false;
        let mut cloned_text: *mut c_void = std::ptr::null_mut();
        if !k_tc.is_null() {
            let tc_ty = il2cpp::type_object(k_tc);
            if !tc_ty.is_null() {
                let mut gc_args = [tc_ty];
                let comp = il2cpp::runtime_invoke(m_get, cloned_go, &mut gc_args);
                if !comp.is_null() && is_unity_alive(comp) {
                    cloned_text = comp;
                    is_tc = true;
                }
            }
        }
        if cloned_text.is_null() && !k_text.is_null() {
            let t_ty = il2cpp::type_object(k_text);
            if !t_ty.is_null() {
                let mut gc_args = [t_ty];
                let comp = il2cpp::runtime_invoke(m_get, cloned_go, &mut gc_args);
                if !comp.is_null() && is_unity_alive(comp) {
                    cloned_text = comp;
                }
            }
        }
        if cloned_text.is_null() || !is_unity_alive(cloned_text) {
            if sa_f != 0 && sa_m != 0 {
                let g: unsafe extern "C" fn(*mut c_void, bool, *const c_void) =
                    std::mem::transmute(sa_f);
                g(wrapper_go, false, sa_m as *const c_void);
            }
            return false;
        }
        if is_tc {
            is_tc_any = true;
        }

        call_rt_vec2(cloned_tf, &M_RT_ANCHOR_MIN_FN, &M_RT_ANCHOR_MIN_MI, mid);
        call_rt_vec2(cloned_tf, &M_RT_ANCHOR_MAX_FN, &M_RT_ANCHOR_MAX_MI, mid);
        call_rt_vec2(cloned_tf, &M_RT_PIVOT_FN, &M_RT_PIVOT_MI, mid);
        call_rt_vec2(cloned_tf, &M_RT_SIZE_DELTA_FN, &M_RT_SIZE_DELTA_MI, Vec2 { x: 260.0, y: 64.0 });
        tf_set_vec3(
            cloned_tf,
            &M_TF_SET_LSCALE_FN,
            &M_TF_SET_LSCALE_MI,
            Vec3 { x: 1.0, y: 1.0, z: 1.0 },
        );
        tf_set_vec3(cloned_tf, &M_TF_SET_LPOS_FN, &M_TF_SET_LPOS_MI, *offset);

        call_text_i32(cloned_text, &M_TEXT_SET_SIZE_FN, &M_TEXT_SET_SIZE_MI, fs);
        call_text_i32(cloned_text, &M_TEXT_SET_ALIGN_FN, &M_TEXT_SET_ALIGN_MI, 4 /* MiddleCenter */);
        call_text_i32(cloned_text, &M_TEXT_SET_HOVER_FN, &M_TEXT_SET_HOVER_MI, 1 /* Overflow */);
        call_text_i32(cloned_text, &M_TEXT_SET_VOVER_FN, &M_TEXT_SET_VOVER_MI, 1 /* Overflow */);
        if rc_f != 0 && rc_m != 0 {
            let g: unsafe extern "C" fn(*mut c_void, bool, *const c_void) =
                std::mem::transmute(rc_f);
            g(cloned_text, false, rc_m as *const c_void);
        }
        if rt_f != 0 && rt_m != 0 {
            let g: unsafe extern "C" fn(*mut c_void, bool, *const c_void) =
                std::mem::transmute(rt_f);
            g(cloned_text, i == 8, rt_m as *const c_void);
        }
        apply_clone_color(cloned_text, white, is_tc);
        created_texts[i] = cloned_text;
    }

    if let Some(pos) = resolve_bar_world_pos(gptr) {
        tf_set_vec3(wrapper_tf, &M_TF_SET_POS_FN, &M_TF_SET_POS_MI, pos);
        if let Some(mut lp) = tf_get_vec3(wrapper_tf, &M_TF_GET_LPOS_FN, &M_TF_GET_LPOS_MI) {
            lp.x = BAR_CENTER_X_PX;
            lp.y += BAR_JP_OFFSET_Y_PX;
            lp.z = 0.0;
            tf_set_vec3(wrapper_tf, &M_TF_SET_LPOS_FN, &M_TF_SET_LPOS_MI, lp);
        }
    }
    let lpos = tf_get_vec3(wrapper_tf, &M_TF_GET_LPOS_FN, &M_TF_GET_LPOS_MI);

    NATIVE_HEADER.store(hptr as usize, Ordering::Relaxed);
    NATIVE_GO.store(wrapper_go as usize, Ordering::Relaxed);
    NATIVE_TF.store(wrapper_tf as usize, Ordering::Relaxed);
    for (i, ptr) in created_texts.iter().enumerate() {
        NATIVE_TEXTS[i].store(*ptr as usize, Ordering::Relaxed);
    }
    NATIVE_LAST_FS.store(fs, Ordering::Relaxed);
    NATIVE_IS_TC.store(is_tc_any, Ordering::Relaxed);
    NATIVE_REAPPLY_FRAMES.store(30, Ordering::Relaxed);
    NATIVE_ACTIVE.store(true, Ordering::Relaxed);
    log(&format!(
        "native TextCommon attached: hdr_layer={hdr_layer} hdr_order={hdr_order} is_root={wrapper_is_root} sort_layer='{sort_layer_name}' order={target_order} is_tc={is_tc_any} fs={fs} mul_ok={} def_ok={} lpos={:?}",
        !mul_m.is_null(),
        !def_m.is_null(),
        lpos.map(|p| (p.x, p.y, p.z)),
    ));
    true
}

unsafe fn update_native_text(gptr: *mut c_void, hptr: *mut c_void) {
    if !ensure_native_text(gptr, hptr) {
        return;
    }
    set_native_visible(true);
    let rt = NATIVE_TF.load(Ordering::Relaxed) as *mut c_void;
    let fg_text = NATIVE_TEXTS[8].load(Ordering::Relaxed) as *mut c_void;
    if rt.is_null() || !is_unity_alive(rt) || fg_text.is_null() || !is_unity_alive(fg_text) {
        clear_native_refs();
        return;
    }

    let reapply = NATIVE_REAPPLY_FRAMES.load(Ordering::Relaxed);
    if reapply > 0 {
        NATIVE_REAPPLY_FRAMES.store(reapply - 1, Ordering::Relaxed);
    }
    let is_tc = NATIVE_IS_TC.load(Ordering::Relaxed);

    let (cur, max, tone) = match state().lock() {
        Ok(mut st) => st.displayed_with_tone(Instant::now()),
        Err(_) => return,
    };
    let tone_i = tone as i32;
    if reapply > 0
        || cur != NATIVE_LAST_CUR.load(Ordering::Relaxed)
        || max != NATIVE_LAST_MAX.load(Ordering::Relaxed)
        || tone_i != NATIVE_LAST_TONE.load(Ordering::Relaxed)
    {
        let plain = format!("{cur} / {max}");
        let rich = match tone {
            PreviewTone::Normal => format!("<color=#794016>{cur} / {max}</color>"),
            PreviewTone::Loss => format!("<color=#1993EC>{cur}</color><color=#794016> / {max}</color>"),
            PreviewTone::Gain => format!("<color=#FF7400>{cur}</color><color=#794016> / {max}</color>"),
        };
        let il_plain = il2cpp::new_string(&plain);
        let il_rich = il2cpp::new_string(&rich);
        let (st_f, st_m) = if is_tc
            && M_TC_SET_TEXT_FN.load(Ordering::Relaxed) != 0
            && M_TC_SET_TEXT_MI.load(Ordering::Relaxed) != 0
        {
            (
                M_TC_SET_TEXT_FN.load(Ordering::Relaxed),
                M_TC_SET_TEXT_MI.load(Ordering::Relaxed),
            )
        } else {
            (
                M_TEXT_SET_TEXT_FN.load(Ordering::Relaxed),
                M_TEXT_SET_TEXT_MI.load(Ordering::Relaxed),
            )
        };
        if st_f != 0 && st_m != 0 {
            let g: unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_void) =
                std::mem::transmute(st_f);
            for (i, slot) in NATIVE_TEXTS.iter().enumerate() {
                let t = slot.load(Ordering::Relaxed) as *mut c_void;
                if !t.is_null() && is_unity_alive(t) {
                    g(t, if i == 8 { il_rich } else { il_plain }, st_m as *const c_void);
                }
            }
            NATIVE_LAST_CUR.store(cur, Ordering::Relaxed);
            NATIVE_LAST_MAX.store(max, Ordering::Relaxed);
            NATIVE_LAST_TONE.store(tone_i, Ordering::Relaxed);
        }
    }

    let fs = (24.0 * size()).round().clamp(12.0, 64.0) as i32;
    if reapply > 0 || fs != NATIVE_LAST_FS.load(Ordering::Relaxed) {
        for slot in &NATIVE_TEXTS {
            let t = slot.load(Ordering::Relaxed) as *mut c_void;
            if !t.is_null() && is_unity_alive(t) {
                call_text_i32(t, &M_TEXT_SET_SIZE_FN, &M_TEXT_SET_SIZE_MI, fs);
            }
        }
        NATIVE_LAST_FS.store(fs, Ordering::Relaxed);
    }

    if reapply > 0 {
        let white = Color { r: 1.0, g: 1.0, b: 1.0, a: 1.0 };
        for slot in &NATIVE_TEXTS {
            let t = slot.load(Ordering::Relaxed) as *mut c_void;
            if !t.is_null() && is_unity_alive(t) {
                apply_clone_color(t, white, is_tc);
            }
        }
    }

    if let Some(bar_pos) = resolve_bar_world_pos(gptr) {
        tf_set_vec3(rt, &M_TF_SET_POS_FN, &M_TF_SET_POS_MI, bar_pos);
        if let Some(mut lp) = tf_get_vec3(rt, &M_TF_GET_LPOS_FN, &M_TF_GET_LPOS_MI) {
            lp.x = BAR_CENTER_X_PX;
            lp.y += BAR_JP_OFFSET_Y_PX;
            lp.z = 0.0;
            tf_set_vec3(rt, &M_TF_SET_LPOS_FN, &M_TF_SET_LPOS_MI, lp);
        }
    }
}

pub fn poll() {
    unsafe {
        let mut hptr = HEADER_INST.load(Ordering::Relaxed) as *mut c_void;
        if hptr.is_null() || !is_unity_alive(hptr) {
            HEADER_INST.store(0, Ordering::Relaxed);
            hptr = std::ptr::null_mut();
            clear_native_refs();
        }
        if !ENABLED.load(Ordering::Relaxed) || MOCK_MODE.load(Ordering::Relaxed) {
            set_native_visible(false);
            return;
        }
        let gptr = GAUGE_INST.load(Ordering::Relaxed) as *mut c_void;
        if gptr.is_null() {
            GAUGE_LIVE.store(false, Ordering::Relaxed);
            set_native_visible(false);
            return;
        }
        if !is_unity_alive(gptr) {
            GAUGE_INST.store(0, Ordering::Relaxed);
            GAUGE_LIVE.store(false, Ordering::Relaxed);
            AUTO_VALID.store(false, Ordering::Relaxed);
            set_native_visible(false);
            if let Ok(mut st) = state().lock() {
                st.clear_preview();
            }
            return;
        }

        let go = call_obj0(gptr, &M_COMP_GET_GO_FN, &M_COMP_GET_GO_MI);
        let active_in_hier = !go.is_null() && is_unity_alive(go) && call_bool0(go, &M_GO_ACTIVE_FN, &M_GO_ACTIVE_MI);
        let is_in = read_bool_field(gptr, &OFF_IS_IN).unwrap_or_else(|| GAUGE_IN.load(Ordering::Relaxed));
        GAUGE_IN.store(is_in, Ordering::Relaxed);
        let live = active_in_hier && is_in && HEADER_VISIBLE.load(Ordering::Relaxed);
        GAUGE_LIVE.store(live, Ordering::Relaxed);
        if !live {
            set_native_visible(false);
            return;
        }

        // Update native Unity UI Text locked directly to the energy bar.
        update_native_text(gptr, hptr);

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
    if NATIVE_ACTIVE.load(Ordering::Relaxed) && !edit && !MOCK_MODE.load(Ordering::Relaxed) {
        return;
    }
    if !active() && !edit {
        return;
    }
    let [dw, dh] = ui.io().display_size;
    if dw < 1.0 || dh < 1.0 {
        return;
    }

    let (cur, max, tone) = {
        let mut st = match state().lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        if !st.initialized && edit {
            (80, 100, PreviewTone::Normal)
        } else {
            st.displayed_with_tone(Instant::now())
        }
    };
    let cur_str = format!("{cur}");
    let rest_str = format!(" / {max}");
    let text = format!("{cur_str}{rest_str}");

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

    let cond = if edit {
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
        let outline_col = [1.0, 1.0, 1.0, alpha]; // crisp white border matching JP
        let brown_col = [0.475, 0.251, 0.086, alpha]; // #794016
        let cur_col = match tone {
            PreviewTone::Normal => brown_col,
            PreviewTone::Loss => [0.098, 0.576, 0.925, alpha], // #1993EC
            PreviewTone::Gain => [1.0, 0.455, 0.0, alpha],     // #FF7400
        };
        let cur_w = ui.calc_text_size(&cur_str)[0];

        // Crisp 8-direction white outline.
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
        dl.add_text(cursor, cur_col, &cur_str);
        dl.add_text([cursor[0] + cur_w, cursor[1]], brown_col, &rest_str);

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
    use crate::overlay::{help_icon, label_beside, pink_slider_f32, status_dot, toggle_row, DIM, GOOD, WARN};
    ui.dummy([0.0, 4.0]);
    if active() {
        status_dot(ui, GOOD, "Career bar active");
    } else {
        status_dot(ui, WARN, "Open a career");
    }
    ui.same_line();
    help_icon(
        ui,
        "Draws JP-style current / max energy numbers natively inside the career energy bar. Tracks training hover previews, drain countdowns, Wit recovery, events, Rest/Recreation, and max energy changes.",
    );
    ui.dummy([0.0, 8.0]);

    let en = is_enabled();
    if toggle_row(ui, "##ec_on", "Show energy numbers", en, w) {
        set_enabled(!en);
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

    if let Ok(mut st) = state().lock() {
        if st.initialized {
            let (cur, max) = st.displayed_at(Instant::now());
            let mode_lbl = if NATIVE_ACTIVE.load(Ordering::Relaxed) {
                "native UI"
            } else if AUTO_VALID.load(Ordering::Relaxed) {
                "auto-anchored"
            } else {
                "manual"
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

    #[test]
    fn preview_tone_blue_loss_and_orange_gain() {
        let mut st = EnergyState::default();
        st.on_setup(80, 100);
        assert_eq!(st.displayed_with_tone(Instant::now()), (80, 100, PreviewTone::Normal));

        // Drain training preview -> blue
        st.on_preview(80, 60);
        assert_eq!(st.displayed_with_tone(Instant::now()), (60, 100, PreviewTone::Loss));

        // Hover exit / revert -> brown
        st.on_set_value(80);
        assert_eq!(st.displayed_with_tone(Instant::now()), (80, 100, PreviewTone::Normal));

        // Wit recovery preview -> orange
        st.on_preview(80, 90);
        assert_eq!(st.displayed_with_tone(Instant::now()), (90, 100, PreviewTone::Gain));

        // Max-energy Wit recovery preview -> orange capped at max
        st.on_preview(100, 105);
        assert_eq!(st.displayed_with_tone(Instant::now()), (100, 100, PreviewTone::Gain));

        // Training exec animation -> normal brown
        let t0 = Instant::now();
        st.on_play_exec(65, 80, t0, 1.0);
        assert_eq!(st.displayed_with_tone(t0).2, PreviewTone::Normal);
    }

    #[test]
    fn play5_training_drain_and_wit_previews() {
        let mut st = EnergyState::default();
        st.on_setup(75, 100);
        let t0 = Instant::now();

        // Drain preview via PlayValue/5
        st.on_play5_values(75, 75, 55, 75, 0, t0, 1.0);
        assert_eq!(st.displayed_with_tone(t0), (55, 100, PreviewTone::Loss));

        // Wit recovery preview via PlayValue/5
        st.on_play5_values(75, 75, 75, 0, 80, t0, 1.0);
        assert_eq!(st.displayed_with_tone(t0), (80, 100, PreviewTone::Gain));

        // Full-energy Wit preview stays orange at max
        st.on_setup(100, 100);
        st.on_play5_values(100, 100, 100, 0, 100, t0, 1.0);
        assert_eq!(st.displayed_with_tone(t0), (100, 100, PreviewTone::Gain));

        // Cancel / idle via PlayValue/5
        st.on_setup(75, 100);
        st.on_play5_values(75, 75, 75, 0, 0, t0, 1.0);
        assert_eq!(st.displayed_with_tone(t0), (75, 100, PreviewTone::Normal));
    }
}
