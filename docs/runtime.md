# Baku 0.7.5 runtime setup and checks

Baku Kit uses a separately installed upstream Baku runtime. These installation steps and measurements cover Linux x64. The headless CPU workflow also passed on a clean macOS ARM64 VM. GPU rendering was not tested.

## Pinned release

- Repository: `anomalyco/baku`
- Release: `v0.7.5` (2026-12-18)
- Commit: `96647733b5438ff77f45c22152ed730d3c9187bf`
- Version output: `ba 0.7.5 (9664773 2026-12-18)`
- Tested asset: `baku-0.7.5-linux-x64.tar.zst`
- Download size: 342,579,648 bytes (327 MiB)
- SHA-256: `6fb277ebde27c2454645a63e68ce93a7a7e7de82766e4c98cf35bc5a19a32ac5`
- Unpacked size: 1,041,054,916 bytes (`du -sb`; 999 MiB allocated on disk per `du -sh`)

The macOS check used `baku-0.7.5-darwin-arm64.tar.xz` (SHA-256 `6d278515793cb5ca39c594d6fa61fb11cb85b132c10b142ef58158d70b4552af`) from the same signed release. Windows x64 remains untested.

## Prerequisites

- Linux x86_64 with glibc 2.28 or newer.
- `gh` authenticated to GitHub for `gh release download`, plus `sha256sum`, `zstd`, `tar`, OpenSSL 3, and `jq` on `PATH`. `magick` (ImageMagick) is optional for inspecting PNG pixel statistics.
- The X11 and OpenGL client libraries stock Blender links against (`libX11`, `libXext`, `libSM`, `libICE`, `libGL`). `ldd` reported no missing entries on this orb. If libraries are missing, upstream's installer lists `libx11-6 libxext6 libsm6 libice6 libgl1` for Debian/Ubuntu.
- On Linux without a GPU (no hardware Vulkan device), `bk edit remesh` (`mesh.remesh`) additionally requires `libvulkan1` and `mesa-vulkan-drivers` for Mesa's software Vulkan (`lvp`) ICD. Install them with `sudo apt-get install -y libvulkan1 mesa-vulkan-drivers`; otherwise remesh fails. CPU rendering and the other CLI commands do not require a Vulkan device.
- For calling `ba` by name, the link directory (`$HOME/.local/bin` by default) must be on `PATH`: `export PATH="$HOME/.local/bin:$PATH"`. The commands below use `$BA` directly so they work even when an existing `ba` link is kept.
- A private, writable runtime directory with a short path for UNIX sockets. Use `BAKU_RUNTIME_DIR` or `--runtime-dir`; it is separate from the install prefix.

## Install and verify

Run these blocks in one shell. The working directory comes from `mktemp`, and existing version directories and links are never removed or replaced.

```sh
set -eu
VERSION=0.7.5
REPO=anomalyco/baku
PLATFORM=linux-x64
ARCHIVE="baku-${VERSION}-${PLATFORM}.tar.zst"
PREFIX="${BAKU_PREFIX:-$HOME/.local/share/baku}"
LINK_DIR="${BAKU_LINK_DIR:-$HOME/.local/bin}"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/baku-setup.XXXXXX")"
RELEASE_DIR="$WORK/release"
UNPACK_DIR="$WORK/unpack"
mkdir -p "$RELEASE_DIR" "$UNPACK_DIR"
```

Download the pinned asset, manifest, and signatures with `gh release download`:

```sh
gh release download "v${VERSION}" --repo "$REPO" --dir "$RELEASE_DIR" \
  --pattern "$ARCHIVE" --pattern SHA256SUMS \
  --pattern SHA256SUMS.sig --pattern SHA256SUMS.sshsig
```

Verify the archive against the manifest. Expected output: `baku-0.7.5-linux-x64.tar.zst: OK`.

```sh
(cd "$RELEASE_DIR" && grep "  ${ARCHIVE}\$" SHA256SUMS | sha256sum -c -)
```

Verify the manifest's ed25519 signature with the release public key from upstream's `install.sh` at `v0.7.5`. Expected output: `Signature Verified Successfully`.

