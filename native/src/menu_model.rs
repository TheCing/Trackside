//! menu_model — the SINGLE source of truth for the overlay menu's controls.
//!
//! Both renderers (premium `overlay::draw_menu` and the classic `overlay::draw_controls`)
//! consume `model()`. Neither defines its own control list any more, so the two menus can
//! no longer drift apart — adding or moving a control is a one-line edit here and it shows
//! up in both styles automatically.
//!
//! This file is LOGIC ONLY. Every premium visual (Cinzel/Inter/Orbitron fonts, glass icons,
//! sakura petals, the silhouette, animated cards + pills, background textures) lives in the
//! renderers and is untouched. The model just says WHAT controls exist and HOW they're wired
//! to their getters/setters; each renderer decides HOW to draw them.
//!
//! Anything too bespoke for a generic widget (the freecam follow/preset panel, the tri-state
//! FPS card, the intro/updates/about blocks) is represented by `Ctrl::Custom(..)` and drawn by
//! the renderer's existing hand-written code — so nothing premium is lost.

#![allow(dead_code)]

/// One control in a section. Getters/setters are plain module fns (no captures).
pub enum Ctrl {
    /// On/off. Renderer flips it: `set(!get())` then persists.
    Toggle {
        id: &'static str,
        label: &'static str,
        get: fn() -> bool,
        set: fn(bool),
    },
    /// Float slider with a unit suffix for the readout (e.g. "x").
    SliderF32 {
        id: &'static str,
        label: &'static str,
        min: f32,
        max: f32,
        get: fn() -> f32,
        set: fn(f32),
        unit: &'static str,
    },
    /// Cycles through a fixed set of states on click (e.g. screen mode).
    Cycle {
        id: &'static str,
        label: &'static str,
        label_of: fn() -> &'static str,
        next: fn(),
    },
    /// A plain action button.
    Button {
        id: &'static str,
        label: &'static str,
        action: fn(),
    },
    /// Static descriptive line under a section header.
    Note(&'static str),
    /// Info icon with this tooltip, attached to the control just before it (a Toggle gets the icon
    /// beside its label; anything else gets it on the same row). Long explanations belong here,
    /// not in a `Note` paragraph.
    Help(&'static str),
    /// Hand-drawn block the renderer dispatches to its own bespoke code (preserves
    /// every premium custom widget unchanged).
    Custom(Custom),
}

/// Bespoke blocks each renderer draws with its existing code.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Custom {
    Fps,             // tri-state cap / unlimited / slider + live readout
    Freecam,         // enable + follow controls + preset manager
    KeyBinds,        // rebindable freecam key bindings
    TeamTrials,      // capture toggle + "N saved" count
    TtPadder,        // Team Trials deck profiles — snapshot + 1-click swap
    TtHunter,        // Team Trials opponent hunter — auto-refresh until a target appears
    TtPlayer,        // Team Trials auto-player — run races back to back until race points run out
    Followers,       // Follower pruner — preview + paced removal of oldest-inactive followers
    RoomFinder,      // Room Match finder — auto-refresh the room list until a room matches the filters
    RoomWatcher,     // Room Match watcher — run every signed-up race that is ready, back to back
    SkillAdvisor,    // End-of-career skill buy optimizer (manual Gameplay tab)
    CareerLog,
    HorseAct,        // horseACT plugin manager — install / update / active state
    RaceSummary,     // post-race summary — reopen button + last race line
    ResetRun,        // Give up the current career and start the next (two-click confirm)
    ScreenProbe,     // Dev: dump the live screen's classes + buttons (About -> Diagnostics)       // Career Log — toggle + on-disk/session status
    UmaExtract,      // Veterans data.json export (UmaExtractor format) — button + live status
    IconDump,        // In-process icon ripper — button + live status (About → Diagnostics)
    Affinity,        // Legacy Select succession-affinity numbers — enable + drag-to-place + size
    EnergyCounter,   // Career JP-style current / max energy numbers anchored over the energy bar
    Intro,           // intro status + replay button
    Updates,         // version + check/pull/releases
    AboutLayout,     // centered / dock side / toggle-key rebind / classic-menu toggle
    Credits,         // Ko-fi / GitHub / changelog / version / author
}

impl Custom {
    /// Stable name for the hang watchdog's render-thread breadcrumb ("what was drawing").
    pub fn step_name(self) -> &'static str {
        match self {
            Custom::Fps => "ui:fps",
            Custom::Freecam => "ui:freecam",
            Custom::KeyBinds => "ui:keybinds",
            Custom::TeamTrials => "ui:teamtrials",
            Custom::TtPadder => "ui:ttpadder",
            Custom::TtHunter => "ui:tthunter",
            Custom::TtPlayer => "ui:ttplayer",
            Custom::Followers => "ui:followers",
            Custom::RoomFinder => "ui:roomfinder",
            Custom::RoomWatcher => "ui:roomwatch",
            Custom::SkillAdvisor => "ui:skilladvisor",
            Custom::CareerLog => "ui:careerlog",
            Custom::HorseAct => "ui:horseact",
            Custom::RaceSummary => "ui:racesummary",
            Custom::ResetRun => "ui:resetrun",
            Custom::ScreenProbe => "ui:screenprobe",
            Custom::UmaExtract => "ui:umaextract",
            Custom::IconDump => "ui:icondump",
            Custom::Affinity => "ui:affinity",
            Custom::EnergyCounter => "ui:energycounter",
            Custom::Intro => "ui:intro",
            Custom::Updates => "ui:updates",
            Custom::AboutLayout => "ui:aboutlayout",
            Custom::Credits => "ui:credits",
        }
    }
}


