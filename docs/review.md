# Review a chair at real scale

Use the same `BK_HOME` and session in each shell. Start with a new session name. `session reset` replaces the live scene.

```sh
bk session use study
bk session reset
bk chair --seat-width 0.40 --backrest-angle 12
bk inspect --json
bk preview --view front,right,isometric
```

`preview` renders a copy with CPU lighting and returns a contact sheet. Use `--focus baku-kit/chair/v1/object/seat.cushion` for a close-up or `--wireframe` for edges. Get the ID from `inspect`, not the display label. Each `--json` report includes `data.paths` for the files and `data.settings` for the camera. The CLI works without a browser.

## Match a side image

Use a local PNG or JPEG. Pick the view and alignment yourself. Comparing an image does not infer dimensions, edit the model or generate a mesh.

```sh
bk compare ./refs/chair-side.png --no-preset --view right --opacity 0.45
bk compare --scale 0.95 --translate 12,-4
bk backrest 23
bk compare
```

The second command scales the reference around its center and moves it 12 pixels right and 4 up. The last command repeats the comparison with the saved reference and framing. If the file moves, pass its new path. A missing file does not block editing.

`preview` and `compare` share one preset per session. Explicit options override saved values. Use `--no-preset` to start fresh and replace the preset on success. For orthographic views, `--ortho-scale 1.2` frames 1.2 meters. For perspective, use `--lens 50 --distance 2` (millimeters and meters) instead. `--target 0,0,0.4` sets the camera target in meters.

## Compare widths without switching the working scene

```sh
bk chair --rebuild-as wide --seat-width 0.50
bk compare main wide --no-preset --view front --ortho-scale 1.2 --json
bk history
```

Both sides use the same camera, lighting and scale. The 50 cm cushion should project to 1.25 times the width of the 40 cm cushion. Check `data.measurements` and `data.changes` alongside the side-by-side, overlay and difference images. The working branch remains `wide`. You can also pass revision IDs or names from `bk snapshot save --name NAME`. Branches take precedence over revisions, then snapshots. Temporary snapshots require the original session to still be running.

## Watch edits in a browser

Run `bk viewer --port 7400` in another shell. Open the printed loopback URL, or forward that single port through your sandbox. The page needs WebGL 2, but the modeling host does not need a GPU, desktop or Node.js. Closing the tab or stopping the viewer leaves Baku running.

The browser polls for published files once a second. **Refresh after edit** reflects completed `bk` updates, not a continuous Blender stream. Try `bk switch main`, then `bk undo`. The revision can go backwards while the publication sequence increases. Review comparisons in the browser using the images rendered by `bk compare`; orbiting the 3D view does not rerender those images.

If an edit committed but its preview failed, the viewer keeps the last good frame. Run `bk viewer --refresh` without repeating the edit. If the live scene differs from history after a native script, external `ba` edit, reset, open or snapshot restore, inspect it before running `bk sync` to keep that state. For a pending request, follow `bk history` and the reconciliation instructions instead. External `ba` writes bypass the CLI lock, so finish them before running `bk` commands.

To exercise the full CLI workflow in a temporary workspace, run `python3 tests/workflow.py` with `bk` and Baku 0.7.5 on `PATH`, or set `BK` and `BK_BA` to the executables.

## Compare two motion clips

The paired viewer accepts [character GLBs](clips.md#retarget-without-changing-the-rest-skeleton) as well as mechanical clips. It plays the character's `bk_active_clip`, falling back to the first animation. For walks of 25 and 49 frames at 24 fps, elapsed time 1 s shows 100% and 50%. Normalized 50% shows 0.5 s and 1 s. Compare key poses with a reference video separately at matching timestamps; [hand-key the motion](clips.md#block-a-jump-from-a-visual-reference) before exporting.

From the repository root, run `python3 tests/clips.py --output door-review` with the same executables and a new output directory. This builds the [cabinet](modeling.md#mechanical-motion) in two temporary sessions. Both doors open linearly from 0° to −95° without the drawer track or return stroke. Separate GLBs keep the two sets of `Door` and `Handle` parts independent.

Open [the built viewer](../viewer/dist/index.html) locally and select `fast.glb` on the left and `slow.glb` on the right. To share a view on a static server, put `index.html` beside both files and open `index.html?left=fast.glb&right=slow.glb` over HTTP.

Frame 1 starts at zero seconds. Subtract one from the last frame and divide by the frame rate: 49 frames at 24 fps span two seconds, and 121 frames at 30 fps span four. Pause and scrub to these positions:

| Clock and slider position | Fast door | Slow door |
| --- | --- | --- |
| Elapsed (default), 1 s | Frame 25, 1 s, 50% | Frame 31, 1 s, 25% |
| Elapsed, 3 s | Frame 49, 2 s, held open | Frame 91, 3 s, 75% |
| Normalized, 50% | Frame 25, 1 s, 50% | Frame 61, 2 s, 50% |

Switching clocks pauses playback and keeps the slider position. One step moves one frame on the longer clip's timeline. Use elapsed time to check speed and normalized progress to compare poses. For a [video, pose sheet and trajectories](clip-report.md), track the center of the handle mesh: its object origin sits on the hinge and does not travel with the brass pull.