```sh
printf -- '-----BEGIN PUBLIC KEY-----\n%s\n-----END PUBLIC KEY-----\n' \
  'MCowBQYDK2VwAyEAAt8jJobLcHiZpA1WliDab0u/OZu5Zi4y8ojh+4AwpPs=' \
  > "$RELEASE_DIR/release.pub"
openssl pkeyutl -verify -pubin -inkey "$RELEASE_DIR/release.pub" \
  -rawin -in "$RELEASE_DIR/SHA256SUMS" \
  -sigfile "$RELEASE_DIR/SHA256SUMS.sig"
```

Unpack into the versioned prefix without overwriting existing files, then create `current` and `ba` links only when absent:

```sh
TARGET="$PREFIX/versions/${VERSION}"
if [ -e "$TARGET" ] || [ -L "$TARGET" ]; then
  echo "Keeping existing $TARGET; not overwriting" >&2
else
  mkdir -p "$PREFIX/versions"
  zstd -dcq "$RELEASE_DIR/$ARCHIVE" | tar -xf - -C "$UNPACK_DIR"
  mv "$UNPACK_DIR/baku-${VERSION}-${PLATFORM}" "$TARGET"
fi
BA="$TARGET/bin/ba"
case "$("$BA" --version)" in
  "ba ${VERSION} "*) ;;
  *) echo "Unexpected runtime version; refusing to continue" >&2; exit 1 ;;
esac

if [ ! -e "$PREFIX/current" ] && [ ! -L "$PREFIX/current" ]; then
  ln -s "versions/${VERSION}" "$PREFIX/current"
fi
mkdir -p "$LINK_DIR"
if [ -e "$LINK_DIR/ba" ] || [ -L "$LINK_DIR/ba" ]; then
  echo "Keeping existing $LINK_DIR/ba; use $BA or update that link separately" >&2
else
  ln -s "$BA" "$LINK_DIR/ba"
fi

"$BA" --version
ldd "$TARGET/bin/ba-daemon" | grep 'not found' || true
```

If `$PREFIX/current` or `$LINK_DIR/ba` already existed, they were left untouched; use `$BA` (or update those links deliberately). `ldd ... | grep 'not found'` should print nothing. Smoke-test a private runtime root:

```sh
RT="$(mktemp -d "${TMPDIR:-/tmp}/baku-smoke.XXXXXX")"
"$BA" --runtime-dir "$RT" --session check session.reset --width 320 --height 180
"$BA" --runtime-dir "$RT" --session check session.shutdown
```

Stop and keep the previous runtime pin if the checksum or signature fails.

## Install the Rust CLI and check the connection

From the repository root, use a current stable Rust toolchain. The compiled viewer is included, so this step needs no Node.js installation.

```sh
cargo install --locked --path .
export PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"
export BK_BA="$BA"
bk doctor
```

`BK_BA` selects the executable. If unset, `bk` finds `ba` on `PATH`. Keep `BK_HOME` (default `~/.baku-kit`) consistent across shells. It holds the live runtime, locks, history and previews. On Unix, the socket path including the runtime suffix must fit in 100 bytes. If `doctor` reports `session_socket`, choose a shorter private `BK_HOME`. A new home does not see the previous workspace. For temporary preview and export sessions, keep `TMPDIR` short too.

Use a fresh session for this smoke test. `bk render` uses the scene's camera and lights. For a static GLB workflow, keep them in a separate review copy or use `bk preview`, which sets up its own copy.

```sh
export BAKU_GPU=0
bk --session check session reset
bk --session check script - <<'JS'
bpy.ops.mesh.primitive_cube_add({location:[0,0,0]});
const seat = C.active_object;
seat["bk_id"] = "seat";
seat.dimensions = [1.5, 0.8, 0.25];
const camera = D.objects.new("Camera", D.cameras.new("Camera"));
C.scene.collection.objects.link(camera);
camera.location = [4,-4,3];
camera.rotation_euler = [1.1,0,0.785];
C.scene.camera = camera;
const sun = D.objects.new("Sun", D.lights.new("Sun", "SUN"));
C.scene.collection.objects.link(sun);
sun.data.energy = 5;
C.view_layer.update();
return seat.name;
JS
bk --session check render --width 160 --height 120 --samples 4 --path "$WORK/check.png"
bk --session check inspect
```

