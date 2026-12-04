# Custom intro video

Trackside can play your own video when the game starts. It plays over the splash screens with your
audio track and shows a **START GAME** button in the bottom-right corner to skip into the game.

The intro comes from two files next to `trackside.dll` in the game folder. Trackside reads them
each time the game starts, so you can change them without reinstalling anything.

| File | What it is |
| --- | --- |
| `intro_full.bin` | The video, stored as JPEG frames with a small header |
| `intro_song.ogg` | The audio track (Ogg Vorbis) |

If either file is missing, that part is skipped.

## Make the files from a video

Use [`tools/pack_intro.py`](../tools/pack_intro.py). It needs Python 3.8 or newer and ffmpeg, either
on your PATH or installed with `pip install imageio-ffmpeg`.

```
python tools/pack_intro.py my_video.mp4
```

This writes `intro_full.bin` and `intro_song.ogg` to the current folder. Copy both next to
`trackside.dll` and start the game.

### Options

```
python tools/pack_intro.py my_video.mp4 --res 1920x1080 --fps 30 --out C:\path\to\game
```

| Option | Default | Notes |
| --- | --- | --- |
| `--res` | `2560x1440` | Frame size as `WxH`. Any size works. |
| `--fps` | `60` | Frames per second |
| `--quality` | `4` | JPEG quality, from `2` (best) to `31` (worst) |
| `--out` | Current folder | Where the two files are written |

Common sizes:

```
--res 1280x720     # 720p, smallest file and lightest to play
--res 1920x1080    # 1080p, a good middle ground
--res 2560x1440    # 1440p, sharpest (the default)
```

The video is stretched to fill the screen, so use the same shape as your display. Most screens are
16:9, like all three sizes above. There is no gain in going larger than your screen. The file just
gets bigger.

### File size and smooth playback

The video is decoded while it plays, so only a few frames are in memory at once. Size and frame
rate mostly change how big `intro_full.bin` is and how much work your CPU does. For example, a
110 second clip at 2560x1440 and 60 fps is about 1.2 GB.

If playback stutters, lower `--res` or `--fps` and make the files again.

## Removing the intro

Delete `intro_full.bin` and `intro_song.ogg` from the game folder. The game then starts normally.
**Interface → Intro video** in the menu shows whether an intro was found and can replay it.

## About the content

Trackside includes no video or audio. `pack_intro.py` makes the two files on your PC from whatever
video you give it. You are responsible for what you use. Don't share the files if you don't have
the right to share the video they came from.
