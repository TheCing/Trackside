//! Heaven internal overlay — imgui render loop drawn inside the game's D3D11
//! swapchain via hudhook.
//!
//! Visual design: "Command Rail" (Heaven HUD design direction, amber accent).
//! The panels dock to one screen edge as a rail and can flip left/right; each
//! is a draggable/resizable imgui window styled as dark translucent telemetry
//! glass. Data contract is shared with the external HUD (data.rs); toggles flip
//! the native modules directly (no IPC round-trip).

use hudhook::imgui::{
    self, Condition, Context, FontConfig, FontSource, StyleColor, StyleVar, Ui,
};
use hudhook::{ImguiRenderLoop, TextureLoader};

use std::time::Instant;

use crate::data::GameState;
use crate::ipc;

// ── Heaven palette (RGBA 0..1) — muted slate-violet, softened from the original neon theme ──
// Content palette — pub(crate) so feature panels moved out of overlay can theme with it.
// ── Accent family — resolved through the active silk theme (see theme.rs) ──
// These are functions (not consts) so switching a theme recolours the whole UI at once.
// The neutral graphite base below stays fixed for readability across all themes.
pub(crate) fn accent() -> [f32; 4] { crate::theme::accent() }
pub(crate) fn accent_hi() -> [f32; 4] { crate::theme::accent_hi() }
fn border() -> [f32; 4] { crate::theme::accent_a(0.30) }
fn amber_soft() -> [f32; 4] { crate::theme::accent_a(0.18) } // accent soft (name kept for reuse)
fn amber_med() -> [f32; 4] { crate::theme::accent_a(0.34) }
fn card_border() -> [f32; 4] { crate::theme::accent_a(0.20) } // subtle card outline
fn badge_bg() -> [f32; 4] { crate::theme::accent_a(0.16) } // rounded square behind a section icon
fn sel_bg() -> [f32; 4] { crate::theme::accent_a(0.30) } // selected sidebar pill
fn grad_l() -> [f32; 4] { crate::theme::grad_l() } // slider fill left (theme primary)
fn grad_r() -> [f32; 4] { crate::theme::grad_r() } // slider fill right (theme secondary)

// Fixed content palette — pub(crate) so feature panels moved out of overlay can theme with it.
pub(crate) const PINK: [f32; 4] = [0.86, 0.52, 0.70, 1.0]; // muted rose — race FIGHT/SPURT tags only
pub(crate) const TEXT: [f32; 4] = [0.90, 0.93, 0.93, 1.0];
pub(crate) const DIM: [f32; 4] = [0.55, 0.60, 0.60, 1.0]; // cool neutral gray
pub(crate) const GOLD: [f32; 4] = [0.80, 0.70, 0.52, 1.0]; // race HUD only (leader / highlights)
pub(crate) const GOOD: [f32; 4] = [0.55, 0.82, 0.66, 1.0];
pub(crate) const WARN: [f32; 4] = [0.95, 0.74, 0.48, 1.0];
pub(crate) const BAD: [f32; 4] = [0.92, 0.50, 0.60, 1.0];
pub(crate) const BLUE: [f32; 4] = [0.58, 0.72, 1.0, 1.0];

const PANEL_BG: [f32; 4] = [0.066, 0.076, 0.078, 0.985]; // page behind the cards (graphite)
const TITLE_BG: [f32; 4] = [0.090, 0.104, 0.106, 1.0];
const TITLE_BG_ON: [f32; 4] = [0.120, 0.150, 0.150, 1.0];
const FRAME_BG: [f32; 4] = [0.140, 0.160, 0.162, 1.0];
const FRAME_HI: [f32; 4] = [0.185, 0.212, 0.214, 1.0];
pub(crate) const BTN_BG: [f32; 4] = [0.150, 0.178, 0.180, 1.0];
pub(crate) const BTN_HI: [f32; 4] = [0.200, 0.238, 0.240, 1.0];

// Menu chrome.
const SIDEBAR_BG: [f32; 4] = [0.044, 0.052, 0.053, 1.0]; // sidebar column (near-neutral dark)
const CARD_BG: [f32; 4] = [0.115, 0.132, 0.134, 0.97]; // section card (lighter, floats on page)
const TRACK_BG: [f32; 4] = [0.180, 0.208, 0.210, 1.0]; // slider track
const SIDEBAR_W: f32 = 176.0;
const MENU_W: f32 = 720.0;
const MENU_H: f32 = 720.0;

/// Global display-scale factor for every overlay window: 1.0 at 1080p, ~2.0 at 4K, clamped. Shared
/// so ALL windows (menu, Race Director HUD, panels, dialogs) open at a sane size on high-DPI/4K —
/// each window multiplies its default size by this, and scales its font by `window_width / base`
/// (which equals this at the default size, and grows further when the user drag-resizes). Per-frame
/// (uses the live render size), so it's correct whether the game is fullscreen 4K or windowed.
pub(crate) fn dpi(ui: &Ui) -> f32 {
    (ui.io().display_size[1] / 1080.0).clamp(1.0, 3.0)
}

// Bundled fonts (SIL OFL): Inter for body/UI, Orbitron for section titles. Premium-launcher look.
// Per the design kit: body = Inter Medium, section titles = Cinzel SemiBold, numbers = Orbitron Medium.
const INTER_TTF: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/fonts/Inter-Medium.ttf"));
const INTER_SB_TTF: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/fonts/Inter-SemiBold.ttf"));
#[allow(dead_code)] // kept available; section titles now use Inter SemiBold
const CINZEL_TTF: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/fonts/Cinzel-SemiBold.ttf"));
#[allow(dead_code)] // kept available; numbers now use Inter SemiBold
const ORBITRON_TTF: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/fonts/Orbitron-Medium.ttf"));

// Keys the user can bind to open/close the menu (settings.toggle_key indexes this).
// The FIRST 14 keep their order/index for backward-compat with saved binds; the rest are
// appended (imgui-rs 0.11 exposes no A-Z letter keys, so those can't be bound here).
const MENU_KEYS: [(&str, imgui::Key); 52] = [
    ("Insert", imgui::Key::Insert),
    ("Home", imgui::Key::Home),
    ("End", imgui::Key::End),
    ("Delete", imgui::Key::Delete),
    ("Page Up", imgui::Key::PageUp),
    ("Page Down", imgui::Key::PageDown),
    ("F1", imgui::Key::F1),
    ("F2", imgui::Key::F2),
    ("F3", imgui::Key::F3),
    ("F4", imgui::Key::F4),
    ("F5", imgui::Key::F5),
    ("F6", imgui::Key::F6),
    ("F7", imgui::Key::F7),
    ("F8", imgui::Key::F8),
    ("F9", imgui::Key::F9),
    ("F10", imgui::Key::F10),
    ("F11", imgui::Key::F11),
    ("F12", imgui::Key::F12),
    ("Tab", imgui::Key::Tab),
    ("Space", imgui::Key::Space),
    ("Backspace", imgui::Key::Backspace),
    ("Enter", imgui::Key::Enter),
    ("Up", imgui::Key::UpArrow),
    ("Down", imgui::Key::DownArrow),
    ("Left", imgui::Key::LeftArrow),
    ("Right", imgui::Key::RightArrow),
    ("0", imgui::Key::Alpha0),
    ("1", imgui::Key::Alpha1),
    ("2", imgui::Key::Alpha2),
    ("3", imgui::Key::Alpha3),
    ("4", imgui::Key::Alpha4),
    ("5", imgui::Key::Alpha5),
    ("6", imgui::Key::Alpha6),
    ("7", imgui::Key::Alpha7),
    ("8", imgui::Key::Alpha8),
    ("9", imgui::Key::Alpha9),
    ("Num 0", imgui::Key::Keypad0),
    ("Num 1", imgui::Key::Keypad1),
    ("Num 2", imgui::Key::Keypad2),
    ("Num 3", imgui::Key::Keypad3),
    ("Num 4", imgui::Key::Keypad4),
    ("Num 5", imgui::Key::Keypad5),
    ("Num 6", imgui::Key::Keypad6),
    ("Num 7", imgui::Key::Keypad7),
    ("Num 8", imgui::Key::Keypad8),
    ("Num 9", imgui::Key::Keypad9),
    ("Scroll Lock", imgui::Key::ScrollLock),
    ("Pause", imgui::Key::Pause),
    ("`", imgui::Key::GraveAccent),
    ("Mouse Left", imgui::Key::MouseLeft),
    ("Mouse Right", imgui::Key::MouseRight),
    ("Mouse Middle", imgui::Key::MouseMiddle),
];

fn menu_key_idx() -> usize {
    (crate::settings::toggle_key() as usize).min(MENU_KEYS.len() - 1)
}

// True while the user is rebinding the menu key (clicked the bind button, waiting for a press).
static MENU_KEY_BINDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
// Set right after a bind: swallows the menu toggle while the just-pressed key is still held, so
// pressing the new key to bind it doesn't ALSO toggle (close) the menu. Cleared on key release.
static SUPPRESS_TOGGLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
// Soft-reset button arm timestamp (ui.time() bits). Non-zero + recent = the "click again to confirm"
// window is open, so a stray single click can't reload the game.
static RESET_ARMED_AT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
// Selected index in the version-switch dropdown (updater "switch / downgrade to this version").
static VERSION_SEL: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
// True while listening to capture a new soft-reset hotkey combo (Esc cancels).
static SOFT_RESET_BINDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Render a soft-reset combo (VK + mods bitmask 1=Ctrl 2=Shift 4=Alt) as e.g. "Ctrl+Shift+R".
fn hotkey_name(vk: u32, mods: u32) -> String {
    let mut s = String::new();
    if mods & 1 != 0 { s.push_str("Ctrl+"); }
    if mods & 2 != 0 { s.push_str("Shift+"); }
    if mods & 4 != 0 { s.push_str("Alt+"); }
    let key = match vk {
        0x30..=0x39 | 0x41..=0x5A => (vk as u8 as char).to_string(), // 0-9, A-Z
        0x70..=0x7B => format!("F{}", vk - 0x6F),                    // F1..F12
        0 => "—".to_string(),
        _ => format!("VK_{vk:02X}"),
    };
    format!("{s}{key}")
}

/// The soft-reset button (2-click confirm) — shared by BOTH menus. Reloads the game to the title
/// without closing the process. A stray single tap can't fire it: the first click arms a 3s window,
/// the second click within it triggers `reset::request()` (executed on the main-thread pump).
fn reset_button(ui: &Ui) {
    if !crate::reset::is_ready() {
        ui.text_colored(DIM, "Reset unavailable");
        return;
    }
    use std::sync::atomic::Ordering::Relaxed;
    let now = ui.time();
    let armed_at = f64::from_bits(RESET_ARMED_AT.load(Relaxed));
    let armed = armed_at > 0.0 && now - armed_at < 3.0;
    let _rc = ui.push_style_color(StyleColor::Button, [0.80, 0.28, 0.28, 0.90]);
    let _rh = ui.push_style_color(StyleColor::ButtonHovered, [0.95, 0.38, 0.38, 1.0]);
    let _ra = ui.push_style_color(StyleColor::ButtonActive, [0.70, 0.22, 0.22, 1.0]);
    let label = if armed { "Click again to confirm##rstc" } else { "Reset game##rstc" };
    if ui.button(label) {
        if armed {
            crate::reset::request();
            RESET_ARMED_AT.store(0, Relaxed);
        } else {
            RESET_ARMED_AT.store(now.to_bits(), Relaxed);
        }
    }
    ui.same_line();
    ui.text_colored(
        if armed { BAD } else { DIM },
        if armed { "reloads to title" } else { "soft restart" },
    );

    // Configurable global hotkey that fires the same reset even if the UI is soft-locked.
    let (vk, mods) = crate::settings::soft_reset_hotkey();
    let capturing = SOFT_RESET_BINDING.load(Relaxed);
    ui.text_colored(DIM, "Freeze hotkey:");
    ui.same_line();
    let label = if capturing { "press combo\u{2026}".to_string() } else { hotkey_name(vk, mods) };
    if ui.button(format!("{label}##srhk")) {
        SOFT_RESET_BINDING.store(!capturing, Relaxed);
    }
    if capturing {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
        let down = |k: i32| unsafe { (GetAsyncKeyState(k) as u16 & 0x8000) != 0 };
        if down(0x1B) {
            SOFT_RESET_BINDING.store(false, Relaxed); // Esc cancels
        } else if let Some(k) = (0x30..=0x39).chain(0x41..=0x5A).chain(0x70..=0x7B).find(|&k| down(k)) {
            let m = (down(0x11) as u32) | (down(0x10) as u32) << 1 | (down(0x12) as u32) << 2;
            crate::settings::set_soft_reset_hotkey(k as u32, m);
            crate::reset::set_hotkey(k as u32, m);
            SOFT_RESET_BINDING.store(false, Relaxed);
        }
    }
}

/// Version-switch / downgrade dropdown — shared by BOTH menus. Lists every release that carries this
/// build's loose DLL (v3.5.9+), lets the user pick one and switch to it (download → restart). `w` is
/// the content width for the combo.
fn version_switch_ui(ui: &Ui, w: f32) {
    use std::sync::atomic::Ordering::Relaxed;
    let vers = crate::selfupdate::versions();
    if vers.is_empty() {
        label_beside(ui, DIM, "Switch / downgrade version", 32.0);
        if btn(ui, "##showvers", "Show") {
            crate::selfupdate::list_versions();
        }
        return;
    }
    ui.text_colored(DIM, "Switch / downgrade version");
    let labels: Vec<&str> = vers.iter().map(|(t, _)| t.as_str()).collect();
    let mut sel = VERSION_SEL.load(Relaxed);
    if sel >= labels.len() {
        sel = 0;
    }
    ui.set_next_item_width((w - 16.0).max(120.0));
    if ui.combo_simple_string("##verpick", &mut sel, &labels) {
        VERSION_SEL.store(sel, Relaxed);
    }
    if ui.button("Switch to this version##switchver") {
        if let Some((tag, url)) = vers.get(sel) {
            crate::selfupdate::switch_to(url.clone(), tag.clone());
        }
    }
}

/// The "open/close menu key" control as a CLICK-TO-BIND button — shared by BOTH menus (premium
/// + classic). Click it, then press a key and that key becomes the menu hotkey; press Esc to
/// cancel. `premium` selects the styled `btn` vs the plain classic button.
fn menu_key_button(ui: &Ui, premium: bool) {
    use std::sync::atomic::Ordering::Relaxed;
    if MENU_KEY_BINDING.load(Relaxed) {
        // Listening: the first known key pressed becomes the bind (Esc cancels).
        if ui.is_key_pressed_no_repeat(imgui::Key::Escape) {
            MENU_KEY_BINDING.store(false, Relaxed);
        } else {
            for (i, (_, k)) in MENU_KEYS.iter().enumerate() {
                if ui.is_key_pressed_no_repeat(*k) {
                    crate::settings::set_toggle_key(i as u32);
                    MENU_KEY_BINDING.store(false, Relaxed);
                    SUPPRESS_TOGGLE.store(true, Relaxed); // don't let this same held press toggle the menu
                    break;
                }
            }
        }
    }
    let label: &str = if MENU_KEY_BINDING.load(Relaxed) {
        "Press a key..."
    } else {
        MENU_KEYS[menu_key_idx()].0
    };
    let clicked = if premium {
        btn(ui, "##menukey", label)
    } else {
        ui.button(format!("{label}##menukeyc"))
    };
    if clicked {
        let b = MENU_KEY_BINDING.load(Relaxed);
        MENU_KEY_BINDING.store(!b, Relaxed);
    }
}

// The icon font id (Segoe MDL2). `FontId` wraps a raw `*const Font` so it isn't Send/Sync
// and can't live in the (Send+Sync) overlay struct — but initialize() and draw_menu() both
// run on the render thread, so a thread-local holds it safely.
thread_local! {
    pub(crate) static ICON_FONT: std::cell::Cell<Option<imgui::FontId>> = const { std::cell::Cell::new(None) };
    // Orbitron face for section titles (the "premium launcher" look).
    pub(crate) static TITLE_FONT: std::cell::Cell<Option<imgui::FontId>> = const { std::cell::Cell::new(None) };
    // Inter SemiBold for emphasised values (FPS, speed, ON/OFF).
    pub(crate) static VALUE_FONT: std::cell::Cell<Option<imgui::FontId>> = const { std::cell::Cell::new(None) };
    // Inter SemiBold for sidebar nav labels (slightly heavier than the Medium body font).
    static NAV_FONT: std::cell::Cell<Option<imgui::FontId>> = const { std::cell::Cell::new(None) };
    // Sidebar nav icons (image textures, indexed by `nav_icon_idx`). TextureId is Copy, so the
    // whole array lives in a Cell. Populated in initialize() (banner builds); None elsewhere →
    // falls back to the Segoe MDL2 glyph.
    static NAV_TEX: std::cell::Cell<[Option<imgui::TextureId>; 8]> = const { std::cell::Cell::new([None; 8]) };
    static DIVIDER_TEX: std::cell::Cell<Option<imgui::TextureId>> = const { std::cell::Cell::new(None) };
    static SPARK_TEX: std::cell::Cell<[Option<imgui::TextureId>; 3]> = const { std::cell::Cell::new([None; 3]) };
    static ORB_TEX: std::cell::Cell<Option<imgui::TextureId>> = const { std::cell::Cell::new(None) };
    // Tileable window background + falling sakura petals.
    static BG_TEX: std::cell::Cell<Option<imgui::TextureId>> = const { std::cell::Cell::new(None) };
    static PETAL_TEX: std::cell::Cell<[Option<imgui::TextureId>; 3]> = const { std::cell::Cell::new([None; 3]) };
    // Game icons extracted to <dll dir>\heaven-icons\ (skill icon_id → tex, uma charaId → tex)
    // + skill_id → icon_id map. Loaded once in initialize(). Empty if the folder isn't present.
    static SKILL_TEX: std::cell::RefCell<std::collections::HashMap<i32, imgui::TextureId>> = std::cell::RefCell::new(std::collections::HashMap::new());
    static UMA_TEX: std::cell::RefCell<std::collections::HashMap<i32, imgui::TextureId>> = std::cell::RefCell::new(std::collections::HashMap::new());
    static SKILL_ICON_MAP: std::cell::RefCell<std::collections::HashMap<i32, i32>> = std::cell::RefCell::new(std::collections::HashMap::new());
    // skill_id → localized description (for the hover tooltip).
    static SKILL_DESC: std::cell::RefCell<std::collections::HashMap<i32, String>> = std::cell::RefCell::new(std::collections::HashMap::new());
    // Skill-optimizer art (128×128): rating-rank emblems keyed by single_mode_rank id, and
    // chara portraits keyed by chara_id. Populated by the runtime icon dumper; empty until then
    // (the optimizer window falls back to styled text chips / roundels).
    static RANK_TEX: std::cell::RefCell<std::collections::HashMap<i32, imgui::TextureId>> = std::cell::RefCell::new(std::collections::HashMap::new());
    static CHARA_TEX: std::cell::RefCell<std::collections::HashMap<i32, imgui::TextureId>> = std::cell::RefCell::new(std::collections::HashMap::new());
}

