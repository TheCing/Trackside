# Trackside

Trackside is an in-game overlay for **Umamusume Pretty Derby** (Steam, Global version). It is a
single DLL that loads with the game and draws its menu and panels inside the game window. There is
no separate app to run. Start the game and press **Insert** to open the menu.

> **Disclaimer.** Trackside is an unofficial third-party tool. Like any mod that touches the game,
> Hachimi included, it is against the game's Terms of Service and carries a small but real risk of
> an account ban. Use it at your own risk.

---

## Install

1. Close the game.
2. Download a zip from the [Releases](https://github.com/TheCing/Trackside/releases) page.
   - **`Trackside.zip`** is the standard build. Most people want this one.
   - **`Trackside+Hachimi.zip`** is for people who also run Hachimi (see below).
3. Extract it into the game folder, next to `UmamusumePrettyDerby.exe` (usually
   `steamapps\common\UmamusumePrettyDerby\`). The zip holds three files, and all three must be there.
   - `version.dll` loads Trackside when the game starts. Its source is in [`proxy/`](proxy/).
   - `trackside.dll` is the overlay itself.
   - `trackside_version.dll` is a copy of Windows' own `version.dll`. The loader passes the game's
     version calls on to it. Without it the game won't start.
4. Start the game and press **Insert** to show or hide the menu. Play in **Windowed** or
   **Borderless** mode. The overlay can't draw over exclusive fullscreen.

To uninstall, delete the three files.

### Running Hachimi too

Use **`Trackside+Hachimi.zip`** and extract it the same way. Keep your Hachimi install as it is.
Hachimi loads through its own file (`winhttp.dll`, `UnityPlayer.dll` or `cri_mana_vpx.dll`,
depending on how you installed it), so the two don't collide. The Hachimi build waits for Hachimi
to finish setting up and leaves alone anything Hachimi already changes. Game speed is the one
setting where Trackside's value wins.

### Antivirus warnings

Some antivirus tools flag `version.dll` because it loads a DLL into the game. That is how in-game
overlays work, and it is a false positive. The loader's full source is in [`proxy/`](proxy/) if you
would rather build it yourself.

---

## Updating

Trackside updates itself. When the game starts it checks this repository's releases. If there is a
newer version, a window shows everything that changed since yours. Press **Download** and Trackside
fetches the new build. Press **Restart now** to load it.

- **Don't ask again for this version** hides that one version. A later release still shows up.
- **About → Updates** has **Check for updates** and a list of released versions, so you can switch
  to another one, older ones included.
- To update by hand, download the zip from [Releases](https://github.com/TheCing/Trackside/releases)
  and extract it over your install.

---

## What it does

Press **Insert** in the game to open the menu. Every panel is described in
[docs/features.md](docs/features.md).

- **Superskip** skips events, training cut-ins, shop animations and the results of races you won.
- **Game speed** speeds up menus, transitions and story text, up to 10x.
- **Skill advisor** picks the skills that add the most rating at the end of a career and selects
  them in the game's list for you to confirm.
- **Career log** saves each career turn by turn to a folder next to the game.
- **Team Trials** tools save and swap whole teams, look for a trainer you name in the opponent
  list, and race back to back until your race points run out.
- **Room finder** and **Room watcher** find a Room Match that fits your filters and join it, then
  run every ready race one after another.
- **Follower pruner** removes your longest-inactive followers when you are near the 1000 cap.
- **Race Director** adds a chase camera, a live race HUD and a summary after every race with every
  skill that fired.
- **Graphics and frame rate** settings raise model quality, add anti-aliasing, cap or unlock the
  frame rate, and include a low resources mode for weak PCs.
- **Affinity numbers** show the exact succession affinity on the Legacy Select screen.
- **horseACT** installs in one click for race viewers such as [Hakuraku](https://hakuraku.moe),
  and Trackside can also export your veterans and feed companion tools.
- **Streamer mode** hides everything Trackside draws.

---

## Linux

Trackside runs under Wine or Proton with DXVK. Proton includes DXVK. Trackside doesn't run with
WineD3D. The game must already run without Trackside.

In Steam, right-click the game, open **Properties → General → Launch Options** and paste:

```
WINEDLLOVERRIDES="version.dll=n,b,trackside_version.dll=n" %command%
```

---

## Troubleshooting

### Log files

Trackside writes its logs to a `trackside-logs` folder next to the game.

| File | What it's for |
|------|---------------|
| `trackside-crash.log` | Check this first after a crash. It records the fault, which module it happened in (Trackside, the game or another mod) and what Trackside was doing. If it has no `=== CRASH ===` block, the crash was outside Trackside. |
| `trackside-native.log` | The startup log. It lists which features loaded and any that failed after a game update. |
| `trackside-diag.txt` | A full report with your version, what loaded, other mods found and your settings. Make it from **About → Diagnostics → Save diagnostic report**. |

To report a crash, send `trackside-crash.log` and `trackside-diag.txt`.

### Common problems

- **The game crashes on start.** This is almost always another mod that also hooks the graphics,
  most often ReShade (`dxgi.dll`) or another overlay. Remove it and try again. If the game starts,
  update that tool or your GPU driver, or use one of the two. Trackside has its own anti-aliasing
  under **Visuals → Graphics**, so you don't need ReShade for that.
- **The overlay doesn't show.** Use Windowed or Borderless mode, not exclusive fullscreen. Check
  the menu key under **Interface → Layout**.
- **A feature stopped working after a game update.** That feature shows an error line instead
  and the rest keeps working. Save a diagnostic report and open an issue.
- **Antivirus flags `version.dll`.** See [Antivirus warnings](#antivirus-warnings).

Still stuck? Open an [issue](https://github.com/TheCing/Trackside/issues) with
`trackside-crash.log` and `trackside-diag.txt`.

---

## Build from source

You need Rust (stable, MSVC toolchain) on Windows. The overlay is in [`native/`](native/) and the
loader is in [`proxy/`](proxy/).

```
cd native
cargo build --release                      # native/target/release/trackside.dll
cargo build --release --features hachimi   # the Hachimi build

cd ../proxy
cargo build --release                      # proxy/target/release/version.dll
```

A build made this way checks for updates like a release does and can replace itself with the
published DLL. For your own builds, set `TRACKSIDE_DEV=1` before building, which turns the updater
off. `Build-Trackside.ps1` does this for you, then copies the DLL into the game folder.

The skill tables in [`data/`](data/) are built into the DLL. After a game update adds skills,
regenerate them from your game's `master.mdb` and rebuild:

```
python tools/refresh_skill_data.py
```

`Preview-Trackside.ps1` opens the overlay in its own window without the game, for working on the
menu and panels.

---

## Credits and licence

Trackside is maintained by **TheCing**. It is a fork of **Heaven** by **Night DC (nighty3333)**,
who built the original overlay and much of what is described here.

Thanks to **ayaliz** ([horseACT](https://github.com/ayaliz/horseACT)) and **qwcan**
([CarrotBlender](https://github.com/qwcan/CarrotBlender)) for allowing their tools' race, veterans
and companion feed features to be built into the original project.

Trackside is released under the **MIT License**. See [LICENSE](LICENSE). It includes
[hudhook](https://github.com/veeenu/hudhook) (MIT), [retour](https://github.com/Hpmason/retour-rs)
(BSD-2-Clause) and [MinHook](https://github.com/TsudaKageyu/minhook) (BSD-2-Clause), with their
licences in [`native/vendor/`](native/vendor/), and the Inter, Orbitron and Cinzel fonts (SIL Open
Font License).
