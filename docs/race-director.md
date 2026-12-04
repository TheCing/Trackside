# Race Director

Race Director adds a chase camera and a live race HUD to any race. It only reads the race and
never changes it or its result. Open the Trackside menu with **Insert** and go to the
**Race Director** tab.

---

## The chase camera

**Freecam** is a camera that follows an Uma during a race. You can orbit, zoom, raise or lower the
shot, and switch which Uma it follows. Turn it on under **Race Director → Freecam**. You can turn it
on or off at any point in a race. With it off, the game's own race camera plays.

Hold the left mouse button and drag to orbit. Use the mouse wheel to zoom. Every action also has a
key, and you can change any of them under **Race Director → Key bindings**.

| Action | Default key | What it does |
|--------|-------------|--------------|
| Orbit left / right | Left / Right arrow | Swings the camera around the Uma |
| Zoom in / out | Up / Down arrow | Moves closer or further away |
| Raise / lower | I / K | Lifts or drops the shot |
| Previous / next Uma | [ / ] | Switches which Uma the camera follows |
| Cycle preset | O | Steps through your saved angles |
| Save preset | P | Saves the current angle into the selected preset |

A key shown in red is set for two actions. Pick another key for one of them.

### Angle presets

Each course can keep up to **4 angle presets**. Frame a shot you like and press **Save preset**.
**Cycle preset** steps between them. Every course keeps its own set.

---

## The race HUD

**Telemetry** is a live HUD that works with or without the chase camera. Turn the whole HUD or any
panel on and off under **Race Director → Telemetry**.

- **Timing tower** lists the whole field from the leader down, with time gaps and running style
  colours. The position number flashes green when an Uma gains a place and red when it loses one.
  Click a row to make the camera follow that Uma.
- **Win probability** shows a live win chance for each runner.
- **Main panel** shows the followed Uma's stamina and speed and the skills that fired with their
  effect, for example `+0.35 m/s`.
- **Pace trace** graphs the followed Uma's speed over the whole race. Hover it for the top, average
  and lowest speed.
- **Rival comparison** puts the followed Uma side by side with the runner just ahead.
- **Head marker** puts a marker over the followed Uma's head. It needs the chase camera.
- **Trainer names** appear in lobby races (Team Trials, Champions Meeting, Room Match), with each
  trainer's Umas grouped by colour.

Two buttons at the bottom of **Telemetry** set up the panels in one click. **Broadcast preset
(clean)** keeps a small set for recording, and **Full preset** turns everything on. **HUD scale**
makes the whole HUD bigger or smaller.

Drag a corner of any window to resize it, and drag the window to move it. Sizes and positions are
saved.

---

## Race summary

The **Race summary** opens when the result screen appears after any race, watched or skipped. It
lists the field in finish order with times, gaps, popularity and stats. Click a runner to see every
skill that fired, with the distance and time. Debuffs show who they hit. Turn it on or off under
**Race Director → Race summary**, where **Show last race** also reopens the last one.

---

## Tips

- For clean footage, turn on the chase camera, use **Broadcast preset (clean)**, and save an angle
  preset for each course you record.
- Win probability is a live estimate from pace, stamina and distance. It reacts to what happens in
  the race but can't know which skills will fire later.