For native `ba` commands while the session is running, supply the same session name and the runtime directory from `bk --json doctor`. `bk` sets its own runtime directory regardless of `BAKU_RUNTIME_DIR`.

```sh
RT=$(bk --json doctor | jq -r .data.runtime_dir)
"$BK_BA" --runtime-dir "$RT" --session check --no-start session.info
bk --session check session close
```

## Measured environment

- Orb: Debian GNU/Linux 13 (trixie), Linux 6.1.190+ x86_64
- Resources: 2 vCPU, 3.8 GiB RAM, no swap, 64 GB filesystem with 60 GB available
- GPU: none (`/dev/dri` absent, no `nvidia-smi`); `ba gpu status` showed two empty slots and sessions reported `gpu.enabled: false`
- OS page cache was warm; the cold-start figure measures process and runtime startup, not cold-disk I/O

## Measurements

Each trial used a fresh empty runtime directory and `session.reset --width 320 --height 240`, created the lit scene below, then rendered the first Cycles CPU preview (`320x240`, `16` samples, view `[2.2, -3.2, 2.4]` to `[0, 0, 0.15]`).

| Measurement | Result |
| --- | --- |
| Cold start to usable session (`session.reset`) | 0.162-0.181 s across 3 trials (median 0.174 s) |
| Daemon RSS after reset | 253,092-253,380 KiB (~247.3 MiB); VmHWM matched VmRSS |
| First CPU preview wall time | 1.274-1.457 s across 3 trials (median 1.360 s); server `elapsed_ms` 1270.75-1453.69, `render_ms` 1205.16-1387.56; `first_render_in_session: true` |
| Daemon RSS after first preview | 426,556-428,616 KiB (~418.0 MiB); VmHWM matched VmRSS |
| Preview image | 320x240 RGBA PNG, 74,336 bytes; alpha always 255; RGB mean 0.509, maximum 0.847; 10,136 of 76,800 pixels are black background and 66,664 (86.8%) have nonzero RGB. Visually inspected: lit orange `Seat` block with shading on a gray ground plane. |
| Active empty runtime root | 80 KiB allocated on disk |
| Durable lit scene `.blend` | 497,469 bytes; the temporary `base` snapshot was also 497,469 bytes |

**Sizing recommendation for this Phase 0 workload:** 2 vCPU, 4 GiB RAM, and 8 GiB free disk are sufficient on this orb for headless editing and small CPU previews (observed peak ~0.42 GiB RSS, ~1.0 GiB unpacked runtime, and ~1.4 s to first preview). Larger scenes, many concurrent sessions, and GPU rendering were not measured.

## Lit scene and runnable checks

These commands assume `BA`, `PREFIX`, and the installed runtime from the previous sections. The scene uses an orange Principled material, a gray ground plane, and key and fill area lights so Cycles CPU renders a lit image rather than an unlit black frame.