thread_local! {
    // Per-window "was the left mouse down last frame" — so we persist only on the
    // release EDGE, not every idle frame (which re-locked settings + re-diffed 25+
    // fields every frame the window was open). Mirrors the energy-chip dirty pattern.
    static WIN_DRAG: std::cell::RefCell<std::collections::HashMap<String, bool>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// Persist a window's geometry (pos+size) once the user finishes dragging (mouse released), so
/// it reopens at that size/position forever. Call inside the window's build closure.
fn persist_window(ui: &Ui, key: &str) {
    let down = ui.is_mouse_down(imgui::MouseButton::Left);
    let was_down = WIN_DRAG.with(|m| {
        let mut m = m.borrow_mut();
        let prev = *m.get(key).unwrap_or(&false);
        if prev != down {
            m.insert(key.to_string(), down);
        }
        prev
    });
    // Only on the release edge (down → up): set_win_rect itself no-ops when the
    // geometry hasn't moved >1px, so a stray click elsewhere costs nothing.
    if was_down && !down {
        let p = ui.window_pos();
        let s = ui.window_size();
        crate::settings::set_win_rect(key, [p[0], p[1], s[0], s[1]]);
    }
}

thread_local! {
    // Last frame delta (set once per frame) so widget helpers can ease without threading it
    // through every signature.
    static FRAME_DT: std::cell::Cell<f32> = const { std::cell::Cell::new(0.016) };
    // Per-widget animation state (keyed by a stable id) — eased toward a target each frame.
    static ANIM: std::cell::RefCell<std::collections::HashMap<String, f32>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// Exponential ease toward `target` (frame-rate independent). `speed` ≈ how fast (10–20 feels
/// like 100–180 ms). Returns the eased value to use this frame.
pub(crate) fn anim_step(key: &str, target: f32, speed: f32) -> f32 {
    let dt = FRAME_DT.with(|c| c.get());
    ANIM.with(|m| {
        let mut m = m.borrow_mut();
        let cur = *m.get(key).unwrap_or(&target);
        let k = 1.0 - (-dt * speed).exp();
        let mut nv = cur + (target - cur) * k;
        if (nv - target).abs() < 0.0015 {
            nv = target;
        }
        m.insert(key.to_string(), nv);
        nv
    })
}

/// Read a stored animation value without changing it (0.0 if unset).
fn anim_get(key: &str) -> f32 {
    ANIM.with(|m| *m.borrow().get(key).unwrap_or(&0.0))
}

/// Advance a free-running phase (seconds, wrapped to [0,1)) for flowing-gradient effects.
/// Read it with `anim_get(key)`.
fn advance_flow_phase(key: &str) {
    let dt = FRAME_DT.with(|c| c.get());
    ANIM.with(|m| {
        let mut m = m.borrow_mut();
        let cur = *m.get(key).unwrap_or(&0.0);
        m.insert(key.to_string(), (cur + dt * 0.6).fract());
    });
}

/// Force an animation value (e.g. reset a fade to 0 on a tab switch).
fn anim_set(key: &str, v: f32) {
    ANIM.with(|m| {
        m.borrow_mut().insert(key.to_string(), v);
    });
}

/// Linear blend between two RGBA colours.
fn lerp_col(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    let t = t.clamp(0.0, 1.0);
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
        a[3] + (b[3] - a[3]) * t,
    ]
}

/// Truncate `s` to fit `max_w` px in the current font, appending "…" when cut (measures the
/// real glyph width instead of a fixed char count, so wide names don't overflow their column).
#[allow(dead_code)]
pub(crate) fn ellipsize(ui: &Ui, s: &str, max_w: f32) -> String {
    if ui.calc_text_size(s)[0] <= max_w {
        return s.to_string();
    }
    let mut out = String::new();
    for ch in s.chars() {
        let mut probe = out.clone();
        probe.push(ch);
        probe.push_str(".."); // ASCII marker — the bundled font has no "…" glyph (renders as "?")
        if ui.calc_text_size(&probe)[0] > max_w {
            break;
        }
        out.push(ch);
    }
    out.push_str("..");
    out
}

/// Draw a value in the heavier (SemiBold) font.
pub(crate) fn val(ui: &Ui, col: [f32; 4], text: &str) {
    if let Some(f) = VALUE_FONT.with(|c| c.get()) {
        let _t = ui.push_font(f);
        ui.text_colored(col, text);
    } else {
        ui.text_colored(col, text);
    }
}

pub struct HeavenOverlay {
    show: bool,
    toggle_was_down: bool, // edge-detect the menu key so holding it doesn't toggle repeatedly
    tab: usize, // selected sidebar category
    prev_tab: usize, // last frame's tab — detects switches to trigger the content fade-in
    preview_tab: Option<String>, // preview host only: tab to select on the first frame (by name)
    rail_right: bool,
    relayout: bool,
    fps_on: bool,
    fps_val: i32,
    ui_tempo_val: f32,
    energy_pos: [f32; 2],
    energy_dirty: bool,
    last_frame: Option<Instant>,
    fps_display: f32, // true FPS = frames counted per real-time window (no smoothing)
    fps_frames: u32,  // frames counted in the current window
    fps_window: f32,  // wall-clock seconds accumulated in the current window
    anim_t: f32, // accumulated seconds, drives the falling-petal animation
    frame_dt: f32, // last frame delta (seconds) for UI easing
    #[cfg(feature = "banner")]
    banner_tex: Option<imgui::TextureId>,
    #[cfg(feature = "banner")]
    menu_logo_tex: Option<imgui::TextureId>,
    #[cfg(feature = "banner")]
    crest_tex: Option<imgui::TextureId>,
    #[cfg(feature = "banner")]
    sil_tex: Option<imgui::TextureId>,
    #[cfg(feature = "banner")]
    start_btn_tex: Option<imgui::TextureId>,
    #[cfg(feature = "banner")]
    intro_done: bool,
    #[cfg(feature = "banner")]
    was_title: bool,
    #[cfg(feature = "banner")]
    intro_force: bool,
    // Auto-started the intro once this launch (as soon as the D3D device was captured,
    // independent of the IL2CPP boot) — so the video covers the game's splash logos.
    #[cfg(feature = "banner")]
    intro_auto_started: bool,
}

const BANNER_RGBA: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/banner.rgba"));
#[cfg(feature = "banner")]
const BANNER_W: f32 = 960.0;
#[cfg(feature = "banner")]
const BANNER_H: f32 = 384.0;
// "START GAME" skip button (baked RGBA, orange→pink gradient + white outline). Local art.
#[cfg(feature = "banner")]
const START_RGBA: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/start_game.rgba"));
#[cfg(feature = "banner")]
const START_W: f32 = 681.0;
#[cfg(feature = "banner")]
const START_H: f32 = 136.0;
// Menu sidebar logo (baked RGBA). Local art.
#[cfg(feature = "banner")]
const LOGO_RGBA: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/menu_logo.rgba"));
#[cfg(feature = "banner")]
const LOGO_W: f32 = 600.0;
#[cfg(feature = "banner")]
const LOGO_H: f32 = 181.0;
// Sidebar gold crest emblem + translucent character silhouette (baked RGBA). Local art.
#[cfg(feature = "banner")]
const CREST_RGBA: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/crest.rgba"));
#[cfg(feature = "banner")]
const CREST_SZ: f32 = 480.0;
#[cfg(feature = "banner")]
const SIL_RGBA: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/sil.rgba"));
#[cfg(feature = "banner")]
const SIL_W: f32 = 230.0;
#[cfg(feature = "banner")]
const SIL_H: f32 = 294.0;
// Sidebar navigation icons (baked RGBA, 64²) — premium crystal/gold launcher icons.
// Order matches `nav_icon_idx`: Skip, Performance, Capture, Intro, Camera, Panels, Updates, About.
#[cfg(feature = "banner")]
const NAV_ICON_RGBA: [&[u8]; 8] = [
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icons/skip.rgba")),
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icons/perf.rgba")),
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icons/capture.rgba")),
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icons/intro.rgba")),
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icons/camera.rgba")),
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icons/panels.rgba")),
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icons/updates.rgba")),
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icons/about.rgba")),
];
#[cfg(feature = "banner")]
const NAV_ICON_SZ: u32 = 64;
// Elegant gold divider drawn under each section title.
#[cfg(feature = "banner")]
const DIVIDER_RGBA: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/divider.rgba"));
#[cfg(feature = "banner")]
const DIVIDER_W: u32 = 256;
#[cfg(feature = "banner")]
const DIVIDER_H: u32 = 32;
// Sparkle particles + floating glow orb for the sidebar (baked RGBA, magenta-tinted).
#[cfg(feature = "banner")]
const SPARK_RGBA: [&[u8]; 3] = [
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/spark_01.rgba")),
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/spark_02.rgba")),
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/spark_03.rgba")),
];
#[cfg(feature = "banner")]
const ORB_RGBA: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/glow_orb.rgba"));
#[cfg(feature = "banner")]
const PARTICLE_SZ: u32 = 128;
// Seamless tileable window background (dark purple, horseshoe + constellation motifs).
#[cfg(feature = "banner")]
const BG_RGBA: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/background.rgba"));
#[cfg(feature = "banner")]
const BG_SZ: u32 = 768;
// Falling sakura petals (baked RGBA, 96²) for the animated sidebar accent.
#[cfg(feature = "banner")]
const PETAL_RGBA: [&[u8]; 3] = [
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/petal_01.rgba")),
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/petal_02.rgba")),
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/petal_03.rgba")),
];
#[cfg(feature = "banner")]
const PETAL_SZ: u32 = 96;

impl HeavenOverlay {
    pub fn new() -> Self {
        // Activate the persisted silk theme (or roll a random one) before the first frame.
        crate::theme::apply_from_settings();
        let cur = crate::performance::fps::current();
        let (ex, ey) = crate::settings::energy_pos();
        // Preview host: TRACKSIDE_PREVIEW_OPEN=<tab name> starts with the menu open on that tab, so
        // a capture needs no clicking. Inert in-game (the var is never set there).
        let preview_open = std::env::var("TRACKSIDE_PREVIEW_OPEN").ok().filter(|s| !s.is_empty());
        Self {
            show: preview_open.is_some(),
            toggle_was_down: false,
            tab: 0,
            prev_tab: 0,
            preview_tab: preview_open,
            rail_right: crate::settings::rail_right(),
            relayout: true, // snap to the rail on first frame
            fps_on: cur > 0,
            fps_val: if cur > 0 { cur } else { 60 },
            ui_tempo_val: crate::ui_tempo::tempo(),
            energy_pos: [ex, ey],
            energy_dirty: false,
            last_frame: None,
            fps_display: 0.0,
            fps_frames: 0,
            fps_window: 0.0,
            anim_t: 0.0,
            frame_dt: 0.016,
            #[cfg(feature = "banner")]
            banner_tex: None,
            #[cfg(feature = "banner")]
            menu_logo_tex: None,
            #[cfg(feature = "banner")]
            crest_tex: None,
            #[cfg(feature = "banner")]
            sil_tex: None,
            #[cfg(feature = "banner")]
            start_btn_tex: None,
            // Idle until the device is captured (auto-start) or the Replay button.
            #[cfg(feature = "banner")]
            intro_done: false,
            #[cfg(feature = "banner")]
            intro_auto_started: false,
            #[cfg(feature = "banner")]
            was_title: false,
            #[cfg(feature = "banner")]
            intro_force: false,
        }
    }
}

impl ImguiRenderLoop for HeavenOverlay {
    /// One-time setup: load a clean font (the default imgui bitmap font looks
    /// cheap and lacks our glyphs) and disable imgui.ini so the rail layout is
    /// authoritative every session.
    fn initialize<'a>(&'a mut self, ctx: &mut Context, _loader: TextureLoader<'a>) {
        ctx.set_ini_filename(None);
        // Let the user grab ANY edge or corner to resize windows (the menu), not just the
        // bottom-right grip. Width drives the menu zoom, height gives room — so a side/bottom drag
        // lets you tune each independently.
        ctx.io_mut().config_windows_resize_from_edges = true;
        // ImGui DISABLES edge-resize unless the backend advertises mouse-cursor support (it uses
        // cursor feedback), so advertise it — without this, only the bottom-right grip resizes.
        ctx.io_mut().backend_flags.insert(imgui::BackendFlags::HAS_MOUSE_CURSORS);
        // Wire Ctrl+C / Ctrl+V / Ctrl+X to the Windows clipboard in every text field.
        ctx.set_clipboard_backend(crate::clipboard::WinClipboard);
        // Upload the header banner (raw RGBA) once. Non-fatal: if it fails, we just
        // render without a banner.
        #[cfg(feature = "banner")]
        {
            self.banner_tex = _loader(BANNER_RGBA, BANNER_W as u32, BANNER_H as u32).ok();
            self.menu_logo_tex = _loader(LOGO_RGBA, LOGO_W as u32, LOGO_H as u32).ok();
            self.crest_tex = _loader(CREST_RGBA, CREST_SZ as u32, CREST_SZ as u32).ok();
            self.sil_tex = _loader(SIL_RGBA, SIL_W as u32, SIL_H as u32).ok();
            self.start_btn_tex = _loader(START_RGBA, START_W as u32, START_H as u32).ok();
            // Sidebar nav icons + divider + particles (image-based, replace the font glyphs).
            let mut navs = [None; 8];
            for (i, bytes) in NAV_ICON_RGBA.iter().enumerate() {
                navs[i] = _loader(bytes, NAV_ICON_SZ, NAV_ICON_SZ).ok();
            }
            NAV_TEX.with(|c| c.set(navs));
            DIVIDER_TEX.with(|c| c.set(_loader(DIVIDER_RGBA, DIVIDER_W, DIVIDER_H).ok()));
            let mut sparks = [None; 3];
            for (i, bytes) in SPARK_RGBA.iter().enumerate() {
                sparks[i] = _loader(bytes, PARTICLE_SZ, PARTICLE_SZ).ok();
            }
            SPARK_TEX.with(|c| c.set(sparks));
            ORB_TEX.with(|c| c.set(_loader(ORB_RGBA, PARTICLE_SZ, PARTICLE_SZ).ok()));
            BG_TEX.with(|c| c.set(_loader(BG_RGBA, BG_SZ, BG_SZ).ok()));
            let mut petals = [None; 3];
            for (i, bytes) in PETAL_RGBA.iter().enumerate() {
                petals[i] = _loader(bytes, PETAL_SZ, PETAL_SZ).ok();
            }
            PETAL_TEX.with(|c| c.set(petals));
            // The intro video is no longer pre-loaded as N resident textures (VRAM-
            // bound, ~15 s max). It now streams the whole clip through a single dynamic
            // texture via `intro_player` (drawn with our own D3D11 quad). Nothing to
            // load here — the player reads `intro_full.bin` (next to the DLL) lazily.
        }
        // Game icons (skill / uma) extracted to <dll dir>\heaven-icons\ as raw 64x64 RGBA.
        // Loaded once here via the texture loader (only available in initialize). Absent folder
        // → maps stay empty → the HUD just shows text without icons.
        #[cfg(feature = "freecam")]
        {
            let base = crate::paths::local_dir_migrated("trackside-icons", "heaven-icons");
            let mut load_dir = |sub: &str, px: usize| -> std::collections::HashMap<i32, imgui::TextureId> {
                let mut out = std::collections::HashMap::new();
                if let Ok(rd) = std::fs::read_dir(base.join(sub)) {
                    for e in rd.flatten() {
                        let p = e.path();
                        if p.extension().and_then(|s| s.to_str()) != Some("rgba") {
                            continue;
                        }
                        let id = match p.file_stem().and_then(|s| s.to_str()).and_then(|s| s.parse::<i32>().ok()) {
                            Some(i) => i,
                            None => continue,
                        };
                        if let Ok(bytes) = std::fs::read(&p) {
                            if bytes.len() == px * px * 4 {
                                // The loader ties the data to its lifetime, so leak the bytes
                                // (one-time, ~16-64KB each) to get a 'static slice.
                                let leaked: &'static [u8] = Box::leak(bytes.into_boxed_slice());
                                if let Ok(t) = _loader(leaked, px as u32, px as u32) {
                                    out.insert(id, t);
                                }
                            }
                        }
                    }
                }
                out
            };
            SKILL_TEX.with(|m| *m.borrow_mut() = load_dir("skill", 64));
            UMA_TEX.with(|m| *m.borrow_mut() = load_dir("uma", 64));
            // Optimizer-window art (produced by the runtime icon dumper; absent = fallbacks).
            RANK_TEX.with(|m| *m.borrow_mut() = load_dir("rank", 128));
            CHARA_TEX.with(|m| *m.borrow_mut() = load_dir("chara", 128));
            if let Ok(txt) = std::fs::read_to_string(base.join("skill_icon_map.csv")) {
                let mut map = std::collections::HashMap::new();
                for line in txt.lines() {
                    if let Some((a, b)) = line.split_once(',') {
                        if let (Ok(s), Ok(i)) = (a.trim().parse::<i32>(), b.trim().parse::<i32>()) {
                            map.insert(s, i);
                        }
                    }
                }
                SKILL_ICON_MAP.with(|m| *m.borrow_mut() = map);
            }
            // skill_id → description (tab-separated: id\ttext).
            if let Ok(txt) = std::fs::read_to_string(base.join("skill_desc.tsv")) {
                let mut map = std::collections::HashMap::new();
                for line in txt.lines() {
                    if let Some((a, d)) = line.split_once('\t') {
                        if let Ok(s) = a.trim().parse::<i32>() {
                            map.insert(s, d.to_string());
                        }
                    }
                }
                SKILL_DESC.with(|m| *m.borrow_mut() = map);
            }
        }
        // Body / UI font = Inter Medium (added FIRST → imgui's default for all text). We MERGE a
        // Japanese system font over it so trainer names render instead of "?" boxes: the imgui
        // `japanese()` range covers kana/kanji AND the full-width forms (e.g. the "＠" U+FF20 in
        // names) AND basic Latin. Latin codepoints still come from Inter (the base font wins for
        // glyphs it has); the JP face only fills what Inter lacks. Falls back gracefully if no JP
        // font is installed (names just show "?" as before).
        let jp_bytes = ["meiryo.ttc", "YuGothR.ttc", "msgothic.ttc", "BIZ-UDGothicR.ttc"]
            .iter()
            .find_map(|f| std::fs::read(format!(r"C:\Windows\Fonts\{f}")).ok());
        let mut body_sources = vec![FontSource::TtfData {
            data: INTER_TTF,
            size_pixels: 17.0,
            config: Some(FontConfig {
                oversample_h: 3,
                oversample_v: 3,
                rasterizer_multiply: 1.05,
                ..FontConfig::default()
            }),
        }];
        if let Some(ref jp) = jp_bytes {
            body_sources.push(FontSource::TtfData {
                data: jp.as_slice(),
                size_pixels: 18.0,
                config: Some(FontConfig {
                    oversample_h: 2,
                    oversample_v: 2,
                    glyph_ranges: imgui::FontGlyphRanges::japanese(),
                    ..FontConfig::default()
                }),
            });
            // japanese() covers kana/kanji but NOT arrows or the geometric shapes the game's
            // skill names use (→ U+2192, ○ U+25CB, ◎ U+25CE, ☆ U+2606) — without this extra
            // merge they rasterize as "?" in the advisor/optimizer lists.
            static SYM_RANGE: [u32; 9] = [0x2000, 0x206F, 0x2190, 0x21FF, 0x25A0, 0x25FF, 0x2600, 0x26FF, 0];
            body_sources.push(FontSource::TtfData {
                data: jp.as_slice(),
                size_pixels: 17.0,
                config: Some(FontConfig {
                    oversample_h: 2,
                    oversample_v: 2,
                    glyph_ranges: imgui::FontGlyphRanges::from_slice(&SYM_RANGE),
                    ..FontConfig::default()
                }),
            });
        }
        ctx.fonts().add_font(&body_sources);
        // Segoe MDL2 Assets — UI icon glyphs (Private Use Area) for section / category icons.
        static ICON_RANGE: [u32; 3] = [0xE700, 0xEAFF, 0]; // covers Info (E946) etc.
        if let Ok(bytes) = std::fs::read(r"C:\Windows\Fonts\segmdl2.ttf") {
            let id = ctx.fonts().add_font(&[FontSource::TtfData {
                data: &bytes,
                size_pixels: 16.0,
                config: Some(FontConfig {
                    oversample_h: 2,
                    oversample_v: 2,
                    glyph_ranges: imgui::FontGlyphRanges::from_slice(&ICON_RANGE),
                    ..FontConfig::default()
                }),
            }]);
            ICON_FONT.with(|c| c.set(Some(id)));
        }
        // The SemiBold faces draw skill names and arrows too (optimizer cards), so they need
        // the same JP + symbol merges as the body font — without them ◎/○/→ rasterize as "?".
        static SYM_RANGE_SB: [u32; 9] = [0x2000, 0x206F, 0x2190, 0x21FF, 0x25A0, 0x25FF, 0x2600, 0x26FF, 0];
        let semibold_sources = |px: f32| -> Vec<FontSource> {
            let mut v = vec![FontSource::TtfData {
                data: INTER_SB_TTF,
                size_pixels: px,
                config: Some(FontConfig {
                    oversample_h: 3,
                    oversample_v: 3,
                    rasterizer_multiply: 1.05,
                    ..FontConfig::default()
                }),
            }];
            if let Some(ref jp) = jp_bytes {
                v.push(FontSource::TtfData {
                    data: jp.as_slice(),
                    size_pixels: px + 1.0,
                    config: Some(FontConfig {
                        oversample_h: 2,
                        oversample_v: 2,
                        glyph_ranges: imgui::FontGlyphRanges::japanese(),
                        ..FontConfig::default()
                    }),
                });
                v.push(FontSource::TtfData {
                    data: jp.as_slice(),
                    size_pixels: px,
                    config: Some(FontConfig {
                        oversample_h: 2,
                        oversample_v: 2,
                        glyph_ranges: imgui::FontGlyphRanges::from_slice(&SYM_RANGE_SB),
                        ..FontConfig::default()
                    }),
                });
            }
            v
        };
        // Inter SemiBold for section titles (clean, modern — replaces the ornate Cinzel serif).
        let tid = ctx.fonts().add_font(&semibold_sources(18.0));
        TITLE_FONT.with(|c| c.set(Some(tid)));
        // Inter SemiBold for emphasised numbers / values (clean + legible — replaces the hard-to-
        // read Orbitron faces).
        let vid = ctx.fonts().add_font(&semibold_sources(16.0));
        VALUE_FONT.with(|c| c.set(Some(vid)));
        // Inter SemiBold for sidebar nav labels (same 17 px size as the body, a touch heavier).
        let nid = ctx.fonts().add_font(&[FontSource::TtfData {
            data: INTER_SB_TTF,
            size_pixels: 17.0,
            config: Some(FontConfig {
                oversample_h: 3,
                oversample_v: 3,
                rasterizer_multiply: 1.05,
                ..FontConfig::default()
            }),
        }]);
        NAV_FONT.with(|c| c.set(Some(nid)));
    }

    /// Block window input from reaching the game only while the Heaven MENU is open AND imgui wants
    /// the mouse/keyboard. Gating on `self.show` fixes the Alt-Tab dead-click: on focus regain imgui's
    /// last mouse position is stale (still "over" a window), so `want_capture_mouse` latches true and
    /// swallows game clicks until a real mouse-move refreshes it (hence "Alt-Tab again to fix it").
    /// With the menu closed we never block, so the game is always clickable. (HUD/panels render with
    /// the menu closed but are passive — not worth eating game input for.)
    fn should_block_messages(&self, io: &imgui::Io) -> bool {
        // While dragging affinity badges (edit mode) the menu may be closed, but we still need the
        // mouse so clicks move the badge instead of the game UI underneath. Same for the Skill
        // Optimizer window: it floats over the game's skill screen, and a click on APPLY must not
        // fall through to the shop list underneath.
        let over_ui = self.show
            || crate::affinity::edit_mode()
            || crate::energy_counter::edit_mode()
            || crate::skill_advisor::window_open();
        let mouse = over_ui && io.want_capture_mouse;
        // Keyboard capture is deliberately NOT ORed in for every floating window. hudhook's
        // WndProc blocks ALL messages on this one flag, so a focused text field made the game deaf
        // to MOUSE CLICKS while the overlay stayed responsive — the optimizer window floats over
        // live gameplay, and the must-buy search box is the first text field ever placed in it.
        // Block on keyboard only where typing is genuinely expected: the menu, or that field.
        let keys = (self.show || crate::skill_advisor::search_active()) && io.want_capture_keyboard;
        mouse || keys
    }

    fn render(&mut self, ui: &mut Ui) {
        crate::crashlog::frame_tick();
        // Diagnostic: detect the inter-frame gap (main-thread stalls) now, and measure Heaven's own
        // render cost when this scope drops at the end of the frame.
        let _lp = crate::loadprof::frame();

        // (The update prompt is the shared rich dialog drawn by selfupdate::draw_dialog below.)
        // Keep DOTween's timeScale pinned to our UI tempo (survives any game reset).
        crate::ui_tempo::enforce();

        // Real frame rate. imgui's `io.framerate` is unreliable under hudhook (it gets a
        // fixed delta, so it always reads ~60). hudhook calls render() once per presented
        // frame, so the TRUE FPS is simply how many render() calls happen per real second:
        // we count frames over a short wall-clock window and divide. No EMA, no 1/dt
        // averaging bias — it's the exact count of frames shown on screen per second.
        let now = Instant::now();
        if let Some(prev) = self.last_frame {
            let dt = now.duration_since(prev).as_secs_f32();
            if dt > 0.0 {
                self.fps_frames += 1;
                self.fps_window += dt;
                if self.fps_window >= 0.5 {
                    self.fps_display = self.fps_frames as f32 / self.fps_window;
                    self.fps_frames = 0;
                    self.fps_window = 0.0;
                }
            }
            // Advance the petal animation clock (clamp dt so a stall doesn't jump them).
            self.anim_t += dt.min(0.1);
            self.frame_dt = dt.min(0.1);
        }
        self.last_frame = Some(now);
        // Publish the frame delta for the draw-list animation helpers (anim_step /
        // advance_flow_phase) BEFORE any window draws. This used to happen after the
        // menu-closed early-return, so the Optimizer window (which draws with the menu
        // closed) animated on a STALE delta — i.e. a fixed step per FRAME, making every ease
        // and sheen speed scale with fps (very visible when skip mode uncorks the frame rate).
        FRAME_DT.with(|c| c.set(self.frame_dt));

        // Native intro-video player. It auto-starts as soon as the D3D device is captured —
        // which happens on hudhook's first rendered frame, ~1 s into launch, LONG before the
        // IL2CPP runtime finishes booting. That lets the video cover the game's splash logos
        // instead of making you wait through them. Stops on click (skip) or when the title
        // scene gives way to Home (detected once IL2CPP is up). The whole clip streams through
        // one dynamic texture, drawn fullscreen on the background draw list (over the game,
        // behind our control panels).
        #[cfg(feature = "banner")]
        {
            // Only engage the intro path when a custom intro is actually present (intro_full.bin).
            // With no media we never mute the title BGM, draw, or show the START button.
            // Streamer mode suppresses the intro too: it draws EARLIER than the main gate below
            // (it must, to cover the game's splash logos), so it needs its own check or a stream
            // would open on a Trackside video.
            let has_video = crate::intro_player::has_video() && !crate::settings::streamer_mode();
            // Auto-start once per launch, the moment we can actually draw (device captured).
            if has_video
                && !self.intro_auto_started
                && !self.intro_done
                && crate::intro_player::is_captured()
            {
                self.intro_auto_started = true;
                crate::audio::play();
                crate::intro_player::start();
            }

            let title = crate::startup_probe::is_title();
            // First time we reach the title (IL2CPP now up): save + mute the original BGM.
            if has_video && title && !self.was_title && !self.intro_done {
                crate::bgm::mute();
            }
            // Leaving the title scene (→ Home) ends the intro for good this session.
            if !title && self.was_title {
                self.intro_done = true;
                crate::audio::stop();
                crate::bgm::restore();
                crate::bgm::restore_voice();
                crate::intro_player::stop();
            }
            self.was_title = title;
            // The game's own PlayBgm re-asserts the title BGM volume AFTER any one-shot mute,
            // so re-force it to 0 every frame while at the title (cheap) — wins the race. Only
            // matters once IL2CPP is up; harmless no-op before that.
            if has_video && title && !self.intro_done {
                crate::bgm::force_mute();
                crate::bgm::mute_voice();
            }

            let active = has_video && !self.intro_done && (self.intro_auto_started || self.intro_force);
            if active {
                // The whole clip streams through one dynamic texture, drawn by our own
                // D3D11 quad (over the game, behind the control panels).
                crate::intro_player::enqueue_draw();

                // The ONLY way to skip: a "START GAME" button bottom-right. Clicking
                // anywhere else does nothing (no accidental skips).
                let [dw, dh] = ui.io().display_size;
                let bh = 88.0 * dpi(ui); // high-DPI/4K baseline
                let bw = bh * (START_W / START_H);
                let margin = 46.0;
                let pad = ui.push_style_var(StyleVar::WindowPadding([0.0, 0.0]));
                let clicked = ui
                    .window("##startgame")
                    .position([dw - bw - margin, dh - bh - margin], Condition::Always)
                    .size([bw, bh], Condition::Always)
                    .no_decoration()
                    .draw_background(false)
                    .movable(false)
                    .save_settings(false)
                    .build(|| {
                        let p0 = ui.cursor_screen_pos();
                        let hit = ui.invisible_button("##sg", [bw, bh]);
                        let hov = ui.is_item_hovered();
                        if let Some(t) = self.start_btn_tex {
                            // Slight lift + full opacity on hover for feedback.
                            let lift = if hov { 3.0 } else { 0.0 };
                            let a = if hov { 1.0 } else { 0.9 };
                            ui.get_window_draw_list()
                                .add_image(t, [p0[0], p0[1] - lift], [p0[0] + bw, p0[1] + bh - lift])
                                .col([1.0, 1.0, 1.0, a])
                                .build();
                        }
                        hit
                    })
                    .unwrap_or(false);
                pad.end();
                if clicked {
                    self.intro_done = true;
                    self.intro_force = false;
                    crate::audio::stop();
                    crate::intro_player::stop();
                }
            }
        }

        // Edge-detect the toggle key: one physical press = one toggle (no key-repeat,
        // which otherwise flips the menu rapidly while the key is held).
        let toggle_key = MENU_KEYS[menu_key_idx()].1;
        // A MOUSE bind must not fire while imgui owns the pointer, or every click on the overlay's
        // own controls would toggle the menu shut underneath the user. Bound to Mouse Left that is
        // unrecoverable in-game: each attempt to reopen and fix the bind is itself a left-click.
        // Keyboard binds are deliberately NOT gated - Insert should still close the menu while the
        // cursor rests over it.
        let is_mouse_bind = matches!(
            toggle_key,
            imgui::Key::MouseLeft | imgui::Key::MouseRight | imgui::Key::MouseMiddle
        );
        let key_down = ui.is_key_down(toggle_key) && !(is_mouse_bind && ui.io().want_capture_mouse);
        if SUPPRESS_TOGGLE.load(std::sync::atomic::Ordering::Relaxed) {
            // A key was just bound and is still physically held — swallow toggles until it's
            // released, so the press that bound it doesn't also close the menu.
            if !key_down {
                SUPPRESS_TOGGLE.store(false, std::sync::atomic::Ordering::Relaxed);
            }
        } else if key_down && !self.toggle_was_down {
            self.show = !self.show;
            if self.show {
                // Re-roll the silk theme on open when "randomize on open" is set.
                crate::theme::on_menu_opened();
            }
            // Opening the menu once dismisses the first-launch hint forever.
            if self.show && !crate::settings::seen_hint() {
                crate::settings::set_seen_hint(true);
            }
        }
        self.toggle_was_down = key_down;

        // STREAMER MODE. Everything below this point is a visible sign of Trackside - ambient
        // windows (skill optimizer, race summary), the hunter alert, affinity badges, the
        // update prompt, the first-launch hint, freecam telemetry, the follow marker and the menu
        // itself. With the menu CLOSED we draw none of it, so a stream shows a stock game.
        //
        // The menu is the one exception, and it has to be: it is the only way back. Hiding it too
        // would strand the user with no way to turn the mode off short of editing settings by hand.
        // So the toggle bind (handled ABOVE this gate, deliberately) still opens the menu - you just
        // do not press it on camera.
        //
        // Nothing functional is disabled: capture, logging and automation keep running. The point is
        // a clean stream, not a kill switch.
        if crate::settings::streamer_mode() && !self.show {
            return;
        }

        // Opponent-hunter "TARGET FOUND" alert — drawn over everything, menu open or not.
        draw_hunter_alert(ui);

        // Self-update prompt — shown over everything when a new release is pending, menu or not.
        crate::selfupdate::draw_dialog(ui);

        // Legacy Select affinity numbers — anchored on the game UI, menu open or not.
        crate::affinity::draw_badges_panel(ui);

        // JP-style career energy counter — anchored over Global's energy bar, menu open or not.
        crate::energy_counter::draw_overlay(ui);


        // Freecam mouse zoom — works even with the panel hidden (drag/keys are polled in
        // freecam's own input thread). Wheel → zoom, when not over the Heaven panel.
        #[cfg(feature = "freecam")]
        if crate::freecam::is_enabled() {
            let io = ui.io();
            // Tell freecam when the cursor is over a Heaven window, so dragging the telemetry
            // box / panels moves the box and does NOT orbit the race camera.
            crate::freecam::set_ui_capture(io.want_capture_mouse);
            if !io.want_capture_mouse && io.mouse_wheel != 0.0 {
                crate::freecam::mouse_zoom(io.mouse_wheel);
            }
        }

        // Freecam live telemetry HUD — drawn BEFORE the menu-visibility return, so it stays
        // on screen during the race whether or not the Heaven menu is open (it's a HUD, not a
        // menu panel). Only while the freecam is following a Uma. panel_style is self-sufficient.
        #[cfg(feature = "freecam")]
        if crate::race_director::race_active() {
            let [dw, _dh] = ui.io().display_size;
            let tx = if self.rail_right { (dw - 300.0 - 14.0).max(0.0) } else { 14.0 };
            // Main followed-Uma panel — its own toggle, so tower-only setups can hide just this.
            if crate::settings::tele_main() {
                draw_freecam_telemetry(ui, tx, 150.0, Condition::FirstUseEver);
            }
            // Broadcast timing tower (whole field) — opposite rail so it never overlaps the HUD.
            if crate::settings::tele_tower() {
                let twx = if self.rail_right { 14.0 } else { (dw - 300.0 - 14.0).max(0.0) };
                draw_timing_tower(ui, twx, 150.0);
            }
            // On-screen marker over the followed Uma's head (world-projected).
            if crate::settings::tele_marker() {
                draw_follow_marker(ui);
            }
            // Auto battle lower-third (only shows during a duel / photo finish).
            if crate::settings::tele_battle() {
                draw_battle_callout(ui);
            }
        }

        // Icon-ripper readback: staging copies MUST run on this (render) thread — the
        // immediate context isn't thread-safe. No-op unless a dump is queued.
        #[cfg(feature = "banner")]
        crate::icon_dump::render_pump();

        // Skill Optimizer window — like the telemetry HUD it lives OUTSIDE the menu gate,
        // so it stays up (and interactive) while the player works the game's skill screen.
        if crate::skill_advisor::window_open() {
            draw_skill_optimizer(ui);
        }
        // Race summary — floating, auto-shown when the result panel comes up after a race.
        if crate::race_summary::window_open() {
            draw_race_summary_window(ui);
        }

        // First-launch hint: until the user opens the menu once, show which key opens it
        // (otherwise a closed menu with an unknown key leaves them stuck).
        if !self.show && !crate::settings::seen_hint() {
            draw_first_launch_hint(ui);
        }
        // With the menu closed there is nothing left to draw in this build, so bail early.
        if !self.show {
            return;
        }

        // Keep the FPS controls in sync with the ACTUAL cap state. new() runs
        // before the async boot thread applies persisted settings, so without
        // this the checkbox/slider would show stale values (e.g. unchecked while
        // the game is already capped from settings.json). Dragging the slider
        // sets current()==fps_val, so this never fights the user.
        let cur = crate::performance::fps::current();
        self.fps_on = cur != 0;
        if cur > 0 {
            self.fps_val = cur;
        }

        // ── push the Heaven telemetry style for every window this frame ──
        let _c0 = ui.push_style_color(StyleColor::WindowBg, PANEL_BG);
        let _c1 = ui.push_style_color(StyleColor::ChildBg, [0.0, 0.0, 0.0, 0.0]);
        let _c2 = ui.push_style_color(StyleColor::Border, border());
        let _c3 = ui.push_style_color(StyleColor::TitleBg, TITLE_BG);
        let _c4 = ui.push_style_color(StyleColor::TitleBgActive, TITLE_BG_ON);
        let _c5 = ui.push_style_color(StyleColor::TitleBgCollapsed, TITLE_BG);
        let _c6 = ui.push_style_color(StyleColor::Text, TEXT);
        let _c7 = ui.push_style_color(StyleColor::TextDisabled, DIM);
        let _c8 = ui.push_style_color(StyleColor::Button, BTN_BG);
        let _c9 = ui.push_style_color(StyleColor::ButtonHovered, BTN_HI);
        let _c10 = ui.push_style_color(StyleColor::ButtonActive, amber_med());
        let _c11 = ui.push_style_color(StyleColor::FrameBg, FRAME_BG);
        let _c12 = ui.push_style_color(StyleColor::FrameBgHovered, FRAME_HI);
        let _c13 = ui.push_style_color(StyleColor::FrameBgActive, FRAME_HI);
        let _c14 = ui.push_style_color(StyleColor::CheckMark, accent());
        let _c15 = ui.push_style_color(StyleColor::SliderGrab, accent());
        let _c16 = ui.push_style_color(StyleColor::SliderGrabActive, accent_hi());
        let _c17 = ui.push_style_color(StyleColor::Header, amber_soft());
        let _c18 = ui.push_style_color(StyleColor::HeaderHovered, amber_med());
        let _c19 = ui.push_style_color(StyleColor::HeaderActive, amber_med());
        let _c20 = ui.push_style_color(StyleColor::Separator, border());
        let _c21 = ui.push_style_color(StyleColor::PlotHistogram, accent());
        let _c22 = ui.push_style_color(StyleColor::ResizeGrip, [0.4, 0.4, 0.45, 0.25]);
        let _c23 = ui.push_style_color(StyleColor::ResizeGripHovered, amber_med());
        let _c24 = ui.push_style_color(StyleColor::ResizeGripActive, accent());

        let _v0 = ui.push_style_var(StyleVar::WindowRounding(10.0));
        let _v1 = ui.push_style_var(StyleVar::ChildRounding(8.0));
        let _v2 = ui.push_style_var(StyleVar::FrameRounding(6.0));
        let _v3 = ui.push_style_var(StyleVar::GrabRounding(6.0));
        let _v4 = ui.push_style_var(StyleVar::WindowBorderSize(1.0));
        let _v5 = ui.push_style_var(StyleVar::WindowPadding([12.0, 11.0]));
        let _v6 = ui.push_style_var(StyleVar::FramePadding([9.0, 5.0]));
        let _v7 = ui.push_style_var(StyleVar::ItemSpacing([8.0, 7.0]));
        let _v8 = ui.push_style_var(StyleVar::ScrollbarRounding(6.0));
        let _v9 = ui.push_style_var(StyleVar::WindowTitleAlign([0.0, 0.5]));

        // ── rail layout: anchor windows to the chosen edge ──
        let [dw, _dh] = ui.io().display_size;
        let applied = self.relayout;
        let cond = if applied { Condition::Always } else { Condition::FirstUseEver };
        let right = self.rail_right;
        let margin = 14.0;
        let x = |w: f32| if right { (dw - w - margin).max(0.0) } else { margin };

        // The premium sidebar menu, or the classic "Controls" rail — ONLY when the menu is open.
        if self.show {
            if crate::settings::classic_menu() {
                self.draw_controls(ui, x(400.0), cond);
            } else {
                self.draw_menu(ui);
            }
        }

        if applied {
            self.relayout = false;
        }
    }
}

