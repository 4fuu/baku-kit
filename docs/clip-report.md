# Compare two mechanical or character clips offline

Run from the repository root with Node 20+, Chromium with WebGL 2, and FFmpeg with libx264. Install the viewer dependencies once with `npm ci --prefix viewer`. Set `CHROME` to the browser executable if it isn't `chromium`. The command bundles the pinned Three.js loader locally and talks to a headless browser over a private pipe. It needs no viewer build, server, Baku session or network connection.

```sh
node viewer/scripts/clip-report.mjs fast.glb slow.glb elapsed --part Handle --pivot Motion.Door
node viewer/scripts/clip-report.mjs fast.glb slow.glb normalized --part Handle --pivot Motion.Door --mode normalized
node viewer/scripts/clip-report.mjs walk.glb long-walk.glb feet --part foot.L --pivot hips --mode normalized
```

Use two self-contained `bk export` GLBs. Give exact, unique glTF node names; `--part` must be a descendant of `--pivot` in both scenes and corresponding IDs should agree. Use a new output directory for each run. The command publishes the directory only after rendering and encoding succeed, and refuses to replace a nonempty directory.

- For the first two commands, use [cabinet exports](review.md#compare-two-motion-clips) with one `Motion` animation each. Each `Motion.*` rig needs one rotation or translation track spanning zero through `(bk_frames - 1) / bk_fps` seconds.
- For the third, substitute the two [character walk exports](clips.md#retarget-without-changing-the-rest-skeleton). The report plays `bk_active_clip` or the first animation. A bone without mesh geometry contributes its world origin as `center`. This traces the joint, not the sole. Use [foot_slide](clips.md#measure-sliding-during-contact) to measure ground contact and sliding.

The longer clip sets the report clock. In `elapsed` mode, the shorter clip holds its last pose. At one second, a 49-frame clip at 24 fps is 50% complete and a 121-frame clip at 30 fps is 25% complete. In `normalized` mode, both clips reach 50% at the report midpoint, showing their one- and two-second poses.

| Output | How to read it |
| --- | --- |
| `comparison.mp4` | The left and right inputs share a fixed camera. Each label shows source fps, local seconds and progress. The 30 fps video includes the final pose for one frame. |
| `poses.png` | Five pairs of video frames nearest the start, quarters and end. |
| `trajectories.png` | Both plots use the same scale and the two world axes with greatest combined extent. Dots mark quarter samples of the part center. Crosses mark the rig origin. Held samples overlap. |
| `report.json` | `mode`, `part`, `pivot`, source clocks `left` and `right` (`fps`, `frames`, `duration`), and `samples` at 30 Hz with the last time clamped to the endpoint. Each sample has report `time` and two sides with local `time` in seconds, `progress` from 0 to 1, `center` and `pivot` as glTF world `[x,y,z]` in metres (Y up). |

For a rigid part, the center is the midpoint of its local geometry bounds transformed into world space. The cabinet handle's node origin sits at the hinge, so tracking that origin would hide the swing. For the cabinet in `examples/cabinet.js`, the center traces a 0.55288 m radius around the fixed hinge at `[-0.540, 0.492, 0.234]`.

To check the cabinet exports, use a linear door swing from 0 to −95 degrees with `Handle` as a follower. Run `python3 tests/report.py fast.glb slow.glb` with `ffprobe` available. Add an output directory argument to keep both reports. The test checks every pose against the expected arc within 0.00001 m, the radius and hinge within 0.000001 m, and verifies that invalid inputs leave a good report intact.
