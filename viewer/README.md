# Baku Kit Viewer

Phase 1 browser client for reviewing Baku Kit scenes. It is a single TypeScript + Three.js application that builds to one offline, self-contained file: [`dist/index.html`](dist/index.html). JavaScript, CSS, Three.js, the variable fonts, the app icon, and third-party license notices are all embedded. No Node runtime, CDN, or external asset host is needed after the build.

This directory contains the browser client only. The Rust host and server are separate concerns.

## Compare two animations

Open `dist/index.html` directly and choose a GLB on each side. Files stay in the browser. From the hosted viewer, choose **Review → Compare two animated GLBs** (`?clips`). To preload a pair over HTTP, put the files beside the HTML and open `index.html?left=fast.glb&right=slow.glb`. Each name must start with an ASCII letter, digit, `_` or `-`, may also contain dots, and must end in `.glb`. Clip review skips manifest polling.

Use self-contained [Baku mechanical exports](../docs/modeling.md#mechanical-motion) with one `Motion` animation. Each mechanical controller must have exactly one rotation or translation track spanning zero to `(bk_frames - 1) / bk_fps` seconds using the scene extras. The viewer identifies controllers by their `baku-kit/motion/v1/` IDs on top-level groups without a mesh. Missing clocks, dropped channels, tracks bound to ordinary parts and inconsistent track times stop playback.

Drag or zoom either side to move the shared camera. Play, pause, scrub and step control both clips. The longer clip sets the slider range, playback duration and step size (one of its frames; left wins ties). The other mixer interpolates at the mapped time. Each readout shows seconds, the one-based frame at or immediately before that time, and progress. Scrubbing, stepping and switching modes pause playback. Switching keeps the slider position. Play at the end restarts both clips.

- **Elapsed** matches seconds and holds the shorter clip at its last pose. With 49 frames at 24 fps and 121 at 30 fps, slider frame 31 shows one second on each side: 50% and 25%.
- **Normalized** matches progress. At slider frame 61 both clips are halfway through: one second on the left and two on the right.

## Embedding contract

Serve `dist/index.html` as the response for the viewer route. The client resolves `manifest.json` relative to `document.baseURI`, so serving the page at `/` makes it read `/manifest.json`, while serving it at `/viewer/index.html` makes it read `/viewer/manifest.json`. It never writes to the server.

```json
{
  "scene": "Atelier chair",
  "sequence": 12,
  "head": "rev-0012",
  "displayed": "rev-0011",
  "glb": "assets/revisions/rev-0011/chair.glb",
  "comparison": {
    "left": "assets/compare/left.png",
    "right": "assets/compare/right.png",
    "overlay": "assets/compare/overlay.png",
    "difference": "assets/compare/difference.png",
    "opacity": 0.58
  },
  "error": "Optional preview error text"
}
```

- `scene` is the visible scene label, `sequence` is the server's manifest sequence, and `head` / `displayed` are revision labels. `displayed: null`, `glb: null`, and `comparison` omitted are all valid. Empty-string `displayed` / `glb` values mean "no frame yet" and are normalized to `null`; the viewer never tries to fetch an empty URL.
- If no frame has ever succeeded, the manifest may carry `error` together with `displayed: ""` and `glb: ""`. The viewer shows the blocking manifest error card, performs no GLB request, and recovers automatically on the next successful manifest even when `sequence` and `head` are unchanged.
- Manifest change detection uses the scene, `head`, `displayed`, `glb`, comparison URLs/opacity, and `error`, not `sequence`/`head` alone. A retry or republish with the same `sequence` and `head` but a different immutable GLB or comparison URL is therefore applied: a new GLB URL loads and swaps in (keeping the camera and any older model until ready), and a changed comparison updates the overlay/board.
- **Fresh** (`Up to date` in the UI) means `displayed === head` and the displayed GLB is on screen. The status area always shows the visible detail **`Refresh after edit`** because this view reflects Baku Kit publications in `manifest.json`, not direct or unsaved edits in Blender. **Stale** means `displayed` is non-null and differs from `head`; the viewer keeps displaying the available GLB, marks the status amber, and explains the revision gap.
- **Empty** means the manifest has no `glb` and nothing is displayed. **Loading** covers both the first model and updates while an older model remains visible. **Error** covers `error` in the manifest, a failed GLB request, or a failed GLB parse. **Reconnecting** retains the last known manifest/model while polling retries.
- `comparison.overlay` is the CLI-composited overlay image with the chosen opacity already baked in. The viewer validates and resolves the field as part of the manifest contract but never layers `overlay.png` again, so there is no double application. `Ref` overlays the aligned `comparison.right` render on the 3D stage; the interactive `Compare` → `Overlay` view composites `comparison.right` over `comparison.left` so `0` shows pure left and `1` shows pure right for opaque frames. Both use the same opacity value, defaulting to `comparison.opacity` clamped to 0–1. Alpha in either PNG is respected through normal source-over compositing (effective top-layer alpha is opacity times the right image's alpha), matching the CLI overlay composite at the default.
- Revision labels `rev-NNNNNN[-N]` are shown in full (`rev-000002` and `rev-000003` stay distinct) in the header, banners, and loading/error cards. Only long non-revision identifiers such as content hashes are shortened to eight characters.
- `image` and `glb` values must be **same-origin relative URLs** (for example `assets/chair.glb`). Absolute URLs, protocol-relative URLs, root-relative `/...` values, backslashes, and non-HTTP schemes are rejected as manifest errors. They are resolved relative to the manifest URL. Values are treated as immutable: GLB bytes are cached (up to 8 entries, LRU) and images use normal browser caching.
- Asset names should use an immutable URL per content revision, for example `assets/revisions/<revision>/chair.glb`.
- When embedded in a page with a Content-Security-Policy, allow the inline style/script blocks, `data:` fonts and icon, and same-origin fetches for `manifest.json` and assets. WebGL 2 is required.

### Polling and race handling

`ManifestPoller` sends serialized `GET` requests to relative `manifest.json` every second with `cache: "no-store"` and a fresh `_` nonce so responses are never reused from HTTP cache. Only one manifest request is in flight at a time. A rollback to a lower `sequence` is accepted because each completed poll is the newest observation. Failures switch to reconnect state with 1, 2, 4, then 6 second retry backoff; success resets the interval and clears the error. Returning to the tab or regaining network triggers an immediate poll.

`LatestLoad` tags every GLB request with a monotonically increasing token, aborts the previous request when a new target starts, and rechecks the token after fetch and parse. A response is discarded if a newer target or a rollback has started since it was requested, even when an older and a newer request share the same immutable URL. Late parsed scenes are disposed without touching the rendered model or camera. A failed late request never becomes an error banner, and progress from a superseded request is ignored.

If the manifest keeps an older GLB available while the next revision renders, the viewer labels the update, keeps the old model and current camera, and swaps the model only when the new GLB parses successfully. Clearing or replacing the model never refits the camera; only the first model ever receives an automatic initial fit.

## Interactions

- **3D viewport:** left-drag orbit, right-drag pan, wheel zoom; touch uses one-finger orbit and two-finger pan/pinch. OrbitControls allows polar angles from `0` (top) through `π/2` (horizon). `Iso`, `Front`, `Side`, and `Top` presets use true axis directions: in Three/glTF Y-up coordinates Front looks from `+Z`, Side from `+X`, and Top from `+Y` (the Blender front/right/top conventions); no tilt is applied in perspective or orthographic mode. `Fit` frames the whole model; `Ortho` toggles an orthographic camera while preserving position and target. `Dims` toggles X/Y/Z dimension guides and projected labels; `Wire` toggles wireframe on all glTF materials.
- **Parts:** the hierarchy reflects glTF node grouping. `bk_label` node extras (`userData.bk_label`) are preferred as the human display name, then a readable Blender/GLTF node name, then `bk_id`. `bk_id` node extras (`userData.bk_id`) are part identity only when they are exact non-empty strings; numeric or other values are rejected and strings are preserved without trimming, matching CLI selection identity. Clicking a row or a mesh selects the part, updates the selection box and dimension guides, and shows Blender dimensions, triangle count, and materials. Double-clicking a row or mesh selects and focuses it. Container nodes without their own mesh are still inspectable. When a refreshed model replaces the previous GLB, the selected part is restored by string `bk_id` even if its label or node order changed, or by matching id and name when `bk_id` is absent; the selection clears when no matching identity remains. Primitive meshes for multi-material glTF meshes are folded into their owning node using `GLTFParser.associations` (objects with `meshes` + `primitives` and no `nodes` association); a structural fallback handles plain Object3D trees without associations, including an unsuffixed first primitive such as `BK_Chair_Backrest_Frame_Mesh` followed by `BK_Chair_Backrest_Frame_Mesh_1`.
- **Keyboard:** Up/Down/Home/End move through visible hierarchy rows, Right expands or enters children, Left collapses or moves to the parent, Enter/Space selects the focused row. Escape clears selection or closes the licenses dialog. Opacity sliders are native range inputs with arrow-key support.
- **Reference overlay:** when `comparison` is present, `Ref` (or the Review tab switch) layers the aligned `comparison.right` image over the 3D stage at the shared opacity. The precomposited `comparison.overlay` image is not used here. Opacity defaults to `comparison.opacity` clamped to 0–1; changing the comparison or its opacity resets the default, while manifest updates with an unchanged comparison keep the user's adjusted value.
- **Variant review:** the `Compare` mode opens a board inside the viewport with `Side by side` (`left` / `right`), `Overlay` (`left` as the base layer with `right` stacked over it at the shared opacity), and `Difference` (`difference`) views. At opacity `0` Compare Overlay shows pure left, at `1` it shows pure right for opaque frames, and at the manifest default it matches the CLI composite including PNG alpha. `comparison.overlay` is never layered on top of this stack. Matched images are rendered with `object-fit: contain`; failed images show an inline fallback. Switching modes, tabs, selection, wireframe, dimensions, and opacity never changes the 3D camera.
- **Licenses:** the footer opens the embedded third-party notices (Three.js MIT and the two bundled fonts under SIL OFL 1.1). The modal traps focus, closes on Escape/backdrop/close button, and restores focus.

## 3D conventions

- glTF is Y-up. Three.js renders the supplied coordinates unchanged, including real scale; the viewer does not rescale or recenter models.
- Display dimensions follow Blender's meter axes: **X = width**, **Y = depth**, **Z = height**. Because glTF is Y-up, width is Three.js X, depth is Three.js Z, and height is Three.js Y. Labels use meters with three decimals (`0.580 m`). Bounds use precise per-vertex transforms (`Box3.setFromObject(object, true)`) for both the model and each part, so rotated asymmetric meshes do not report inflated AABB-of-AABB dimensions. Triangle counts are computed from index counts or position counts per mesh. Only standard glTF 2.0 GLBs are supported; Draco, Meshopt, and KTX2 decoders are not bundled.
- A 5-part-per-grid-step heuristic sizes the floor grid and shadow rig from each model's bounding box. The camera uses a 34° perspective FOV by default and keeps its clipping range wide enough for replacement models.
- The camera is preserved through selection, focus-independent updates, comparison mode, manifest polling, empty states, errors, reconnects, and rollbacks. `Fit`, presets, part focus, and new first-time framing are explicit camera moves.

## Loading, empty, error and reconnect states

- Initial connecting state shows a centered loading card over the stage.
- Empty manifests show a `No geometry yet` card with head/displayed metadata.
- First-model GLB loading shows a progress track; updates with an existing model show a non-blocking `Updating` banner with old/new revisions and a progress bar.
- `error` in the manifest shows a blocking error card when nothing is displayed (including the first-frame `error` + empty-string `displayed`/`glb` case), or an error banner over the current/old model when something is on screen. If that manifest also reports an older displayed revision, the stale notice stays visible alongside the error banner and names both revisions. Failed GLB requests and parse failures show `Load failed` with `Retry load`; with an old model on screen the error is a banner, without one it is a blocking card. The next successful manifest replaces either state without a reload.
- Reconnect state shows `Reconnecting` in the status pill and a banner with `Retry now` when a previous model is on screen; a fresh page that cannot reach the manifest shows a blocking reconnect card. After recovery, a toast confirms reconnection and the queued revision is applied without resetting the camera.
- Stale state keeps the stale model interactive, marks `SHOWN` differently from `HEAD`, shows an amber `Stale preview` badge, and adds a banner naming both revisions.
- The header status cluster pairs the state pill (`Up to date`, `Updating`, `Stale preview`, `Reconnecting`, `Error`, and so on) with the always-visible detail `Refresh after edit`, making clear that updates arrive through Baku Kit manifest publications rather than direct Blender edits.

## Read-only inspection hook

For QA and embedding diagnostics the page exposes a frozen, read-only object:

```js
window.__bakuViewer.version
window.__bakuViewer.getSnapshot()
```

`getSnapshot()` returns serializable viewer state including connection/status, manifest fields, resolved comparison URLs, mode/tab/overlay/wireframe/dimensions/projection, model phase and ready/target URLs and revisions, camera position/target/zoom/FOV, part summaries, selected part, expanded tree ids, and modal state. It cannot change viewer state.

## Development

Requirements: Node.js 20 or newer (verified with Node 26) and npm. The lockfile is `package-lock.json` and pins Three.js `0.187.0` plus build/test tooling.

```sh
cd viewer
npm ci
npm run check       # typecheck, unit tests, build, and dist verification
npm test            # unit tests (manifest, poller, latest-load, status, format, model index)
npm run build       # writes only dist/index.html
npm run verify:dist # checks the single-file/offline/license invariants
```

`npm run build` uses esbuild in memory, bundles Three.js (`GLTFLoader`, `OrbitControls`, `RoomEnvironment`), inlines CSS and both Latin woff2 fonts as data URLs, composes the notices from `licenses/`, and writes a deterministic `dist/index.html`. It embeds no timestamps, host paths, or git SHAs, so rebuilding the same lockfile and sources produces the same bytes. The verifier checks that `dist/` contains only `index.html`, that there are no external `<script src>`, `<link href>`, `@import`, remote CSS `url()`, absolute `fetch()`, or CDN hostnames, that JS/CSS are inline and fonts are data URLs, and that the embedded license JSON contains the Three.js MIT and font OFL notices.

### Layout

```text
viewer/
  src/
    manifest.ts      shape validation, relative-URL resolution, signatures
    poller.ts        serialized uncached polling with backoff
    latest-load.ts   token-gated latest-only async loader
    status.ts        pure status derivation and labels
    format.ts        Blender dimension mapping and display formatting
    model-index.ts   hierarchy, bk_label/bk_id, association folding, precise bounds, disposal
    scene-view.ts    Three.js renderer, camera, OrbitControls, picking, guides
    app.ts           state machine, DOM rendering, events, snapshot hook
    icons.ts         inline SVG icon set
    index.template.html, styles.css
    main.ts          boot + fatal fallback
  scripts/build.mjs, scripts/verify-dist.mjs
  assets/fonts/      Space Grotesk and JetBrains Mono variable woff2 subsets
  licenses/          MIT (three.js), OFL 1.1 (fonts)
  tests/             Vitest unit tests
  dist/index.html    committed self-contained build output
```

The test fixtures used during development (parametric chair GLBs, a deliberately corrupt GLB, a real Baku-exported chair GLB, opaque red/blue and alpha comparison images, and a temporary HTTP harness) live outside version control and outside the shipped bundle; the bundle contains no fixture data.