impl HeavenOverlay {
    /// The menu: a centered (or edge-docked) window with a left category sidebar and a
    /// content page on the right. Categories keep the panel from growing as features pile up.
    fn draw_menu(&mut self, ui: &Ui) {
        let fps_now = self.fps_display.round() as i32; // true FPS = frames/sec (see render)
        let [dw, dh] = ui.io().display_size;
        let centered = crate::settings::menu_centered();
        // Restore the user's saved menu size/position if they've moved/resized it before.
        let saved = crate::settings::win_rect("menu");
        let (w, h) = match saved {
            Some(r) => (r[2].clamp(280.0, dw - 28.0), r[3].clamp(200.0, dh - 28.0)),
            None => {
                // First-open size scales to the display so the menu isn't tiny on 4K/high-DPI.
                // The uniform-zoom `s` (= width / MENU_W) then scales text+layout to match.
                let dpi = (dh / 1080.0).clamp(1.0, 3.0);
                ((MENU_W * dpi).min(dw - 28.0), (MENU_H * dpi).min(dh - 28.0))
            }
        };
        // Default position from the centered/rail layout (used on first open or a relayout toggle).
        let default_pos = if centered {
            [((dw - w) * 0.5).max(0.0), ((dh - h) * 0.5).max(0.0)]
        } else {
            let m = 14.0;
            let x = if self.rail_right { (dw - w - m).max(0.0) } else { m };
            [x, ((dh - h) * 0.5).max(0.0)]
        };
        // A relayout (centered/rail toggle) forces the default position; otherwise restore the
        // user's saved position if they've moved it (so the menu stays where they put it).
        let pos = if self.relayout {
            default_pos
        } else {
            saved.map(|r| [r[0], r[1]]).unwrap_or(default_pos)
        };
        let cond = if self.relayout { Condition::Always } else { Condition::FirstUseEver };

        // Category list + content come from the single-source menu model, so the premium and
        // classic menus can't drift. `self.tab` indexes `tabs`; the content loop keys off name.
        let menu = crate::menu_model::model();
        #[allow(unused_mut)]
        let mut tabs: Vec<&str> = menu.iter().map(|t| t.name).collect();
        if let Some(name) = self.preview_tab.take() {
            if let Some(i) = tabs.iter().position(|t| t.eq_ignore_ascii_case(&name)) {
                self.tab = i;
                self.prev_tab = i;
            }
        }
        if self.tab >= tabs.len() {
            self.tab = 0;
        }

        // Re-sync the cached slider values from the live state every frame, so the UI shows the
        // PERSISTED settings: they're applied (settings::apply_on_boot) after this overlay is
        // constructed, so the values captured at construction are stale otherwise.
        let cur_fps = crate::performance::fps::current();
        self.fps_on = cur_fps != 0;
        if cur_fps > 0 {
            self.fps_val = cur_fps;
        }
        self.ui_tempo_val = crate::ui_tempo::tempo();

        let relayout = &mut self.relayout;
        let rail_right = &mut self.rail_right;
        let fps_on = &mut self.fps_on;
        let fps_val = &mut self.fps_val;
        let ui_tempo_val = &mut self.ui_tempo_val;
        // A tab switch (from last frame) resets the content fade-in to 0.
        if self.tab != self.prev_tab {
            anim_set("tab_fade", 0.0);
            self.prev_tab = self.tab;
        }
        let tab = &mut self.tab;
        // (FRAME_DT is published at the top of render — see the wall-clock block — so windows
        // that draw with the menu CLOSED animate in real time too.)
        let icon_font = ICON_FONT.with(|c| c.get());
        #[cfg(feature = "banner")]
        let banner_tex = self.banner_tex;
        #[cfg(feature = "banner")]
        let logo_tex = self.menu_logo_tex;
        #[cfg(feature = "banner")]
        let crest_tex = self.crest_tex;
        #[cfg(feature = "banner")]
        let sil_tex = self.sil_tex;
        #[cfg(feature = "banner")]
        let intro_done = &mut self.intro_done;
        #[cfg(feature = "banner")]
        let intro_force = &mut self.intro_force;

        ui.window("Trackside")
            .size([w, h], Condition::FirstUseEver) // initial size; user can drag-resize
            .position(pos, cond)
            .title_bar(false)
            .collapsible(false)
            .resizable(true)
            .build(|| {
                let p0 = ui.window_pos();
                let wsz = ui.window_size();
                // UNIFORM zoom: one scale factor from the window width (base = default menu width)
                // drives EVERYTHING together — text, the sidebar, the nav rows and widget spacing —
                // so dragging the menu bigger grows the whole thing proportionally, not just text.
                let s = (wsz[0] / MENU_W).clamp(0.85, 2.5);
                ui.set_window_font_scale(s);
                let sbw = SIDEBAR_W * s; // scaled sidebar width (all sidebar layout keys off this)
                let _sp_is = ui.push_style_var(StyleVar::ItemSpacing([8.0 * s, 7.0 * s]));
                let _sp_fp = ui.push_style_var(StyleVar::FramePadding([9.0 * s, 5.0 * s]));
                let pmax = [p0[0] + wsz[0], p0[1] + wsz[1]];
                let _ = pmax;
                // Background image removed for now — plain PANEL_BG window. The tileable
                // constellation texture (BG_TEX / assets/background.rgba) is still loaded, so
                // restoring it is just re-adding the add_image + scrim draw here.
                // Darker sidebar strip on the left (rounded only on the left to match the window).
                ui.get_window_draw_list()
                    .add_rect(p0, [p0[0] + sbw, p0[1] + wsz[1]], SIDEBAR_BG)
                    .filled(true)
                    .rounding(10.0)
                    .round_top_right(false)
                    .round_bot_right(false)
                    .build();
                ui.columns(2, "##menu", false);
                ui.set_column_width(0, sbw);

                // ── sidebar: clean "Trackside" wordmark (replaces the crest + logo art) ──
                // The crest/orb/logo/silhouette textures are still loaded but intentionally no
                // longer drawn (flat rebrand); we render a simple theme-font wordmark instead.
                #[cfg(feature = "banner")]
                let _ = (crest_tex, logo_tex, sil_tex);
                {
                    let top = 18.0 * s;
                    // Scale the 18px title font up for a logo-sized wordmark (on top of the
                    // menu-wide display scale `s`, which we must restore afterwards).
                    // "Trackside" is longer than the old wordmark, so a smaller scale keeps
                    // it inside the sidebar width.
                    let scale = 1.45;
                    let line_h = 18.0 * scale * s;
                    let _t = TITLE_FONT.with(|c| c.get()).map(|f| ui.push_font(f));
                    ui.set_window_font_scale(scale * s);
                    let label = "Trackside";
                    let tw = ui.calc_text_size(label)[0];
                    ui.set_cursor_pos([((sbw - tw) * 0.5).max(10.0), top]);
                    ui.text_colored(TEXT, label);
                    ui.set_window_font_scale(s);
                    // Thin accent underline, matched to the wordmark width — a clean divider.
                    let uw = tw.min(sbw - 24.0 * s);
                    let ux = p0[0] + (sbw - uw) * 0.5;
                    let uy = p0[1] + top + line_h + 5.0 * s;
                    ui.get_window_draw_list()
                        .add_line([ux, uy], [ux + uw, uy], crate::theme::accent_a(0.55))
                        .thickness(1.5)
                        .build();
                    ui.set_cursor_pos([10.0 * s, top + line_h + 16.0 * s]);
                }
                {
                    // The selected/hover backgrounds are drawn by hand (animated), so the
                    // selectable itself stays transparent.
                    let _hs = ui.push_style_color(StyleColor::Header, [0.0, 0.0, 0.0, 0.0]);
                    let _hh = ui.push_style_color(StyleColor::HeaderHovered, [0.0, 0.0, 0.0, 0.0]);
                    let _ha = ui.push_style_color(StyleColor::HeaderActive, [0.0, 0.0, 0.0, 0.0]);
                    let _fr = ui.push_style_var(StyleVar::FrameRounding(8.0 * s));
                    let nav_y0 = ui.cursor_pos()[1];
                    // Distribute the items evenly down the available space (above the silhouette)
                    // so the column looks ordered, with larger icons and clear separation —
                    // instead of small icons bunched at the top with empty bar below.
                    let n_items = tabs.len() as f32;
                    let bottom_limit = wsz[1] - 34.0 * s; // reserve only the footer line
                    let nav_avail = (bottom_limit - nav_y0).max(n_items * 46.0 * s);
                    let nav_pitch = (nav_avail / n_items).clamp(46.0 * s, 56.0 * s);
                    let nav_half = nav_pitch * 0.5;
                    // Every sidebar length is a multiple of `s` (the zoom the text uses), so the
                    // icon plate, tab and label keep their proportions at any menu size. The plate
                    // is capped to the tab's height minus a 2*s margin: on a short menu the pitch
                    // bottoms out and the full 46*s plate stuck out of a 40*s tab.
                    let tab_h = nav_pitch - 6.0 * s;
                    let bh = (21.0 * s + 2.0 * s).min((tab_h - 4.0 * s) * 0.5); // plate half-size
                    let icon_k = bh / (23.0 * s); // glyph shrinks with the plate
                    // Animated active background + a soft accent bar that slide toward the
                    // selected row (~160 ms). Drawn BEFORE the rows so content sits on top.
                    let active_y = anim_step("nav_bar_y", nav_y0 + (*tab as f32) * nav_pitch, 12.0);
                    {
                        let dl = ui.get_window_draw_list();
                        dl.add_rect(
                            [p0[0] + 8.0 * s, p0[1] + active_y + 3.0 * s],
                            [p0[0] + sbw - 8.0 * s, p0[1] + active_y + nav_pitch - 3.0 * s],
                            sel_bg(),
                        )
                        .filled(true)
                        .rounding(10.0 * s)
                        .build();
                        dl.add_rect_filled_multicolor(
                            [p0[0] + 4.0 * s, p0[1] + active_y + nav_half - 14.0 * s],
                            [p0[0] + 8.5 * s, p0[1] + active_y + nav_half + 14.0 * s],
                            accent_hi(),
                            accent_hi(),
                            accent(),
                            accent(),
                        );
                    }
                    for (i, name) in tabs.iter().enumerate() {
                        let cy = ui.cursor_pos()[1];
                        let sel = *tab == i;
                        // Empty selectable = the clickable pill background (taller row so the
                        // larger crystal icons breathe).
                        ui.set_cursor_pos([10.0 * s, cy]);
                        if ui
                            .selectable_config(format!("##nav{i}"))
                            .selected(sel)
                            .size([sbw - 20.0 * s, tab_h])
                            .build()
                        {
                            *tab = i;
                        }
                        let hov = ui.is_item_hovered();
                        // Eased hover amount (~100 ms ease-out) drives the wash + icon glow.
                        let hv = anim_step(&format!("nav_h{i}"), if hov { 1.0 } else { 0.0 }, 22.0);
                        if hv > 0.001 && !sel {
                            ui.get_window_draw_list()
                                .add_rect(
                                    [p0[0] + 8.0 * s, p0[1] + cy + 3.0 * s],
                                    [p0[0] + sbw - 8.0 * s, p0[1] + cy + nav_pitch - 3.0 * s],
                                    crate::theme::accent_a(0.10 * hv),
                                )
                                .filled(true)
                                .rounding(9.0 * s)
                                .build();
                        }
                        // States: NORMAL · HOVER (+brightness) · ACTIVE (accent). Label eases
                        // dim → accent on hover. Flat: a solid badge plate, no glow halo.
                        let nav_dim = [0.66, 0.72, 0.72, 1.0];
                        let col = if sel { TEXT } else { lerp_col(nav_dim, accent_hi(), hv) };
                        let icc = [p0[0] + 35.0 * s, p0[1] + cy + nav_half]; // icon centre
                        // Clean monochrome glyph icons (Segoe MDL2) on a flat teal badge plate —
                        // bright teal when selected (dark glyph on top), faint otherwise. No glow.
                        {
                            let dl = ui.get_window_draw_list();
                            let badge = if sel {
                                crate::theme::accent_a(0.92)
                            } else {
                                crate::theme::accent_a(0.08 + 0.08 * hv)
                            };
                            dl.add_rect([icc[0] - bh, icc[1] - bh], [icc[0] + bh, icc[1] + bh], badge)
                                .filled(true)
                                .rounding(11.0 * s)
                                .build();
                        }
                        if let Some(f) = icon_font {
                            let _t = ui.push_font(f);
                            // Scale the 16px MDL2 glyph up to fill the badge, then centre it
                            // (on top of the menu-wide display scale `s`, restored after).
                            ui.set_window_font_scale(1.6 * s * icon_k);
                            let glyph = cat_icon(name);
                            let gs = ui.calc_text_size(glyph);
                            let gcol = if sel {
                                crate::theme::on_accent() // dark, reads on the bright accent plate
                            } else {
                                lerp_col([0.62, 0.72, 0.72, 1.0], accent_hi(), hv)
                            };
                            ui.get_window_draw_list()
                                .add_text([icc[0] - gs[0] * 0.5, icc[1] - gs[1] * 0.5], gcol, glyph);
                            ui.set_window_font_scale(s);
                        }
                        ui.set_cursor_pos([66.0 * s, cy + nav_half - 9.0 * s]);
                        if let Some(f) = NAV_FONT.with(|c| c.get()) {
                            let _t = ui.push_font(f);
                            ui.text_colored(col, name);
                        } else {
                            ui.text_colored(col, name);
                        }
                        ui.set_cursor_pos([10.0 * s, cy + nav_pitch]);
                    }
                }

                // Discreet footer pinned to the very bottom of the sidebar.
                {
                    let ft = concat!("v", env!("CARGO_PKG_VERSION"), "   \u{00b7}   TheCing");
                    let [fw, fh] = ui.calc_text_size(ft);
                    ui.get_window_draw_list().add_text(
                        [p0[0] + (sbw - fw) * 0.5, p0[1] + wsz[1] - fh - 2.0 * s],
                        [0.50, 0.44, 0.62, 0.85],
                        ft,
                    );
                }

                // Thin flat divider between the sidebar and the content column.
                {
                    let lx = p0[0] + sbw;
                    let dl = ui.get_window_draw_list();
                    dl.add_line([lx, p0[1] + 16.0 * s], [lx, p0[1] + wsz[1] - 16.0 * s], crate::theme::accent_a(0.22))
                        .thickness(1.0)
                        .build();
                }

                ui.next_column();

                // ── content column ──
                let content_w = wsz[0] - sbw - 24.0 * s;

                // Header: a flat strip (matte fill + thin teal border) with the wordmark on the
                // left and live FPS / speed / skip metrics on the right (numbers in Orbitron).
                {
                    let sp = ui.cursor_screen_pos();
                    // All header lengths are multiples of `s`, like the text drawn in them.
                    let bh = 34.0 * s;
                    let mx = [sp[0] + content_w, sp[1] + bh];
                    {
                        let dl = ui.get_window_draw_list();
                        dl.add_rect(sp, mx, [0.100, 0.116, 0.118, 0.94]).filled(true).rounding(9.0 * s).build();
                        dl.add_rect(sp, mx, crate::theme::accent_a(0.28)).rounding(9.0 * s).thickness(1.2).build();
                        dl.add_circle([sp[0] + 17.0 * s, sp[1] + bh * 0.5], 4.0 * s, GOOD).filled(true).build();
                    }
                    // Wordmark (Cinzel) + version.
                    let tf = TITLE_FONT.with(|c| c.get());
                    let hx = sp[0] + 30.0 * s;
                    let hy = sp[1] + bh * 0.5 - 9.0 * s;
                    let hw = if let Some(f) = tf {
                        let _t = ui.push_font(f);
                        ui.get_window_draw_list().add_text([hx, hy], TEXT, "TRACKSIDE");
                        ui.calc_text_size("TRACKSIDE")[0]
                    } else {
                        ui.get_window_draw_list().add_text([hx, hy], TEXT, "TRACKSIDE");
                        ui.calc_text_size("TRACKSIDE")[0]
                    };
                    ui.get_window_draw_list().add_text(
                        [hx + hw + 8.0 * s, sp[1] + bh * 0.5 - 7.0 * s],
                        DIM,
                        concat!("v", env!("CARGO_PKG_VERSION")),
                    );
                    // Right edge of the wordmark+version — chips that would cross it are dropped
                    // (narrow window / large UI scale) so they never overlap the title.
                    let ver_w = ui.calc_text_size(concat!("v", env!("CARGO_PKG_VERSION")))[0];
                    let word_right = hx + hw + 8.0 * s + ver_w + 10.0 * s;
                    // Right-aligned metric chips: dark crystal pills with a subtle border, an
                    // Inter label + Orbitron value, and a faint glow when the value is "active".
                    let skip_on = crate::skip::is_event_enabled()
                        || crate::skip::is_train_enabled()
                        || crate::skip::is_race_result_enabled();
                    let vf = VALUE_FONT.with(|c| c.get());
                    // (label, value, active)
                    let chips: [(&str, String, bool); 3] = [
                        ("FPS", format!("{fps_now}"), false),
                        ("SPEED", format!("{:.1}x", *ui_tempo_val), (*ui_tempo_val - 1.0).abs() >= 0.05),
                        ("SKIP", (if skip_on { "ON" } else { "OFF" }).to_string(), skip_on),
                    ];
                    let (cpad, lbl_gap, gap, chip_h) = (9.0 * s, 6.0 * s, 7.0 * s, 22.0 * s);
                    let chip_y = sp[1] + (bh - chip_h) * 0.5;
                    let val_w = |s: &str| -> f32 {
                        if let Some(f) = vf {
                            let _t = ui.push_font(f);
                            return ui.calc_text_size(s)[0];
                        }
                        ui.calc_text_size(s)[0]
                    };
                    let dl = ui.get_window_draw_list();
                    let mut rx = mx[0] - 12.0 * s;
                    for (lbl, vv, act) in chips.iter().rev() {
                        let lw = ui.calc_text_size(lbl)[0];
                        let vw = val_w(vv);
                        let cwid = cpad * 2.0 + lw + lbl_gap + vw;
                        let cx0 = rx - cwid;
                        let cx1 = rx;
                        // Would cross into the wordmark → drop this and the remaining (further-left) chips.
                        if cx0 < word_right {
                            break;
                        }
                        if *act {
                            dl.add_rect(
                                [cx0 - 2.0 * s, chip_y - 2.0 * s],
                                [cx1 + 2.0 * s, chip_y + chip_h + 2.0 * s],
                                [0.45, 0.85, 0.62, 0.12],
                            )
                            .filled(true)
                            .rounding(8.0 * s)
                            .build();
                        }
                        dl.add_rect([cx0, chip_y], [cx1, chip_y + chip_h], [0.11, 0.105, 0.150, 0.62])
                            .filled(true)
                            .rounding(7.0 * s)
                            .build();
                        dl.add_rect(
                            [cx0, chip_y],
                            [cx1, chip_y + chip_h],
                            [0.60, 0.56, 0.82, if *act { 0.40 } else { 0.20 }],
                        )
                        .rounding(7.0 * s)
                        .thickness(1.0)
                        .build();
                        let ly = chip_y + chip_h * 0.5 - 7.0 * s;
                        dl.add_text([cx0 + cpad, ly], DIM, lbl);
                        let vcol = if *act { GOOD } else { TEXT };
                        if let Some(f) = vf {
                            let _t = ui.push_font(f);
                            dl.add_text([cx0 + cpad + lw + lbl_gap, ly], vcol, vv);
                        } else {
                            dl.add_text([cx0 + cpad + lw + lbl_gap, ly], vcol, vv);
                        }
                        rx = cx0 - gap;
                    }
                    drop(dl);
                    ui.set_cursor_screen_pos([sp[0], sp[1] + bh + 10.0 * s]);
                }

                // Header banner image removed — start the page with a small top spacer so the
                // first card doesn't butt against the panel edge. (banner_tex is still loaded but
                // intentionally not drawn.)
                #[cfg(feature = "banner")]
                let _ = banner_tex;
                ui.dummy([0.0, 6.0 * s]);

                let _cardbg = ui.push_style_color(StyleColor::ChildBg, [0.0, 0.0, 0.0, 0.0]);
                let _cardpad = ui.push_style_var(StyleVar::WindowPadding([2.0, 6.0]));
                let page_top = ui.cursor_screen_pos();
                ui.child_window("##page")
                    .size([content_w, 0.0])
                    .build(|| {
                    // Card width = the child's usable width (already excludes any scrollbar).
                    let cw = ui.content_region_avail()[0] - 2.0;
                    // Unified menu: BOTH styles render from crate::menu_model::model() — one
                    // source of truth, so premium and classic can't drift. Premium visuals
                    // (cards, pills, fonts, glass icons) are unchanged; only the control LIST is
                    // shared. Bespoke blocks are Ctrl::Custom, drawn by the hand-written arms.
                    let sel_name = tabs[*tab];
                    for mt in menu.iter().filter(|t| t.name == sel_name) {
                        let n_sec = mt.sections.len();
                        for (si, sec) in mt.sections.iter().enumerate() {
                            let first = si == 0;
                            let last = si + 1 == n_sec;
                            let title_up = sec.title.to_uppercase();
                            let glyph = sec.icon.to_string();
                            card(ui, cw, sec.title, first, last, |cw| {
                                use crate::menu_model::{Ctrl, Custom};
                                // Wrap ALL text in this card at the INNER right edge (not the
                                // window edge) so prose keeps the same margin as the widgets.
                                let _wrap = ui.push_text_wrap_pos_with_pos(ui.cursor_pos()[0] + cw);
                                section(ui, icon_font, &glyph, &title_up, cw);
                                if !sec.blurb.is_empty() {
                                    ui.text_colored(DIM, sec.blurb);
                                }
                                for (ci, c) in sec.controls.iter().enumerate() {
                                    let prev = ci.checked_sub(1).and_then(|i| sec.controls.get(i));
                                    let next = sec.controls.get(ci + 1);
                                    // Name whatever control is DRAWING for the hang watchdog: a static str store,
                                    // no allocation, no IL2CPP, no locks (render-thread rule).
                                    if let Ctrl::Custom(cu) = c {
                                        crate::crashlog::ui_step(cu.step_name());
                                    }
                                    match c {
                                        Ctrl::Toggle { id, label, get, set } => {
                                            let g = *get;
                                            let s = *set;
                                            let help = match next {
                                                Some(Ctrl::Help(t)) => Some(*t),
                                                _ => None,
                                            };
                                            ui.dummy([0.0, 6.0 * zk(ui)]);
                                            if toggle_row_help(ui, id, label, g(), cw, help) {
                                                s(!g());
                                                crate::settings::save_current();
                                            }
                                        }
                                        Ctrl::SliderF32 { id, min, max, get, set, unit, .. } => {
                                            let g = *get;
                                            let s = *set;
                                            ui.dummy([0.0, 8.0 * zk(ui)]);
                                            let mut v = g();
                                            if pink_slider_f32(ui, id, *min, *max, &mut v, cw - 32.0 * zk(ui)) {
                                                s(v);
                                                crate::settings::save_current();
                                            }
                                            ui.dummy([0.0, 4.0 * zk(ui)]);
                                            ui.text_colored(DIM, "Current:");
                                            ui.same_line();
                                            let cc = if (v - 1.0).abs() < 0.05 { DIM } else { GOOD };
                                            val(ui, cc, &format!("{:.1}{}", v, unit));
                                        }
                                        Ctrl::Cycle { id, label, label_of, next } => {
                                            let lo = *label_of;
                                            let nx = *next;
                                            ui.dummy([0.0, 8.0 * zk(ui)]);
                                            label_beside(ui, DIM, *label, 32.0);
                                            if btn(ui, id, lo()) {
                                                nx();
                                                crate::settings::save_current();
                                            }
                                        }
                                        Ctrl::Button { id, label, action } => {
                                            let a = *action;
                                            // Adjacent buttons form one row (Telemetry's two presets
                                            // stacked as a ragged column otherwise).
                                            if matches!(prev, Some(Ctrl::Button { .. })) {
                                                ui.same_line_with_spacing(0.0, 8.0 * zk(ui));
                                            } else {
                                                ui.dummy([0.0, 6.0 * zk(ui)]);
                                            }
                                            if btn(ui, id, label) {
                                                a();
                                            }
                                        }
                                        Ctrl::Note(t) => {
                                            ui.dummy([0.0, 4.0 * zk(ui)]);
                                            ui.text_colored(DIM, *t);
                                        }
                                        Ctrl::Help(t) => {
                                            // A Toggle already drew this beside its label.
                                            if !matches!(prev, Some(Ctrl::Toggle { .. })) {
                                                ui.same_line();
                                                help_icon(ui, t);
                                            }
                                        }
                                        Ctrl::Custom(Custom::Fps) => {
                                            let cur = crate::performance::fps::current();
                                            let capped = cur > 0;
                                            let unlimited = cur < 0;
                                            ui.dummy([0.0, 6.0 * zk(ui)]);
                                            // Cap and Unlimited are mutually exclusive and reflect the real
                                            // mode; toggling the active one returns to Off (no more "both on").
                                            if toggle_row(ui, "##cap", "Cap FPS", capped, cw) {
                                                *fps_on = !capped;
                                                crate::performance::fps::set_cap(if capped { 0 } else { *fps_val });
                                                crate::settings::save_current();
                                            }
                                            ui.dummy([0.0, 6.0 * zk(ui)]);
                                            if toggle_row(ui, "##unl", "Unlimited", unlimited, cw) {
                                                *fps_on = false;
                                                crate::performance::fps::set_cap(if unlimited { 0 } else { -1 });
                                                crate::settings::save_current();
                                            }
                                            ui.dummy([0.0, 8.0 * zk(ui)]);
                                            ui.text_colored(DIM, "FPS limit");
                                            if pink_slider_i32(ui, "##fpscap", 1, 300, fps_val, cw - 32.0 * zk(ui)) {
                                                *fps_on = true;
                                                crate::performance::fps::set_cap(*fps_val);
                                                crate::settings::save_current();
                                            }
                                            ui.dummy([0.0, 4.0 * zk(ui)]);
                                            ui.text_colored(DIM, "Current cap:");
                                            ui.same_line();
                                            let (cap_txt, cap_col) = if cur < 0 {
                                                ("Unlimited".to_string(), GOOD)
                                            } else if cur == 0 {
                                                ("off".to_string(), DIM)
                                            } else {
                                                (format!("{cur} FPS"), GOOD)
                                            };
                                            val(ui, cap_col, &cap_txt);
                                            ui.dummy([0.0, 2.0 * zk(ui)]);
                                            ui.text_colored(DIM, "Real FPS:");
                                            ui.same_line();
                                            val(ui, GOOD, &format!("{fps_now}"));
                                        }
                                        #[cfg(feature = "freecam")]
                                        Ctrl::Custom(Custom::Freecam) => {
                                            let fc = crate::freecam::is_enabled();
                                            ui.dummy([0.0, 6.0 * zk(ui)]);
                                            if toggle_row(ui, "##fc", "Race freecam", fc, cw) {
                                                crate::settings::set_freecam(!fc);
                                            }
                                            if fc {
                                                ui.dummy([0.0, 4.0 * zk(ui)]);
                                                if crate::freecam::is_follow() {
                                                    ui.text_colored(accent(), format!("follow gate {}/{}", crate::freecam::target_gate(), crate::freecam::max_gate()));
                                                    if btn(ui, "##prevuma", "< prev Uma") {
                                                        crate::freecam::cycle_target(-1);
                                                    }
                                                    ui.same_line();
                                                    if btn(ui, "##nextuma", "next Uma >") {
                                                        crate::freecam::cycle_target(1);
                                                    }
                                                }
                                                ui.dummy([0.0, 4.0 * zk(ui)]);
                                                crate::freecam::draw_preset_panel(ui, cw);
                                                let pose = crate::freecam::captured_pose();
                                                if !pose.is_empty() {
                                                    ui.text_colored(GOOD, pose);
                                                }
                                            }
                                        }
                                        #[cfg(feature = "freecam")]
                                        Ctrl::Custom(Custom::KeyBinds) => {
                                            crate::freecam::draw_keybinds_panel(ui, cw);
                                        }
                                        #[cfg(feature = "banner")]
                                        Ctrl::Custom(Custom::Intro) => {
                                            let has_file = crate::paths::local_file("intro_full.bin").exists();
                                            ui.text_colored(DIM, "Status:");
                                            ui.same_line();
                                            let playing = crate::intro_player::is_playing();
                                            if playing {
                                                ui.text_colored(GOOD, "playing");
                                            } else if has_file {
                                                ui.text_colored(GOOD, "custom intro ready");
                                            } else {
                                                ui.text_colored(WARN, "no intro file");
                                            }
                                            ui.dummy([0.0, 8.0 * zk(ui)]);
                                            if btn(ui, "##replay", "Replay intro") {
                                                *intro_done = false;
                                                *intro_force = true;
                                                crate::audio::play();
                                                crate::intro_player::start();
                                            }
                                            ui.dummy([0.0, 6.0 * zk(ui)]);
                                            ui.text_colored(DIM, "Drop intro_full.bin + intro_song.ogg next to the DLL,");
                                            ui.text_colored(DIM, "or build them with tools/pack_intro.py.");
                                        }
                                        Ctrl::Custom(Custom::Updates) => {
                                            ui.text_colored(DIM, "Current version");
                                            ui.text_colored(accent(), concat!("Trackside  v", env!("CARGO_PKG_VERSION")));
                                            let ust = crate::selfupdate::status();
                                            ui.dummy([0.0, 4.0 * zk(ui)]);
                                            ui.text_colored(DIM, "Status:");
                                            ui.same_line();
                                            if ust.is_empty() {
                                                ui.text_colored(DIM, "press Check for updates");
                                            } else {
                                                ui.text_colored(GOOD, &ust);
                                            }
                                            ui.dummy([0.0, 10.0 * zk(ui)]);
                                            // Manual check ignores the "don't ask again" skip (force = true).
                                            if btn_primary_sized(ui, "##chk", "Check for updates", 32.0 * zk(ui)) {
                                                crate::selfupdate::check(true);
                                            }
                                            ui.same_line();
                                            if btn(ui, "##rel", "Releases") {
                                                open_url(crate::update::RELEASES_URL);
                                            }
                                            ui.dummy([0.0, 10.0 * zk(ui)]);
                                            rule(ui, cw);
                                            ui.dummy([0.0, 6.0 * zk(ui)]);
                                            version_switch_ui(ui, cw);
                                        }
                                        Ctrl::Custom(Custom::AboutLayout) => {
                                            let cen = crate::settings::menu_centered();
                                            ui.dummy([0.0, 6.0 * zk(ui)]);
                                            if toggle_row(ui, "##cen", "Centered window", cen, cw) {
                                                crate::settings::set_menu_centered(!cen);
                                                *relayout = true;
                                            }
                                            if !cen {
                                                ui.dummy([0.0, 4.0 * zk(ui)]);
                                                let flip = if *rail_right { "Dock left" } else { "Dock right" };
                                                if btn(ui, "##dock", flip) {
                                                    *rail_right = !*rail_right;
                                                    crate::settings::set_rail_right(*rail_right);
                                                    *relayout = true;
                                                }
                                            }
                                            ui.dummy([0.0, 8.0 * zk(ui)]);
                                            label_beside(ui, DIM, "Open / close key", 32.0);
                                            menu_key_button(ui, true);
                                            ui.same_line();
                                            hint_beside(ui, DIM, "(click, then press a key)", 32.0);
                                            ui.dummy([0.0, 8.0 * zk(ui)]);
                                            let classic = crate::settings::classic_menu();
                                            if toggle_row(ui, "##classic", "Classic menu", classic, cw) {
                                                crate::settings::set_classic_menu(!classic);
                                            }
                                            ui.dummy([0.0, 2.0 * zk(ui)]);
                                            ui.text_colored(DIM, "Switch to the original basic menu.");
                                        }
                                        Ctrl::Custom(Custom::Credits) => {
                                            ui.dummy([0.0, 6.0 * zk(ui)]);
                                            if btn(ui, "##gh", "GitHub") {
                                                open_url("https://github.com/TheCing/Trackside");
                                            }
                                            ui.same_line();
                                            if btn(ui, "##chl", "Changelog") {
                                                open_url(crate::update::RELEASES_URL);
                                            }
                                            ui.dummy([0.0, 10.0 * zk(ui)]);
                                            rule(ui, cw);
                                            ui.dummy([0.0, 6.0 * zk(ui)]);
                                            reset_button(ui);
                                            ui.dummy([0.0, 8.0 * zk(ui)]);
                                            ui.text_colored(accent(), concat!("Trackside  v", env!("CARGO_PKG_VERSION")));
                                            ui.text_colored(DIM, "by TheCing \u{00b7} a fork of Heaven by Night DC");
                                        }
                                        Ctrl::Custom(Custom::TeamTrials) => {
                                            ui.dummy([0.0, 6.0 * zk(ui)]);
                                            let tt = crate::settings::tt_capture();
                                            if toggle_row(ui, "##tt", "Capture results", tt, cw) {
                                                crate::settings::set_tt_capture(!tt);
                                            }
                                            if crate::friendlyplugins::horseact_active() {
                                                ui.dummy([0.0, 2.0 * zk(ui)]);
                                                ui.text_colored(DIM, "Handled by horseACT this session");
                                            } else if tt {
                                                ui.dummy([0.0, 2.0 * zk(ui)]);
                                                val(ui, GOOD, &format!("{} saved", crate::htt::saved()));
                                            }
                                        }
                                        Ctrl::Custom(Custom::TtPadder) => {
                                            crate::padder::draw_panel(ui, cw);
                                        }
                                        Ctrl::Custom(Custom::TtHunter) => {
                                            crate::hunter::draw_panel(ui, cw);
                                        }
                                        Ctrl::Custom(Custom::TtPlayer) => {
                                            draw_tt_player(ui, cw);
                                        }
                                        Ctrl::Custom(Custom::Followers) => {
                                            draw_followers(ui, cw);
                                        }
                                        Ctrl::Custom(Custom::RoomFinder) => {
                                            draw_room_finder(ui, cw);
                                        }
                                        Ctrl::Custom(Custom::RoomWatcher) => {
                                            draw_room_watcher(ui, cw);
                                        }
                                        Ctrl::Custom(Custom::SkillAdvisor) => {
                                            crate::skill_advisor::draw_panel(ui, cw);
                                        }
                                        Ctrl::Custom(Custom::ResetRun) => {
                                            reset_run_panel(ui);
                                        }
                                        Ctrl::Custom(Custom::ScreenProbe) => {
                                            draw_screen_probe(ui);
                                        }
                                        Ctrl::Custom(Custom::ResetRun) => {
                                            reset_run_panel(ui);
                                        }
                                        Ctrl::Custom(Custom::ScreenProbe) => {
                                            draw_screen_probe(ui);
                                        }
                                        Ctrl::Custom(Custom::CareerLog) => {
                                            career_log_panel(ui);
                                        }
                                        Ctrl::Custom(Custom::HorseAct) => {
                                            draw_horseact(ui, cw);
                                        }
                                        Ctrl::Custom(Custom::RaceSummary) => {
                                            draw_race_summary_panel(ui, cw);
                                        }
                                        Ctrl::Custom(Custom::UmaExtract) => {
                                            draw_uma_extract(ui);
                                        }
                                        Ctrl::Custom(Custom::IconDump) => {
                                            draw_icon_dump_panel(ui);
                                        }
                                        Ctrl::Custom(Custom::Affinity) => {
                                            crate::affinity::draw_tt_panel(ui, cw);
                                        }
                                        Ctrl::Custom(Custom::EnergyCounter) => {
                                            crate::energy_counter::draw_menu_panel(ui, cw);
                                        }
                                        #[allow(unreachable_patterns)]
                                        Ctrl::Custom(_) => {}
                                    }
                                }
                            });
                        }
                    }
                });
                // Content fade-in on tab switch: a backdrop-coloured scrim over the page that
                // fades from opaque → clear (~140 ms). Works over the hand-drawn cards too
                // (a global imgui alpha wouldn't touch the draw-list content).
                {
                    let fade = anim_step("tab_fade", 1.0, 16.0);
                    if fade < 0.999 {
                        ui.get_window_draw_list()
                            .add_rect(
                                page_top,
                                [p0[0] + wsz[0] - 8.0, p0[1] + wsz[1] - 8.0],
                                [0.05, 0.03, 0.10, (1.0 - fade) * 0.9],
                            )
                            .filled(true)
                            .build();
                    }
                }
                ui.columns(1, "##end", false);
                persist_window(ui, "menu"); // remember a user-resized menu size forever
            });
    }
}

impl HeavenOverlay {
    /// Classic "Controls" rail — the original basic menu, kept as an alternative to the premium
    /// sidebar. Plain imgui widgets; docks to the chosen screen edge. Toggled from either menu.
    fn draw_controls(&mut self, ui: &Ui, x: f32, cond: Condition) {
        let fps_now = self.fps_display.round() as i32; // real measured FPS (see render)
        // Re-sync the cached slider values from LIVE state every frame, so the classic menu
        // shows the PERSISTED settings (applied by apply_on_boot AFTER this overlay is built,
        // so the construction-time values are stale). Same fix the premium menu has.
        let cur_fps = crate::performance::fps::current();
        self.fps_on = cur_fps != 0;
        if cur_fps > 0 {
            self.fps_val = cur_fps;
        }
        // Restore the user's saved classic-menu geometry (position + size) if they moved/resized
        // it — same persistence the premium menu has (it was missing here, so the classic menu
        // always reopened at its default docked spot). A relayout (edge toggle) still forces the
        // default docked position; otherwise we honor whatever the user set. Size defaults to
        // auto-height (0.0) until the user resizes the window.
        let [dw, dh] = ui.io().display_size;
        let saved_geo = crate::settings::win_rect("controls");
        let win_size = match saved_geo {
            // `.max()` on the upper bound keeps min<=max so clamp can't panic on a tiny display
            // (panic in a render hook = hard crash under panic=abort).
            Some(r) => [
                r[2].clamp(280.0, (dw - 28.0).max(280.0)),
                r[3].clamp(0.0, (dh - 28.0).max(0.0)),
            ],
            None => [(400.0 * (dh / 1080.0).clamp(1.0, 3.0)).min(dw - 28.0), 0.0],
        };
        let win_pos = if self.relayout {
            [x, 14.0]
        } else {
            saved_geo.map(|r| [r[0], r[1]]).unwrap_or([x, 14.0])
        };
        let relayout = &mut self.relayout;
        let rail_right = &mut self.rail_right;
        let fps_on = &mut self.fps_on;
        let fps_val = &mut self.fps_val;
        #[cfg(feature = "banner")]
        let self_banner_tex = self.banner_tex;
        #[cfg(feature = "banner")]
        let intro_done = &mut self.intro_done;
        #[cfg(feature = "banner")]
        let intro_force = &mut self.intro_force;

        ui.window("Trackside \u{00b7} Controls")
            .size(win_size, Condition::FirstUseEver)
            .position(win_pos, cond)
            .title_bar(false)
            .collapsible(false)
            .resizable(true)
            .build(|| {
                // Header banner image removed (texture still loaded, just not drawn).
                // UNIFORM zoom: one scale factor (base = default classic width) grows the text AND
                // the widget spacing/padding together, so the whole menu zooms with the window.
                let s = (ui.window_size()[0] / 400.0).clamp(0.85, 2.5);
                ui.set_window_font_scale(s);
                let _sp_is = ui.push_style_var(StyleVar::ItemSpacing([8.0 * s, 7.0 * s]));
                let _sp_fp = ui.push_style_var(StyleVar::FramePadding([9.0 * s, 5.0 * s]));
                #[cfg(feature = "banner")]
                let _ = self_banner_tex;

                // Switch back to the premium menu.
                let mut classic = crate::settings::classic_menu();
                if ui.checkbox("Classic menu (uncheck for the new UI)", &mut classic) {
                    crate::settings::set_classic_menu(classic);
                }
                ui.separator();

                // Unified classic menu: same control source as the premium menu
                // (crate::menu_model::model()), grouped into collapsible categories so the list
                // isn't one giant scroll. Bespoke blocks reuse the classic-style code below.
                {
                    use crate::menu_model::{Ctrl, Custom};
                    let menu = crate::menu_model::model();
                    for (ti, t) in menu.iter().enumerate() {
                        let flags = if ti == 0 { imgui::TreeNodeFlags::DEFAULT_OPEN } else { imgui::TreeNodeFlags::empty() };
                        if !ui.collapsing_header(t.name, flags) {
                            continue;
                        }
                        for sec in &t.sections {
                            // Wrap all descriptive text at the content edge (classic renderer).
                            let _wrap = ui.push_text_wrap_pos();
                            ui.text_colored(DIM, sec.title);
                            for (ci, c) in sec.controls.iter().enumerate() {
                                let prev = ci.checked_sub(1).and_then(|i| sec.controls.get(i));
                                // Name whatever control is DRAWING for the hang watchdog: a static str store,
                                // no allocation, no IL2CPP, no locks (render-thread rule).
                                if let Ctrl::Custom(cu) = c {
                                    crate::crashlog::ui_step(cu.step_name());
                                }
                                match c {
                                    Ctrl::Toggle { id, label, get, set } => {
                                        let g = *get;
                                        let s = *set;
                                        let mut b = g();
                                        if ui.checkbox(&format!("{label}##{id}"), &mut b) {
                                            s(b);
                                            crate::settings::save_current();
                                        }
                                        ui.same_line();
                                        ui.text_colored(if b { GOOD } else { DIM }, if b { "ON" } else { "off" });
                                    }
                                    Ctrl::SliderF32 { id, min, max, get, set, unit, .. } => {
                                        let g = *get;
                                        let s = *set;
                                        let mut v = g();
                                        let tcol = if (v - 1.0).abs() < 0.05 { DIM } else { GOOD };
                                        ui.text_colored(tcol, format!("{:.1}{}", v, unit));
                                        ui.set_next_item_width(-1.0);
                                        if ui.slider(&format!("##{id}"), *min, *max, &mut v) {
                                            s(v);
                                            crate::settings::save_current();
                                        }
                                    }
                                    Ctrl::Cycle { id, label, label_of, next } => {
                                        let lo = *label_of;
                                        let nx = *next;
                                        ui.align_text_to_frame_padding();
                                        ui.text_colored(DIM, *label);
                                        ui.same_line();
                                        if ui.button(&format!("{}##{}", lo(), id)) {
                                            nx();
                                            crate::settings::save_current();
                                        }
                                    }
                                    Ctrl::Button { id, label, action } => {
                                        let a = *action;
                                        if matches!(prev, Some(Ctrl::Button { .. })) {
                                            ui.same_line();
                                        }
                                        if ui.button(&format!("{label}##{id}")) {
                                            a();
                                        }
                                    }
                                    Ctrl::Note(t) => {
                                        ui.text_colored(DIM, *t);
                                    }
                                    Ctrl::Help(t) => {
                                        ui.same_line();
                                        help_icon(ui, t);
                                    }
                                    Ctrl::Custom(Custom::Fps) => {
                                        let cur = crate::performance::fps::current();
                                        let mut capped = cur > 0;
                                        if ui.checkbox("Cap FPS##capc", &mut capped) {
                                            *fps_on = capped;
                                            crate::performance::fps::set_cap(if capped { *fps_val } else { 0 });
                                            crate::settings::save_current();
                                        }
                                        ui.same_line();
                                        let (cap_txt, cap_col) = if cur < 0 {
                                            ("Unlimited".to_string(), GOOD)
                                        } else if cur == 0 {
                                            ("off".to_string(), DIM)
                                        } else {
                                            (format!("{cur}"), GOOD)
                                        };
                                        ui.text_colored(cap_col, cap_txt);
                                        ui.same_line();
                                        ui.text_colored(DIM, format!("\u{00b7} {fps_now} fps now"));
                                        let mut unlimited = cur < 0;
                                        if ui.checkbox("Unlimited##unlc", &mut unlimited) {
                                            *fps_on = false;
                                            crate::performance::fps::set_cap(if unlimited { -1 } else { 0 });
                                            crate::settings::save_current();
                                        }
                                        ui.same_line();
                                        ui.text_colored(if unlimited { GOOD } else { DIM }, "no limit");
                                        ui.set_next_item_width(-1.0);
                                        if ui.slider("##fpscapc", 1, 300, fps_val) {
                                            *fps_on = true;
                                            crate::performance::fps::set_cap(*fps_val);
                                            crate::settings::save_current();
                                        }
                                    }
                                    #[cfg(feature = "freecam")]
                                    Ctrl::Custom(Custom::Freecam) => {
                                        let mut fc = crate::freecam::is_enabled();
                                        if ui.checkbox("Race freecam##fcc", &mut fc) {
                                            crate::settings::set_freecam(fc);
                                        }
                                        ui.same_line();
                                        ui.text_colored(if fc { GOOD } else { DIM }, if fc { "ON" } else { "off" });
                                        if fc {
                                            if crate::freecam::is_follow() {
                                                ui.text_colored(accent(), format!("follow gate {}/{}", crate::freecam::target_gate(), crate::freecam::max_gate()));
                                                if ui.button("< prev Uma##pvc") {
                                                    crate::freecam::cycle_target(-1);
                                                }
                                                ui.same_line();
                                                if ui.button("next Uma >##nxc") {
                                                    crate::freecam::cycle_target(1);
                                                }
                                            }
                                            crate::freecam::draw_preset_panel(ui, 240.0);
                                            let pose = crate::freecam::captured_pose();
                                            if !pose.is_empty() {
                                                ui.text_colored(GOOD, pose);
                                            }
                                        }
                                    }
                                    #[cfg(feature = "freecam")]
                                    Ctrl::Custom(Custom::KeyBinds) => {
                                        crate::freecam::draw_keybinds_panel(ui, 240.0);
                                    }
                                    #[cfg(feature = "banner")]
                                    Ctrl::Custom(Custom::Intro) => {
                                        if ui.button("Replay intro##ric") {
                                            *intro_done = false;
                                            *intro_force = true;
                                            crate::audio::play();
                                            crate::intro_player::start();
                                        }
                                        ui.same_line();
                                        let cap = crate::intro_player::is_captured();
                                        ui.text_colored(
                                            if !cap { DIM } else if *intro_done { DIM } else { GOOD },
                                            if !cap { "no device" } else if *intro_done { "idle" } else { "playing" },
                                        );
                                    }
                                    Ctrl::Custom(Custom::Updates) => {
                                        if ui.button("Check for updates##cuc") {
                                            crate::selfupdate::check(true);
                                        }
                                        ui.same_line();
                                        if ui.button("Releases##rlc") {
                                            open_url(crate::update::RELEASES_URL);
                                        }
                                        let ust = crate::selfupdate::status();
                                        if !ust.is_empty() {
                                            ui.text_colored(accent(), ust);
                                        }
                                        ui.separator();
                                        version_switch_ui(ui, ui.content_region_avail()[0].max(180.0));
                                    }
                                    Ctrl::Custom(Custom::AboutLayout) => {
                                        let cen = crate::settings::menu_centered();
                                        let mut cenm = cen;
                                        if ui.checkbox("Centered window##cenc", &mut cenm) {
                                            crate::settings::set_menu_centered(cenm);
                                            *relayout = true;
                                        }
                                        if !cen {
                                            let flip = if *rail_right { "<< Dock left" } else { "Dock right >>" };
                                            if ui.button(&format!("{flip}##dockc")) {
                                                *rail_right = !*rail_right;
                                                crate::settings::set_rail_right(*rail_right);
                                                *relayout = true;
                                            }
                                        }
                                        ui.align_text_to_frame_padding();
                                        ui.text_colored(DIM, "Open / close key");
                                        ui.same_line();
                                        menu_key_button(ui, false);
                                    }
                                    Ctrl::Custom(Custom::Credits) => {
                                        reset_button(ui);
                                    }
                                    Ctrl::Custom(Custom::TeamTrials) => {
                                        let mut tt = crate::settings::tt_capture();
                                        if ui.checkbox("Team Trials##ttc", &mut tt) {
                                            crate::settings::set_tt_capture(tt);
                                        }
                                        ui.same_line();
                                        if tt {
                                            ui.text_colored(GOOD, format!("ON  ({} saved)", crate::htt::saved()));
                                        } else {
                                            ui.text_colored(DIM, "OFF");
                                        }
                                    }
                                    Ctrl::Custom(Custom::TtPadder) => {
                                        let w = ui.content_region_avail()[0].max(180.0);
                                        crate::padder::draw_panel(ui, w);
                                    }
                                    Ctrl::Custom(Custom::TtHunter) => {
                                        let w = ui.content_region_avail()[0].max(180.0);
                                        crate::hunter::draw_panel(ui, w);
                                    }
                                    Ctrl::Custom(Custom::TtPlayer) => {
                                        let w = ui.content_region_avail()[0].max(180.0);
                                        draw_tt_player(ui, w);
                                    }
                                    Ctrl::Custom(Custom::Followers) => {
                                        let w = ui.content_region_avail()[0].max(180.0);
                                        draw_followers(ui, w);
                                    }
                                    Ctrl::Custom(Custom::RoomFinder) => {
                                        let w = ui.content_region_avail()[0].max(180.0);
                                        draw_room_finder(ui, w);
                                    }
                                    Ctrl::Custom(Custom::RoomWatcher) => {
                                        let w = ui.content_region_avail()[0].max(180.0);
                                        draw_room_watcher(ui, w);
                                    }
                                    Ctrl::Custom(Custom::SkillAdvisor) => {
                                        let w = ui.content_region_avail()[0].max(180.0);
                                        crate::skill_advisor::draw_panel(ui, w);
                                    }
                                    Ctrl::Custom(Custom::CareerLog) => {
                                        career_log_panel(ui);
                                    }
                                    Ctrl::Custom(Custom::HorseAct) => {
                                        let w = ui.content_region_avail()[0].max(180.0);
                                        draw_horseact(ui, w);
                                    }
                                    Ctrl::Custom(Custom::RaceSummary) => {
                                        let w = ui.content_region_avail()[0].max(180.0);
                                        draw_race_summary_panel(ui, w);
                                    }
                                    Ctrl::Custom(Custom::UmaExtract) => {
                                        draw_uma_extract(ui);
                                    }
                                    Ctrl::Custom(Custom::IconDump) => {
                                        draw_icon_dump_panel(ui);
                                    }
                                    Ctrl::Custom(Custom::Affinity) => {
                                        let w = ui.content_region_avail()[0].max(180.0);
                                        crate::affinity::draw_tt_panel(ui, w);
                                    }
                                    Ctrl::Custom(Custom::EnergyCounter) => {
                                        let w = ui.content_region_avail()[0].max(180.0);
                                        crate::energy_counter::draw_menu_panel(ui, w);
                                    }
                                    #[allow(unreachable_patterns)]
                                    Ctrl::Custom(_) => {}
                                }
                            }
                            ui.spacing();
                        }
                    }
                }

                ui.separator();
                ui.text_colored(DIM, ipc::status());
                ui.text_colored(accent(), concat!("Trackside v", env!("CARGO_PKG_VERSION")));
                ui.text_colored(DIM, "by TheCing \u{00b7} a fork of Heaven by Night DC");
                persist_window(ui, "controls"); // remember the classic menu's moved/resized geometry
            });
    }
}