```sh
PREFIX="${BAKU_PREFIX:-$HOME/.local/share/baku}"
BA="${BA:-$PREFIX/versions/0.7.5/bin/ba}"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/baku-check.XXXXXX")"
RT="$WORK/runtime"
OUT="$WORK/out"
mkdir -p "$RT" "$OUT"

cat > "$WORK/lit-scene.js" <<'JS'
bpy.ops.mesh.primitive_cube_add({size: 1});
const seat = C.active_object;
seat.name = 'Seat';
seat.scale = [1.2, 0.8, 0.2];
seat.location = [0, 0, 0.1];
const seatMat = D.materials.new('SeatMat');
seatMat.use_nodes = true;
const seatBsdf = seatMat.node_tree.nodes.get('Principled BSDF');
seatBsdf.inputs.get('Base Color').default_value = [0.8, 0.25, 0.08, 1];
seatBsdf.inputs.get('Roughness').default_value = 0.35;
seat.data.materials.append(seatMat);

bpy.ops.mesh.primitive_plane_add({size: 6, location: [0, 0, 0]});
const ground = C.active_object;
ground.name = 'Ground';
const groundMat = D.materials.new('GroundMat');
groundMat.use_nodes = true;
const groundBsdf = groundMat.node_tree.nodes.get('Principled BSDF');
groundBsdf.inputs.get('Base Color').default_value = [0.22, 0.22, 0.22, 1];
groundBsdf.inputs.get('Roughness').default_value = 0.8;
ground.data.materials.append(groundMat);

bpy.ops.object.light_add({type: 'AREA', location: [3, -4, 5]});
const key = C.active_object;
key.name = 'KeyLight';
key.data.energy = 900;
key.data.shape = 'DISK';
key.data.size = 4;
key.rotation_euler = new Vector([0, 0, 0.1]).sub(key.location).to_track_quat('-Z', 'Y').to_euler();

bpy.ops.object.light_add({type: 'AREA', location: [-4, -2, 3]});
const fill = C.active_object;
fill.name = 'FillLight';
fill.data.energy = 250;
fill.data.size = 5;
fill.rotation_euler = new Vector([0, 0, 0.1]).sub(fill.location).to_track_quat('-Z', 'Y').to_euler();
return {objects: D.objects.length};
JS
```

Start the session, create the scene, snapshot it, and render the preview:

```sh
"$BA" --runtime-dir "$RT" --session lab session.reset --width 320 --height 240
"$BA" --runtime-dir "$RT" --session lab script.run --path "$WORK/lit-scene.js"
"$BA" --runtime-dir "$RT" --session lab snapshot.save --name base
"$BA" --runtime-dir "$RT" --session lab render.frame --json \
  "{\"engine\":\"CYCLES\",\"device\":\"CPU\",\"width\":320,\"height\":240,\"samples\":16,\"view\":{\"location\":[2.2,-3.2,2.4],\"target\":[0,0,0.15]},\"attach\":\"none\",\"path\":\"$OUT/preview.png\"}"
magick "$OUT/preview.png" -alpha off -format 'mean=%[fx:mean] max=%[fx:maxima]\n' info:
```

Reconnect from another shell with the same `RT` and `--session lab` (no `session.open`), edit the part, compare to the snapshot, restore it, save a durable `.blend`, shut down, and reopen without a GPU:

```sh
# Reconnect (can be run in a separate shell with the same RT and BA):
"$BA" --runtime-dir "$RT" --session lab session.info
"$BA" --runtime-dir "$RT" --session lab script.run \
  --code "const ob = D.objects['Seat']; ob.scale = [1.4, 0.8, 0.2]; return [ob.scale[0], ob.scale[1], ob.scale[2]];"
"$BA" --runtime-dir "$RT" --session lab scene.object_inspect --name Seat
"$BA" --runtime-dir "$RT" --session lab snapshot.diff --name base
"$BA" --runtime-dir "$RT" --session lab snapshot.restore --name base
"$BA" --runtime-dir "$RT" --session lab scene.object_inspect --name Seat
"$BA" --runtime-dir "$RT" --session lab session.save --path "$OUT/lab-scene.blend"
"$BA" --runtime-dir "$RT" --session lab session.shutdown
BAKU_GPU=0 "$BA" --runtime-dir "$RT" --session reopened session.open --path "$OUT/lab-scene.blend"
"$BA" --runtime-dir "$RT" --session reopened scene.object_inspect --name Seat
"$BA" --runtime-dir "$RT" --session reopened session.info
"$BA" --runtime-dir "$RT" --session reopened session.shutdown
```

Observed results:

- Reconnect reused the running session without `session.open`; the edit changed `Seat` scale to `[1.4, 0.8, 0.2]` and world bounds x to `[-0.7, 0.7]`. `snapshot.diff` listed `Seat` as changed; `snapshot.restore` returned scale `[1.2, 0.8, 0.2]` and bounds `[-0.6, 0.6]`.
- `session.save` wrote a 497,469-byte durable `.blend`. `session.shutdown` deleted the temporary snapshot scratch directory while the `.blend` remained. `session.open` with `BAKU_GPU=0` took 0.188 s, reported `gpu.enabled: false`, reopened `Seat` with the same dimensions and part identity, and re-rendered the same lit preview.

