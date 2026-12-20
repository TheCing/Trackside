# Trackside features

Every panel in the Trackside menu, tab by tab. Press **Insert** in the game to open the menu. Every
setting is saved between sessions.

## Gameplay

- **Superskip** skips story events, training cut-ins (including the friendship training splash)
  and the item shop's buy and use animations. **Races (won only)** moves past the result screens
  after a career race you won, and also after a loss when there are no retries left, so you can
  still retry a race you lost. It never runs outside careers or in Team Trials. All four are on by
  default. The "RIVAL" card before a rival race is skipped too.
- **Game speed** speeds up menus, transitions and story text, from 1x to 10x.
- **Skill advisor** helps you spend skill points at the end of a career. Open the game's
  **Learn Skills** screen, then press **Optimizer**. The window shows your current rating and the
  progress to the next rank, and picks the set of skills that adds the most rating for your points.
  It accounts for upgrade costs, hint discounts, Fast Learner and your aptitudes.
  - You can limit it to a distance, a running style or a Champions Meeting race.
  - A must-buy list keeps the skills you always want, and the rest of your points are planned
    around them.
  - **APPLY OPTIMAL** selects the recommended skills in the game's own list. You still press the
    game's **Decide** button yourself, so nothing is bought without you.
  - After each career it compares its rating with the game's and shows how close it was.
- **Tools** has **Auto-unfollow followers**. Open Friends → Followers first, then turn it on.
- **Career log** saves each career turn by turn to a `trackside-careers` folder next to the game.
  It is on by default. No account details are written, so the files are safe to share.
- **Reset run** gives up the career you are in and starts the next one. It asks before it does it.

## Team Trials

- **Deck profiles** save your 15-Uma team and swap the whole team back with one click. Keep up to
  5 profiles, for example a main team and a padding team. Open the team edit screen, press
  **Apply** on a profile, then press the game's **Confirm**. If an Uma in a profile no longer
  exists, Trackside tells you instead of saving a broken team.
- **Opponent hunter** refreshes the opponent list until a trainer you name shows up. Enter names
  or trainer IDs, separated by commas, press **Start hunt**, then press the game's reload button
  once. When a match appears it stops and shows a banner, a Windows notification and a flashing
  taskbar button. The opponent list is random, so a trainer can take many refreshes or never show.
- **Auto player** runs Team Trials races back to back until your race points run out. It can stop
  after a set number of races and can use Parfaits.
- **TT Capture** saves every Team Trials result to your local Trackside data folder. It is off by
  default.

## Automation

- **Room finder** refreshes the Room Match list until a room matches your filters. Filter by track,
  surface, distance, season, weather, open slots, career rank requirement and Uma bans. When it
  finds one it can open the room, load a saved team and confirm the entry for you. With **Keep
  signing up until the limit** on, it keeps going until you reach the game's limit of 5.
- **Room watcher** runs every signed-up Room Match race that is ready, one after another. Press
  **Watch ready races** on the Room Match screen. **Skip race playback** shows results only. Press
  **Stop** at any time.
- **Follower pruner** removes your longest-inactive followers when you are near the 1000 cap. Set
  a target, press **Preview prune** to see exactly who would go, and pin anyone you want to keep.
  Nothing is removed until you start it.

## Race Director

- **Freecam** is a chase camera you control during a race. Orbit, zoom, raise or lower it, and
  switch which Uma it follows. Save up to 4 angle presets per course. Every key can be changed under
  **Key bindings**.
- **Race summary** opens when the result screen appears after any race, watched or skipped. It
  shows the field in finish order with times, gaps, popularity and stats. Click a runner to see
  every skill that fired, with the distance and time. Debuffs show who they hit. The numbers come
  from the game's own race data, so they match what happened.
- **Telemetry** is a live race HUD that works with or without the freecam. Panels include a timing
  tower (click a row to follow that Uma), win chances, the followed Uma's stamina, speed and skills,
  a pace graph, a rival comparison and trainer names in lobby races. Turn panels on and off one by
  one or use the **Broadcast** and **Full** presets. Drag a corner to resize any window.

Full guide: [race-director.md](race-director.md).

## Visuals

- **Graphics** raises 3D model quality past the in-game cap and improves textures and shadows.
  **Anti-aliasing** (2x, 4x or 8x MSAA) smooths jagged edges.
- **Colour theme** changes the menu's accent colours, each taken from a famous racehorse's silks.
- **Cloth physics** keeps hair and clothing movement smooth at high frame rates.

## Performance

- **Low resources mode** is for weak PCs. It drops to the lowest 3D quality, turns off shadows and
  anti-aliasing, and lightens cloth physics.
- **Frame rate** has a **Cap FPS** toggle with a 1 to 300 limit, an **Unlimited** option and a
  real measured FPS readout. **V-Sync** can be Off, On or Half. On stops screen tearing and replaces
  the FPS cap.

## Interface

- **Window** has **Always on top**, **Block minimize** and **Screen mode** (Borderless, Exclusive or
  Windowed).
- **Layout** sets the menu key (Insert by default), docks the menu left or right, and has
  **Classic menu**, a plainer menu with the same features.
- **Streamer mode** hides every sign of Trackside on screen. Skips and the speed-up turn off while
  it is on. Your menu key still opens the menu so you can turn it back off.
- **Affinity numbers** show the exact succession affinity on the Legacy Select screen, for the pair
  and for each parent. Drag the numbers anywhere and resize them.
- **Energy counter** shows JP-style `<current> / <max>` energy numbers anchored directly over the
  career energy bar. Tracks training hover previews, drain countdowns, Wit recovery, events,
  Rest/Recreation, and max energy changes. Drag to adjust alignment or resize it.
- **Intro video** plays your own video when the game starts. See
  [custom-intro.md](custom-intro.md).

## Plugins

- **horseACT** saves races, Team Trials and your veterans in the format that viewers such as
  [Hakuraku](https://hakuraku.moe) read. It is made by [ayaliz](https://github.com/ayaliz/horseACT).
  Press **Install horseACT** and Trackside downloads the current release from its author's GitHub
  and runs it from the next start. The same button updates it later. Files go to
  `trackside-races\Saved races\` next to the game. Nothing is downloaded until you press the button.
  If you already load horseACT through Hachimi, Trackside leaves it alone.
- **Legacy race export** and **Legacy veterans export** are Trackside's own older versions of the
  same files, for anyone who doesn't install horseACT. If a viewer says your file is out of date,
  install horseACT.
- **Export veterans (data.json)** writes your roster in the format
  [UmaExtractor](https://github.com/xancia/UmaExtractor) produces. Open the game's Veteran List
  once, then press the button.
- **Companion feed (CarrotBlender)** sends the game's data to companion tools on local UDP port
  17230, the same way the [CarrotBlender](https://github.com/qwcan/CarrotBlender) plugin does, so
  tools that read CarrotBlender work without it. It is on by default.

## About

- **Updates** and the version list (see [Updating](../README.md#updating)).
- **Reset game** takes the game back to the title screen without closing it. Click it twice to
  confirm.
- **Diagnostics** has **Verbose logging** and **Save diagnostic report**. See [Troubleshooting](../README.md#troubleshooting).