/// Open a URL in the user's default browser without flashing a console window.
/// `explorer.exe <url>` hands the URL to the default protocol handler.
pub(crate) fn open_url(url: &str) {
    let _ = std::process::Command::new("explorer.exe").arg(url).spawn();
}

// ── Custom widgets (drawn by hand to match the Umamusume mockup) ─────────────────

/// Segoe MDL2 icon glyph for a sidebar category.
/// Index into `NAV_TEX` (image sidebar icons) for a section name. None → use the font glyph.
/// Retained for reference: the nav now draws monochrome MDL2 glyphs instead of these baked
/// crystal textures (which carried gold accents), but the mapping is kept in case we revert.
#[allow(dead_code)]
fn nav_icon_idx(name: &str) -> Option<usize> {
    // Reuse the existing baked crystal textures for the redesigned tab names (idx 2/6 freed up).
    Some(match name {
        "Gameplay" => 0,    // was Skip (Play crystal)
        "Performance" => 1, // unchanged
        "Visuals" => 3,     // was Intro (Video crystal)
        "Race Director" => 4, // camera crystal (was "Camera")
        "Interface" => 5,   // was Panels (ViewAll crystal)
        "About" => 7,       // unchanged
        _ => return None,
    })
}

fn cat_icon(name: &str) -> &'static str {
    match name {
        "Gameplay" => "\u{E768}",    // Play
        "Plugins" => "\u{E71D}",     // AllApps (companion plugins)
        "Team Trials" => "\u{E716}", // People (team)
        "Automation" => "\u{E895}",  // Sync (auto-refresh loops)
        "Race Director" => "\u{E722}", // Camera (was "Camera")
        "Visuals" => "\u{E790}",     // Brightness/visuals
        "Performance" => "\u{E9D9}", // Speed
        "Interface" => "\u{E8A9}",   // ViewAll
        "About" => "\u{E946}",       // Info
        _ => "\u{E700}",             // GlobalNav
    }
}

/// First-launch hint pill (top-center): "Press <key> to open Trackside". Shown only until the
/// user opens the menu once, so a closed menu with an unknown toggle key isn't a dead end.


fn draw_first_launch_hint(ui: &Ui) {
    let key = MENU_KEYS[menu_key_idx()].0;
    let label = format!("Press  {key}  to open Trackside");
    let [dw, _dh] = ui.io().display_size;
    let tw = ui.calc_text_size(&label)[0];
    let (padx, pady) = (16.0_f32, 8.0_f32);
    let w = tw + padx * 2.0;
    let h = ui.calc_text_size(&label)[1] + pady * 2.0;
    let x = ((dw - w) * 0.5).max(0.0);
    let y = 16.0;
    let dl = ui.get_background_draw_list();
    dl.add_rect([x, y], [x + w, y + h], [0.055, 0.070, 0.072, 0.92])
        .filled(true)
        .rounding(8.0)
        .build();
    dl.add_rect([x, y], [x + w, y + h], crate::theme::accent_a(0.5))
        .rounding(8.0)
        .thickness(1.0)
        .build();
    dl.add_text([x + padx, y + pady], TEXT, &label);
}

/// Big on-screen alert when the opponent hunter finds the target. Drawn over everything (no menu
/// needed), centered near the top, with a pulsing green glow. Fades in, holds, fades out after a
/// few seconds. Self-gates on `hunter::found_vid()`; a new hunt or finding a new target re-triggers.
fn draw_hunter_alert(ui: &Ui) {
    let vid = crate::hunter::found_vid();
    if vid == 0 {
        return;
    }
    use std::cell::Cell;
    use std::time::Instant;
    thread_local! {
        static LAST_VID: Cell<i64> = const { Cell::new(0) };
        static SHOWN: Cell<Option<Instant>> = const { Cell::new(None) };
    }
    let now = Instant::now();
    if LAST_VID.with(|c| c.get()) != vid {
        LAST_VID.with(|c| c.set(vid));
        SHOWN.with(|c| c.set(Some(now)));
    }
    let shown = match SHOWN.with(|c| c.get()) {
        Some(t) => t,
        None => return,
    };
    let el = now.duration_since(shown).as_secs_f32();
    const TOTAL: f32 = 12.0;
    if el > TOTAL {
        return;
    }
    // fade in (0.35 s) then out (last 1.5 s)
    let fade = (el / 0.35).min(1.0).min(((TOTAL - el) / 1.5).clamp(0.0, 1.0));
    let pulse = 0.5 + 0.5 * (ui.time() as f32 * 4.2).sin(); // 0..1 heartbeat
    let name = crate::hunter::found_name();

    let [dw, _dh] = ui.io().display_size;
    let (w, h) = (420.0_f32, 88.0_f32);
    let x = ((dw - w) * 0.5).max(0.0);
    let y = 52.0_f32;

    // glow + panel + pulsing border
    {
        let dl = ui.get_background_draw_list();
        for k in 0..4 {
            let e = 3.0 + k as f32 * 4.5;
            let a = (0.11 - k as f32 * 0.022) * fade * (0.55 + 0.45 * pulse);
            dl.add_rect([x - e, y - e], [x + w + e, y + h + e], [0.32, 0.95, 0.55, a.max(0.0)])
                .filled(true)
                .rounding(16.0)
                .build();
        }
        dl.add_rect([x, y], [x + w, y + h], [0.04, 0.10, 0.07, 0.97 * fade])
            .filled(true)
            .rounding(14.0)
            .build();
        dl.add_rect([x, y], [x + w, y + h], [0.45, 0.96, 0.62, (0.45 + 0.55 * pulse) * fade])
            .rounding(14.0)
            .thickness(2.2)
            .build();
    }
    // bell icon (icon font)
    if let Some(f) = ICON_FONT.with(|c| c.get()) {
        let _t = ui.push_font(f);
        ui.get_background_draw_list()
            .add_text([x + 22.0, y + 30.0], [0.55, 1.0, 0.7, fade], "\u{E7E7}"); // Ringer
    }
    // "TARGET FOUND" in the title font
    if let Some(f) = TITLE_FONT.with(|c| c.get()) {
        let _t = ui.push_font(f);
        ui.get_background_draw_list()
            .add_text([x + 64.0, y + 14.0], [0.62, 1.0, 0.74, fade], "TARGET FOUND");
    }
    // name (bright) + sub-line
    {
        let dl = ui.get_background_draw_list();
        let nm = if name.is_empty() { format!("viewer {vid}") } else { name.clone() };
        dl.add_text([x + 64.0, y + 42.0], [1.0, 1.0, 1.0, fade], &nm);
        dl.add_text([x + 64.0, y + 64.0], [0.72, 0.88, 0.78, fade], &format!("{vid}  \u{00b7}  pick them now"));
    }
}


thread_local! {
    // Per-section measured content height (keyed by section id), so a card can draw its
    // rounded background BEHIND the content. The bg is drawn first using last frame's height
    // (re-measured every frame), which settles in one frame and handles variable content.
    static CARD_H: std::cell::RefCell<std::collections::HashMap<&'static str, f32>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// Wrap a section's content in a rounded card. `w` = card width, `key` = stable section id.
/// A settings section rendered as part of ONE seamless panel: sections stack flush (no gaps,
/// no per-card shadow) sharing a single continuous background, separated by a basic divider
/// line. Only the very first/last sections round their outer corners, so the whole group reads
/// as a single streamlined card. `first`/`last` mark the ends of the current tab's list.
/// Section frame. The body is indented `CARD_PAD` on the left and receives the INNER width so it
/// can leave the same margin on the right - it used to get the full width and ran to the edge.
const CARD_PAD: f32 = 22.0;
fn card<F: FnOnce(f32)>(ui: &Ui, w: f32, key: &'static str, first: bool, last: bool, body: F) {
    let k = zk(ui);
    let start = ui.cursor_screen_pos();
    let cached = CARD_H.with(|m| m.borrow().get(key).copied()).unwrap_or(60.0);
    let end = [start[0] + w, start[1] + cached];
    {
        let dl = ui.get_window_draw_list();
        // Single continuous surface: adjacent sections share a flat edge; only the outer
        // top/bottom corners are rounded so it looks like one card, not a stack of boxes.
        // GOTCHA: clearing ALL four corner flags yields flags==0, which imgui reads as
        // "default = round everything" — so middle sections must skip rounding entirely.
        if first || last {
            dl.add_rect(start, end, CARD_BG)
                .filled(true)
                .rounding(16.0 * k)
                .round_top_left(first)
                .round_top_right(first)
                .round_bot_left(last)
                .round_bot_right(last)
                .build();
        } else {
            dl.add_rect(start, end, CARD_BG).filled(true).build();
        }
        // Basic divider between sections (drawn at the top edge, skipped above the first).
        if !first {
            dl.add_line(
                [start[0] + 14.0 * k, start[1]],
                [end[0] - 14.0 * k, start[1]],
                [1.0, 1.0, 1.0, 0.07],
            )
            .thickness(1.0)
            .build();
        }
    } // release the draw list before the body draws its own widgets
    ui.set_cursor_screen_pos([start[0] + CARD_PAD * k, start[1] + 16.0 * k]);
    let inner = w - CARD_PAD * k * 2.0;
    ui.group(|| body(inner));
    let measured = (ui.item_rect_max()[1] - start[1]) + 16.0 * k;
    CARD_H.with(|m| {
        m.borrow_mut().insert(key, measured);
    });
    // Flush stacking — no gap between sections — for the seamless single-panel look.
    ui.set_cursor_screen_pos([start[0], start[1] + cached.max(measured)]);
}

/// The text zoom of the window being drawn: the current font size over that font's own base size,
/// so 1.0 at the design size whichever face is pushed. Every window sets this zoom for its text
/// (the menu: width / MENU_W; the panels: their own scale), and the shared helpers multiply their
/// lengths by it so boxes grow with the text inside them instead of staying at their 1.0 pixel
/// size (laptop at a 1187 px tall window, 2026-11-30: pills and plates overflowed). Exactly 1.0 at
/// the design size, so nothing moves there.
pub(crate) fn zk(ui: &Ui) -> f32 {
    let base = ui.current_font().font_size;
    if base > 0.0 { ui.current_font_size() / base } else { 1.0 }
}

/// A section header: an icon in a soft rounded badge, then an accent-coloured title.
fn section(ui: &Ui, icon_font: Option<imgui::FontId>, glyph: &str, title: &str, w: f32) {
    let k = zk(ui);
    if let Some(f) = icon_font {
        let p = ui.cursor_screen_pos();
        let b = 26.0 * k; // badge size
        ui.get_window_draw_list()
            .add_rect([p[0], p[1] - 2.0 * k], [p[0] + b, p[1] - 2.0 * k + b], badge_bg())
            .filled(true)
            .rounding(7.0 * k)
            .build();
        ui.set_cursor_screen_pos([p[0] + 5.0 * k, p[1] + 3.0 * k]);
        {
            let _t = ui.push_font(f);
            ui.text_colored(accent(), glyph);
        }
        ui.set_cursor_screen_pos([p[0] + b + 9.0 * k, p[1] + 4.0 * k]);
    }
    if let Some(tf) = TITLE_FONT.with(|c| c.get()) {
        let _t = ui.push_font(tf);
        ui.text_colored(accent(), title);
    } else {
        ui.text_colored(accent(), title);
    }
    // Clean 1px accent hairline under the title.
    ui.new_line();
    let aw = w.min(ui.content_region_avail()[0]);
    let p = ui.cursor_screen_pos();
    ui.get_window_draw_list()
        .add_line([p[0], p[1] + 2.0 * k], [p[0] + aw, p[1] + 2.0 * k], crate::theme::accent_a(0.22))
        .thickness(1.0)
        .build();
    ui.dummy([0.0, 9.0 * k]);
}

/// Trackside pill toggle. Flat: dark slate track (OFF) cross-fading to teal (ON), white knob
/// with a teal ring. No glow halo. Returns true on the frame it was clicked.
fn pill_toggle(ui: &Ui, id: &str, on: bool) -> bool {
    let k = zk(ui);
    let (w, h, rad) = (54.0 * k, 26.0 * k, 13.0 * k);
    let p = ui.cursor_screen_pos();
    let clicked = ui.invisible_button(id, [w, h]);
    let hov = ui.is_item_hovered();
    // Eased ON amount + hover amount → knob glide (~130 ms ease-out), colour cross-fade.
    let t = anim_step(&format!("tg{id}"), if on { 1.0 } else { 0.0 }, 19.0);
    let hv = anim_step(&format!("tgh{id}"), if hov { 1.0 } else { 0.0 }, 16.0);
    let dl = ui.get_window_draw_list();
    let cy = p[1] + h * 0.5;

    // ── 1. Flat body: dark slate (OFF) cross-fading to the theme accent (ON) ──
    let body = lerp_col([0.150, 0.170, 0.172, 1.0], accent(), t);
    dl.add_rect(p, [p[0] + w, p[1] + h], body).filled(true).rounding(rad).build();

    // ── 2. Border: subtle slate (OFF) → teal (ON), brighter on hover ──
    let border = lerp_col(
        [0.42, 0.48, 0.48, 0.36 + 0.24 * hv],
        crate::theme::accent_hi_a(0.85),
        t,
    );
    dl.add_rect(p, [p[0] + w, p[1] + h], border).rounding(rad).thickness(1.4).build();

    // ── 3. Knob: slides L↔R, white core, teal ring (on / hover) ──
    let r = 11.0 * k;
    let travel = w - 2.0 * (r + 3.0 * k);
    let kx = p[0] + (r + 3.0 * k) + t * travel;
    // soft drop shadow under the knob
    dl.add_circle([kx, cy + 1.0 * k], r, [0.0, 0.0, 0.0, 0.18]).filled(true).build();
    // knob body (clean white) + inner highlight
    dl.add_circle([kx, cy], r, [1.0, 0.99, 1.0, 1.0]).filled(true).build();
    dl.add_circle([kx - 1.6 * k, cy - 1.6 * k], r * 0.45, [1.0, 1.0, 1.0, 0.9]).filled(true).build();
    // ring
    let ring = lerp_col([0.46, 0.50, 0.50, 0.30 + 0.45 * hv], accent_hi(), t);
    dl.add_circle([kx, cy], r, ring).thickness(2.0).build();
    clicked
}

/// A label row with a pill toggle right-aligned at `row_w`. Returns true if clicked.
/// The toggle is 54 px wide plus a glow halo, so it sits ~28 px in from the card's right edge.
pub(crate) fn toggle_row(ui: &Ui, id: &str, label: &str, on: bool, row_w: f32) -> bool {
    toggle_row_help(ui, id, label, on, row_w, None)
}

/// [`toggle_row`] with an optional info icon right after the label (tooltip = `help`).
pub(crate) fn toggle_row_help(ui: &Ui, id: &str, label: &str, on: bool, row_w: f32, help: Option<&str>) -> bool {
    let k = zk(ui);
    ui.text(label);
    if let Some(t) = help {
        ui.same_line_with_spacing(0.0, 6.0 * k);
        help_icon(ui, t);
    }
    // The pill is 54 wide; end it exactly at the row's right edge so toggles line up with the
    // cards and hairlines (the old 82 left a 28 px ragged margin once bodies got the inner width).
    ui.same_line_with_pos(row_w - 54.0 * k);
    let cp = ui.cursor_screen_pos();
    ui.set_cursor_screen_pos([cp[0], cp[1] - 3.0 * k]);
    pill_toggle(ui, id, on)
}

/// Pink gradient slider drawn at the cursor. Mutates `val` while dragged; returns true on change.
pub(crate) fn pink_slider_f32(ui: &Ui, id: &str, min: f32, max: f32, val: &mut f32, w: f32) -> bool {
    let k = zk(ui);
    let h = 20.0 * k;
    let p = ui.cursor_screen_pos();
    ui.invisible_button(id, [w, h]);
    let active = ui.is_item_active();
    let mut changed = false;
    if active {
        let mx = ui.io().mouse_pos[0];
        let t = ((mx - p[0]) / w).clamp(0.0, 1.0);
        let nv = min + t * (max - min);
        if (nv - *val).abs() > f32::EPSILON {
            *val = nv;
            changed = true;
        }
    }
    // Eased handle highlight (hover or drag) → slight knob grow.
    let hv = anim_step(&format!("slh{id}"), if ui.is_item_hovered() || active { 1.0 } else { 0.0 }, 16.0);
    let t_real = ((*val - min) / (max - min)).clamp(0.0, 1.0);
    // Smooth the drawn position toward the real value so the fill/knob glide.
    let t = anim_step(&format!("sl{id}"), t_real, 24.0);
    let cy = p[1] + h * 0.5;
    let fx = p[0] + w * t;
    let dl = ui.get_window_draw_list();
    dl.add_rect([p[0], cy - 3.0 * k], [p[0] + w, cy + 3.0 * k], TRACK_BG)
        .filled(true)
        .rounding(3.0 * k)
        .build();
    dl.add_rect_filled_multicolor([p[0], cy - 3.0 * k], [fx, cy + 3.0 * k], grad_l(), grad_r(), grad_r(), grad_l());
    let kr = (8.0 + 1.0 * hv) * k;
    dl.add_circle([fx, cy], kr, [1.0, 1.0, 1.0, 1.0]).filled(true).build();
    dl.add_circle([fx, cy], kr, accent_hi()).thickness(2.0).build();
    changed
}

/// Rounded button with an accent border + hover, auto-sized to its label. Returns clicked.


/// A label that a framed control (button/combo) follows on the same line. Text was drawn at the
/// line's top while the control is 32-34 px tall, so labels sat visibly higher than the control
/// they describe. Centre the text on `h`, then put the cursor back on the control's baseline.
pub(crate) fn label_beside(ui: &Ui, col: [f32; 4], text: &str, h: f32) {
    let h = h * zk(ui); // callers pass the control's height at the design size (32 = btn)
    let th = ui.text_line_height();
    let p = ui.cursor_pos();
    ui.set_cursor_pos([p[0], p[1] + ((h - th) * 0.5).max(0.0)]);
    ui.text_colored(col, text);
    ui.same_line();
    let c = ui.cursor_pos();
    ui.set_cursor_pos([c[0], p[1]]);
}

/// Thin divider across `w` at the cursor. `ui.separator()` ignores the section's inner margins
/// and runs to the window edge; this stops where the content does.
pub(crate) fn rule(ui: &Ui, w: f32) {
    let p = ui.cursor_screen_pos();
    ui.get_window_draw_list()
        .add_line([p[0], p[1]], [p[0] + w, p[1]], [1.0, 1.0, 1.0, 0.07])
        .thickness(1.0)
        .build();
    ui.dummy([w, 1.0]);
}

/// Text that FOLLOWS a framed control of height `h` on the same line: centred on it.
fn hint_beside(ui: &Ui, col: [f32; 4], text: &str, h: f32) {
    let h = h * zk(ui);
    // Anchor to the PREVIOUS item's top (the control), not the cursor: imgui measures a same-line
    // row from the first item's y, and a centred label shifted that y, so cursor-relative maths
    // landed the hint ~7 px low.
    let th = ui.text_line_height();
    let top = ui.item_rect_min()[1];
    let x = ui.cursor_screen_pos()[0];
    ui.set_cursor_screen_pos([x, top + ((h - th) * 0.5).max(0.0)]);
    ui.text_colored(col, text);
}

pub(crate) fn btn(ui: &Ui, id: &str, label: &str) -> bool {
    let k = zk(ui);
    let (pad, h) = (15.0 * k, 32.0 * k);
    let ts = ui.calc_text_size(label);
    let w = ts[0] + pad * 2.0;
    let p = ui.cursor_screen_pos();
    let clicked = ui.invisible_button(id, [w, h]);
    let hov = ui.is_item_hovered();
    let dl = ui.get_window_draw_list();
    dl.add_rect(p, [p[0] + w, p[1] + h], if hov { BTN_HI } else { BTN_BG })
        .filled(true)
        .rounding(9.0 * k)
        .build();
    dl.add_rect(p, [p[0] + w, p[1] + h], crate::theme::accent_a(if hov { 0.65 } else { 0.32 }))
        .rounding(9.0 * k)
        .thickness(1.2)
        .build();
    dl.add_text([p[0] + pad, p[1] + (h - ts[1]) * 0.5], TEXT, label);
    clicked
}

/// Primary (filled teal) button, auto-sized. For a highlighted primary action.
pub(crate) fn btn_primary(ui: &Ui, id: &str, label: &str) -> bool {
    btn_primary_sized(ui, id, label, 34.0 * zk(ui))
}

/// [`btn_primary`] at an explicit height — pass `ui.frame_height()` to sit flush beside
/// combos/inputs on the same row (the fixed 34px reads oversized next to them).
pub(crate) fn btn_primary_sized(ui: &Ui, id: &str, label: &str, h: f32) -> bool {
    // `h` is already a screen height (callers pass frame_height() or a zk-scaled value)
    let k = zk(ui);
    let pad = if h < 30.0 * k { 12.0 * k } else { 16.0 * k };
    let ts = ui.calc_text_size(label);
    let w = ts[0] + pad * 2.0;
    let p = ui.cursor_screen_pos();
    let clicked = ui.invisible_button(id, [w, h]);
    let hov = ui.is_item_hovered();
    let fill = if hov { accent_hi() } else { accent() };
    let dl = ui.get_window_draw_list();
    dl.add_rect(p, [p[0] + w, p[1] + h], fill).filled(true).rounding((h * 0.26).min(9.0 * k)).build();
    dl.add_text([p[0] + pad, p[1] + (h - ts[1]) * 0.5], crate::theme::on_accent(), label);
    clicked
}

/// [`btn_primary`] with an enabled gate: when disabled, draws dimmed, ignores hover and clicks.
pub(crate) fn btn_primary_enabled(ui: &Ui, id: &str, label: &str, enabled: bool) -> bool {
    if enabled {
        return btn_primary(ui, id, label);
    }
    let k = zk(ui);
    let (pad, h) = (16.0 * k, 34.0 * k);
    let ts = ui.calc_text_size(label);
    let w = ts[0] + pad * 2.0;
    let p = ui.cursor_screen_pos();
    ui.invisible_button(id, [w, h]);
    let dl = ui.get_window_draw_list();
    dl.add_rect(p, [p[0] + w, p[1] + h], crate::theme::accent_a(0.18))
        .filled(true)
        .rounding(9.0 * k)
        .build();
    dl.add_text([p[0] + pad, p[1] + (h - ts[1]) * 0.5], DIM, label);
    false
}

/// i32 variant of [`pink_slider_f32`].
fn pink_slider_i32(ui: &Ui, id: &str, min: i32, max: i32, val: &mut i32, w: f32) -> bool {
    let mut f = *val as f32;
    let changed = pink_slider_f32(ui, id, min as f32, max as f32, &mut f, w);
    if changed {
        *val = f.round() as i32;
    }
    changed
}



// ── Heaven-styled panel helpers (match the menu: glass, gradient bars, Orbitron) ──

/// Push the glass-window style used by the info panels. Tokens must outlive the window.
pub(crate) fn panel_style(ui: &Ui) -> impl Sized + '_ {
    (
        ui.push_style_color(StyleColor::WindowBg, [0.055, 0.070, 0.072, 0.97]),
        ui.push_style_color(StyleColor::Border, card_border()),
        ui.push_style_var(StyleVar::WindowRounding(14.0)),
        ui.push_style_var(StyleVar::WindowBorderSize(1.5)),
        ui.push_style_var(StyleVar::WindowPadding([14.0, 12.0])),
    )
}

/// A section title in the Cinzel face (accent colour).
pub(crate) fn panel_title(ui: &Ui, text: &str) {
    if let Some(tf) = TITLE_FONT.with(|c| c.get()) {
        let _t = ui.push_font(tf);
        ui.text_colored(accent(), text);
    } else {
        ui.text_colored(accent(), text);
    }
}

/// A rounded "pill" bar (track + filled portion), optionally with centred overlay text.
pub(crate) fn pbar(ui: &Ui, frac: f32, w: f32, h: f32, col: [f32; 4], overlay: &str) {
    let p = ui.cursor_screen_pos();
    {
        let dl = ui.get_window_draw_list();
        dl.add_rect(p, [p[0] + w, p[1] + h], TRACK_BG).filled(true).rounding(h * 0.5).build();
        let f = frac.clamp(0.0, 1.0);
        if f > 0.0 {
            let fw = (w * f).max(h);
            dl.add_rect(p, [p[0] + fw, p[1] + h], col).filled(true).rounding(h * 0.5).build();
        }
    }
    if !overlay.is_empty() {
        let ts = ui.calc_text_size(overlay);
        ui.get_window_draw_list()
            .add_text([p[0] + (w - ts[0]) * 0.5, p[1] + (h - ts[1]) * 0.5], [1.0, 1.0, 1.0, 0.95], overlay);
    }
    ui.dummy([w, h]);
}





/// Small square icon button (MDL2 glyph). `danger` tints it red on hover (for Delete). Shows `tip`
/// as a tooltip. Returns clicked. Keeps the TT rows compact vs three text buttons.
pub(crate) fn icon_btn(ui: &Ui, id: &str, glyph: &str, tip: &str, danger: bool) -> bool {
    let k = zk(ui);
    let sz = 30.0 * k;
    let p = ui.cursor_screen_pos();
    let clicked = ui.invisible_button(id, [sz, sz]);
    let hov = ui.is_item_hovered();
    {
        let dl = ui.get_window_draw_list();
        let bg = if hov {
            if danger { [0.46, 0.15, 0.21, 1.0] } else { BTN_HI }
        } else {
            BTN_BG
        };
        dl.add_rect(p, [p[0] + sz, p[1] + sz], bg).filled(true).rounding(8.0 * k).build();
        let bcol = if danger && hov {
            [0.95, 0.42, 0.50, 0.85]
        } else {
            crate::theme::accent_a(if hov { 0.6 } else { 0.30 })
        };
        dl.add_rect(p, [p[0] + sz, p[1] + sz], bcol).rounding(8.0 * k).thickness(1.2).build();
    }
    if let Some(f) = ICON_FONT.with(|c| c.get()) {
        let _t = ui.push_font(f);
        let ts = ui.calc_text_size(glyph);
        let gcol = if danger && hov { [1.0, 0.72, 0.78, 1.0] } else { TEXT };
        ui.get_window_draw_list()
            .add_text([p[0] + (sz - ts[0]) * 0.5, p[1] + (sz - ts[1]) * 0.5], gcol, glyph);
    }
    if hov && !tip.is_empty() {
        ui.tooltip(|| ui.text(tip));
    }
    clicked
}

/// A dim "ⓘ" info glyph that reveals `tip` on hover — replaces walls of helper text.
pub(crate) fn help_icon(ui: &Ui, tip: &str) {
    if let Some(f) = ICON_FONT.with(|c| c.get()) {
        let _t = ui.push_font(f);
        ui.text_colored(DIM, "\u{E946}"); // Info
    } else {
        ui.text_colored(DIM, "(i)");
    }
    if ui.is_item_hovered() {
        ui.tooltip(|| {
            ui.dummy([300.0, 0.0]); // pin tooltip width so long tips wrap instead of spanning the screen
            ui.text_wrapped(tip);
        });
    }
}

/// `text_colored` + wrapping at the window edge — long status/error lines otherwise
/// bleed past the card (imgui text never wraps by default).
pub(crate) fn text_wrapped_colored(ui: &Ui, col: [f32; 4], text: &str) {
    let _c = ui.push_style_color(StyleColor::Text, col);
    ui.text_wrapped(text);
}

/// A small colored status dot followed by short text (replaces full-sentence status lines).
// ── Automation cards ─────────────────────────────────────────────────────────────────────
//
// The Automation tab's panels were bare text next to the Optimizer's cards. These are the
// cookbook rules applied to a status surface: a rounded body that is never flat (accent wash off
// the left edge), a breathing status dot, chips for state, a gradient pill for progress, pips
// for a capped count, every changing number eased.

/// Rounded card body with the house wash at the cursor. Draws the background only; the caller
/// positions content inside and advances past it with `auto_card_end`.
pub(crate) fn auto_card(ui: &Ui, w: f32, h: f32, live: bool) -> [f32; 2] {
    let k = zk(ui);
    let p = ui.cursor_screen_pos();
    let dl = ui.get_window_draw_list();
    dl.add_rect(p, [p[0] + w, p[1] + h], [1.0, 1.0, 1.0, 0.040]).filled(true).rounding(12.0 * k).build();
    let acc = accent();
    let a = if live { 0.18 } else { 0.08 };
    let (wl, wr) = ([acc[0], acc[1], acc[2], a], [acc[0], acc[1], acc[2], 0.0]);
    dl.add_rect(p, [p[0] + 24.0 * k, p[1] + h], wl)
        .filled(true)
        .rounding(12.0 * k)
        .round_top_right(false)
        .round_bot_right(false)
        .build();
    dl.add_rect_filled_multicolor([p[0] + 24.0 * k, p[1]], [p[0] + w * 0.72, p[1] + h], wl, wr, wr, wl);
    let edge = if live { crate::theme::accent_a(0.35) } else { [1.0, 1.0, 1.0, 0.09] };
    dl.add_rect(p, [p[0] + w, p[1] + h], edge).rounding(12.0 * k).thickness(1.0).build();
    p
}
pub(crate) fn auto_card_end(ui: &Ui, p: [f32; 2], h: f32) {
    ui.set_cursor_screen_pos([p[0], p[1] + h]);
    ui.dummy([1.0, 8.0 * zk(ui)]);
}

/// Status dot that breathes while `live`, with a soft halo. Advances the cursor like status_dot.
pub(crate) fn pulse_dot(ui: &Ui, key: &str, color: [f32; 4], live: bool) {
    let k = zk(ui);
    let p = ui.cursor_screen_pos();
    let h = ui.text_line_height_with_spacing();
    let c = [p[0] + 6.0 * k, p[1] + h * 0.5];
    let a = if live {
        advance_flow_phase(key);
        let ph = anim_get(key);
        0.55 + 0.45 * ((ph * std::f32::consts::TAU).sin() * 0.5 + 0.5)
    } else {
        0.75
    };
    let dl = ui.get_window_draw_list();
    if live {
        dl.add_circle(c, 8.5 * k, [color[0], color[1], color[2], 0.10 + 0.12 * a]).filled(true).build();
    }
    dl.add_circle(c, 4.2 * k, [color[0], color[1], color[2], a]).filled(true).build();
    ui.dummy([16.0 * k, h]);
}

/// Gradient progress pill on a dim track, eased. `label_l` sits above-left, `label_r` above-right.
pub(crate) fn progress_pill(ui: &Ui, key: &str, w: f32, frac: f32, label_l: &str, label_r: &str) {
    let f = anim_step(key, frac.clamp(0.0, 1.0), 9.0);
    let p = ui.cursor_screen_pos();
    let lh = ui.text_line_height();
    {
        let dl = ui.get_window_draw_list();
        dl.add_text([p[0], p[1]], DIM, label_l);
        let ts = ui.calc_text_size(label_r);
        dl.add_text([p[0] + w - ts[0], p[1]], DIM, label_r);
        let bar_y = p[1] + lh + 5.0;
        let h = 8.0;
        dl.add_rect([p[0], bar_y], [p[0] + w, bar_y + h], [1.0, 1.0, 1.0, 0.08]).filled(true).rounding(4.0).build();
        let fw = (w * f).max(if f > 0.0 { 8.0 } else { 0.0 });
        if fw > 0.0 {
            let (l, r) = opt_grad_colors();
            opt_gradient_pill(&dl, [p[0], bar_y], fw, h, 4.0, l, r);
        }
    }
    ui.dummy([w, lh + 5.0 + 8.0]);
}

/// A row of small chips acting as one choice; returns the index clicked. For a handful of discrete
/// values a slider cannot land on precisely - six stops inside 100 px is a control you fight.
pub(crate) fn chip_choice(ui: &Ui, id: &str, labels: &[&str], sel: usize) -> Option<usize> {
    let (h, pad, gap) = (22.0, 9.0, 5.0);
    let mut clicked = None;
    // Every chip is placed at ONE y, taken once at entry. `same_line` would not do it: imgui
    // carries a line's y from the first item on it, and a preceding `label_beside` has already
    // nudged that down to centre its label - so the first chip landed on the cursor and the rest
    // landed 3 px lower. Measured, not theorised.
    let start = ui.cursor_screen_pos();
    let (mut x, y) = (start[0], start[1]);
    for (i, l) in labels.iter().enumerate() {
        let ts = ui.calc_text_size(l);
        let w = ts[0] + pad * 2.0;
        let p = [x, y];
        ui.set_cursor_screen_pos(p);
        if ui.invisible_button(&format!("{id}{i}"), [w, h]) {
            clicked = Some(i);
        }
        x += w + gap;
        let hov = ui.is_item_hovered();
        let on = i == sel;
        let dl = ui.get_window_draw_list();
        let plate = if on { accent() } else if hov { BTN_HI } else { BTN_BG };
        dl.add_rect(p, [p[0] + w, p[1] + h], plate).filled(true).rounding(h * 0.5).build();
        if !on {
            dl.add_rect(p, [p[0] + w, p[1] + h], crate::theme::accent_a(if hov { 0.5 } else { 0.22 }))
                .rounding(h * 0.5)
                .thickness(1.0)
                .build();
        }
        let ink = if on { crate::theme::on_accent() } else { TEXT };
        dl.add_text([p[0] + pad, p[1] + (h - ts[1]) * 0.5], ink, *l);
    }
    clicked
}