### Job control and native geometry subscription

- Separate background `render.sequence` jobs in named sessions were isolated: a 2-frame CPU job finished in 0.862 s, an unrelated `scene.inspect` in another session returned in 0.789 s while a long render ran, and `job.cancel` followed by `job.wait` moved the long job to `cancelled` with 0 frames written. A background job holds its session; use another named session for concurrent scene work.
- A direct local socket client read `sessions/<name>.json` and connected to `socket_path` with `protocol: 6`, sending `session.watch` with the session token and `interval_ms: 40`. It received a full `baku.scene-delta/1` snapshot (revision 1) with a valid mesh payload, a revision 2 transform-only patch after a location edit, a fresh full snapshot (revision 1) after reconnect with the updated matrix and mesh resent, and a new mesh payload after a vertex edit. Mesh payload length validated as `8 + 24*V + 13*T` for `V=8`, `T=12` (356 bytes). One-shot `scene.snapshot` also worked. No broker or GPU was needed.
- For a running session, `ba session watch NAME --once --format json` returns a `baku.scene-delta/1` snapshot. Omit `--once` to stream updates. The CLI uses two words; `session.watch` is the socket command. Binary `BKU1`, farm-broker watch, paired peers, and remote transport were not tested.

## Constraints and fallbacks

- **Platform scope:** the full runtime suite ran on Debian 13 x64. On a clean macOS 27.3 ARM64 VM, `bk` at `a884cd4` reconnected across shells, restored a snapshot, rendered a 160 × 120 Cycles CPU image and reopened the edited `.blend` after shutdown. Both macOS and Linux read the saved part `seat` as 1.5 × 0.8 × 0.25 m, with X bounds 0.25 to 1.75 m. This Mac check did not cover the viewer, background jobs or GLB export.
- **CPU-only previews:** on this GPU-less session, `render.frame --preset workbench --device CPU` failed with exit 2 `VALIDATION_ERROR` because Workbench runs on the GPU, and direct socket `scene.preview` returned `{"error":"[InternalError] renderer not installed"}`. Use `render.frame` with `engine: "CYCLES"`, `device: "CPU"`, and the scene engine path as shown above. GPU engines and render workers were not tested. For voxel `mesh.remesh` on GPU-less Linux, install `libvulkan1` and `mesa-vulkan-drivers` for software Vulkan as noted under Prerequisites; with those packages installed, `bk edit remesh` succeeded in the documentation checks.
- **Live geometry fallback:** direct local socket subscription works without a GPU or broker. If it is unavailable, mismatched, or stale, reconnect for a full snapshot, request one-shot `scene.snapshot`, or refresh with `scene.inspect`/`scene.object_inspect` after edits; label that fallback as refresh-after-edit, not live preview.
- **Snapshots and durable state:** snapshots are temporary and deleted by `session.shutdown`; save a durable `.blend` with `session.save` and reopen it with `session.open` in a fresh session. Jobs also do not survive shutdown/restart; check terminal status before using outputs.
- **Runtime directory and CLI:** keep `BAKU_RUNTIME_DIR` private and short enough for UNIX sockets (the default is `~/.baku`; point it at a private `mktemp -d` directory if the default is not writable). Session records contain a local token; do not log or expose them. `ba` emits JSON by default, and `--json` takes a parameter object rather than selecting output format. CLI output paths and `bk run` script paths resolving inside `$BK_HOME/scenes`, `$BK_HOME/runtime`, `$BK_HOME/locks`, or `$BK_HOME/session` are rejected with `RESERVED_PATH` (exit 2).
- **Install failures:** refuse to install on checksum or signature mismatch and keep the previous pin. Ensure `gh` authentication and OpenSSL 3 are available; no credentials belong in the repository.
