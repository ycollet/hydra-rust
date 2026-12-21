---
name: hydra-sketch
description: Write a Hydra script from a plain-language description, preview it, and run it in the Super Hydra app window. Use when the user asks for a Hydra visual, sketch or patch, a change or variations of one, a video or image export of one, or to open or close the app.
---

# Hydra sketch

Turn the user's description into a working Hydra script, then run it in the app.
Work only in `.scratch/sketches/`. The engine, specs and examples stay unchanged.

Match the request to a path:

| Request | Path |
|---|---|
| A new visual | Steps 1 to 7. |
| A change to the current sketch, such as "faster" or "more blue" | Steps 3 to 7. Edit only the lines the change needs. |
| Variations or scenes, such as "give me four moods" | Steps 1 to 7, then "Variations". |
| A video, GIF-like loop or still image of a sketch | "Export". |
| Open the app, or open a named file | Step 1, then "Open". |
| Close the app | "Close". |

## Chat flow

The user watches the chat, not your terminal. Keep them oriented:

- Act on the request. Choose names, sizes and colors yourself.
  Ask only when a required file is missing, for example the image for "use my photo".
- Before the first build, say it may take a few minutes.
- Lead every reply with the result: the preview image, then one sentence on what it shows.
- Show images inline. Attach the PNG if the chat supports attachments. Otherwise give its path.
- Report failures in one plain sentence, with the fix you tried, not raw logs.

## 1. Build

From the repository root, run `cargo build --release -p hydra-app`.
If `cargo` is missing, use `~/.cargo/bin/cargo`. Rebuild every session, because the app changes often.
Done when the command exits 0 and `target/release/hydra` exists. The steps below call it `hydra`.

## 2. Learn the vocabulary

- `LANGUAGE.md` is the language guide: operators, signals, arrays, sources, audio and `wrap`, with examples.
  The app shows the same guide under Help (`F1`).
- `hydra operators` lists every supported operator and its type. Use only these.
- `specs/operators/<name>.md` gives an operator's exact arguments and behaviour.
  Read `specs/operators/README.md` once for coordinates, colors and chain order.
- `examples/*.js` show idioms. For example, `feedback.js` for trails and `modulate.js` for warping.
  Read the one or two closest to the request.

Learn Hydra only from these files and Hydra's public docs.
`examples/gallery/` holds downloaded scripts under other licences. Leave it unread.

## 3. Write

Write the script to `.scratch/sketches/<short-name>.js`. Git ignores this folder.
Animate with `time` or arrow functions, for example `osc(() => 10 + Math.sin(time) * 5)`.
Keep it self-contained, without `loadScript`.

Choose features by need:

- Repeating edges: `wrap = 'mirror'`. Values are in the `wrap` section of `LANGUAGE.md`.
- An effect no operator gives: approximate with listed operators first.
  Otherwise write a `setFunction` with a short GLSL body. `specs/operators/setFunction.md` lists the allowed GLSL.
  Bodies see only `_st`, `_c0`, `_c1`, `time` and `resolution`. Use `_st` for pixel position.
  Tell the user it is a custom shader.
- Sources, only when the user asks for them:

| Source | Call | Preview |
|---|---|---|
| Image | `s0.initImage('photo.png')` | Works. Use the file the user named. |
| Video | `s0.initVideo('clip.mp4')` | Works. MP4 with H.264 only. |
| Camera | `s0.initCam()` | Live window only. See step 4. |
| Microphone | `a.fft[0]` | Reads 0, so previews look still. |

Relative paths start at the script's folder. Copy or reference the user's file by absolute path.
`initScreen`, `initStream`, browser APIs, P5.js, Three.js and `sum` are unsupported.

## 4. Check

Run `hydra check --strict <file>`.
Done when the script's line starts with `ok` and the exit code is 0.
Otherwise read the error, fix the script and run the check again.
For example, `unknown operator` means pick a listed operator instead.

Camera scripts always fail here, because checks never open cameras.
Check a copy, `<short-name>-check.js`, with the `initCam` line removed. Delete the copy afterwards.
Then skip step 5 and say the preview needs the live window.

## 5. Preview

```bash
hydra render <file> --out .scratch/sketches/<short-name>-preview --size 512x512 --start 2 --frames 3 --fps 1
```