/// A capped count as pips: `n` lit of `max`, eased in as they light. `None` = unknown (all dim).
fn count_pips(ui: &Ui, key: &str, label: &str, n: Option<usize>, max: usize, w: f32) {
    let p = ui.cursor_screen_pos();
    let lh = ui.text_line_height();
    let gap = 5.0;
    let pill_w = ((w - gap * (max as f32 - 1.0)) / max as f32).max(6.0);
    let h = 8.0;
    let lit = anim_step(key, n.map(|v| v as f32).unwrap_or(0.0), 9.0);
    let full = n.map(|v| v >= max).unwrap_or(false);
    {
        let dl = ui.get_window_draw_list();
        dl.add_text([p[0], p[1]], DIM, label);
        let val = match n {
            Some(v) => format!("{v} / {max}"),
            None => "? / ".to_string() + &max.to_string(),
        };
        let ts = ui.calc_text_size(&val);
        dl.add_text([p[0] + w - ts[0], p[1]], if full { WARN } else { TEXT }, &val);
        let y = p[1] + lh + 5.0;
        let acc = accent();
        for i in 0..max {
            let x = p[0] + i as f32 * (pill_w + gap);
            let t = (lit - i as f32).clamp(0.0, 1.0);
            let base = [1.0, 1.0, 1.0, 0.10];
            let on = if full { WARN } else { acc };
            let c = lerp_col(base, [on[0], on[1], on[2], 0.95], t);
            dl.add_rect([x, y], [x + pill_w, y + h], c).filled(true).rounding(4.0).build();
        }
    }
    ui.dummy([w, lh + 5.0 + h]);
}

/// The active filters as chips, right-aligned within `w` from the current cursor row.
pub(crate) fn chip_row_right(ui: &Ui, parts: &[String], w: f32, row_y: f32) {
    let k = zk(ui);
    let pad = 8.0 * k; // = opt_chip's pad
    let gap = 6.0 * k;
    let total: f32 = parts.iter().map(|s| ui.calc_text_size(s)[0] + pad * 2.0).sum::<f32>() + gap * (parts.len().max(1) as f32 - 1.0);
    let start_x = ui.cursor_screen_pos()[0] + w - total;
    let mut x = start_x;
    for s in parts {
        ui.set_cursor_screen_pos([x, row_y]);
        opt_chip(ui, s, crate::theme::accent_a(0.14), TEXT, None);
        x += ui.calc_text_size(s)[0] + pad * 2.0 + gap;
    }
}

/// Where a dot sitting beside a line of text belongs vertically, given the text's own box
/// (`top`, height `h`).
///
/// Not `h * 0.5`. A line box reserves its bottom fifth for descenders, which most labels never
/// use, so a dot centred on the box reads low against the letters. The eye lines a dot up with
/// the CAP centre, and that sits a little above the box centre.
///
/// 0.47 is measured, not guessed: captures at two ratios give `top` and `h` by solving the pair,
/// and the target is the ink extent of a capital with no descender. Both menu fonts land within
/// half a pixel of their cap centre - 16 px semibold (card headers) and 17 px body (status
/// lines). Measure the SAME way if this is ever retuned: a window wide enough to catch the "p"
/// of "Open" drags the apparent cap centre down 1.5 px and will send you chasing a phantom.
fn text_dot_cy(top: f32, h: f32) -> f32 {
    top + h * 0.47
}

pub(crate) fn status_dot(ui: &Ui, color: [f32; 4], text: &str) {
    let k = zk(ui);
    let p = ui.cursor_screen_pos();
    // Reserve the dot's column, draw the text, THEN place the dot on the rect the text actually
    // occupied. Positioning it from the cursor instead guesses at a line height that the text may
    // not have - which is exactly how it drifted out of line.
    ui.dummy([14.0 * k, 1.0]);
    ui.same_line();
    ui.text_colored(color, text);
    let top = ui.item_rect_min()[1];
    let h = ui.item_rect_max()[1] - top;
    ui.get_window_draw_list()
        .add_circle([p[0] + 5.0 * k, text_dot_cy(top, h)], 4.0 * k, color)
        .filled(true)
        .build();
}

/// Breathing dot plus its label, drawn together so the dot can be aligned to the label's real
/// box. The card headers all pair the two, and every one of them had the dot 2 px low while the
/// dot was placed before the text and guessed at its height.
pub(crate) fn pulse_label(ui: &Ui, key: &str, dot: [f32; 4], live: bool, ink: [f32; 4], label: &str) {
    let k = zk(ui);
    let p = ui.cursor_screen_pos();
    ui.dummy([16.0 * k, 1.0]);
    ui.same_line();
    {
        let _t = opt_semibold(ui, false);
        ui.text_colored(ink, label);
    }
    let top = ui.item_rect_min()[1];
    let h = ui.item_rect_max()[1] - top;
    let c = [p[0] + 6.0 * k, text_dot_cy(top, h)];
    let a = if live {
        advance_flow_phase(key);
        let ph = anim_get(key);
        0.55 + 0.45 * ((ph * std::f32::consts::TAU).sin() * 0.5 + 0.5)
    } else {
        0.75
    };
    let dl = ui.get_window_draw_list();
    if live {
        dl.add_circle(c, 8.5 * k, [dot[0], dot[1], dot[2], 0.10 + 0.12 * a]).filled(true).build();
    }
    dl.add_circle(c, 4.2 * k, [dot[0], dot[1], dot[2], a]).filled(true).build();
}



// NOTE: the Team Trials opponent-hunter panel moved to `hunter::draw_panel` upstream (the
// menu dispatches Custom::TtHunter there); overlay keeps only the pruner/room-finder panels.

/// Follower pruner: live count vs the 1000 cap, target size, dry-run preview of the
/// oldest-inactive followers that would be removed (with per-row pin/keep), Start/Stop.
/// All reads/removals run on the game main thread via pruner::pump(); this panel only
/// requests them and renders state.
fn draw_followers(ui: &Ui, w: f32) {
    use crate::pruner::{self, Phase};

    ui.dummy([0.0, 4.0]);
    let live = pruner::live_count();
    let phase = pruner::current_phase();
    {
        let w = ui.content_region_avail()[0].min(w);
        let pad = 12.0;
        let iw = w - pad * 2.0;
        let lh = ui.text_line_height();
        let busy = matches!(phase, Phase::Reading | Phase::Pruning);
        let show_pill = phase == Phase::Pruning;
        let h = pad + lh + 10.0 + if show_pill { lh + 13.0 + 10.0 } else { 0.0 } + pad - 10.0;
        let p = auto_card(ui, w, h, busy);
        let x = p[0] + pad;
        let mut y = p[1] + pad;
        ui.set_cursor_screen_pos([x, y]);
        let total = pruner::candidates().len();
        let (col, label) = match phase {
            Phase::Reading => (GOOD, "Reading the follower list\u{2026}".to_string()),
            Phase::Preview => (GOOD, format!("Preview ready \u{00b7} {total} to prune")),
            Phase::Pruning => (GOOD, format!("Pruning \u{00b7} {} of {total}", pruner::removed())),
            _ if live > 0 => (if live >= pruner::FOLLOWER_CAP { WARN } else { GOOD }, "Ready \u{00b7} follower list open".to_string()),
            _ => (WARN, "Open the follower list, then Preview".to_string()),
        };
        pulse_label(ui, "pr_dot", col, busy, if busy || live > 0 { TEXT } else { col }, &label);
        ui.same_line();
        help_icon(ui, "Removes your oldest-inactive followers (longest since last login) down to the target, so new padders can follow you. Preview always shows the exact list first - nothing is removed until you press Start. Pinned trainers are never touched. Removals are paced like a human tapping the button.");
        let mut chips: Vec<String> = Vec::new();
        if live > 0 {
            chips.push(format!("{live} / {} followers", pruner::FOLLOWER_CAP));
        }
        chips.push(format!("target {}", pruner::target()));
        let pins = pruner::whitelist().len();
        if pins > 0 {
            chips.push(format!("{pins} pinned"));
        }
        chip_row_right(ui, &chips, iw, y - 1.0);
        y += lh + 10.0;
        if show_pill {
            ui.set_cursor_screen_pos([x, y]);
            let done = pruner::removed();
            progress_pill(ui, "pr_prog", iw, done as f32 / total.max(1) as f32, &format!("Removed {done} of {total}"), "paced like a human");
        }
        auto_card_end(ui, p, h);
    }

    // ── target size ──
    if phase == Phase::Idle || phase == Phase::Preview {
        label_beside(ui, DIM, "Prune down to:", 20.0);
        let mut t = pruner::target() as f32;
        if pink_slider_f32(ui, "##prtarget", 500.0, 990.0, &mut t, w * 0.45) {
            pruner::set_target((t / 10.0).round() as usize * 10); // steps of 10
        }
        ui.same_line();
        val(ui, TEXT, &format!("{}", pruner::target()));
        ui.dummy([0.0, 6.0]);
    }

    // ── actions ──
    match phase {
        Phase::Idle => {
            if btn_primary(ui, "##prpreview", "Preview prune") {
                pruner::request_preview();
            }
            ui.same_line();
            #[cfg(feature = "devtools")]
            if btn(ui, "##prscan", "Scan (RE log)") {
                pruner::request_scan();
            }
        }
        Phase::Reading => {
            label_beside(ui, accent(), "Reading follower list…", 32.0);
            if btn(ui, "##prcancelread", "Cancel") {
                pruner::stop();
            }
        }
        Phase::Preview => {
            if btn_primary(ui, "##prstart", &format!("Start pruning ({})", pruner::candidates().len())) {
                let _ = pruner::start(); // failures land in status() below
            }
            ui.same_line();
            if btn(ui, "##prcancel", "Cancel") {
                pruner::stop();
            }
        }
        Phase::Pruning => {
            label_beside(ui, accent(), "Pruning…", 32.0);
            if btn(ui, "##prstop", "Stop") {
                pruner::stop();
            }
        }
    }

    // ── status line ── (wrapped: read errors especially run long)
    let st = pruner::status();
    if !st.is_empty() {
        ui.dummy([0.0, 6.0]);
        let col = if st.starts_with("Done") { GOOD } else if st.contains("failed") || st.starts_with("Stopped:") { WARN } else { TEXT };
        text_wrapped_colored(ui, col, &st);
    }

    // Trainer names are player-authored and unbounded; list rows keep the trailing id +
    // pin button on ONE line, so clamp the name instead of wrapping it.
    let clamp = |s: &str| -> String {
        if s.is_empty() {
            return "?".into();
        }
        let mut out: String = s.chars().take(18).collect();
        if s.chars().count() > 18 {
            out.push('\u{2026}');
        }
        out
    };

    // ── dry-run list (Preview) / remaining list (Pruning) ──
    let cands = pruner::candidates();
    if !cands.is_empty() && (phase == Phase::Preview || phase == Phase::Pruning) {
        ui.dummy([0.0, 6.0]);
        text_wrapped_colored(ui, DIM, if phase == Phase::Preview { "Would be removed (oldest-inactive first):" } else { "Remaining:" });
        ui.dummy([0.0, 2.0]);
        const SHOW: usize = 12;
        for (i, f) in cands.iter().take(SHOW).enumerate() {
            let ago = match f.last_login_days {
                Some(d) => format!("{d}d"),
                None => "?".into(),
            };
            ui.text_colored(TEXT, &format!("\u{00b7} {}", clamp(&f.name)));
            ui.same_line();
            ui.text_colored(DIM, &format!("({}, {ago})", f.viewer_id));
            if phase == Phase::Preview {
                ui.same_line();
                let cur = ui.cursor_pos();
                ui.set_cursor_pos([(w - 32.0 * zk(ui)).max(cur[0] + 8.0), cur[1] - 4.0]);
                if icon_btn(ui, &format!("##prpin{i}"), "\u{E718}", "Keep (pin to whitelist)", false) {
                    pruner::pin(f.viewer_id, &f.name);
                }
            }
        }
        if cands.len() > SHOW {
            ui.text_colored(DIM, &format!("… and {} more", cands.len() - SHOW));
        }
    }

    // ── whitelist ──
    // Add anyone by name up front (protects them even if they never reach the cull list).
    ui.dummy([0.0, 8.0]);
    text_wrapped_colored(ui, DIM, "Always keep (whitelist by name):");
    ui.dummy([0.0, 2.0]);
    thread_local! {
        static WL_NAME: std::cell::RefCell<String> = std::cell::RefCell::new(String::new());
    }
    let add = || {
        let name = WL_NAME.with(|b| b.borrow().clone());
        if !name.trim().is_empty() {
            pruner::whitelist_name(&name);
            WL_NAME.with(|b| b.borrow_mut().clear());
        }
    };
    let submit = WL_NAME.with(|b| {
        let mut s = b.borrow_mut();
        ui.set_next_item_width(w * 0.62);
        ui.input_text("##prwlname", &mut s)
            .hint("trainer name")
            .enter_returns_true(true)
            .build()
    });
    if submit {
        add();
    }
    ui.same_line();
    if btn_primary_sized(ui, "##prwladd", "Add", ui.frame_height()) {
        add();
    }

    let pins = pruner::whitelist();
    if !pins.is_empty() {
        ui.dummy([0.0, 6.0]);
        text_wrapped_colored(ui, DIM, &format!("Pinned ({}) — never pruned:", pins.len()));
        ui.dummy([0.0, 2.0]);
        for (i, p) in pins.iter().enumerate() {
            ui.text_colored(TEXT, &format!("\u{00b7} {}", clamp(&p.name)));
            ui.same_line();
            // id-pins show their viewer id; name-pins (id 0) are labelled as manual.
            ui.text_colored(DIM, if p.viewer_id != 0 { format!("({})", p.viewer_id) } else { "(by name)".into() }.as_str());
            ui.same_line();
            let cur = ui.cursor_pos();
            ui.set_cursor_pos([(w - 32.0 * zk(ui)).max(cur[0] + 8.0), cur[1] - 4.0]);
            if icon_btn(ui, &format!("##prunpin{i}"), "\u{E74D}", "Unpin", true) {
                pruner::unpin_entry(p.viewer_id, &p.name);
            }
        }
    }
}

/// Room Match finder: filter combos (track / distance / surface / season / weather / open
/// slots), auto-join toggle, Start/Stop, live status + last-seen rooms. All reads/refreshes/
/// joins run on the game main thread via roomfinder::pump(); this panel only sets filters
/// and renders state.
/// Room Match watcher panel. Everything runs on the game main thread via roomwatch::pump(); this
/// only sets flags and reads status strings.
fn draw_room_watcher(ui: &Ui, w: f32) {
    use crate::roomwatch as rw;

    ui.dummy([0.0, 4.0]);
    let running = rw::is_running();
    let progress = rw::replay_progress();
    {
        let w = ui.content_region_avail()[0].min(w);
        let pad = 12.0;
        let iw = w - pad * 2.0;
        let lh = ui.text_line_height();
        let h = pad + lh + 10.0 + if progress.is_some() { lh + 13.0 + 10.0 } else { 0.0 } + ui.frame_height() + pad;
        let p = auto_card(ui, w, h, running);
        let x = p[0] + pad;
        let mut y = p[1] + pad;
        ui.set_cursor_screen_pos([x, y]);
        let (col, label) = if running {
            (GOOD, "Running".to_string())
        } else if rw::on_top_screen() {
            (GOOD, "Ready \u{00b7} Room Match top".to_string())
        } else {
            (WARN, "Open Race \u{203a} Room Match first".to_string())
        };
        pulse_label(ui, "rw_dot", col, running, if running { TEXT } else { col }, &label);
        ui.same_line();
        help_icon(ui, "From the Room Match top screen: opens Sign-Ups, takes the first race marked Ready to race!, goes To Waiting Room, presses Race!, runs it, dismisses the save prompt, returns to the top and repeats until nothing is ready. Every step is the game's own button. Stop at any time; the current race finishes normally.");
        let done = rw::done_count();
        let mut chips: Vec<String> = Vec::new();
        if running || done > 0 {
            chips.push(format!("{done} watched"));
        }
        if rw::skip_race() {
            chips.push("skipping races".into());
        }
        if !chips.is_empty() {
            chip_row_right(ui, &chips, iw, y - 1.0);
        }
        y += lh + 10.0;
        if let Some((cur, total)) = progress {
            ui.set_cursor_screen_pos([x, y]);
            let st = rw::status();
            let step = st.split(": ").nth(1).unwrap_or("").trim_end_matches('\u{2026}');
            progress_pill(ui, "rw_replay", iw, cur as f32 / total.max(1) as f32, &format!("Step {cur} of {total}"), step);
            y += lh + 13.0 + 10.0;
        }
        ui.set_cursor_screen_pos([x, y]);
        if running {
            if btn_primary_sized(ui, "##rwstop", "Stop", ui.frame_height()) {
                rw::request_stop();
            }
            ui.same_line();
            hint_beside(ui, DIM, "The current race finishes normally.", ui.frame_height());
        } else if btn_primary_sized(ui, "##rwstart", "Watch ready races", ui.frame_height()) {
            rw::request_start();
        }
        auto_card_end(ui, p, h);
    }

    let skip = rw::skip_race();
    if toggle_row(ui, "##rwskip", "Skip race playback (results only)", skip, w) {
        rw::set_skip_race(!skip);
    }
    let st = rw::status();
    if !st.is_empty() && progress.is_none() {
        ui.dummy([0.0, 4.0]);
        let col = if st.starts_with("Stopped") { WARN } else if st.starts_with("Nothing") { TEXT } else { GOOD };
        text_wrapped_colored(ui, col, &st);
    }
}

/// Team Trials auto-player panel. Same contract as the room watcher: this only sets flags and
/// reads status strings; every press happens on the game main thread in ttplay::pump().
fn draw_tt_player(ui: &Ui, w: f32) {
    use crate::ttplay as tp;

    ui.dummy([0.0, 4.0]);
    let running = tp::is_running();
    let progress = tp::progress();
    {
        let w = ui.content_region_avail()[0].min(w);
        let pad = 12.0;
        let iw = w - pad * 2.0;
        let lh = ui.text_line_height();
        let h = pad + lh + 10.0 + if progress.is_some() { lh + 13.0 + 10.0 } else { 0.0 } + ui.frame_height() + pad;
        let p = auto_card(ui, w, h, running);
        let x = p[0] + pad;
        let mut y = p[1] + pad;
        ui.set_cursor_screen_pos([x, y]);
        let (col, label) = if running {
            (GOOD, "Running".to_string())
        } else if tp::on_top_screen() {
            (GOOD, "Ready \u{00b7} Team Trials open".to_string())
        } else {
            (WARN, "Open Race \u{203a} Team Trials first".to_string())
        };
        pulse_label(ui, "tp_dot", col, running, if running { TEXT } else { col }, &label);
        ui.same_line();
        help_icon(
            ui,
            "Plays Team Trials on repeat: Team Race, the top opponent of the three, the leftmost \
             item in the list when Use Parfaits is on, Race!, then skips the result cut-in and \
             presses Race Again. Each \
             race spends 1 RP, and the run ends by itself when your race points are gone. Every \
             step is the game's own button, pressed on the sequence recorded from real play \u{2014} \
             it never sends a request the game would not send itself. Stop at any time; the race \
             in progress finishes normally.",
        );
        let done = tp::laps();
        let limit = tp::lap_limit();
        let mut chips: Vec<String> = Vec::new();
        if running || done > 0 {
            chips.push(if limit > 0 { format!("{done} of {limit}") } else { format!("{done} run") });
        }
        if !chips.is_empty() {
            chip_row_right(ui, &chips, iw, y - 1.0);
        }
        y += lh + 10.0;
        if let Some((cur, total)) = progress {
            ui.set_cursor_screen_pos([x, y]);
            let st = tp::status();
            let step = st.split(": ").nth(1).unwrap_or("").trim_end_matches('\u{2026}');
            progress_pill(ui, "tp_step", iw, cur as f32 / total.max(1) as f32, &format!("Step {cur} of {total}"), step);
            y += lh + 13.0 + 10.0;
        }
        ui.set_cursor_screen_pos([x, y]);
        if running {
            if btn_primary_sized(ui, "##tpstop", "Stop", ui.frame_height()) {
                tp::request_stop();
            }
            ui.same_line();
            hint_beside(ui, DIM, "The race in progress finishes normally.", ui.frame_height());
        } else if btn_primary_sized(ui, "##tpstart", "Race until out of RP", ui.frame_height()) {
            tp::request_start();
        }
        auto_card_end(ui, p, h);
    }

    // Optional cap, for spending only part of the bar. Race points top out at 5, so the whole
    // range fits in a row of chips - a slider would be six stops wide and land on none of them.
    let limit = tp::lap_limit();
    let labels: Vec<String> =
        std::iter::once("All".to_string()).chain((1..=crate::ttplay::MAX_RP).map(|n| n.to_string())).collect();
    let refs: Vec<&str> = labels.iter().map(|s| s.as_str()).collect();
    label_beside(ui, DIM, "Stop after", 22.0);
    if let Some(i) = chip_choice(ui, "##tplimit", &refs, limit.clamp(0, crate::ttplay::MAX_RP) as usize) {
        tp::set_lap_limit(i as i32);
    }
    ui.same_line();
    hint_beside(ui, DIM, "races", 22.0);

    ui.dummy([0.0, 2.0]);
    let use_items = crate::settings::tt_use_items();
    if toggle_row_help(
        ui,
        "##tpitem",
        "Use Parfaits (if available)",
        use_items,
        w,
        Some(
            "ON spends the leftmost item in the list each race \u{2014} a Parfait when you have              one, whatever is leftmost when you do not. OFF races with the team as it stands and              keeps the items.",
        ),
    ) {
        crate::settings::set_tt_use_items(!use_items);
    }

    let st = tp::status();
    if !st.is_empty() && progress.is_none() {
        ui.dummy([0.0, 4.0]);
        let col = if st.starts_with("Stalled") { BAD } else if st.starts_with("Stopped") { WARN } else { GOOD };
        text_wrapped_colored(ui, col, &st);
    }
}

fn draw_room_finder(ui: &Ui, w: f32) {
    use crate::roomfinder as rf;

    ui.dummy([0.0, 4.0]);
    let hunting = rf::is_hunting();
    // ── status card ── the one surface that says what the finder is doing right now.
    {
        // The section's nominal width overshoots the scroll region by a few px; the card must
        // end where the toggles end or its right edge clips.
        let w = ui.content_region_avail()[0].min(w);
        let pad = 12.0;
        let iw = w - pad * 2.0;
        let lh = ui.text_line_height();
        let h = if hunting { pad + lh + 10.0 + (lh + 13.0) + 10.0 + (lh + 13.0) + 10.0 + ui.frame_height() + pad }
                else { pad + lh + 10.0 + (lh + 13.0) + pad };
        let p = auto_card(ui, w, h, hunting);
        let x = p[0] + pad;
        let mut y = p[1] + pad;
        // Row 1: dot + state, chips of the active filters on the right.
        ui.set_cursor_screen_pos([x, y]);
        let (col, label, live) = if hunting {
            (GOOD, format!("Hunting \u{00b7} check {} of {}", rf::checks(), rf::MAX_CHECKS), true)
        } else if rf::found_room() != 0 {
            (GOOD, "Room found".to_string(), false)
        } else if rf::screen_open() {
            (GOOD, "Ready \u{00b7} room list open".to_string(), false)
        } else if rf::entry_screen_open() {
            (GOOD, "Runner entry \u{00b7} load a team below".to_string(), false)
        } else {
            (WARN, "Open Room Match \u{203a} Join Room".to_string(), false)
        };
        pulse_label(ui, "rf_dot", col, live, if live { TEXT } else { col }, &label);
        ui.same_line();
        help_icon(ui, "Auto-refreshes the Room Match room list (the game's own reload button, paced like a human) until a room matches your filters, then stops and alerts. Auto-open jumps straight to the room's Join Race entry screen \u{2014} you just pick your runners and Confirm. Filters left on 'Any' are ignored \u{2014} set at least one.");
        let parts: Vec<String> = rf::filters()
            .summary()
            .split(" \u{00b7} ")
            .filter(|s| !s.starts_with("auto-load") && *s != "any room")
            .take(4)
            .map(|s| s.to_string())
            .collect();
        if !parts.is_empty() {
            let take = if hunting { 3 } else { 4 };
            let shown: Vec<String> = parts.into_iter().take(take).collect();
            chip_row_right(ui, &shown, iw, y - 1.0);
        }
        y += lh + 10.0;
        if hunting {
            // Row 2: the check cycle as a pill, the countdown on the right.
            ui.set_cursor_screen_pos([x, y]);
            let frac = rf::checks() as f32 / rf::MAX_CHECKS as f32;
            let right = match rf::next_refresh_secs() {
                Some(s) if s > 0.05 => format!("next refresh in {s:.1}s"),
                Some(_) => "refreshing\u{2026}".to_string(),
                None => String::new(),
            };
            progress_pill(ui, "rf_checks", iw, frac, &format!("{} rooms seen", rf::last_rooms().len()), &right);
            y += lh + 13.0 + 10.0;
        }
        // Sign-ups as pips: the cap is the thing auto-repeat is racing toward.
        ui.set_cursor_screen_pos([x, y]);
        count_pips(ui, "rf_signups", "Signed up", rf::signups(), rf::ENTRY_LIMIT, iw);
        y += lh + 13.0 + 10.0;
        if hunting {
            ui.set_cursor_screen_pos([x, y]);
            if btn_primary_sized(ui, "##rfstop", "Stop hunting", ui.frame_height()) {
                rf::stop();
            }
            ui.same_line();
            hint_beside(ui, DIM, "Filters are locked while hunting.", ui.frame_height());
        }
        auto_card_end(ui, p, h);
    }

    // ── Saved-team loader ── shown on the runner-entry screen ("select your runners"): pick a
    // My Runners team (1–5) and load it in one click, same as the dialog's "Load List" button.
    if rf::entry_screen_open() {
        thread_local! {
            static SLOT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        }
        ui.text_colored(accent(), "Load a saved team (My Runners)");
        ui.same_line();
        help_icon(ui, "Loads one of your five saved My Runners teams straight into this entry, the same as opening My Runners and pressing Load List. Then just press Confirm. Empty slots are skipped.");
        ui.dummy([0.0, 4.0]);
        let team_items = ["Team 1", "Team 2", "Team 3", "Team 4", "Team 5"];
        let mut sel = SLOT.with(|s| s.get());
        ui.set_next_item_width(w * 0.45);
        if ui.combo_simple_string("##rfteam", &mut sel, &team_items) {
            SLOT.with(|s| s.set(sel));
        }
        ui.same_line();
        if btn_primary(ui, "##rfteamload", "Load into entry") {
            rf::request_load_team(sel as i32 + 1);
        }
        let st = rf::status();
        if !st.is_empty() {
            ui.dummy([0.0, 4.0]);
            let col = if st.starts_with("Loaded") || st.contains("Confirm sent") {
                GOOD
            } else if st.starts_with("Team ")
                || st.starts_with("Open the runner")
                || st.starts_with("Auto-join")
                || st.starts_with("fetching")
            {
                WARN
            } else {
                TEXT
            };
            text_wrapped_colored(ui, col, &st);
        }
        return; // entry screen is a different context from the room-list hunt UI
    }

    if !hunting {
        let mut f = rf::filters();
        let mut changed = false;
        {
            let _t = opt_semibold(ui, false);
            ui.text_colored(DIM, "Filters");
        }
        ui.dummy([0.0, 2.0]);

        // Track
        let mut track_items: Vec<&str> = vec!["Any track"];
        track_items.extend(rf::TRACK_IDS.iter().map(|id| rf::track_name(*id)));
        let mut ti = rf::TRACK_IDS.iter().position(|id| *id == f.track_id).map(|i| i + 1).unwrap_or(0);
        ui.set_next_item_width(w * 0.55);
        if ui.combo_simple_string("##rftrack", &mut ti, &track_items) {
            f.track_id = if ti == 0 { 0 } else { rf::TRACK_IDS[ti - 1] };
            changed = true;
        }
        ui.same_line();
        // Surface
        let surf_items = ["Any surface", "Turf", "Dirt"];
        let mut si = f.surface.clamp(0, 2) as usize;
        ui.set_next_item_width(w * 0.38);
        if ui.combo_simple_string("##rfsurf", &mut si, &surf_items) {
            f.surface = si as i32;
            changed = true;
        }
        ui.dummy([0.0, 3.0]);
        // Distance category
        let dist_items = ["Any distance", "Short", "Mile", "Medium", "Long"];
        let mut di = f.dist_cat.clamp(0, 4) as usize;
        ui.set_next_item_width(w * 0.55);
        if ui.combo_simple_string("##rfdist", &mut di, &dist_items) {
            f.dist_cat = di as i32;
            changed = true;
        }
        ui.dummy([0.0, 3.0]);
        // Season + weather
        let season_items = ["Any season", "Spring", "Summer", "Autumn", "Winter"];
        let mut sei = f.season.clamp(0, 4) as usize;
        ui.set_next_item_width(w * 0.45);
        if ui.combo_simple_string("##rfseason", &mut sei, &season_items) {
            f.season = sei as i32;
            changed = true;
        }
        ui.same_line();
        let weather_items = ["Any weather", "Sunny", "Cloudy", "Rainy", "Snowy"];
        let mut wi = f.weather.clamp(0, 4) as usize;
        ui.set_next_item_width(w * 0.45);
        if ui.combo_simple_string("##rfweather", &mut wi, &weather_items) {
            f.weather = wi as i32;
            changed = true;
        }
        ui.dummy([0.0, 3.0]);
        // Open slots
        label_beside(ui, DIM, "Open slots, at least", 20.0);
        let mut open = f.min_open as f32;
        if pink_slider_f32(ui, "##rfopen", 0.0, 8.0, &mut open, w * 0.40) {
            f.min_open = open.round() as i32;
            changed = true;
        }
        ui.same_line();
        val(ui, TEXT, &format!("{}", f.min_open));
        ui.dummy([0.0, 3.0]);
        // "Require none" gates — unrestricted rooms are always preferred.
        let nr = f.no_rank_restrict;
        if toggle_row(ui, "##rfnorank", "No career rank requirement", nr, w) {
            f.no_rank_restrict = !nr;
            changed = true;
        }
        let nu = f.no_uma_restrict;
        if toggle_row(ui, "##rfnouma", "No Uma restrictions (bans)", nu, w) {
            f.no_uma_restrict = !nu;
            changed = true;
        }
        // Auto-open the found room's runner-entry screen (the game's join path)
        let aj = f.auto_join;
        if toggle_row(ui, "##rfautojoin", "Auto-open room when found", aj, w) {
            f.auto_join = !aj;
            changed = true;
        }
        // Preselect a saved team to auto-load into the entry when a room is found (set ahead of
        // time so you're not racing other players to fill the room).
        ui.dummy([0.0, 3.0]);
        let team_items = ["Don't preload", "Team 1", "Team 2", "Team 3", "Team 4", "Team 5"];
        let mut pi = f.preset_slot.clamp(0, 5) as usize;
        label_beside(ui, DIM, "Preload team", ui.frame_height());
        ui.set_next_item_width(w * 0.42);
        if ui.combo_simple_string("##rfpreset", &mut pi, &team_items) {
            f.preset_slot = pi as i32;
            changed = true;
        }
        ui.same_line();
        help_icon(ui, "When a matching room is found and Auto-open is on, Trackside jumps to the runner-entry screen and loads this saved My Runners team automatically. Pair with Auto-confirm to send the entry the instant the room opens. Requires you to have saved the team in-game.");
        if f.preset_slot > 0 && f.auto_join {
            let ac = f.auto_confirm;
            if toggle_row(ui, "##rfautoconfirm", "Auto-confirm entry (join instantly)", ac, w) {
                f.auto_confirm = !ac;
                changed = true;
            }
            // Repeat only makes sense once entries send themselves.
            if f.auto_confirm {
                let ar = f.auto_repeat;
                if toggle_row(ui, "##rfautorepeat", "Keep signing up until the limit", ar, w) {
                    f.auto_repeat = !ar;
                    changed = true;
                }
                ui.same_line();
                help_icon(ui, "After a successful sign-up, resumes hunting when the room list returns, and keeps going until you are signed up for the game's limit of 5 room races. The count is re-read from the game after every join, so joining or leaving rooms by hand is picked up automatically.");
            }
        }
        if changed {
            rf::set_filters(f);
        }
        ui.dummy([0.0, 6.0]);

        thread_local! {
            static ERR: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
        }
        if btn_primary(ui, "##rfstart", "Start hunting") {
            match rf::start() {
                Ok(_) => ERR.with(|e| e.borrow_mut().clear()),
                Err(e) => ERR.with(|x| *x.borrow_mut() = e),
            }
        }
        #[cfg(feature = "devtools")]
        {
            ui.same_line();
            if btn(ui, "##rfscan", "Scan (RE log)") {
                rf::request_scan();
            }
        }
        ERR.with(|e| {
            let s = e.borrow();
            if !s.is_empty() {
                ui.dummy([0.0, 4.0]);
                text_wrapped_colored(ui, WARN, &s);
            }
        });
    }

    // ── status line ── (wrapped: resolve errors run long). While hunting the card already says
    // all of this; the line is for FOUND / Stopped / errors.
    let st = rf::status();
    if !st.is_empty() && !(hunting && st.starts_with("Checking")) {
        ui.dummy([0.0, 6.0]);
        let col = if st.starts_with("FOUND") {
            GOOD
        } else if st.starts_with("Stopped:") || st.starts_with("Not found") {
            WARN
        } else {
            TEXT
        };
        text_wrapped_colored(ui, col, &st);
    }

    // ── last-seen rooms ──
    let rooms = rf::last_rooms();
    if !rooms.is_empty() {
        ui.dummy([0.0, 6.0]);
        text_wrapped_colored(ui, DIM, &format!("Rooms on last check ({}):", rooms.len()));
        ui.dummy([0.0, 2.0]);
        let clamp = |s: &str| -> String {
            if s.is_empty() {
                return "?".into();
            }
            let mut out: String = s.chars().take(16).collect();
            if s.chars().count() > 16 {
                out.push('\u{2026}');
            }
            out
        };
        const SHOW: usize = 8;
        for r in rooms.iter().take(SHOW) {
            let found = r.room_id == rf::found_room() && rf::found_room() != 0;
            let mut line = format!("\u{00b7} {}", clamp(&r.host));
            if r.track_id != 0 {
                line.push_str(&format!("  {}", rf::track_name(r.track_id)));
            }
            if r.distance > 0 {
                line.push_str(&format!(" {}m", r.distance));
            }
            if r.surface != 0 {
                line.push_str(&format!(" {}", rf::surface_name(r.surface)));
            }
            if let Some(n) = r.open_slots() {
                line.push_str(&format!("  ({n} open)"));
            }
            if r.rank_restricted == 1 {
                line.push_str("  [rank]");
            }
            if r.uma_restricted == 1 {
                line.push_str("  [bans]");
            }
            ui.text_colored(if found { GOOD } else { TEXT }, &line);
        }
        if rooms.len() > SHOW {
            ui.text_colored(DIM, &format!("\u{2026} and {} more", rooms.len() - SHOW));
        }
    }
}