pub struct Section {
    pub title: &'static str,
    /// MDL2 glyph (drawn with the icon font by the premium renderer; classic ignores it).
    /// Distinct per section — replaces the repeated gear icon. Tweak freely.
    pub icon: char,
    pub blurb: &'static str,
    pub controls: Vec<Ctrl>,
}

pub struct Tab {
    pub name: &'static str,
    pub icon: char,
    pub sections: Vec<Section>,
}

// ── compound actions that need a wrapper (fn pointers can't capture) ──────────
fn cycle_display_mode() {
    crate::settings::set_display_mode((crate::settings::display_mode() + 1) % 4);
}
fn display_mode_label() -> &'static str {
    match crate::settings::display_mode() {
        1 => "Borderless",
        2 => "Exclusive",
        3 => "Windowed",
        _ => "Default",
    }
}

// vSync: Off (cap/game decides) → On (tear-free, sync to refresh) → Half → Off.
fn vsync_label() -> &'static str {
    match crate::settings::vsync() {
        1 => "On",
        2 => "Half",
        _ => "Off",
    }
}
fn cycle_vsync() {
    crate::settings::set_vsync((crate::settings::vsync() + 1) % 3);
}

// Anti-aliasing: Off → 2× → 4× → 8× MSAA → Off.
fn aa_label() -> &'static str {
    match crate::settings::aa() {
        2 => "2x MSAA",
        4 => "4x MSAA",
        8 => "8x MSAA",
        _ => "Off",
    }
}
fn cycle_aa() {
    crate::settings::set_aa(match crate::settings::aa() {
        0 => 2,
        2 => 4,
        4 => 8,
        _ => 0,
    });
}

// Silk colour theme: cycling picks a fixed silk (and turns off randomize); the label
// shows whichever silk is live right now, so a random roll is visible too.
fn theme_label() -> &'static str {
    crate::theme::active_name()
}
fn cycle_theme() {
    let next = (crate::theme::active_index() + 1) % crate::theme::count();
    if crate::settings::theme_random() {
        crate::settings::set_theme_random(false);
    }
    crate::settings::set_theme_index(next);
}