This saves frames at 2, 3 and 4 seconds, so motion shows as change between them.
For feedback scripts, add `--warmup 60` so trails build up first.
View the PNG files and compare them with the request: colors, shapes, density and motion.
Revise and repeat steps 4 and 5 until the frames match the request.
After three revisions, stop and describe the remaining gap to the user.

## 6. Run

Follow "Open" below for the sketch file.

## 7. Reply

For a new sketch, give:

- One preview frame and one sentence on what it shows.
- The script in a `js` code block.
- The file path, and that the window is running it.
- Two or three numbers worth tweaking, and what each changes.
- Next steps the user can ask for: variations, an MP4 export or a change.

For a change, give the preview frame and only the changed lines.

First time in a conversation only, add these tips:

- Keep the window visible beside the chat. macOS does not repaint a covered window.
- `Cmd+Shift+H` hides the code. `Cmd+S` saves and runs edits typed in the window.
- `F1` opens the language help. `Cmd+Shift+C` copies a screenshot to paste into the chat.

## Variations

Write up to 9 variations as a memories file beside the sketch: `.scratch/sketches/<short-name>.memories.json`.

```json
{
  "format": "hydra-native-memories",
  "version": 1,
  "slots": [
    { "slot": 1, "name": "Calm", "code": "osc(10).out()" },
    { "slot": 2, "name": "Loud", "code": "noise(4).kaleid(5).out()" }
  ]
}
```

Run `hydra check --strict` on the memories file. It checks every slot.
For previews, write each slot to `<short-name>-<slot>.js` and run step 5 on it.
Keep slot 1 identical to the sketch file, so the window and the memories agree.

The app does not load memories by itself. Tell the user:
click **Load** in the window's memories section, then press `Cmd+1` to `Cmd+9` to switch scenes.

## Export

Render without a window. For a video:

```bash
hydra render <file> --format mp4 --size 1920x1080 --fps 30 --frames 300 --out .scratch/sketches/<short-name>.mp4
```

- Frames are seconds times frames per second. 300 frames at 30 fps gives 10 seconds.
- Width and height must be even, at most 3840 x 2160. The video has no sound.
- Add `--warmup 60` for feedback scripts. Add `--start <seconds>` to skip a slow intro.
- Add `--bitrate 20M` for detailed scripts such as full-screen `noise`.

For a still image, use `--frames 1 --start <seconds>` and a PNG folder for `--out`.
Add `--tile` for a seamless texture. `--format png16` or `exr` give high bit depth.
Camera and microphone scripts cannot export their live input.

Reply with the file path, its length and size, and attach it if the chat supports it.

## Open

Each window the skill starts has a PID file: `.scratch/sketches/<short-name>.pid`.
A window is open when its PID file exists and `ps -p <pid> -o command=` shows `hydra`.

- Window already open on this file: rewrite the file, and you are done.
  The app rereads it within 200 ms. After an error it keeps the last working visual.
  The clock keeps running, so the change appears without a restart.
- Otherwise start a detached window from the repository root:

```bash
nohup target/release/hydra <file> > .scratch/sketches/<short-name>.log 2>&1 &
echo $! > .scratch/sketches/<short-name>.pid
```

If your shell tool has its own detached mode, use it and record the PID the same way.
Wait 3 seconds, then check the PID with `ps`.
Done when `hydra` is still running. If it exited, report the log contents.

The window's code panel shows the script. Edits typed there change the file only after `Cmd+S`.
If the user saved edits in the window, read the file before rewriting it, and keep their changes.

To open the app without a sketch, use `.scratch/sketches/untitled.js` with one line: `osc().out()`.
To open an existing file the user names, start `hydra <that file>`. Name its PID file after the file.
Open one window per file.

## Close

Close only windows that have a PID file. For any other Hydra window, ask the user to quit it.

1. Read the PID from the file. If the user named no sketch, close every PID file's window.
2. Run `ps -p <pid> -o command=`. Continue only if it shows `hydra`, because PIDs get reused.
3. Run `kill <pid>`, with the number written out. Some shell tools reject `kill $PID`.
4. Check with `ps` that it exited, then delete the PID file and the log.

Done when no PID file remains for the closed windows.
Tell the user that edits typed in the window, but not saved with `Cmd+S`, are lost.
So are memories not saved with the window's **Save** button.

On Windows, start with `Start-Process -PassThru` and close with `Stop-Process -Id <pid>`.