/// Race grade → (label, badge colour). None for grades we don't badge (Maiden/Debut/etc.).
#[cfg(feature = "freecam")]
fn grade_label(g: i32) -> Option<(&'static str, [f32; 4])> {
    match g {
        100 => Some(("G1", [0.92, 0.28, 0.34, 1.0])), // red
        200 => Some(("G2", [0.66, 0.70, 0.82, 1.0])), // silver
        300 => Some(("G3", [0.80, 0.56, 0.32, 1.0])), // bronze
        400 => Some(("OP", [0.40, 0.62, 0.92, 1.0])), // blue (Open)
        _ => None,
    }
}
/// Draw a small rounded grade pill at the cursor (e.g. "G1") with white text.
#[cfg(feature = "freecam")]
fn grade_badge(ui: &Ui, label: &str, col: [f32; 4]) {
    let (pad, h) = (6.0, 18.0);
    let ts = ui.calc_text_size(label);
    let w = ts[0] + pad * 2.0;
    let p = ui.cursor_screen_pos();
    ui.dummy([w, h]);
    let dl = ui.get_window_draw_list();
    dl.add_rect(p, [p[0] + w, p[1] + h], col).filled(true).rounding(5.0).build();
    dl.add_text([p[0] + pad, p[1] + (h - ts[1]) * 0.5], [1.0, 1.0, 1.0, 1.0], label);
}

/// Texture for a skill's icon (skill_id → icon_id → texture), if extracted.
#[cfg(feature = "freecam")]
fn skill_icon_tex(skill_id: i32) -> Option<imgui::TextureId> {
    let icon_id = SKILL_ICON_MAP.with(|m| m.borrow().get(&skill_id).copied())?;
    SKILL_TEX.with(|m| m.borrow().get(&icon_id).copied())
}
/// Texture for an Uma's portrait (charaId → texture), if extracted.
#[cfg(feature = "freecam")]
fn uma_icon_tex(chara_id: i32) -> Option<imgui::TextureId> {
    UMA_TEX.with(|m| m.borrow().get(&chara_id).copied())
}

// ── Skill Optimizer window art lookups (fallback-friendly: None = draw a styled chip) ──
fn opt_skill_icon(skill_id: i32) -> Option<imgui::TextureId> {
    #[cfg(feature = "freecam")]
    {
        return skill_icon_tex(skill_id);
    }
    #[cfg(not(feature = "freecam"))]
    {
        let _ = skill_id;
        None
    }
}
fn opt_portrait(chara_id: i32) -> Option<imgui::TextureId> {
    // Prefer the 128px dumped portrait, fall back to the 64px race-HUD face.
    let big = CHARA_TEX.with(|m| m.borrow().get(&chara_id).copied());
    #[cfg(feature = "freecam")]
    {
        return big.or_else(|| uma_icon_tex(chara_id));
    }
    #[cfg(not(feature = "freecam"))]
    {
        big
    }
}
fn opt_rank_tex(rank_id: i32) -> Option<imgui::TextureId> {
    RANK_TEX.with(|m| m.borrow().get(&rank_id).copied())
}

/// Push the SemiBold face (18px title / 16px value). None if fonts failed to load.
pub(crate) fn opt_semibold(ui: &Ui, title: bool) -> Option<imgui::FontStackToken<'_>> {
    let f = if title { TITLE_FONT.with(|c| c.get()) } else { VALUE_FONT.with(|c| c.get()) };
    f.map(|f| ui.push_font(f))
}

/// Small rounded chip; the optimizer window's pill primitive. `border` = outlined pill.
pub(crate) fn opt_chip(ui: &Ui, label: &str, plate: [f32; 4], ink: [f32; 4], border: Option<[f32; 4]>) {
    let k = zk(ui);
    let (pad, h) = (8.0 * k, 20.0 * k);
    let ts = ui.calc_text_size(label);
    let p = ui.cursor_screen_pos();
    let w = ts[0] + pad * 2.0;
    ui.dummy([w, h]);
    let dl = ui.get_window_draw_list();
    dl.add_rect(p, [p[0] + w, p[1] + h], plate).filled(true).rounding(h * 0.5).build();
    if let Some(b) = border {
        dl.add_rect(p, [p[0] + w, p[1] + h], b).rounding(h * 0.5).thickness(1.2).build();
    }
    dl.add_text([p[0] + pad, p[1] + (h - ts[1]) * 0.5], ink, label);
}

/// Non-purchasable unique row (the game lists the unique first; we mirror it so the list
/// matches the shop 1:1 — no cost, no gain, just presence).
fn opt_unique_row(ui: &Ui, skill_id: i32, name: &str, w: f32, s: f32, vis: (f32, f32)) {
    let h = 50.0 * s;
    let p = ui.cursor_screen_pos();
    if p[1] + h < vis.0 || p[1] > vis.1 {
        ui.dummy([w, h + 9.0 * s]);
        return;
    }
    {
        let dl = ui.get_window_draw_list();
        dl.add_rect(p, [p[0] + w, p[1] + h], [0.75, 0.55, 0.95, 0.05]).filled(true).rounding(12.0).build();
        dl.add_rect(p, [p[0] + w, p[1] + h], [0.75, 0.55, 0.95, 0.35]).rounding(12.0).thickness(1.0).build();
        let plate = 38.0 * s;
        let pp = [p[0] + 9.0 * s, p[1] + (h - plate) * 0.5];
        dl.add_rect(pp, [pp[0] + plate, pp[1] + plate], [0.75, 0.55, 0.95, 0.10]).filled(true).rounding(9.0).build();
        let isz = plate - 8.0 * s;
        let ip = [pp[0] + 4.0 * s, pp[1] + 4.0 * s];
        if let Some(t) = opt_skill_icon(skill_id) {
            dl.add_image(t, ip, [ip[0] + isz, ip[1] + isz]).build();
        }
        let tx = pp[0] + plate + 11.0 * s;
        dl.add_text([tx, p[1] + (h - ui.text_line_height()) * 0.5], [0.82, 0.70, 0.95, 0.9], name);
    }
    // Right-aligned chip instead of cost/gain.
    let chip = "UNIQUE";
    {
        ui.set_window_font_scale(s * 0.72);
        let ts = ui.calc_text_size(chip);
        let (cp, ch) = (8.0 * s, 20.0 * s);
        let x = p[0] + w - ts[0] - cp * 2.0 - 10.0 * s;
        let y = p[1] + (h - ch) * 0.5;
        let dl = ui.get_window_draw_list();
        dl.add_rect([x, y], [x + ts[0] + cp * 2.0, y + ch], [0.75, 0.55, 0.95, 0.14]).filled(true).rounding(ch * 0.5).build();
        dl.add_text([x + cp, y + (ch - ts[1]) * 0.5], [0.82, 0.70, 0.95, 0.9], chip);
        ui.set_window_font_scale(s);
    }
    ui.dummy([w, h + 9.0 * s]);
}

/// One buy-list card row: icon on a rounded plate, semibold name, dim prerequisite line,
/// green gain + cost chip right-aligned on one row.
fn opt_skill_card(
    ui: &Ui,
    it: &crate::skill_advisor::PoolItem,
    w: f32,
    s: f32,
    selected: bool,
    must: bool,
    vis: (f32, f32),
) {
    // Unselected candidates render dimmed — the list mirrors the whole shop, and a skill the
    // optimizer passed on must read as "seen but not worth it", not vanish entirely.
    let dim_f = if selected { 1.0 } else { 0.42 };
    let dim = |c: [f32; 4]| [c[0], c[1], c[2], c[3] * dim_f];
    let has_sub = it.chain.len() > 1;
    let h = (if has_sub { 58.0 } else { 50.0 }) * s;
    let p = ui.cursor_screen_pos();
    // Off the visible band → advance layout only, issue no draw calls (see culling note).
    if p[1] + h < vis.0 || p[1] > vis.1 {
        ui.dummy([w, h + 9.0 * s]);
        return;
    }
    let gold = it.rarity >= 2;
    let acc = crate::theme::accent();
    // Rarity keeps its gold edge even though the window chrome is silk-themed. A must-buy takes
    // the accent instead: recolouring the border and the left wash marks the card using its OWN
    // geometry, so it follows the corner radius exactly — a separate stripe cannot, because imgui
    // clamps a rect's rounding to half its width and a thin bar ends up with the wrong arc.
    let edge = if must {
        dim([acc[0], acc[1], acc[2], 0.85])
    } else if gold {
        dim([0.85, 0.70, 0.38, 0.50])
    } else {
        dim([1.0, 1.0, 1.0, 0.09])
    };
    {
        let dl = ui.get_window_draw_list();
        dl.add_rect(p, [p[0] + w, p[1] + h], dim([1.0, 1.0, 1.0, 0.040])).filled(true).rounding(12.0).build();
        // Body wash: warm gold glow bleeding off the icon side for rares, a faint white
        // ramp for support skills (the mockup's cards are never flat). Solid rounded-left
        // cap + fade so the gradient starts flush at the edge (an inset leaves a bare strip).
        let (wl, wr) = if must {
            (dim([acc[0], acc[1], acc[2], 0.20]), dim([acc[0], acc[1], acc[2], 0.0]))
        } else if gold {
            (dim([0.90, 0.72, 0.35, 0.11]), dim([0.90, 0.72, 0.35, 0.0]))
        } else {
            (dim([1.0, 1.0, 1.0, 0.045]), dim([1.0, 1.0, 1.0, 0.0]))
        };
        dl.add_rect(p, [p[0] + 24.0, p[1] + h], wl)
            .filled(true)
            .rounding(12.0)
            .round_top_right(false)
            .round_bot_right(false)
            .build();
        // Start the gradient exactly where the cap ends. It used to begin 1px INSIDE the cap, and
        // both rects paint `wl` there — the doubled alpha drew a faint vertical line down every
        // card, 24px in. Abutting removes it without reopening the bare strip an inset caused.
        dl.add_rect_filled_multicolor([p[0] + 24.0, p[1]], [p[0] + w * 0.72, p[1] + h], wl, wr, wr, wl);
        dl.add_rect(p, [p[0] + w, p[1] + h], edge).rounding(12.0).thickness(1.0).build();
        // Icon plate: rounded square with its own soft fill + rarity ring.
        let plate = 38.0 * s;
        let pp = [p[0] + 9.0 * s, p[1] + (h - plate) * 0.5];
        let plate_bg = dim(if gold { [0.85, 0.70, 0.38, 0.13] } else { [1.0, 1.0, 1.0, 0.06] });
        let plate_ring = dim(if gold { [0.90, 0.75, 0.40, 0.75] } else { [1.0, 1.0, 1.0, 0.14] });
        dl.add_rect(pp, [pp[0] + plate, pp[1] + plate], plate_bg).filled(true).rounding(9.0).build();
        dl.add_rect(pp, [pp[0] + plate, pp[1] + plate], plate_ring).rounding(9.0).thickness(1.1).build();
        let isz = plate - 8.0 * s;
        let ip = [pp[0] + 4.0 * s, pp[1] + 4.0 * s];
        if let Some(t) = opt_skill_icon(it.skill_id) {
            dl.add_image(t, ip, [ip[0] + isz, ip[1] + isz]).col([1.0, 1.0, 1.0, dim_f]).build();
        } else {
            let c = dim(if gold { [0.90, 0.75, 0.40, 0.95] } else { [0.58, 0.66, 0.70, 0.95] });
            let init: String = it.name.chars().take(1).collect();
            let ts = ui.calc_text_size(&init);
            dl.add_text([ip[0] + (isz - ts[0]) * 0.5, ip[1] + (isz - ts[1]) * 0.5], c, &init);
        }
    }
    // Right-aligned value pair FIRST (so we know where the name may ellipsize): cost chip
    // right-most, gain to its left, one shared row.
    let cost = crate::skill_advisor::fmt_thousands(it.cost);
    let (chip_pad, chip_h) = (9.0 * s, 22.0 * s);
    let mut left_of_values = p[0] + w;
    {
        let _v = opt_semibold(ui, false);
        let gain = format!("+{}", crate::skill_advisor::fmt_thousands(it.grade));
        let gts = ui.calc_text_size(&gain);
        let cts = ui.calc_text_size(&cost);
        let chip_w = cts[0] + chip_pad * 2.0;
        let chip_p = [p[0] + w - chip_w - 10.0 * s, p[1] + (h - chip_h) * 0.5];
        let dl = ui.get_window_draw_list();
        dl.add_rect(chip_p, [chip_p[0] + chip_w, chip_p[1] + chip_h], dim([1.0, 1.0, 1.0, 0.06]))
            .filled(true)
            .rounding(7.0)
            .build();
        dl.add_text([chip_p[0] + chip_pad, chip_p[1] + (chip_h - cts[1]) * 0.5], dim(DIM), &cost);
        let gx = chip_p[0] - gts[0] - 12.0 * s;
        dl.add_text([gx, p[1] + (h - gts[1]) * 0.5], dim(GOOD), &gain);
        left_of_values = gx;
    }
    // Name (semibold) + prerequisite sub-line, clipped clear of the value pair.
    {
        let tx = p[0] + 9.0 * s + 38.0 * s + 11.0 * s;
        let max_w = (left_of_values - 10.0 * s - tx).max(40.0);
        let _v = opt_semibold(ui, false);
        let name_h = ui.text_line_height();
        let name_y = if has_sub { p[1] + 9.0 * s } else { p[1] + (h - name_h) * 0.5 };
        let dl = ui.get_window_draw_list();
        let mut name = it.name.clone();
        while ui.calc_text_size(&name)[0] > max_w && name.chars().count() > 4 {
            name = name.chars().take(name.chars().count() - 2).collect::<String>() + "\u{2026}";
        }
        dl.add_text([tx, name_y], dim(TEXT), &name);
        drop(_v);
        if has_sub {
            let via: Vec<&str> = it.chain[..it.chain.len() - 1].iter().map(|c| c.name.as_str()).collect();
            dl.add_text([tx, name_y + name_h + 3.0 * s], dim(DIM), &format!("+ {}", via.join(" + ")));
        }
    }
    ui.dummy([w, h + 9.0 * s]);
}

/// Icon-ripper control (About → Diagnostics): button + LIVE status line, so a press is
/// never silent (a bare Ctrl::Button gave no feedback and read as broken).
fn draw_icon_dump_panel(ui: &Ui) {
    #[cfg(feature = "banner")]
    {
        if btn_primary(ui, "##icodump", "Dump loaded icon textures") {
            crate::icon_dump::request_dump();
        }
        let st = crate::icon_dump::status();
        if !st.is_empty() {
            text_wrapped_colored(ui, GOOD, &st);
        }
        text_wrapped_colored(
            ui,
            DIM,
            "Rips rank/skill/chara art the game has loaded RIGHT NOW into trackside-icons/_dump \
             — press it on the screen that shows the art (career profile for the rank emblem).",
        );
    }
    #[cfg(not(feature = "banner"))]
    {
        let _ = ui;
    }
}

/// Veterans data.json export (UmaExtractor format): button + LIVE status line. The roster is
/// captured from the Veteran List response packet; the button writes it verbatim.
/// Career Log — enable toggle plus what's been captured so far.
fn reset_run_panel(ui: &Ui) {
    use std::sync::atomic::{AtomicU64, Ordering};
    /// When the confirm was armed (ms since process start). 0 = idle.
    static ARMED_AT: AtomicU64 = AtomicU64::new(0);
    const ARM_TIMEOUT_MS: u64 = 5_000;

    let now = crate::tools::now_ms();
    let armed_at = ARMED_AT.load(Ordering::Relaxed);
    let armed = armed_at != 0 && now.saturating_sub(armed_at) < ARM_TIMEOUT_MS;
    if armed_at != 0 && !armed {
        ARMED_AT.store(0, Ordering::Relaxed); // timed out - back to the safe label
    }

    if crate::reset_run::is_pending() {
        ui.text_colored(GOOD, "Resetting\u{2026}");
        // The flow has MANUAL hops (press Career, open the Friends slot) whose instructions arrive
        // via the status line - hiding it while pending would hide the very text that tells the
        // player what the driver is waiting for.
        let msg = crate::reset_run::last_status();
        if !msg.is_empty() {
            ui.text_colored(DIM, msg);
        }
        return;
    }

    if armed {
        if ui.button("Are you sure?") {
            ARMED_AT.store(0, Ordering::Relaxed);
            crate::reset_run::request();
        }
        ui.same_line();
        ui.text_colored(DIM, "click again to give up this career");
    } else if ui.button("Reset Run") {
        ARMED_AT.store(now, Ordering::Relaxed);
        crate::reset_run::clear_status();
    }

    // Report the outcome. Without this the button is indistinguishable from a no-op: every result
    // went to trackside-logs, which nobody reads mid-career.
    let msg = crate::reset_run::last_status();
    if !msg.is_empty() {
        let colour = if msg.starts_with("Confirm") { GOOD } else { DIM };
        ui.text_colored(colour, msg);
    }
}

/// Dev screen probe. Logs the live screen's classes and their clickable methods.
///
/// Gated on verbose logging: it is a dev tool, and its output only goes to the log that toggle
/// enables. Costly by nature - FindObjectsOfType walks every live object once per class name
/// tested - so it is on-demand only and must never be called per-frame.
#[cfg(not(feature = "devtools"))]
fn draw_screen_probe(_ui: &Ui) {}

/// DEV BUILD ONLY - see the `devtools` feature. Verbose logging is a second gate on top.
#[cfg(feature = "devtools")]
fn draw_screen_probe(ui: &Ui) {
    if !crate::diag::enabled() {
        return; // dev tool; verbose logging is the gate
    }
    if ui.button("Probe screen") {
        crate::reset_run::probe_screen();
    }
    ui.text_colored(DIM, "Logs the current screen's class and buttons to trackside-logs.");
}

fn career_log_panel(ui: &Ui) {
    let mut on = crate::settings::career_log();
    if ui.checkbox("Save my careers to disk", &mut on) {
        crate::settings::set_career_log(on);
    }
    if on {
        let (careers, turns) = crate::career_log::stats();
        let files = crate::career_log::files_on_disk();
        ui.text_colored(DIM, format!("{files} saved \u{2014} {careers} started this session, {turns} turns written"));
        match crate::career_log::latest() {
            Some(l) => ui.text_colored(GOOD, l),
            None => ui.text_colored(DIM, "Nothing captured yet \u{2014} start or continue a career."),
        }
    } else {
        ui.text_colored(DIM, "Off \u{2014} careers are not being saved.");
    }
    ui.text_colored(DIM, "Folder: trackside-careers (next to the game .exe)");
}

/// horseACT plugin card: whether it is running, what is installed, what is current upstream, and
/// the one button that installs or updates it. All network and disk work is on horseact's worker;
/// this only reads state and flips requests.
fn draw_horseact(ui: &Ui, w: f32) {
    use crate::horseact as ha;
    if !ha::checked() {
        ha::check_latest(); // lazy: one request per session, only once this tab is looked at
    }
    ui.dummy([0.0, 4.0]);
    let installed = ha::installed();
    let active = ha::active();
    let busy = ha::phase() != ha::PHASE_IDLE;
    let cur = ha::installed_tag();
    let latest = ha::latest_tag();
    let upd = ha::update_available();
    let msg = ha::message();
    {
        let w = ui.content_region_avail()[0].min(w);
        let pad = 12.0;
        let iw = w - pad * 2.0;
        let lh = ui.text_line_height();
        let h = pad + lh + 10.0 + ui.frame_height() + if msg.is_empty() { 0.0 } else { lh + 8.0 } + pad;
        let p = auto_card(ui, w, h, active);
        let x = p[0] + pad;
        let mut y = p[1] + pad;
        ui.set_cursor_screen_pos([x, y]);
        let ver = cur.clone().unwrap_or_else(|| "installed".into());
        // Kept short on purpose: the version chips share this line, and a long label ran under
        // them in the first capture.
        let (col, label) = if active {
            (GOOD, format!("horseACT {ver} \u{00b7} active"))
        } else if ha::pending_restart() {
            (WARN, "horseACT installed \u{00b7} restart to activate".to_string())
        } else if installed {
            (WARN, format!("horseACT {ver} \u{00b7} not running"))
        } else {
            (DIM, "horseACT not installed".to_string())
        };
        pulse_label(ui, "ha_dot", col, busy, if active { TEXT } else { col }, &label);
        ui.same_line();
        help_icon(
            ui,
            "horseACT by ayaliz, run as a plugin through Trackside's built-in host. It is downloaded \
             from its own GitHub releases, never bundled, so what you run is always the current \
             upstream format that Hakuraku expects. Races, Team Trials results and veterans.json \
             land in trackside-races\\Saved races. While it is active the built-in exporters below \
             stand down.",
        );
        let mut chips: Vec<String> = Vec::new();
        if let Some(l) = &latest {
            chips.push(if upd { format!("{l} available") } else { format!("latest {l}") });
        }
        if !chips.is_empty() {
            chip_row_right(ui, &chips, iw, y - 1.0);
        }
        y += lh + 10.0;
        ui.set_cursor_screen_pos([x, y]);
        let fh = ui.frame_height();
        if busy {
            let what = if ha::phase() == ha::PHASE_DOWNLOADING { "Downloading\u{2026}" } else { "Checking GitHub\u{2026}" };
            label_beside(ui, DIM, what, fh);
            ui.dummy([1.0, fh]);
        } else if !installed {
            if btn_primary_sized(ui, "##hainst", "Install horseACT", fh) {
                ha::install();
            }
            ui.same_line();
            hint_beside(ui, DIM, "from github.com/ayaliz/horseACT", fh);
        } else if upd {
            let l = latest.clone().unwrap_or_default();
            if btn_primary_sized(ui, "##haupd", &format!("Update to {l}"), fh) {
                ha::install();
            }
            ui.same_line();
            hint_beside(ui, DIM, "applies at the next launch", fh);
        } else if btn(ui, "##hachk", "Check for updates") {
            ha::recheck();
        }
        if !msg.is_empty() {
            y += fh + 8.0;
            ui.set_cursor_screen_pos([x, y]);
            let col = if msg.starts_with("Install failed") || msg.starts_with("Could not") { BAD } else { GOOD };
            ui.text_colored(col, &msg);
        }
        auto_card_end(ui, p, h);
    }
    if installed {
        draw_horseact_settings(ui, w);
    }
}

thread_local! {
    /// Edit buffers for horseACT's text settings, seeded from the config once. imgui edits in
    /// place across frames, so these cannot be rebuilt from the config every frame.
    static HA_BUF: std::cell::RefCell<Option<[String; 4]>> = const { std::cell::RefCell::new(None) };
}

/// horseACT's own config, edited here and written back to `hachimi/horseACTConfig.json`. horseACT
/// reads that file once at init, so everything in this block applies at the next launch.
fn draw_horseact_settings(ui: &Ui, w: f32) {
    use crate::horseact as ha;
    let mut c = ha::config();
    let mut changed = false;

    ui.dummy([0.0, 8.0]);
    {
        let _t = opt_semibold(ui, false);
        ui.text_colored(DIM, "HORSEACT SETTINGS");
    }
    ui.same_line_with_spacing(0.0, 8.0);
    ui.text_colored(DIM, "written to hachimi\\horseACTConfig.json");
    ui.dummy([0.0, 2.0]);
    rule(ui, w);
    ui.dummy([0.0, 4.0]);

    if toggle_row(ui, "##ha_career", "Save career races", c.save_career_races, w) {
        c.save_career_races = !c.save_career_races;
        changed = true;
    }
    ui.dummy([0.0, 6.0]);
    if toggle_row(ui, "##ha_tt", "Save Team Trials results", c.save_tt_races, w) {
        c.save_tt_races = !c.save_tt_races;
        changed = true;
    }
    ui.dummy([0.0, 8.0]);

    // Text fields commit when the field is left, not per keystroke: each commit is a file write.
    HA_BUF.with(|b| {
        let mut b = b.borrow_mut();
        let bufs = b.get_or_insert_with(|| {
            [c.output_path.clone(), c.server_url.clone(), c.api_key.clone(), c.field_blacklist.clone()]
        });
        let iw = w * 0.92;

        ui.text_colored(DIM, "Output folder");
        ui.same_line_with_spacing(0.0, 8.0);
        ui.text_colored(DIM, "(horseACT adds \\Saved races inside it)");
        // "Default" sits at the right end of the label line so the field below keeps its width.
        let bw = ui.calc_text_size("Default")[0] + 16.0;
        ui.same_line_with_pos(w - bw);
        if ui.small_button("Default##ha_outdef") {
            bufs[0] = ha::default_output_path();
            changed = true;
        }
        ui.set_next_item_width(iw);
        ui.input_text("##ha_out", &mut bufs[0]).hint("folder next to the game").build();
        if ui.is_item_deactivated_after_edit() {
            changed = true;
        }
        ui.dummy([0.0, 6.0]);

        ui.text_colored(DIM, "Upload server");
        ui.same_line_with_spacing(0.0, 8.0);
        ui.text_colored(DIM, "(optional - leave empty for local files only)");
        ui.set_next_item_width(iw);
        ui.input_text("##ha_srv", &mut bufs[1]).hint("https://").build();
        if ui.is_item_deactivated_after_edit() {
            changed = true;
        }
        ui.dummy([0.0, 6.0]);

        ui.text_colored(DIM, "API key");
        ui.set_next_item_width(iw);
        ui.input_text("##ha_key", &mut bufs[2]).hint("for the upload server").password(true).build();
        if ui.is_item_deactivated_after_edit() {
            changed = true;
        }
        ui.dummy([0.0, 6.0]);

        ui.text_colored(DIM, "Fields left out of every file");
        ui.same_line_with_spacing(0.0, 8.0);
        ui.text_colored(DIM, "(comma-separated)");
        ui.set_next_item_width(iw);
        ui.input_text("##ha_bl", &mut bufs[3]).hint("viewer_id, CreateTime, \u{2026}").build();
        if ui.is_item_deactivated_after_edit() {
            changed = true;
        }

        if changed {
            c.output_path = bufs[0].clone();
            c.server_url = bufs[1].clone();
            c.api_key = bufs[2].clone();
            c.field_blacklist = bufs[3].clone();
        }
    });

    if changed {
        ha::set_config(c);
    }
    ui.dummy([0.0, 6.0]);
    if ha::config_dirty() {
        status_dot(ui, WARN, "Changed - horseACT reads this at launch, so restart the game to apply");
    } else {
        ui.text_colored(DIM, "horseACT reads these once at launch; changes apply the next time the game starts.");
    }
}

fn draw_uma_extract(ui: &Ui) {
    let _wrap = ui.push_text_wrap_pos();
    // The export runs on a worker thread now (multi-MB write - never on the render thread), so the
    // button has to show that it is working; otherwise a slow disk looks like a dead button.
    ui.dummy([0.0, 6.0]);
    if crate::umas::exporting() {
        ui.text_colored(DIM, "Exporting\u{2026}");
    } else if btn_primary(ui, "##umaextract", "Export veterans (data.json)") {
        crate::umas::export_data_json();
    }
    let st = crate::umas::extract_status();
    if !st.is_empty() {
        text_wrapped_colored(ui, GOOD, &st);
    }
    text_wrapped_colored(
        ui,
        DIM,
        "UmaExtractor-format dump: open the game's Veteran List once (the roster is captured \
         automatically), then press — writes trackside_umas\\data.json.",
    );
}

/// Post-race summary window. Finish order down the left, stats across, skill triggers under any
/// runner you click. Floating, remembered position, no title bar, plated close.
fn draw_race_summary_window(ui: &Ui) {
    use crate::race_summary as rs;
    let Some(sum) = rs::current() else {
        rs::set_window_open(false);
        return;
    };
    let d = dpi(ui);
    let (bw, bh) = (760.0 * d, 520.0 * d);
    let [dw, dh] = ui.io().display_size;
    let (px, py, sw, sh) = crate::settings::win_rect("racesum")
        .map(|r| (r[0], r[1], r[2], r[3]))
        .unwrap_or((((dw - bw) * 0.5).max(10.0), ((dh - bh) * 0.5).max(20.0), bw, bh));
    let _style = panel_style(ui);
    let _widgets = opt_widget_style(ui);
    let _rounding = ui.push_style_var(StyleVar::WindowRounding(16.0));
    let _noborder = ui.push_style_color(StyleColor::Border, [0.0, 0.0, 0.0, 0.0]);
    ui.window("Trackside \u{00b7} Race summary")
        .position([px, py], Condition::FirstUseEver)
        .size([sw, sh], Condition::FirstUseEver)
        .title_bar(false)
        .scroll_bar(true)
        .resizable(true)
        .build(|| {
            persist_window(ui, "racesum");
            {
                let (gl, gr) = opt_grad_colors();
                opt_gradient_border(ui, ui.window_pos(), ui.window_size(), 16.0, [gl[0], gl[1], gl[2], 0.55], [gr[0], gr[1], gr[2], 0.55]);
            }
            let w = ui.window_size()[0];
            let s = (w / bw).clamp(0.75, 1.6);
            ui.set_window_font_scale(s);
            let pad = 18.0 * s;
            ui.set_cursor_pos([pad, pad]);
            let cw = (ui.content_region_avail()[0] - pad).max(300.0 * s);

            // ── header: brand line, race line, close ──
            {
                let p = ui.cursor_screen_pos();
                {
                    let dl = ui.get_window_draw_list();
                    ui.set_window_font_scale(s * 0.72);
                    dl.add_text([p[0], p[1] - 1.0 * s], crate::theme::accent(), "R A C E   S U M M A R Y");
                    ui.set_window_font_scale(s);
                }
                {
                    let _t = opt_semibold(ui, true);
                    let mut title = String::new();
                    if !sum.track.is_empty() {
                        title.push_str(&sum.track);
                        title.push(' ');
                    }
                    if sum.distance_m > 0 {
                        title.push_str(&format!("{}m", sum.distance_m));
                    }
                    if !sum.ground.is_empty() {
                        title.push_str(&format!(" {}", sum.ground));
                    }
                    if title.is_empty() {
                        title = "Race".into();
                    }
                    let dl = ui.get_window_draw_list();
                    dl.add_text([p[0], p[1] + 14.0 * s], TEXT, &title);
                }
                // chips: condition · weather · season · type
                {
                    let mut chips: Vec<String> = Vec::new();
                    for c in [&sum.condition, &sum.weather, &sum.season] {
                        if !c.is_empty() {
                            chips.push(c.clone());
                        }
                    }
                    match sum.race_type.as_str() {
                        "RoomMatch" => chips.push("Room Match".into()),
                        "Champions" | "ChampionsMeeting" => chips.push("Champions Meeting".into()),
                        "" => {}
                        other => chips.push(other.to_string()),
                    }
                    let xsz = 28.0 * s;
                    ui.set_cursor_screen_pos([p[0], p[1] + 14.0 * s]);
                    chip_row_right(ui, &chips, cw - xsz - 10.0 * s, p[1] + 14.0 * s);
                }
                let xsz = 28.0 * s;
                let xp = [p[0] + cw - xsz, p[1]];
                ui.set_cursor_screen_pos(xp);
                let clicked = ui.invisible_button("##rsum_x", [xsz, xsz]);
                let hov = ui.is_item_hovered();
                {
                    let dl = ui.get_window_draw_list();
                    let bg = if hov { [1.0, 1.0, 1.0, 0.13] } else { [1.0, 1.0, 1.0, 0.06] };
                    dl.add_rect(xp, [xp[0] + xsz, xp[1] + xsz], bg).filled(true).rounding(9.0).build();
                    let c = if hov { TEXT } else { DIM };
                    let (m, e2) = (xsz * 0.34, xsz * 0.66);
                    dl.add_line([xp[0] + m, xp[1] + m], [xp[0] + e2, xp[1] + e2], c).thickness(1.7).build();
                    dl.add_line([xp[0] + e2, xp[1] + m], [xp[0] + m, xp[1] + e2], c).thickness(1.7).build();
                }
                if clicked {
                    rs::set_window_open(false);
                }
                ui.set_cursor_screen_pos([p[0], p[1] + 46.0 * s]);
            }

            // ── column layout (fractions of the content width) ──
            let x0 = ui.cursor_screen_pos()[0];
            let col_place = x0;
            let col_name = x0 + 34.0 * s;
            // Stats get 40% of the width: five four-digit numbers need ~46 px each at 1x.
            let col_style = x0 + cw * 0.30;
            let col_time = x0 + cw * 0.385;
            let col_gap = x0 + cw * 0.475;
            let col_pop = x0 + cw * 0.545;
            let col_stats = x0 + cw * 0.585;
            let stat_w = (cw * 0.34) / 5.0;
            let col_skills = x0 + cw - 44.0 * s;
            let lh = ui.text_line_height();
            {
                let y = ui.cursor_screen_pos()[1];
                ui.set_window_font_scale(s * 0.78);
                // Scoped: `rule` below takes the window draw list itself, and imgui-rs allows
                // exactly one live handle - a second one panics the render thread.
                let dl = ui.get_window_draw_list();
                for (x, label) in [
                    (col_place, "#"),
                    (col_name, "RUNNER"),
                    (col_style, "STYLE"),
                    (col_time, "TIME"),
                    (col_gap, "GAP"),
                    (col_pop, "POP"),
                    (col_stats + stat_w - ui.calc_text_size("SPD")[0], "SPD"),
                    (col_stats + stat_w * 2.0 - ui.calc_text_size("STA")[0], "STA"),
                    (col_stats + stat_w * 3.0 - ui.calc_text_size("POW")[0], "POW"),
                    (col_stats + stat_w * 4.0 - ui.calc_text_size("GUT")[0], "GUT"),
                    (col_stats + stat_w * 5.0 - ui.calc_text_size("WIT")[0], "WIT"),
                    (col_skills, "SKILLS"),
                ] {
                    dl.add_text([x, y], DIM, label);
                }
                drop(dl);
                ui.set_window_font_scale(s);
                ui.dummy([cw, lh * 0.9]);
                rule(ui, cw);
                ui.dummy([0.0, 4.0 * s]);
            }

            // ── rows ──
            let row_h = 36.0 * s;
            RSUM_OPEN.with(|open| {
                let mut open = open.borrow_mut();
                // First time this race is shown: the player's runner starts expanded.
                if open.1 != sum.built_at_ms {
                    open.1 = sum.built_at_ms;
                    open.0.clear();
                    if let Some(p) = sum.player_index {
                        open.0.push(p);
                    }
                }
                for r in &sum.runners {
                    let top = ui.cursor_screen_pos();
                    let clicked = ui.invisible_button(&format!("##rsum_row{}", r.horse_index), [cw, row_h]);
                    let hov = ui.is_item_hovered();
                    let expanded = open.0.contains(&r.horse_index);
                    {
                        let dl = ui.get_window_draw_list();
                        let plate = if r.is_player {
                            crate::theme::accent_a(if hov { 0.20 } else { 0.13 })
                        } else if hov || expanded {
                            [1.0, 1.0, 1.0, 0.06]
                        } else {
                            [1.0, 1.0, 1.0, 0.025]
                        };
                        dl.add_rect(top, [top[0] + cw, top[1] + row_h], plate).filled(true).rounding(9.0 * s).build();
                        let ty = top[1] + (row_h - lh) * 0.5;
                        // place
                        {
                            let _t = opt_semibold(ui, false);
                            let col = match r.place {
                                1 => GOLD,
                                2 | 3 => TEXT,
                                _ => DIM,
                            };
                            dl.add_text([col_place + 6.0 * s, ty], col, &r.place.to_string());
                        }
                        // portrait + name (+ trainer)
                        let mut nx = col_name;
                        if let Some(tex) = opt_portrait(r.chara_id) {
                            let ps = row_h - 8.0 * s;
                            dl.add_image(tex, [nx, top[1] + 4.0 * s], [nx + ps, top[1] + 4.0 * s + ps]).build();
                            nx += ps + 8.0 * s;
                        }
                        {
                            let _t = opt_semibold(ui, false);
                            dl.add_text([nx, ty], if r.is_player { TEXT } else { [0.86, 0.86, 0.91, 1.0] }, &r.name);
                        }
                        if !r.trainer.is_empty() {
                            let nw = ui.calc_text_size(&r.name)[0];
                            ui.set_window_font_scale(s * 0.8);
                            dl.add_text([nx + nw + 6.0 * s, ty + 2.0 * s], DIM, &r.trainer);
                            ui.set_window_font_scale(s);
                        }
                        dl.add_text([col_style, ty], DIM, crate::race_summary::style_label(r.style));
                        dl.add_text([col_time, ty], TEXT, &crate::race_summary::fmt_time(r.finish_time));
                        if r.place > 1 {
                            dl.add_text([col_gap, ty], DIM, &format!("+{:.2}", r.gap_prev));
                        }
                        if r.popularity > 0 {
                            dl.add_text([col_pop, ty], DIM, &r.popularity.to_string());
                        }
                        for (k, v) in [r.speed, r.stamina, r.power, r.guts, r.wit].iter().enumerate() {
                            let col = if *v >= 1200 { GOOD } else if *v >= 800 { TEXT } else { DIM };
                            let txt = v.to_string();
                            let tw = ui.calc_text_size(&txt)[0];
                            dl.add_text([col_stats + stat_w * (k as f32 + 1.0) - tw, ty], col, &txt);
                        }
                        let n = r.skills.len();
                        let sx = col_skills;
                        if n > 0 {
                            dl.add_text([sx, ty], if expanded { crate::theme::accent() } else { TEXT }, &n.to_string());
                        } else {
                            dl.add_text([sx, ty], DIM, "0");
                        }
                        // expand caret
                        let cx = top[0] + cw - 14.0 * s;
                        let cy = top[1] + row_h * 0.5;
                        let c = if expanded { crate::theme::accent() } else { DIM };
                        if expanded {
                            dl.add_triangle([cx - 4.0 * s, cy - 2.0 * s], [cx + 4.0 * s, cy - 2.0 * s], [cx, cy + 3.0 * s], c).filled(true).build();
                        } else {
                            dl.add_triangle([cx - 2.0 * s, cy - 4.0 * s], [cx - 2.0 * s, cy + 4.0 * s], [cx + 3.0 * s, cy], c).filled(true).build();
                        }
                    }
                    if clicked {
                        if expanded {
                            open.0.retain(|v| *v != r.horse_index);
                        } else {
                            open.0.push(r.horse_index);
                        }
                    }
                    ui.set_cursor_screen_pos([top[0], top[1] + row_h + 4.0 * s]);

                    if expanded {
                        let ix = col_name;
                        if r.skills.is_empty() && r.hit_by.is_empty() {
                            ui.set_cursor_screen_pos([ix, ui.cursor_screen_pos()[1]]);
                            ui.text_colored(DIM, "No skills fired.");
                        }
                        for h in &r.skills {
                            let p = ui.cursor_screen_pos();
                            let ih = 20.0 * s;
                            let mut x = ix;
                            {
                                let dl = ui.get_window_draw_list();
                                if let Some(tex) = opt_skill_icon(h.skill_id) {
                                    dl.add_image(tex, [x, p[1]], [x + ih, p[1] + ih]).build();
                                }
                                x += ih + 8.0 * s;
                                dl.add_text([x, p[1] + (ih - lh) * 0.5], TEXT, &h.name);
                                x += ui.calc_text_size(&h.name)[0] + 10.0 * s;
                                let when = if h.distance > 0.0 {
                                    format!("{:.0}m \u{00b7} {:.1}s", h.distance, h.time)
                                } else {
                                    "at the start".to_string()
                                };
                                dl.add_text([x, p[1] + (ih - lh) * 0.5], DIM, &when);
                                x += ui.calc_text_size(&when)[0] + 10.0 * s;
                                if !h.targets.is_empty() {
                                    let names: Vec<String> = h
                                        .targets
                                        .iter()
                                        .filter_map(|t| sum.runners.iter().find(|q| q.horse_index == *t).map(|q| q.name.clone()))
                                        .collect();
                                    dl.add_text([x, p[1] + (ih - lh) * 0.5], WARN, &format!("\u{2192} {}", names.join(", ")));
                                }
                            }
                            ui.dummy([cw, ih + 3.0 * s]);
                        }
                        for (caster, h) in &r.hit_by {
                            let p = ui.cursor_screen_pos();
                            let who = sum.runners.iter().find(|q| q.horse_index == *caster).map(|q| q.name.clone()).unwrap_or_default();
                            let line = format!("hit by {who}'s {} \u{00b7} {:.0}m", h.name, h.distance);
                            let dl = ui.get_window_draw_list();
                            dl.add_text([ix, p[1]], WARN, &line);
                            ui.dummy([cw, lh + 3.0 * s]);
                        }
                        ui.dummy([0.0, 4.0 * s]);
                    }
                }
            });
            ui.dummy([0.0, 6.0 * s]);
            ui.set_window_font_scale(s * 0.8);
            ui.text_colored(DIM, "From the game's own race simulation. Click a runner for its skills.");
            ui.set_window_font_scale(s);
        });
}