/// Build the whole menu. Order = display order. cfg-gated controls simply aren't pushed
/// in builds that lack the feature, so both renderers stay correct per build.
pub fn model() -> Vec<Tab> {
    let mut tabs: Vec<Tab> = Vec::new();

    // ── 1) GAMEPLAY ──────────────────────────────────────────────────────────
    #[allow(unused_mut)]
    let mut gameplay = vec![
        Section {
            title: "Superskip",
            icon: '\u{E768}',
            blurb: "Skip events, training cut-ins and race results.",
            controls: vec![
                Ctrl::Toggle { id: "ev", label: "Events", get: crate::skip::is_event_enabled, set: crate::skip::set_event_enabled },
                Ctrl::Toggle { id: "tr", label: "Training", get: crate::skip::is_train_enabled, set: crate::skip::set_train_enabled },
                Ctrl::Toggle { id: "rr", label: "Races (won only)", get: crate::skip::is_race_result_enabled, set: crate::skip::set_race_result_enabled },
                Ctrl::Toggle { id: "sh", label: "Shop", get: crate::skip::is_shop_enabled, set: crate::skip::set_shop_enabled },
            ],
        },
        Section {
            title: "Game speed",
            icon: '\u{E916}',
            blurb: "Speed up UI animations and story / event text.",
            controls: vec![Ctrl::SliderF32 {
                id: "speed", label: "Speed", min: 1.0, max: 10.0,
                get: crate::ui_tempo::tempo, set: crate::ui_tempo::set_tempo, unit: "x",
            }],
        },
    ];
    gameplay.push(Section {
        title: "Skill advisor",
        icon: '\u{E734}',
        blurb: "Maximize career rating on the end-of-career skill screen. Open that screen first, then Recommend.",
        controls: vec![Ctrl::Custom(Custom::SkillAdvisor)],
    });
    gameplay.push(Section {
        title: "Tools",
        icon: '\u{E713}',
        blurb: "Auto-remove followers (open Friends -> Followers, then toggle on). Human-paced.",
        controls: vec![Ctrl::Toggle { id: "unf", label: "Auto-unfollow followers", get: crate::followers::is_enabled, set: crate::followers::set_enabled }],
    });
    gameplay.push(Section {
        title: "Career log",
        icon: '\u{E81C}',
        blurb: "Saves each training career (turn by turn) to trackside-careers for later analysis. No account details are written, so these files are safe to share.",
        controls: vec![Ctrl::Custom(Custom::CareerLog)],
    });
    gameplay.push(Section {
        title: "Reset run",
        icon: '\u{E5D5}',
        blurb: "Give up the career you are in and go straight into the next one. Asks once before \
                it does it - this cannot be undone.",
        controls: vec![Ctrl::Custom(Custom::ResetRun)],
    });
    tabs.push(Tab { name: "Gameplay", icon: '\u{E768}', sections: gameplay });

    // ── 1b) TEAM TRIALS ──────────────────────────────────────────────────────
    // Deck profiles: snapshot the current 15-Uma team and swap it back with one click
    // (good team <-> padding team). Up to 5 renameable profiles, persisted next to the DLL.
    tabs.push(Tab {
        name: "Team Trials",
        icon: '\u{E74E}',
        sections: vec![
            Section {
                title: "Deck profiles",
                icon: '\u{E74E}',
                blurb: "Save your team and swap the whole 15 with one click.",
                controls: vec![Ctrl::Custom(Custom::TtPadder)],
            },
            Section {
                title: "Opponent hunter",
                icon: '\u{E721}',
                blurb: "Auto-refresh the opponent list until a trainer you name shows up.",
                controls: vec![Ctrl::Custom(Custom::TtHunter)],
            },
            Section {
                title: "Auto player",
                icon: '\u{E768}',
                blurb: "Run Team Trials races back to back until your race points run out.",
                controls: vec![Ctrl::Custom(Custom::TtPlayer)],
            },
            Section {
                title: "TT Capture",
                icon: '\u{E74E}',
                blurb: "Saves every Team Trials result to your local Trackside data folder for later analysis.",
                controls: vec![Ctrl::Custom(Custom::TeamTrials)],
            },
        ],
    });

    // ── 1c) AUTOMATION ────────────────────────────────────────────────────────
    // Fork-exclusive "set it and let it run" tools. Neither fits Team Trials (a
    // different game mode) — grouped here by function: each repeats a paced action
    // until a target/condition is met, then stops and alerts.
    tabs.push(Tab {
        name: "Automation",
        icon: '\u{E895}',
        sections: vec![
            Section {
                title: "Room finder",
                icon: '\u{E774}',
                blurb: "Auto-refresh the Room Match list until a room matches your filters.",
                controls: vec![Ctrl::Custom(Custom::RoomFinder)],
            },
            Section {
                title: "Room watcher",
                icon: '\u{E8B2}',
                blurb: "Run every signed-up Room Match race that's ready, one after another.",
                controls: vec![Ctrl::Custom(Custom::RoomWatcher)],
            },
            Section {
                title: "Follower pruner",
                icon: '\u{E8FA}',
                blurb: "Trim the oldest-inactive followers when you're near the 1000 cap.",
                controls: vec![Ctrl::Custom(Custom::Followers)],
            },
        ],
    });

    // ── 2) CAMERA ────────────────────────────────────────────────────────────
    #[cfg(feature = "freecam")]
    tabs.push(Tab {
        name: "Race Director",
        icon: '\u{E722}',
        sections: vec![
            // 1) Freecam — the 3rd-person camera (enable + follow + per-circuit presets). Independent
            //    of telemetry: you can run the camera with no HUD, or the HUD with no camera.
            Section {
                title: "Freecam",
                icon: '\u{E722}',
                blurb: "3rd-person race camera with per-circuit presets.",
                controls: vec![Ctrl::Custom(Custom::Freecam)],
            },
            // 2) Key bindings — rebind every freecam control.
            Section {
                title: "Key bindings",
                icon: '\u{E765}',
                blurb: "Rebind the freecam controls to any key.",
                controls: vec![Ctrl::Custom(Custom::KeyBinds)],
            },
            // 3) Telemetry — the whole broadcast HUD (independent of freecam), with its panels.
            Section {
                title: "Race summary",
                icon: '\u{E9D9}',
                blurb: "After every race: finish order, each runner's stats, and the skills that fired.",
                controls: vec![
                    Ctrl::Toggle { id: "rsum", label: "Show after each race", get: crate::settings::race_summary, set: crate::settings::set_race_summary },
                    Ctrl::Help("Built from the game's own race simulation the moment the result panel appears - watched or skipped. Click a runner to see when and where each skill fired; debuffs show who they hit. Close it with the X; it comes back after the next race."),
                    Ctrl::Custom(Custom::RaceSummary),
                ],
            },
            Section {
                title: "Telemetry",
                icon: '\u{E9D9}',
                blurb: "Live broadcast HUD — shows all the data during any race, freecam or not.",
                controls: vec![
                    Ctrl::Toggle { id: "tel", label: "Telemetry HUD", get: crate::settings::telemetry, set: crate::settings::set_telemetry },
                    Ctrl::Toggle { id: "tmn", label: "Main panel (followed Uma)", get: crate::settings::tele_main, set: crate::settings::set_tele_main },
                    Ctrl::Toggle { id: "ttw", label: "Timing tower", get: crate::settings::tele_tower, set: crate::settings::set_tele_tower },
                    Ctrl::Toggle { id: "twp", label: "Win probability", get: crate::settings::tele_winprob, set: crate::settings::set_tele_winprob },
                    Ctrl::Toggle { id: "tmk", label: "Head marker (needs freecam)", get: crate::settings::tele_marker, set: crate::settings::set_tele_marker },
                    Ctrl::Toggle { id: "tba", label: "Duel callout", get: crate::settings::tele_battle, set: crate::settings::set_tele_battle },
                    Ctrl::Toggle { id: "tgr", label: "Grade badge", get: crate::settings::tele_grade, set: crate::settings::set_tele_grade },
                    Ctrl::Toggle { id: "tpo", label: "Uma portrait", get: crate::settings::tele_portrait, set: crate::settings::set_tele_portrait },
                    Ctrl::Toggle { id: "tri", label: "Rival comparison", get: crate::settings::tele_rival, set: crate::settings::set_tele_rival },
                    Ctrl::Toggle { id: "tsk", label: "Skill feed", get: crate::settings::tele_skills, set: crate::settings::set_tele_skills },
                    Ctrl::Toggle { id: "tpa", label: "Pace trace", get: crate::settings::tele_pace, set: crate::settings::set_tele_pace },
                    Ctrl::SliderF32 { id: "tsc", label: "HUD scale", min: 0.6, max: 2.0, get: crate::settings::tele_scale, set: crate::settings::set_tele_scale, unit: "x" },
                    Ctrl::Button { id: "tpb", label: "Broadcast preset (clean)", action: crate::settings::tele_preset_broadcast },
                    Ctrl::Button { id: "tpf", label: "Full preset", action: crate::settings::tele_preset_full },
                ],
            },
        ],
    });

    // ── 3) VISUALS ───────────────────────────────────────────────────────────
    tabs.push(Tab {
        name: "Visuals",
        icon: '\u{E790}',
        sections: vec![
            Section {
                title: "Graphics",
                icon: '\u{E790}',
                blurb: "Force full 3D model quality, beyond the in-game cap.",
                controls: vec![
                    Ctrl::Toggle { id: "gq", label: "Max 3D quality", get: crate::settings::gfx_quality, set: crate::settings::set_gfx_quality },
                    Ctrl::Toggle { id: "ge", label: "Enhanced textures & shadows", get: crate::settings::gfx_extras, set: crate::settings::set_gfx_extras },
                    Ctrl::Cycle { id: "aa", label: "Anti-aliasing", label_of: aa_label, next: cycle_aa },
                    Ctrl::Note("Anti-aliasing smooths jagged edges (in-engine MSAA). Applies on the next scene / character load."),
                ],
            },
            Section {
                title: "Colour theme",
                icon: '\u{E790}',
                blurb: "Accent colours from the racing silks of keiba legends.",
                controls: vec![
                    Ctrl::Cycle { id: "silk", label: "Silk", label_of: theme_label, next: cycle_theme },
                    Ctrl::Toggle { id: "silkrnd", label: "Random silk on open", get: crate::settings::theme_random, set: crate::settings::set_theme_random },
                ],
            },
            Section {
                title: "Cloth physics",
                icon: '\u{EA86}',
                blurb: "Uncap hair / cloth physics so they stay smooth at high FPS.",
                controls: vec![Ctrl::Toggle { id: "cyspring", label: "Uncap cloth physics", get: crate::settings::cyspring_uncap, set: crate::settings::set_cyspring_uncap }],
            },
        ],
    });

    // ── 4) PERFORMANCE ───────────────────────────────────────────────────────
    tabs.push(Tab {
        name: "Performance",
        icon: '\u{E9D9}',
        sections: vec![
            Section {
                title: "Low resources mode",
                icon: '\u{E950}',
                blurb: "Potato mode: lowest quality, no shadows/AA, lighter physics.",
                controls: vec![
                    Ctrl::Toggle { id: "lowspec", label: "Low resources mode", get: crate::settings::low_spec, set: crate::settings::set_low_spec },
                    Ctrl::Note("Overrides Visuals. Applies on next scene load."),
                ],
            },
            Section {
                title: "Frame rate",
                icon: '\u{E9D9}',
                blurb: "",
                controls: vec![
                    Ctrl::Custom(Custom::Fps),
                    Ctrl::Cycle { id: "vsync", label: "V-Sync", label_of: vsync_label, next: cycle_vsync },
                    Ctrl::Note("On removes screen tearing (syncs to your monitor). Overrides the FPS cap."),
                ],
            },
        ],
    });

    // ── 5) INTERFACE ─────────────────────────────────────────────────────────
    let mut interface = Vec::new();
    interface.push(Section {
        title: "Window",
        icon: '\u{E737}',
        blurb: "",
        controls: vec![
            Ctrl::Toggle { id: "aot", label: "Always on top", get: crate::settings::always_on_top, set: crate::settings::set_always_on_top },
            Ctrl::Toggle { id: "bm", label: "Block minimize", get: crate::settings::block_minimize, set: crate::settings::set_block_minimize },
            Ctrl::Cycle { id: "dm", label: "Screen mode", label_of: display_mode_label, next: cycle_display_mode },
        ],
    });
    interface.push(Section {
        title: "Layout",
        icon: '\u{E8A1}',
        blurb: "",
        controls: vec![Ctrl::Custom(Custom::AboutLayout)],
    });
    interface.push(Section {
        title: "Streamer mode",
        icon: '\u{E04B}',
        blurb: "Hide every on-screen sign of Trackside. Your menu key still opens this menu so you \
                can switch it back off - nothing else draws.",
        controls: vec![Ctrl::Toggle {
            id: "streamer",
            label: "Hide all overlays",
            get: crate::settings::streamer_mode,
            set: crate::settings::set_streamer_mode,
        }],
    });
    interface.push(Section {
        title: "Affinity numbers",
        icon: '\u{E8C9}',
        blurb: "Show the exact succession affinity on the Legacy Select screen.",
        controls: vec![Ctrl::Custom(Custom::Affinity)],
    });
    interface.push(Section {
        title: "Energy counter",
        icon: '\u{E945}',
        blurb: "Show JP-style current / max energy numbers anchored over the career energy bar.",
        controls: vec![Ctrl::Custom(Custom::EnergyCounter)],
    });
    #[cfg(feature = "banner")]
    interface.push(Section {
        title: "Intro video",
        icon: '\u{E714}',
        blurb: "",
        controls: vec![Ctrl::Custom(Custom::Intro)],
    });
    tabs.push(Tab { name: "Interface", icon: '\u{E8A9}', sections: interface });

    // ── 5b) PLUGINS ──────────────────────────────────────────────────────────
    // Native, in-process stand-ins for the companion plugins (horseACT / CarrotBlender),
    // in their own tab (kept right above About) so all plugin-related tooling lives in one
    // place. Both builds.
    tabs.push(Tab {
        name: "Plugins",
        icon: '\u{E71D}',
        sections: vec![Section {
            title: "Companion plugins",
            icon: '\u{E7C3}',
            blurb: "horseACT runs here as a plugin, straight from its own releases. The built-in exporters stay as a fallback and stand down while it is active.",
            controls: vec![
                Ctrl::Custom(Custom::HorseAct),
                Ctrl::Toggle { id: "rex", label: "Legacy race export (built-in)", get: crate::settings::race_export, set: crate::settings::set_race_export },
                Ctrl::Toggle { id: "vex", label: "Legacy veterans export (built-in)", get: crate::settings::umas_export, set: crate::settings::set_umas_export },
                Ctrl::Toggle { id: "cbr", label: "Companion feed (CarrotBlender)", get: crate::friendlyplugins::bridge_enabled, set: crate::friendlyplugins::set_bridge_enabled },
                Ctrl::Custom(Custom::UmaExtract),
            ],
        }],
    });

    // ── 6) ABOUT ─────────────────────────────────────────────────────────────
    #[allow(unused_mut)]
    let mut about = vec![
        Section {
            title: "Updates",
            icon: '\u{E72C}',
            blurb: "",
            controls: vec![Ctrl::Custom(Custom::Updates)],
        },
        Section {
            title: "About",
            icon: '\u{E946}',
            blurb: "",
            controls: vec![Ctrl::Custom(Custom::Credits)],
        },
    ];
    // General diagnostics — for debugging issues that don't reproduce for everyone (e.g. a skip
    // that works for one player but not another). The button writes a self-contained report the
    // affected player can send; the toggle adds verbose runtime logging and drops a report at once.
    about.push(Section {
        title: "Diagnostics",
        icon: '\u{E90F}',
        blurb: "Generate a report to debug problems (yours or another player's).",
        controls: vec![
            Ctrl::Toggle { id: "diag", label: "Verbose logging", get: crate::diag::enabled, set: crate::diag::set_enabled },
            Ctrl::Note("ON adds detailed per-event traces to trackside-logs/trackside-native.log. Turn on, reproduce the problem, then send that log."),
            Ctrl::Button { id: "diagdump", label: "Save diagnostic report", action: crate::diag::dump_action },
            Ctrl::Note("Writes a one-shot trackside-logs/trackside-diag.txt (version, hooks, settings) — send that file."),
            // Screen probe - names whatever screen is live, which is what every UI-driving feature
            // needs first. Draws nothing unless verbose logging is on: it is a dev tool, and its
            // output only goes to the log it enables.
            #[cfg(feature = "devtools")]
            Ctrl::Custom(Custom::ScreenProbe),
            // Click recorder — captures every button press by object path to
            // trackside-logs/click-recording.txt. How UI flows get re-captured after a game update;
            // a recording on disk overrides the room watcher's built-in flow in dev builds.
            #[cfg(feature = "devtools")]
            Ctrl::Toggle { id: "clickrec", label: "Record my clicks (dev)", get: crate::roomwatch::recording, set: crate::roomwatch::set_recording },
            #[cfg(feature = "devtools")]
            Ctrl::Note("Writes every button press (by object path) to trackside-logs/click-recording.txt. A recording on disk replaces the room watcher's built-in flow until deleted."),
            // Icon ripper — reachable from ANY screen (rank emblems show on career profile,
            // veteran list, home…), not just the optimizer's skill-screen footer.
            #[cfg(feature = "banner")]
            Ctrl::Custom(Custom::IconDump),
        ],
    });
    // Dev-only capture toggles (net capture / geom capture) intentionally NOT here —
    // they live in the the extra tab tab where the rest of the RE tooling is.
    tabs.push(Tab { name: "About", icon: '\u{E946}', sections: about });

    tabs
}