thread_local! {
    /// Expanded runners in the summary window, keyed to the race they belong to.
    static RSUM_OPEN: std::cell::RefCell<(Vec<usize>, u64)> = const { std::cell::RefCell::new((Vec::new(), u64::MAX)) };
}

/// Menu control under Race Director > Race summary: the last race in one line, and a way back
/// into the window after closing it.
fn draw_race_summary_panel(ui: &Ui, _w: f32) {
    use crate::race_summary as rs;
    ui.dummy([0.0, 6.0]);
    match rs::current() {
        Some(sum) => {
            let winner = sum.runners.first().map(|r| r.name.clone()).unwrap_or_default();
            let you = sum.runners.iter().find(|r| r.is_player).map(|r| r.place).unwrap_or(0);
            let line = if you > 0 {
                format!("Last race: {} {}m \u{00b7} you placed {} \u{00b7} {} won", sum.track, sum.distance_m, you, winner)
            } else {
                format!("Last race: {} {}m \u{00b7} {} won", sum.track, sum.distance_m, winner)
            };
            status_dot(ui, GOOD, &line);
            ui.dummy([0.0, 4.0]);
            if !rs::window_open() && btn(ui, "##rsum_open", "Show last race") {
                rs::set_window_open(true);
            }
            if rs::pending() {
                ui.text_colored(DIM, "A summary is ready and will appear on the result panel.");
            }
        }
        None => status_dot(ui, DIM, "No race yet this session"),
    }
}
/// Silk-themed widget palette for the optimizer window. It draws BEFORE the menu's global
/// style push (it must render with the menu closed), so without this the combos, their
/// popups and the list scrollbar leak stock imgui grey into the clean UI.
fn opt_widget_style(ui: &Ui) -> impl Sized + '_ {
    (
        (
            ui.push_style_color(StyleColor::Text, TEXT),
            ui.push_style_color(StyleColor::TextDisabled, DIM),
            ui.push_style_color(StyleColor::FrameBg, FRAME_BG),
            ui.push_style_color(StyleColor::FrameBgHovered, FRAME_HI),
            ui.push_style_color(StyleColor::FrameBgActive, FRAME_HI),
            ui.push_style_color(StyleColor::Button, BTN_BG),
            ui.push_style_color(StyleColor::ButtonHovered, BTN_HI),
            ui.push_style_color(StyleColor::ButtonActive, amber_med()),
        ),
        (
            ui.push_style_color(StyleColor::Header, amber_soft()),
            ui.push_style_color(StyleColor::HeaderHovered, amber_med()),
            ui.push_style_color(StyleColor::HeaderActive, amber_med()),
            ui.push_style_color(StyleColor::PopupBg, [0.075, 0.086, 0.089, 0.99]),
            ui.push_style_color(StyleColor::ScrollbarBg, [0.0, 0.0, 0.0, 0.0]),
            ui.push_style_color(StyleColor::ScrollbarGrab, crate::theme::accent_a(0.35)),
            ui.push_style_color(StyleColor::ScrollbarGrabHovered, crate::theme::accent_a(0.55)),
            ui.push_style_color(StyleColor::ScrollbarGrabActive, crate::theme::accent_a(0.75)),
            ui.push_style_color(StyleColor::CheckMark, accent()),
        ),
        (
            ui.push_style_var(StyleVar::FrameRounding(8.0)),
            ui.push_style_var(StyleVar::PopupRounding(10.0)),
            ui.push_style_var(StyleVar::FramePadding([9.0, 5.0])),
            ui.push_style_var(StyleVar::ScrollbarRounding(6.0)),
        ),
    )
}

/// The optimizer's two-stop gradient. Left = silk accent; right = the silk secondary
/// LIFTED toward white — without the lift, same-hue themes (e.g. the house teals)
/// render gradients that read as flat fills.
fn opt_grad_colors() -> ([f32; 4], [f32; 4]) {
    let l = crate::theme::accent();
    let r = crate::theme::secondary();
    (l, [(r[0] + 0.24).min(1.0), (r[1] + 0.24).min(1.0), (r[2] + 0.24).min(1.0), 1.0])
}

/// Gradient border stroke: N clipped slices of a rounded-rect outline, each tinted by the
/// interpolated colour — imgui can't stroke gradients natively.
fn opt_gradient_border(ui: &Ui, p: [f32; 2], size: [f32; 2], rounding: f32, l: [f32; 4], r: [f32; 4]) {
    let dl = ui.get_window_draw_list();
    const N: usize = 24;
    let sw = size[0] / N as f32;
    for i in 0..N {
        let t = (i as f32 + 0.5) / N as f32;
        let c = [
            l[0] + (r[0] - l[0]) * t,
            l[1] + (r[1] - l[1]) * t,
            l[2] + (r[2] - l[2]) * t,
            l[3] + (r[3] - l[3]) * t,
        ];
        let x0 = p[0] + sw * i as f32;
        dl.with_clip_rect([x0, p[1]], [x0 + sw + 1.0, p[1] + size[1]], || {
            dl.add_rect(p, [p[0] + size[0], p[1] + size[1]], c).rounding(rounding).thickness(1.6).build();
        });
    }
}

/// Horizontal gradient bar/button fill with true rounded pill caps: gradient body inset by
/// the cap radius + solid end caps drawn as corner-rounded rects.
fn opt_gradient_pill(dl: &imgui::DrawListMut, p: [f32; 2], w: f32, h: f32, r: f32, l: [f32; 4], rt: [f32; 4]) {
    let r = r.min(w * 0.5);
    dl.add_rect(p, [p[0] + r * 2.0, p[1] + h], l)
        .filled(true)
        .rounding(r)
        .round_top_right(false)
        .round_bot_right(false)
        .build();
    dl.add_rect([p[0] + w - r * 2.0, p[1]], [p[0] + w, p[1] + h], rt)
        .filled(true)
        .rounding(r)
        .round_top_left(false)
        .round_bot_left(false)
        .build();
    if w > r * 4.0 {
        dl.add_rect_filled_multicolor([p[0] + r * 2.0 - 1.0, p[1]], [p[0] + w - r * 2.0 + 1.0, p[1] + h], l, rt, rt, l);
    }
}

/// The floating end-of-career Skill Optimizer window (mockup: docs-internal; manual open
/// from Gameplay → Skill advisor). Draws with the menu closed; input-blocked while hovered.
fn draw_skill_optimizer(ui: &Ui) {
    use crate::skill_advisor as adv;
    let d = dpi(ui);
    let (bw, bh) = (440.0 * d, 690.0 * d);
    let [dw, dh] = ui.io().display_size;
    let (px, py, sw, sh) = crate::settings::win_rect("skopt")
        .map(|r| (r[0], r[1], r[2], r[3]))
        .unwrap_or(((dw - bw) * 0.5, ((dh - bh) * 0.5).max(20.0), bw, bh));
    let _style = panel_style(ui);
    let _widgets = opt_widget_style(ui);
    let _rounding = ui.push_style_var(StyleVar::WindowRounding(16.0));
    // The stock 1px border is replaced by our sliced gradient stroke (drawn in the closure).
    let _noborder = ui.push_style_color(StyleColor::Border, [0.0, 0.0, 0.0, 0.0]);
    ui.window("Trackside \u{00b7} Skill Optimizer")
        .position([px, py], Condition::FirstUseEver)
        .size([sw, sh], Condition::FirstUseEver)
        .title_bar(false)
        .scroll_bar(false)
        .resizable(true)
        .build(|| {
            persist_window(ui, "skopt");
            // Full-window gradient border, silk accent → lifted secondary.
            {
                let (gl, gr) = opt_grad_colors();
                let bl = [gl[0], gl[1], gl[2], 0.55];
                let br = [gr[0], gr[1], gr[2], 0.55];
                opt_gradient_border(ui, ui.window_pos(), ui.window_size(), 16.0, bl, br);
            }
            let w = ui.window_size()[0];
            let s = (w / bw).clamp(0.75, 2.2);
            ui.set_window_font_scale(s);
            let pad = 18.0 * s;
            let cw = w - pad * 2.0;
            ui.set_cursor_pos([pad, pad]);

            // ── Header: portrait · brand + title + caption · plated close ──
            {
                let p = ui.cursor_screen_pos();
                let psz = 50.0 * s;
                {
                    let dl = ui.get_window_draw_list();
                    if let Some(t) = opt_portrait(adv::chara_id()) {
                        dl.add_image_rounded(t, p, [p[0] + psz, p[1] + psz], psz * 0.5).build();
                    } else {
                        dl.add_circle([p[0] + psz * 0.5, p[1] + psz * 0.5], psz * 0.5 - 1.0, crate::theme::accent_a(0.16))
                            .filled(true)
                            .build();
                    }
                    dl.add_circle([p[0] + psz * 0.5, p[1] + psz * 0.5], psz * 0.5, crate::theme::accent_a(0.8))
                        .thickness(1.6)
                        .build();
                }
                // Brand / title / caption column.
                let tx = p[0] + psz + 13.0 * s;
                {
                    let dl = ui.get_window_draw_list();
                    ui.set_window_font_scale(s * 0.78);
                    dl.add_text([tx, p[1] - 1.0 * s], crate::theme::accent(), "T R A C K S I D E");
                    ui.set_window_font_scale(s);
                }
                {
                    let _t = opt_semibold(ui, true);
                    let dl = ui.get_window_draw_list();
                    dl.add_text([tx, p[1] + 13.0 * s], TEXT, "Skill optimizer");
                }
                {
                    // Chara name when known (matches Heaven's header), else the context caption.
                    let name = adv::chara_display_name();
                    let dl = ui.get_window_draw_list();
                    ui.set_window_font_scale(s * 0.78);
                    if name.is_empty() {
                        dl.add_text([tx, p[1] + 36.0 * s], DIM, "C A R E E R   F I N I S H");
                    } else {
                        dl.add_text([tx, p[1] + 35.0 * s], [0.72, 0.78, 0.80, 1.0], &name);
                    }
                    ui.set_window_font_scale(s);
                }
                // Close: rounded-square plate with the ✕ drawn in.
                let xsz = 30.0 * s;
                let xp = [p[0] + cw - xsz, p[1] + 2.0 * s];
                ui.set_cursor_screen_pos(xp);
                let clicked = ui.invisible_button("##skopt_x", [xsz, xsz]);
                let hov = ui.is_item_hovered();
                {
                    let dl = ui.get_window_draw_list();
                    let bg = if hov { [1.0, 1.0, 1.0, 0.13] } else { [1.0, 1.0, 1.0, 0.06] };
                    dl.add_rect(xp, [xp[0] + xsz, xp[1] + xsz], bg).filled(true).rounding(9.0).build();
                    let c = if hov { TEXT } else { DIM };
                    let (m, e) = (xsz * 0.34, xsz * 0.66);
                    dl.add_line([xp[0] + m, xp[1] + m], [xp[0] + e, xp[1] + e], c).thickness(1.7).build();
                    dl.add_line([xp[0] + e, xp[1] + m], [xp[0] + m, xp[1] + e], c).thickness(1.7).build();
                }
                if clicked {
                    adv::set_window_open(false);
                }
                ui.set_cursor_screen_pos([p[0], p[1] + psz + 14.0 * s]);
            }

            let Some(res) = adv::last_result() else {
                ui.text_colored(WARN, "No recommendation yet.");
                ui.text_colored(DIM, "Gameplay tab \u{2192} Skill advisor \u{2192} Recommend.");
                return;
            };

            // Live current rating: the game's real-time value while the player clicks + / −
            // on the skill screen (falls back to the recommendation's baseline off-screen).
            // res.projected = current + everything the optimizer would still buy on top.
            let live_current = crate::skill_buyer::live_current_rating().unwrap_or(res.current.total);
            let target_rating = live_current.max(res.current.total).min(res.projected.total);
            // Eased displays (smooth on any change — manual pick, recompute, or Apply sweep).
            let anim_rating = anim_step("skopt_rating", target_rating as f32, 9.0);
            let remaining_gain = (res.projected.total - target_rating).max(0);

            // ── Hero card: CURRENT RATING + animated rank-progress bar ──
            {
                let p = ui.cursor_screen_pos();
                let hh = 130.0 * s;
                {
                    let dl = ui.get_window_draw_list();
                    dl.add_rect(p, [p[0] + cw, p[1] + hh], [1.0, 1.0, 1.0, 0.045]).filled(true).rounding(14.0).build();
                    let wl = crate::theme::accent_a(0.10);
                    let wr = crate::theme::accent_a(0.02);
                    dl.add_rect(p, [p[0] + 28.0, p[1] + hh], wl).filled(true).rounding(14.0).round_top_right(false).round_bot_right(false).build();
                    // Abut the cap, don't overlap it — same doubled-alpha seam as the skill cards.
                    dl.add_rect_filled_multicolor([p[0] + 28.0, p[1]], [p[0] + cw - 14.0, p[1] + hh], wl, wr, wr, wl);
                    dl.add_rect(p, [p[0] + cw, p[1] + hh], crate::theme::accent_a(0.30)).rounding(14.0).thickness(1.2).build();
                }
                let pad = 16.0 * s;
                // Label + big live rating.
                {
                    let dl = ui.get_window_draw_list();
                    ui.set_window_font_scale(s * 0.74);
                    dl.add_text([p[0] + pad, p[1] + 13.0 * s], DIM, "C U R R E N T   R A T I N G");
                    ui.set_window_font_scale(s);
                }
                {
                    let _t = opt_semibold(ui, true);
                    ui.set_window_font_scale(s * 2.1);
                    let big = adv::fmt_thousands(anim_rating.round() as i32);
                    let dl = ui.get_window_draw_list();
                    dl.add_text([p[0] + pad - 1.0 * s, p[1] + 26.0 * s], [0.97, 0.97, 0.99, 1.0], &big);
                    ui.set_window_font_scale(s);
                }
                // Remaining-gain pill, top-right.
                if remaining_gain > 0 {
                    let _v = opt_semibold(ui, false);
                    let gain = format!("+{}", adv::fmt_thousands(remaining_gain));
                    let gts = ui.calc_text_size(&gain);
                    let (gp, gh) = (9.0 * s, 22.0 * s);
                    let gx = p[0] + cw - gts[0] - gp * 2.0 - pad;
                    let gy = p[1] + 20.0 * s;
                    let dl = ui.get_window_draw_list();
                    dl.add_rect([gx, gy], [gx + gts[0] + gp * 2.0, gy + gh], [0.22, 0.48, 0.34, 0.30]).filled(true).rounding(gh * 0.5).build();
                    dl.add_rect([gx, gy], [gx + gts[0] + gp * 2.0, gy + gh], [0.45, 0.85, 0.62, 0.70]).rounding(gh * 0.5).thickness(1.1).build();
                    dl.add_text([gx + gp, gy + (gh - gts[1]) * 0.5], [0.62, 0.95, 0.75, 1.0], &gain);
                }
                // ── Animated rank-progress bar: [cur emblem] ==== +N ==== [next emblem] ──
                {
                    let esz = 40.0 * s;
                    let by = p[1] + hh - esz - 14.0 * s;
                    let cur_id = adv::rank_id_for(anim_rating.round() as i32);
                    let (rmin, rmax) = adv::rank_bounds(anim_rating.round() as i32);
                    let (next_id, next_at) = adv::next_rank(anim_rating.round() as i32).unwrap_or((cur_id, rmax));
                    // Emblem drawer: dumped art, else silk roundel with the rank letters.
                    let draw_emblem = |ui: &Ui, id: i32, ex: f32| {
                        let ep = [ex, by];
                        if let Some(t) = opt_rank_tex(id) {
                            ui.get_window_draw_list().add_image(t, ep, [ep[0] + esz, ep[1] + esz]).build();
                        } else {
                            let cx = [ep[0] + esz * 0.5, ep[1] + esz * 0.5];
                            {
                                let dl = ui.get_window_draw_list();
                                dl.add_circle(cx, esz * 0.5, crate::theme::accent_a(0.16)).filled(true).build();
                                dl.add_circle(cx, esz * 0.5, crate::theme::accent()).thickness(1.8).build();
                            }
                            let _t = opt_semibold(ui, true);
                            ui.set_window_font_scale(s * 0.8);
                            let lbl = adv::rank_label(id);
                            let ts = ui.calc_text_size(&lbl);
                            ui.get_window_draw_list().add_text([cx[0] - ts[0] * 0.5, cx[1] - ts[1] * 0.5], crate::theme::accent_hi(), &lbl);
                            ui.set_window_font_scale(s);
                        }
                    };
                    draw_emblem(ui, cur_id, p[0] + pad);
                    draw_emblem(ui, next_id, p[0] + cw - pad - esz);
                    // Track + animated flowing gradient fill between the emblems.
                    let tx0 = p[0] + pad + esz + 10.0 * s;
                    let tx1 = p[0] + cw - pad - esz - 10.0 * s;
                    let tw = (tx1 - tx0).max(1.0);
                    let bh3 = 12.0 * s;
                    let bcy = by + esz * 0.5;
                    let span = (next_at - rmin).max(1) as f32;
                    let frac = ((anim_rating - rmin as f32) / span).clamp(0.0, 1.0);
                    let flow = anim_get("skopt_flow_phase"); // free-running, advanced after the card
                    {
                        let dl = ui.get_window_draw_list();
                        dl.add_rect([tx0, bcy - bh3 * 0.5], [tx0 + tw, bcy + bh3 * 0.5], [1.0, 1.0, 1.0, 0.07]).filled(true).rounding(bh3 * 0.5).build();
                        if frac > 0.005 {
                            let fw = (tw * frac).max(bh3);
                            // Flowing gradient: phase-shift the two stops so the fill "streams".
                            let (gl, gr) = opt_grad_colors();
                            let t = (flow * std::f32::consts::TAU).sin() * 0.5 + 0.5;
                            let mix = |a: [f32; 4], b: [f32; 4], k: f32| [a[0]+(b[0]-a[0])*k, a[1]+(b[1]-a[1])*k, a[2]+(b[2]-a[2])*k, 1.0];
                            opt_gradient_pill(&dl, [tx0, bcy - bh3 * 0.5], fw, bh3, bh3 * 0.5, mix(gl, gr, t * 0.4), mix(gr, gl, t * 0.4));
                            let hi = crate::theme::accent_hi();
                            dl.add_circle([tx0 + fw - bh3 * 0.5, bcy], bh3 * 0.42, [1.0, 1.0, 1.0, 0.9]).filled(true).build();
                            let _ = hi;
                        }
                    }
                    // Distance readout centered on the track (icon-only design: number, not "to UG").
                    {
                        let _v = opt_semibold(ui, false);
                        let dist = next_at - anim_rating.round() as i32;
                        let txt = if dist > 0 { format!("+{}", adv::fmt_thousands(dist)) } else { "MAXED".into() };
                        ui.set_window_font_scale(s * 0.82);
                        let ts = ui.calc_text_size(&txt);
                        let dl = ui.get_window_draw_list();
                        dl.add_text([tx0 + (tw - ts[0]) * 0.5, bcy - bh3 * 0.5 - ts[1] - 3.0 * s], [0.90, 0.92, 0.95, 1.0], &txt);
                        ui.set_window_font_scale(s);
                    }
                }
                ui.dummy([cw, hh + 14.0 * s]);
            }
            // Keep the flow phase advancing every frame (anim_step above reads, this drives it).
            advance_flow_phase("skopt_flow_phase");

            // ── SP spent bar (animated) ──
            {
                let p = ui.cursor_screen_pos();
                ui.text_colored(DIM, "Skill points spent");
                let live_spent = crate::skill_buyer::live_spent().unwrap_or(res.spent);
                let anim_spent = anim_step("skopt_spent", live_spent as f32, 9.0);
                {
                    let _v = opt_semibold(ui, false);
                    let spent = adv::fmt_thousands(anim_spent.round() as i32);
                    let total = format!(" / {}", adv::fmt_thousands(res.budget));
                    let sts = ui.calc_text_size(&spent);
                    let tts = ui.calc_text_size(&total);
                    let dl = ui.get_window_draw_list();
                    dl.add_text([p[0] + cw - tts[0] - sts[0], p[1]], TEXT, &spent);
                    dl.add_text([p[0] + cw - tts[0], p[1]], DIM, &total);
                }
                let by = p[1] + ui.text_line_height() + 8.0 * s;
                let bh2 = 8.0 * s;
                {
                    let dl = ui.get_window_draw_list();
                    dl.add_rect([p[0], by], [p[0] + cw, by + bh2], [1.0, 1.0, 1.0, 0.07]).filled(true).rounding(bh2 * 0.5).build();
                    let frac = if res.budget > 0 { (anim_spent / res.budget as f32).clamp(0.0, 1.0) } else { 0.0 };
                    if frac > 0.02 {
                        let fw = (cw * frac).max(bh2 * 2.0);
                        let (gl, gr) = opt_grad_colors();
                        opt_gradient_pill(&dl, [p[0], by], fw, bh2, bh2 * 0.5, gl, gr);
                        let hi = crate::theme::accent_hi();
                        dl.add_circle([p[0] + fw - bh2 * 0.5, by + bh2 * 0.5], bh2 * 0.75, [hi[0], hi[1], hi[2], 0.45]).filled(true).build();
                        dl.add_circle([p[0] + fw - bh2 * 0.5, by + bh2 * 0.5], bh2 * 0.38, [1.0, 1.0, 1.0, 0.9]).filled(true).build();
                    }
                }
                ui.set_cursor_screen_pos([p[0], by + bh2 + 16.0 * s]);
            }

            // ── Filters: change anything → auto-recompute (shared row with the panel),
            // plus an explicit Recalculate for trust + manual reruns. ──
            {
                crate::skill_advisor::draw_filter_row(ui, cw * 0.76);
                ui.same_line_with_spacing(0.0, 8.0 * s);
                if crate::skill_advisor::is_recommend_busy() {
                    ui.text_colored(crate::theme::accent(), "computing\u{2026}");
                } else if btn_primary_sized(ui, "##skrecalc", "Recalc", ui.frame_height()) {
                    crate::skill_advisor::request_recommend();
                }
                ui.dummy([0.0, 6.0 * s]);
                // Must-buy picker — collapsed by default, set up ahead of a run.
                crate::skill_advisor::draw_must_buy_section(ui, cw);
                ui.dummy([0.0, 6.0 * s]);
            }

            // ── Sectioned buy list (scrollable) ──
            // Footer grows while the first-run Scan affordance + status text are showing.
            let footer_h = if crate::skill_buyer::driver_ready() { 78.0 * s } else { 128.0 * s };
            let list_h = (ui.window_size()[1] - ui.cursor_pos()[1] - footer_h).max(60.0);
            let section_header = |title: &str, col: [f32; 4], note: &str| {
                {
                    let _t = opt_semibold(ui, false);
                    ui.set_window_font_scale(s * 0.86);
                    ui.text_colored(col, title);
                }
                if !note.is_empty() {
                    ui.same_line();
                    ui.set_window_font_scale(s * 0.80);
                    ui.text_colored(DIM, note);
                }
                ui.set_window_font_scale(s);
                ui.dummy([0.0, 4.0 * s]);
            };
            // One flat list in the game's own learn-screen order (disp_order sort applied in
            // recommend()) — no gold/support framing; rarity still shows through card styling.
            ui.child_window("##skoptlist").size([cw, list_h]).build(|| {
                ui.set_window_font_scale(s);
                let lw = ui.content_region_avail()[0] - 4.0;
                // Full shop mirror: every candidate in the game's own order — buys full-colour,
                // skips dimmed, uniques as non-purchasable rows (nothing ever looks "missing").
                let mut rows: Vec<(&crate::skill_advisor::PoolItem, bool)> = res
                    .selected
                    .iter()
                    .map(|it| (it, true))
                    .chain(res.skipped.iter().map(|it| (it, false)))
                    .collect();
                rows.sort_by_key(|(it, _)| (crate::skill_advisor::skill_disp_order(it.skill_id), it.skill_id));
                let uniques = adv::offered_uniques();
                if rows.is_empty() && uniques.is_empty() {
                    ui.text_colored(WARN, "No purchasable skills for these filters.");
                } else {
                    let note = format!(
                        "\u{00b7}  {} BUYS OF {}  \u{00b7}  SHOP ORDER",
                        res.selected.len(),
                        res.pool_size
                    );
                    section_header("S K I L L S", crate::theme::accent(), &note);
                    // Legend so the dimming reads as intentional, not broken.
                    ui.set_window_font_scale(s * 0.78);
                    ui.text_colored(
                        DIM,
                        "Bright = recommended buy \u{00b7} Dim = considered, skipped \u{00b7} Accent outline = must-buy",
                    );
                    ui.set_window_font_scale(s);
                    ui.dummy([0.0, 4.0 * s]);
                    // Scroll culling: only draw rows inside the child's visible band. Custom
                    // draw-list calls aren't clipped by imgui, so a 60-row list would push the
                    // whole shop into one draw list every frame — heavy enough to crash the
                    // game's render on scroll. Off-screen rows advance layout via a bare dummy.
                    let vis_top = ui.window_pos()[1];
                    let vis_bot = vis_top + ui.window_size()[1];
                    for (sid, name) in &uniques {
                        opt_unique_row(ui, *sid, name, lw, s, (vis_top, vis_bot));
                    }
                    for (it, sel) in &rows {
                        let must = *sel && res.must_buy.contains(&it.skill_id);
                        opt_skill_card(ui, it, lw, s, *sel, must, (vis_top, vis_bot));
                    }
                }
            });

            // ── Footer: APPLY OPTIMAL + decide hint + automation status ──
            {
                ui.dummy([0.0, 6.0 * s]);
                let p = ui.cursor_screen_pos();
                let btn_w = cw * 0.62;
                let btn_h = 48.0 * s;
                let clicked = {
                    ui.set_cursor_screen_pos(p);
                    ui.invisible_button("##skapply", [btn_w, btn_h])
                };
                let hov = ui.is_item_hovered();
                {
                    let dl = ui.get_window_draw_list();
                    let (l, r) = opt_grad_colors();
                    let boost = if hov { 0.10 } else { 0.0 };
                    let li = [(l[0] + boost).min(1.0), (l[1] + boost).min(1.0), (l[2] + boost).min(1.0), 1.0];
                    let ri = [(r[0] + boost).min(1.0), (r[1] + boost).min(1.0), (r[2] + boost).min(1.0), 1.0];
                    opt_gradient_pill(&dl, p, btn_w, btn_h, 14.0 * s, li, ri);
                    // Vertical sheen: lighter top half fading out — reads as a lit pill, not a flat bar.
                    let rr = 14.0 * s;
                    dl.add_rect_filled_multicolor(
                        [p[0] + rr, p[1] + 1.0],
                        [p[0] + btn_w - rr, p[1] + btn_h * 0.48],
                        [1.0, 1.0, 1.0, 0.20],
                        [1.0, 1.0, 1.0, 0.20],
                        [1.0, 1.0, 1.0, 0.0],
                        [1.0, 1.0, 1.0, 0.0],
                    );
                    dl.add_rect(p, [p[0] + btn_w, p[1] + btn_h], [1.0, 1.0, 1.0, 0.22])
                        .rounding(14.0 * s)
                        .thickness(1.0)
                        .build();
                }
                {
                    let _t = opt_semibold(ui, true);
                    let label = "A P P L Y   O P T I M A L";
                    let ts = ui.calc_text_size(label);
                    let dl = ui.get_window_draw_list();
                    dl.add_text(
                        [p[0] + (btn_w - ts[0]) * 0.5, p[1] + (btn_h - ts[1]) * 0.5],
                        crate::theme::on_accent(),
                        label,
                    );
                }
                if clicked {
                    // Purchase order, not display order: must-buys are clicked first so a run
                    // that stops early still secures them. See RecommendResult::apply_ids.
                    crate::skill_buyer::request_apply(res.apply_ids());
                }
                // Right block: "then press Decide" (Decide emphasized) over the in-game chip.
                {
                    let rx = p[0] + btn_w + 14.0 * s;
                    let t1 = "then press ";
                    let t1s = {
                        // Scoped: only one DrawListMut may live at a time (opt_chip grabs its own).
                        let dl = ui.get_window_draw_list();
                        ui.set_window_font_scale(s * 0.88);
                        let t1s = ui.calc_text_size(t1);
                        dl.add_text([rx, p[1] + 4.0 * s], DIM, t1);
                        ui.set_window_font_scale(s);
                        t1s
                    };
                    {
                        let _v = opt_semibold(ui, false);
                        let dl = ui.get_window_draw_list();
                        dl.add_text([rx + t1s[0], p[1] + 2.0 * s], TEXT, "Decide");
                    }
                    ui.set_cursor_screen_pos([rx, p[1] + 24.0 * s]);
                    opt_chip(ui, "in-game", crate::theme::accent_a(0.14), crate::theme::accent_hi(), None);
                }
                ui.set_cursor_screen_pos([p[0], p[1] + btn_h + 8.0 * s]);
                // DEV ONLY: input-capture readout. `should_block_messages` ORs mouse and keyboard
                // capture into ONE flag, and hudhook's WndProc then swallows EVERY message — so a
                // text field holding focus makes the game deaf to mouse clicks while the overlay
                // stays fully responsive. This says which of the two is actually held.
                #[cfg(feature = "devtools")]
                {
                    let io = ui.io();
                    let (m, k) = (io.want_capture_mouse, io.want_capture_keyboard);
                    let blocked = m || k;
                    ui.set_window_font_scale(s * 0.80);
                    ui.text_colored(
                        if blocked { WARN } else { DIM },
                        format!(
                            "capture: mouse={} kbd={} anyactive={} search={} -> game input {}",
                            if m { "Y" } else { "n" },
                            if k { "Y" } else { "n" },
                            if ui.is_any_item_active() { "Y" } else { "n" },
                            if crate::skill_advisor::search_active() { "Y" } else { "n" },
                            if blocked { "BLOCKED" } else { "passes" },
                        ),
                    );
                    ui.set_window_font_scale(s);
                }
                // Automation status / first-run scan affordance.
                let st = crate::skill_buyer::status();
                if !st.is_empty() {
                    ui.set_window_font_scale(s * 0.85);
                    text_wrapped_colored(ui, WARN, &st);
                    ui.set_window_font_scale(s);
                }
                if !crate::skill_buyer::driver_ready() {
                    if btn_primary(ui, "##skscan", "Scan learn screen") {
                        crate::skill_buyer::request_scan();
                    }
                }
                // Icon ripper: pull whatever icon art the game currently has loaded (rank
                // emblem on the career screen, skill icons on the learn screen, ...).
                #[cfg(feature = "banner")]
                {
                    ui.same_line_with_spacing(0.0, 8.0 * s);
                    if btn_primary(ui, "##skdump", "Dump icons") {
                        crate::icon_dump::request_dump();
                    }
                    let ds = crate::icon_dump::status();
                    if !ds.is_empty() {
                        ui.set_window_font_scale(s * 0.85);
                        text_wrapped_colored(ui, DIM, &ds);
                        ui.set_window_font_scale(s);
                    }
                }
            }
        });
}

/// Short broadcast label for a `DefeatType` (why the Uma can't win). None = no reason yet / win.
#[cfg(feature = "freecam")]
fn defeat_label(d: i32) -> Option<&'static str> {
    match d {
        2 => Some("LOSING"),
        3 => Some("STYLE CONGESTION"),
        4 => Some("KAKARI"),
        5 => Some("GUTS GIVING OUT"),
        6 => Some("OUT OF STAMINA"),
        7 | 8 => Some("SPURT FAILED"),
        9 => Some("SKILL-STARVED"),
        10 => Some("BOXED IN"),
        11 => Some("OUTPACED"),
        12 => Some("WRONG DISTANCE"),
        13 => Some("WRONG SURFACE"),
        14 => Some("LOW MOTIVATION"),
        _ => None, // 0 Null, 1 Win
    }
}

/// Short label for a `PositionKeepMode` (1 SpeedUp .. 4 PaseDown). None = not keeping position.
#[cfg(feature = "freecam")]
fn keep_label(m: i32) -> Option<&'static str> {
    match m {
        1 => Some("SPEED-UP"),
        2 => Some("OVERTAKE"),
        3 => Some("PACE-UP"),
        4 => Some("PACE-DOWN"),
        _ => None,
    }
}

/// Colour for a skill effect category (SkillCategory: 0 Speed, 1 Heal, 2 Accel; debuff = red).
#[cfg(feature = "freecam")]
fn skill_cat_color(category: i32, debuff: bool) -> [f32; 4] {
    if debuff {
        BAD
    } else {
        match category {
            1 => GOOD,  // Heal
            2 => WARN,  // Accel
            _ => BLUE,  // Speed / other
        }
    }
}

/// Running-style accent colour for the timing-tower chip (1 Nige .. 4 Oikomi).
#[cfg(feature = "freecam")]
fn style_color(style: i32) -> [f32; 4] {
    match style {
        1 => [0.886, 0.294, 0.290, 1.0], // Nige   — red    (front runner)
        2 => [0.937, 0.624, 0.153, 1.0], // Senko  — amber  (stalker)
        3 => [0.216, 0.541, 0.866, 1.0], // Sashi  — blue   (closer)
        4 => [0.690, 0.482, 0.878, 1.0], // Oikomi — purple (deep closer)
        _ => [0.45, 0.45, 0.50, 1.0],    // unknown — gray
    }
}

/// Auto-scaled sparkline (rolling pace trace): track background + line + a head dot. Reserves a
/// [w,h] layout box at the cursor so the rest of the row flows normally.
#[cfg(feature = "freecam")]
fn spark(ui: &Ui, samples: &[f32], total: usize, w: f32, h: f32, col: [f32; 4]) {
    let p = ui.cursor_screen_pos();
    {
        let dl = ui.get_window_draw_list();
        dl.add_rect(p, [p[0] + w, p[1] + h], TRACK_BG).filled(true).rounding(3.0).build();
        if samples.len() >= 2 {
            let mn = samples.iter().cloned().fold(f32::MAX, f32::min);
            let mx = samples.iter().cloned().fold(f32::MIN, f32::max);
            // Small floor only — let the natural speed variation fill the height (lively trace),
            // but avoid a divide-by-near-zero when the speed is perfectly flat.
            let range = (mx - mn).max(0.8);
            let n = samples.len();
            let pad = 2.5;
            // x maps to RACE PROGRESS (i / total), not the sample count — so the line fills only the
            // left fraction reached so far and grows rightward over the whole race.
            let denom = (total.max(2) - 1) as f32;
            let plot = |i: usize, v: f32| -> [f32; 2] {
                let t = (i as f32 / denom).min(1.0);
                [p[0] + pad + t * (w - 2.0 * pad), p[1] + pad + (1.0 - (v - mn) / range) * (h - 2.0 * pad)]
            };
            for i in 1..n {
                dl.add_line(plot(i - 1, samples[i - 1]), plot(i, samples[i]), col).thickness(1.6).build();
            }
            dl.add_circle(plot(n - 1, samples[n - 1]), 2.5, col).filled(true).build();
        }
    }
    ui.dummy([w, h]);
}

/// On-screen marker over the followed Uma's head — a gold chevron pointing down at her, so you
/// never lose your runner in the pack. World→screen is projected on the game thread
/// (`freecam::follow_marker`); here we just flip Y into imgui space and draw.
#[cfg(feature = "freecam")]
fn draw_follow_marker(ui: &Ui) {
    let [dw, dh] = ui.io().display_size;
    let (x, y) = match crate::freecam::project_head_marker(dw, dh) {
        Some(p) => p,
        None => return,
    };
    if !x.is_finite() || !y.is_finite() || x < -64.0 || x > dw + 64.0 || y < -64.0 || y > dh + 64.0 {
        return;
    }
    // Downward chevron: tip at (x, y), wings above. Filled gold + dark outline for contrast.
    let s = 11.0;
    let tip = [x, y];
    let l = [x - s, y - s * 1.45];
    let r = [x + s, y - s * 1.45];
    let dl = ui.get_background_draw_list();
    dl.add_triangle(tip, l, r, GOLD).filled(true).build();
    dl.add_triangle(tip, l, r, [0.05, 0.04, 0.08, 0.95]).thickness(1.5).build();
}

/// Auto-triggered "battle" lower-third — a broadcast callout centred near the bottom of the
/// screen when the followed Uma is locked in a duel (`IsCompeteFight`) or a tight late-race
/// finish. Two horses head-to-head: name, stamina, speed, the gap + who's closing.
#[cfg(feature = "freecam")]
fn draw_battle_callout(ui: &Ui) {
    let tv = match crate::race_director::telemetry() {
        Some(t) => t,
        None => return,
    };
    let f = tv.followed;
    let rival = match tv.rival {
        Some(r) => r,
        None => return,
    };
    // Trigger: the game's own duel flag, or a sub-metre gap during the final spurt (photo finish).
    let photo = tv.gap < 0.8 && f.spurt;
    if !(f.fight || (tv.gap < 1.0 && f.spurt)) {
        return;
    }
    let tele = crate::settings::tele_scale();
    let base_w = 410.0; // content width at scale 1.0
    let [dw, dh] = ui.io().display_size;
    let d = dpi(ui); // high-DPI/4K baseline so it isn't tiny by default
    let w0 = base_w * tele * d;
    // Default = centred lower-third; movable + RESIZABLE (drag the corner to scale), remembered.
    let (cx, cy) = (((dw - w0) * 0.5).max(0.0), (dh - 168.0 * tele).max(0.0));
    let saved = crate::settings::win_rect("battle");
    let (px, py) = saved.map(|r| (r[0], r[1])).unwrap_or((cx, cy));
    let (sw, sh) = saved
        .filter(|r| r[2] > 60.0 && r[3] > 40.0)
        .map(|r| (r[2], r[3]))
        .unwrap_or((w0, 130.0 * tele * d));
    let sta = |hp: f32, max: f32| if max > 0.0 { (hp / max).clamp(0.0, 1.0) } else { 0.0 };
    let bc = |r: f32| if r > 0.5 { GOOD } else if r > 0.25 { WARN } else { BAD };
    let fr = sta(f.hp, f.max_hp);
    let rr = sta(rival.hp, rival.max_hp);
    let _style = panel_style(ui);
    ui.window("Trackside \u{00b7} Battle")
        .position([px, py], Condition::FirstUseEver)
        .size([sw, sh], Condition::FirstUseEver)
        .title_bar(false)
        .scroll_bar(false)
        .build(|| {
            let scale = (ui.window_size()[0] / base_w).clamp(0.55, 4.0);
            ui.set_window_font_scale(scale);
            let w = ui.window_size()[0];
            // header: badge + gap + closing rate
            grade_badge(ui, if photo { "PHOTO FINISH" } else { "FIGHT" }, if photo { GOLD } else { PINK });
            ui.same_line();
            ui.text_colored(DIM, &format!("{:.1} m apart", tv.gap));
            let closing = f.speed - rival.speed; // >0 = the followed Uma is closing / pulling away
            ui.same_line();
            val(ui, if closing >= 0.0 { GOOD } else { BAD }, &format!("{closing:+.1} m/s"));
            ui.dummy([0.0, 4.0]);

            let half = (w - 28.0 * scale) * 0.5;
            let bw = half - 6.0 * scale;
            // names
            ui.text_colored(GOLD, &tv.followed_name);
            ui.same_line_with_pos(half + 14.0 * scale);
            ui.text_colored([0.9, 0.9, 0.94, 1.0], &tv.rival_name);
            // stamina bars
            pbar(ui, fr, bw, 13.0 * scale, bc(fr), &format!("{:.0}%", fr * 100.0));
            ui.same_line_with_pos(half + 14.0 * scale);
            pbar(ui, rr, bw, 13.0 * scale, bc(rr), &format!("{:.0}%", rr * 100.0));
            // speeds
            val(ui, BLUE, &format!("{:.1} m/s", f.speed));
            ui.same_line_with_pos(half + 14.0 * scale);
            val(ui, BLUE, &format!("{:.1} m/s", rival.speed));
            persist_window(ui, "battle"); // movable + remembered like the other panels
        });
}

// Distinct dot colours for the trainer column — keyed by viewer_id so a person's 1-3 Umas share one.
#[cfg(feature = "freecam")]
const TRAINER_PALETTE: [[f32; 4]; 8] = [
    [0.95, 0.42, 0.46, 1.0],
    [0.40, 0.74, 0.96, 1.0],
    [0.56, 0.85, 0.45, 1.0],
    [0.96, 0.76, 0.36, 1.0],
    [0.76, 0.56, 0.96, 1.0],
    [0.36, 0.86, 0.80, 1.0],
    [0.96, 0.56, 0.82, 1.0],
    [0.82, 0.80, 0.55, 1.0],
];

thread_local! {
    static TOWER_EPOCH: std::cell::Cell<u64> = const { std::cell::Cell::new(u64::MAX) };
}

/// Broadcast timing tower — the WHOLE field, leader-first, F1-style: position, running-style
/// colour chip, name, interval to the horse directly ahead, a stamina micro-bar, and live state
/// ticks. Data from `freecam::field_rows()` (all pure HorseRaceInfo reads). Read-only.
#[cfg(feature = "freecam")]
fn draw_timing_tower(ui: &Ui, x: f32, y: f32) {
    let rows = crate::race_director::field_rows();
    if rows.is_empty() {
        return;
    }
    let epoch = crate::race_director::race_epoch();
    if TOWER_EPOCH.with(|c| {
        let prev = c.get();
        c.set(epoch);
        prev != epoch
    }) {
        ANIM.with(|m| m.borrow_mut().retain(|k, _| !k.starts_with("twr_y")));
    }
    let tele = crate::settings::tele_scale();
    let has_trainers = rows.iter().any(|r| !r.trainer.is_empty());
    let base_w = 312.0 + if has_trainers { 116.0 } else { 0.0 }; // content width at scale 1.0
    let base_h = 34.0 + rows.len() as f32 * 19.0 + 22.0; // header + rows + hint, at scale 1.0
    let saved = crate::settings::win_rect("tower");
    let (px, py) = saved.map(|r| (r[0], r[1])).unwrap_or((x, y));
    let (sw, sh) = saved
        .filter(|r| r[2] > 60.0 && r[3] > 40.0)
        .map(|r| (r[2], r[3]))
        .unwrap_or((base_w * tele * dpi(ui), base_h * tele * dpi(ui)));
    let _style = panel_style(ui);
    ui.window("Trackside \u{00b7} Timing Tower")
        .position([px, py], Condition::FirstUseEver)
        .size([sw, sh], Condition::FirstUseEver)
        .title_bar(false)
        .scroll_bar(false)
        .build(|| {
            // Resizable: dragging the window's corner drives the font scale, so the whole tower grows
            // or shrinks with the drag (the natural content width is `base_w` at scale 1.0).
            let scale = (ui.window_size()[0] / base_w).clamp(0.55, 4.0);
            ui.set_window_font_scale(scale);
            // Column x-offsets from the row's left edge: pos-chip | style-bar | name(+tags) | interval | sta-bar.
            let cw = 20.0 * scale; // F1-style position chip (white, dark number)
            let style_w = 4.0 * scale; // running-style colour bar (F1 team-colour slot)
            let c_name = cw + style_w + 9.0 * scale;
            // Trainer column (lobby races only): a per-trainer colour dot + name, so the human owners
            // and their 1-3-Uma teams are visible. Shifts the interval/bar columns right when shown.
            let c_trainer = 130.0 * scale;
            let tshift = if has_trainers { 116.0 * scale } else { 0.0 };
            let c_int = 176.0 * scale + tshift;
            let c_bar = 252.0 * scale + tshift; // wide enough that the leader's "LEADER" never reaches the bar
            let bar_w = 56.0 * scale;
            let rowh = 19.0 * scale;
            let row_w = c_bar + bar_w + 4.0;
            let chh = 15.0 * scale;
            let th = ui.calc_text_size("0")[1]; // line height (already font-scaled)

            // ── header: race phase + distance covered + a thin progress bar (F1 "LAP x/y" slot) ──
            let course = crate::race::course_distance() as f32;
            let leader_dist = rows.first().map(|r| r.dist).unwrap_or(0.0);
            let progress = if course > 0.0 { (leader_dist / course).clamp(0.0, 1.0) } else { 0.0 };
            let remaining = (course - leader_dist).max(0.0);
            let phase = if course <= 0.0 {
                "ORDER"
            } else if remaining <= 600.0 {
                "FINAL 3F"
            } else if progress < 0.166 {
                "START"
            } else if progress < 0.666 {
                "MIDDLE"
            } else if progress < 0.833 {
                "END"
            } else {
                "LAST SPURT"
            };
            panel_title(ui, phase);
            if course > 0.0 {
                ui.same_line();
                val(ui, DIM, &format!("{:.0}/{:.0} m", leader_dist.min(course), course));
            }
            {
                let gp = ui.cursor_screen_pos();
                let by = gp[1] + 2.0;
                let dl = ui.get_window_draw_list();
                dl.add_rect([gp[0], by], [gp[0] + row_w, by + 3.0 * scale], TRACK_BG).filled(true).rounding(2.0).build();
                if progress > 0.0 {
                    dl.add_rect([gp[0], by], [gp[0] + row_w * progress, by + 3.0 * scale], grad_r()).filled(true).rounding(2.0).build();
                }
            }
            ui.dummy([row_w, 7.0 * scale]); // progress-bar gap + pins window width so columns never reflow

            // Rows are positioned by an ANIMATED slot index (eased toward their real order), so a Uma
            // that gains/loses a place SLIDES up/down like an F1 timing tower instead of jumping.
            let base = ui.cursor_screen_pos();
            for (i, r) in rows.iter().enumerate() {
                let ai = anim_step(&format!("twr_y{}", r.gate), i as f32, 8.0);
                let p = [base[0], base[1] + ai * rowh];
                // Whole-row click target → follow that Uma (drawn-over content is non-interactive).
                ui.set_cursor_screen_pos(p);
                let clicked = ui.invisible_button(format!("##twr{}", r.gate), [row_w, rowh]);
                let hovered = ui.is_item_hovered();
                if clicked {
                    crate::freecam::follow_gate(r.gate);
                }
                ui.set_cursor_screen_pos(p);
                // row background: followed = accent strip, hovered = faint highlight
                if r.followed || hovered {
                    let bg = if r.followed { badge_bg() } else { [1.0, 1.0, 1.0, 0.06] };
                    ui.get_window_draw_list()
                        .add_rect([p[0] - 4.0, p[1]], [p[0] + row_w, p[1] + rowh], bg)
                        .filled(true)
                        .rounding(4.0)
                        .build();
                }
                // vertically-centred baselines for this row
                let ty = p[1] + (rowh - th) * 0.5;
                let cy = p[1] + (rowh - chh) * 0.5;
                // Position chip flashes on a place change: GREEN when the Uma gains a position, RED
                // when it loses one, fading back to the base colour over ~1.5 s (a per-gate eased value
                // bumped to ±1 on the change). Replaces the old "+n" text indicator.
                let fkey = format!("twr_flash{}", r.gate);
                if r.trend > 0 {
                    anim_set(&fkey, 2.6); // headroom > 1 → the chip holds full-bright before fading
                } else if r.trend < 0 {
                    anim_set(&fkey, -2.6);
                }
                // Decay slowly; clamp the displayed value to ±1 so it stays full-bright for ~0.8 s
                // (while |raw|>1), then fades over ~2.5 s — long enough to clearly read green/red.
                let flash = anim_step(&fkey, 0.0, 1.3).clamp(-1.0, 1.0);
                // F1 position chip: plate + dark number (leader = gold) + a running-style colour bar.
                {
                    let dl = ui.get_window_draw_list();
                    let base_chip = if r.pos == 1 { GOLD } else { [0.92, 0.92, 0.95, 1.0] };
                    let chip_bg = if flash > 0.03 {
                        lerp_col(base_chip, [0.26, 0.80, 0.40, 1.0], flash.min(1.0))
                    } else if flash < -0.03 {
                        lerp_col(base_chip, [0.92, 0.30, 0.30, 1.0], (-flash).min(1.0))
                    } else {
                        base_chip
                    };
                    dl.add_rect([p[0], cy], [p[0] + cw, cy + chh], chip_bg).filled(true).rounding(3.0).build();
                    let lab = format!("{}", r.pos);
                    let ts = ui.calc_text_size(&lab);
                    dl.add_text([p[0] + (cw - ts[0]) * 0.5, cy + (chh - ts[1]) * 0.5], [0.07, 0.05, 0.10, 1.0], &lab);
                    let sx = p[0] + cw + 3.0 * scale;
                    dl.add_rect([sx, cy], [sx + style_w, cy + chh], style_color(r.style)).filled(true).rounding(1.5).build();
                }
                // State tag (computed FIRST so the name reserves room for it and never overlaps the
                // trainer column / interval). One compact coloured label. (Trend is shown by the chip.)
                // Only the EXCEPTIONAL per-Uma states tag here. SPURT is omitted: in the final 3F every
                // Uma spurts (the header already says FINAL 3F), so a per-row SPURT chip is just noise
                // and used to squeeze the names. FADING (gassed) is what distinguishes the non-spurters.
                let tag = if r.exhausted {
                    Some(("FADING", BAD))
                } else if r.blocked {
                    Some(("BLOCKED", WARN))
                } else if r.fight {
                    Some(("FIGHT", PINK))
                } else {
                    None
                };
                let tag_w = tag.map(|(l, _)| ui.calc_text_size(l)[0] + 6.0 * scale).unwrap_or(0.0);
                // name + tag must fit before the trainer column (lobby races) or the interval column.
                let zone_end = if has_trainers { p[0] + c_trainer } else { p[0] + c_int };
                let name_max = (zone_end - tag_w - (p[0] + c_name) - 4.0).max(28.0);
                let nm = ellipsize(ui, &r.name, name_max);
                let ncol = if r.exhausted {
                    BAD
                } else if r.followed {
                    GOLD
                } else {
                    [0.93, 0.93, 0.96, 1.0]
                };
                ui.set_cursor_screen_pos([p[0] + c_name, ty]);
                ui.text_colored(ncol, &nm);
                if let Some((label, col)) = tag {
                    let tx = p[0] + c_name + ui.calc_text_size(&nm)[0] + 6.0 * scale;
                    ui.get_window_draw_list().add_text([tx, ty], col, label);
                }
                // trainer (lobby races): a per-trainer colour dot + name, so the human owners and
                // their 1-3-Uma teams are visible. Same viewer_id → same dot colour → same person.
                if has_trainers && !r.trainer.is_empty() {
                    let tcol = TRAINER_PALETTE[(r.viewer_id.unsigned_abs() % TRAINER_PALETTE.len() as u64) as usize];
                    let dty = p[1] + (rowh - 6.0 * scale) * 0.5;
                    ui.get_window_draw_list()
                        .add_rect([p[0] + c_trainer, dty], [p[0] + c_trainer + 6.0 * scale, dty + 6.0 * scale], tcol)
                        .filled(true)
                        .rounding(3.0)
                        .build();
                    let tx0 = p[0] + c_trainer + 11.0 * scale;
                    let tnm = ellipsize(ui, &r.trainer, (p[0] + c_int - tx0 - 4.0).max(24.0));
                    ui.set_cursor_screen_pos([tx0, ty]);
                    ui.text_colored([0.74, 0.72, 0.84, 1.0], &tnm);
                }
                // interval as a TIME gap (F1-style): metres behind ahead / this Uma's speed.
                ui.set_cursor_screen_pos([p[0] + c_int, ty]);
                if r.pos == 1 {
                    val(ui, GOLD, "LEADER");
                } else {
                    let tgap = r.interval / r.speed.max(1.0);
                    ui.text_colored([0.85, 0.85, 0.90, 1.0], &format!("+{:.1}s", tgap));
                }
                // stamina micro-bar (vertically centred)
                ui.set_cursor_screen_pos([p[0] + c_bar, p[1] + (rowh - 12.0 * scale) * 0.5]);
                let col = if r.sta > 0.5 { GOOD } else if r.sta > 0.25 { WARN } else { BAD };
                pbar(ui, r.sta, bar_w, 12.0 * scale, col, "");
            }
            // reserve the full rows height so the window auto-sizes and the hint sits below the rows
            ui.set_cursor_screen_pos([base[0], base[1] + rows.len() as f32 * rowh]);
            ui.dummy([0.0, 2.0]);
            ui.text_colored(DIM, "click a row to follow that Uma");
            persist_window(ui, "tower");
        });
}

/// Freecam live telemetry — the followed Uma's stamina/speed/rank + a comparison to the
/// adjacent rival (the one directly ahead, or the one behind if we're leading). Tied to the
/// freecam target, so `[ ]` switches both the camera and this readout. Heaven-themed (drawn,
/// no image assets). Data comes from `freecam::telemetry()` (live HorseRaceInfo reads).
#[cfg(feature = "freecam")]
fn draw_freecam_telemetry(ui: &Ui, x: f32, y: f32, cond: Condition) {
    let tv = match crate::race_director::telemetry() {
        Some(t) => t,
        None => return,
    };
    let f = tv.followed;
    let sta = |hp: f32, max: f32| -> f32 {
        if max > 0.0 { (hp / max).clamp(0.0, 1.0) } else { 0.0 }
    };
    let bar_col = |r: f32| if r > 0.5 { GOOD } else if r > 0.25 { WARN } else { BAD };

    let tele = crate::settings::tele_scale();
    let base_w = 300.0; // content width at scale 1.0
    let show_grade = crate::settings::tele_grade();
    let show_portrait = crate::settings::tele_portrait();
    let show_rival = crate::settings::tele_rival();
    let show_skills = crate::settings::tele_skills();
    // Resizable + remembered: drag the corner to scale the whole panel (the tower works the same way).
    let _ = cond;
    let saved = crate::settings::win_rect("telemetry");
    let (px, py) = saved.map(|r| (r[0], r[1])).unwrap_or((x, y));
    let (sw, sh) = saved
        .filter(|r| r[2] > 60.0 && r[3] > 40.0)
        .map(|r| (r[2], r[3]))
        .unwrap_or((base_w * tele * dpi(ui), 440.0 * tele * dpi(ui)));
    let _style = panel_style(ui);
    ui.window("Trackside \u{00b7} Freecam Telemetry")
        .position([px, py], Condition::FirstUseEver)
        .size([sw, sh], Condition::FirstUseEver)
        .title_bar(false)
        .scroll_bar(false)
        .build(|| {
            // Width-driven scale: dragging the corner grows/shrinks the whole panel.
            let scale = (ui.window_size()[0] / base_w).clamp(0.55, 4.0);
            ui.set_window_font_scale(scale);
            // Fixed columns (bar never overlaps label/value). c_bar wide enough for "vs rival".
            let c_bar = 84.0 * scale;
            let bar_w = 104.0 * scale;
            let c_val = 196.0 * scale;
            let row = |ui: &Ui, label: &str, ratio: f32, speed: f32| {
                ui.text_colored(DIM, label);
                ui.same_line_with_pos(c_bar);
                pbar(ui, ratio, bar_w, 13.0, bar_col(ratio), &format!("{:.0}%", ratio * 100.0));
                ui.same_line_with_pos(c_val);
                val(ui, BLUE, &format!("{:.1} m/s", speed));
            };
            panel_title(ui, "LIVE TELEMETRY");
            // Race header: "Hanshin 1600m Mile"
            let header = crate::race::race_header();
            if !header.is_empty() {
                ui.same_line();
                ui.text_colored(GOLD, &header);
            }
            if show_grade {
                if let Some((lbl, col)) = grade_label(crate::race::race_grade()) {
                    ui.same_line();
                    grade_badge(ui, lbl, col);
                }
            }
            ui.dummy([0.0, 4.0]);

            // ── followed Uma ── portrait + name + rank + SPURT badge
            if show_portrait {
                if let Some(tex) = uma_icon_tex(tv.chara_id) {
                    imgui::Image::new(tex, [42.0 * scale, 42.0 * scale]).build(ui);
                    ui.same_line();
                    let cp = ui.cursor_screen_pos();
                    ui.set_cursor_screen_pos([cp[0], cp[1] + 13.0 * scale]); // center name to the icon
                }
            }
            ui.text_colored(GOLD, &tv.followed_name);
            ui.same_line();
            val(ui, accent(), &format!("P{}/{}", f.order.max(1), tv.field_size));
            // Position trend since last frame (order falls as you move up). No glyphs (body font
            // lacks ▲/▼) — colored "+n / -n" of places gained/lost.
            if f.prev_order > 0 {
                let gained = f.prev_order - f.order;
                if gained != 0 {
                    ui.same_line();
                    val(ui, if gained > 0 { GOOD } else { BAD }, &format!("{gained:+}"));
                }
            }
            if f.spurt {
                // Single spurt badge, coloured by the sustainability outlook.
                ui.same_line();
                let so = crate::race_director::spurt_outlook();
                if so & 12 != 0 {
                    val(ui, BAD, "SPURT \u{00b7} WON'T LAST");
                } else if so & 3 != 0 {
                    val(ui, GOOD, "SPURT OK");
                } else {
                    val(ui, PINK, "SPURT");
                }
            }
            if f.exhausted {
                ui.same_line();
                val(ui, BAD, "EXHAUSTED");
            }
            // Live race-state badges (read straight from HorseRaceInfo each frame).
            if f.late_start {
                ui.same_line();
                val(ui, WARN, "LATE START");
            }
            if f.blocked {
                ui.same_line();
                val(ui, BAD, "BLOCKED");
            }
            if f.fight {
                ui.same_line();
                val(ui, PINK, "FIGHT");
            }
            if f.leading {
                ui.same_line();
                val(ui, GOLD, "LEAD BATTLE");
            }
            // Why she can't win (DefeatType) — only once the game has decided a reason.
            if let Some(lbl) = defeat_label(f.defeat) {
                ui.same_line();
                val(ui, WARN, lbl);
            }
            // Live AI states: kakari (burning stamina), down-slope accel (free speed), position-keep.
            let fs = crate::race_director::follow_state();
            if fs.kakari {
                ui.same_line();
                val(ui, WARN, "KAKARI");
            }
            if fs.downhill {
                ui.same_line();
                val(ui, GOOD, "DOWNHILL");
            }
            if let Some(k) = keep_label(fs.keep_mode) {
                ui.same_line();
                // PaseDown = conserving stamina (good); the rest are neutral tactical states.
                val(ui, if fs.keep_mode == 4 { GOOD } else { accent() }, k);
            }
            let fr = sta(f.hp, f.max_hp);
            row(ui, "Stamina", fr, f.speed);
            // progress (distance covered, % of course if known) + skills fired
            let course = crate::race::course_distance();
            let prog = if course > 0 {
                format!("{:.0}/{}m ({:.0}%)", f.distance, course, (f.distance / course as f32 * 100.0).clamp(0.0, 100.0))
            } else {
                format!("{:.0} m", f.distance)
            };
            ui.text_colored(DIM, &prog);

            // ── pace trace (rolling speed sparkline) + final-3-furlong (上がり3F) marker ──
            if crate::settings::tele_pace() {
                ui.dummy([0.0, 2.0]);
                let trace = crate::race_director::speed_trace();
                ui.text_colored(DIM, "Pace");
                ui.same_line_with_pos(c_bar);
                let sp = ui.cursor_screen_pos();
                let sh = 20.0 * scale;
                spark(ui, &trace, crate::race_director::PACE_BUCKETS, bar_w, sh, PINK);
                // Hover the pace graph → max / average / min speed for the race so far.
                if trace.len() >= 2 && ui.is_mouse_hovering_rect(sp, [sp[0] + bar_w, sp[1] + sh]) {
                    let mn = trace.iter().cloned().fold(f32::MAX, f32::min);
                    let mx = trace.iter().cloned().fold(f32::MIN, f32::max);
                    let avg = trace.iter().sum::<f32>() / trace.len() as f32;
                    ui.tooltip(|| {
                        ui.text_colored(GOLD, "Pace (this race)");
                        ui.text_colored(GOOD, &format!("max  {mx:.1} m/s"));
                        ui.text_colored([0.9, 0.9, 0.94, 1.0], &format!("avg  {avg:.1} m/s"));
                        ui.text_colored(WARN, &format!("min  {mn:.1} m/s"));
                    });
                }
                // Final-3-furlong (上がり3F) marker — AFTER the sparkline so it never clips it.
                let remaining = if course > 0 { (course as f32 - f.distance).max(0.0) } else { -1.0 };
                if remaining >= 0.0 && remaining <= 600.0 {
                    ui.same_line();
                    val(ui, PINK, &format!("LAST 3F {remaining:.0}m"));
                }
            }

            ui.dummy([0.0, 6.0]);

            // ── rival comparison (no ▲/▼ glyphs — the body font lacks them) ──
            if show_rival {
            match tv.rival {
                Some(r) => {
                    if tv.rival_ahead {
                        ui.text_colored(WARN, format!("{:.1} m behind P{}", tv.gap, r.order.max(1)));
                    } else {
                        ui.text_colored(GOOD, format!("Leading by {:.1} m", tv.gap));
                    }
                    ui.same_line();
                    ui.text_colored(DIM, &tv.rival_name);
                    let rr = sta(r.hp, r.max_hp);
                    row(ui, "Rival", rr, r.speed);

                    // deltas (us − rival)
                    ui.dummy([0.0, 3.0]);
                    let dspd = f.speed - r.speed;
                    let dsta = (fr - rr) * 100.0;
                    let dcol = |v: f32| if v >= 0.0 { GOOD } else { BAD };
                    ui.text_colored(DIM, "vs rival");
                    ui.same_line_with_pos(c_bar);
                    val(ui, dcol(dspd), &format!("{dspd:+.1} m/s"));
                    ui.same_line_with_pos(c_val);
                    val(ui, dcol(dsta), &format!("{dsta:+.0}% sta"));
                }
                None => ui.text_colored(DIM, "(no rival in range)"),
            }
            }

            // ── currently-active skill effects (live countdown bar + category colour) ──
            if show_skills {
                let active = crate::race_director::active_skills();
                if !active.is_empty() {
                    let names = crate::race_director::skill_feed();
                    ui.dummy([0.0, 5.0]);
                    ui.text_colored(GOLD, "ACTIVE NOW");
                    for a in &active {
                        let ccol = skill_cat_color(a.category, a.debuff);
                        if let Some(tex) = skill_icon_tex(a.id) {
                            imgui::Image::new(tex, [16.0 * scale, 16.0 * scale]).build(ui);
                            ui.same_line();
                        }
                        let nm = names.iter().rev().find(|(id, _)| *id == a.id).map(|(_, n)| n.clone());
                        let cp = ui.cursor_screen_pos();
                        ui.set_cursor_screen_pos([cp[0], cp[1] + 1.0 * scale]);
                        ui.text_colored(ccol, nm.as_deref().filter(|s| !s.is_empty()).unwrap_or("skill"));
                        ui.same_line_with_pos(c_bar);
                        pbar(ui, (a.left / 6.0).clamp(0.0, 1.0), bar_w, 11.0 * scale, ccol, &format!("{:.1}s", a.left));
                    }
                }
            }

            // ── skill activation feed (selected Uma only) — BOUNDED so it can't grow off-screen ──
            let feed = crate::race_director::skill_feed();
            if show_skills && !feed.is_empty() {
                ui.dummy([0.0, 5.0]);
                ui.text_colored(GOLD, &format!("SKILLS ({})", feed.len()));
                // only the most recent few — the window never blocks the race view again
                const TELE_FEED_MAX: usize = 8;
                let start = feed.len().saturating_sub(TELE_FEED_MAX);
                for (id, name) in feed.iter().skip(start) {
                    let eff = crate::race_director::skill_effect_of(*id); // "+0.35 m/s 3s" (empty if unknown)
                    ui.group(|| {
                        if let Some(tex) = skill_icon_tex(*id) {
                            imgui::Image::new(tex, [18.0 * scale, 18.0 * scale]).build(ui);
                            ui.same_line();
                            let cp = ui.cursor_screen_pos();
                            ui.set_cursor_screen_pos([cp[0], cp[1] + 2.0 * scale]);
                            ui.text_colored(accent(), name);
                        } else {
                            // No icon → keep the dotted text line (default font has "·").
                            ui.text_colored(accent(), &format!("\u{00b7} {name}"));
                        }
                        if !eff.is_empty() {
                            ui.same_line();
                            ui.text_colored(DIM, &eff); // effect to the right of the skill name
                        }
                    });
                    // Hover → show what the skill does (from the extracted descriptions).
                    if ui.is_item_hovered() {
                        if let Some(desc) = SKILL_DESC.with(|m| m.borrow().get(id).cloned()) {
                            ui.tooltip(|| {
                                ui.dummy([280.0, 0.0]); // pin tooltip width so the text wraps
                                ui.text_colored(GOLD, name);
                                ui.text_wrapped(&desc);
                            });
                        }
                    }
                    ui.dummy([0.0, 2.0 * scale]); // breathing room between skill rows (avoids overlap)
                }
            }

            // ── live win probability (top 5) — softmax over the field, swings with the race ──
            let mut wr = if crate::settings::tele_winprob() { crate::race_director::field_rows() } else { Vec::new() };
            if wr.len() >= 2 {
                wr.sort_by(|a, b| b.win.partial_cmp(&a.win).unwrap_or(std::cmp::Ordering::Equal));
                ui.dummy([0.0, 6.0]);
                panel_title(ui, "WIN %");
                // Dedicated columns (absolute, like the timing tower) so the name never collides
                // with the bar: [chip] name ............ [====bar====]%.
                let c_winbar = 150.0 * scale;
                let winbar_w = 92.0 * scale;
                let wrowh = 16.0 * scale;
                let wbh = 12.0 * scale;
                let wth = ui.calc_text_size("0")[1];
                for r in wr.iter().take(5) {
                    let p = ui.cursor_screen_pos();
                    // running-style colour chip (vertically centred)
                    ui.get_window_draw_list()
                        .add_rect(
                            [p[0], p[1] + (wrowh - wbh) * 0.5],
                            [p[0] + 6.0 * scale, p[1] + (wrowh + wbh) * 0.5],
                            style_color(r.style),
                        )
                        .filled(true)
                        .rounding(2.0)
                        .build();
                    // name (truncated to fit the name column → never overlaps the bar)
                    let nm: String = if r.name.chars().count() > 16 {
                        r.name.chars().take(15).collect::<String>() + "\u{2026}"
                    } else {
                        r.name.clone()
                    };
                    ui.set_cursor_screen_pos([p[0] + 12.0 * scale, p[1] + (wrowh - wth) * 0.5]);
                    ui.text_colored(if r.followed { GOLD } else { [0.9, 0.9, 0.94, 1.0] }, &nm);
                    // probability bar
                    ui.set_cursor_screen_pos([p[0] + c_winbar, p[1] + (wrowh - wbh) * 0.5]);
                    let col = if r.followed { GOLD } else { accent() };
                    pbar(ui, r.win, winbar_w, wbh, col, &format!("{:.0}%", r.win * 100.0));
                    ui.set_cursor_screen_pos([p[0], p[1] + wrowh]);
                }
            }

            ui.dummy([0.0, 4.0]);
            // Freecam key controls only do anything when the freecam is engaged; in telemetry-only
            // mode the tower click is how you switch the followed Uma.
            if crate::freecam::is_enabled() {
                ui.text_colored(DIM, "[ ] or 1-9 switch Uma  \u{00b7}  arrows/I-K move  \u{00b7}  P save");
            } else {
                ui.text_colored(DIM, "click a tower row to switch Uma  \u{00b7}  enable Freecam to move the camera");
            }
            persist_window(ui, "telemetry");
        });
}



