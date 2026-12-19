# Baku 0.7.5 runtime setup and checks

This document describes the separate upstream Baku runtime that the planned Rust CLI will use. Baku Kit has no `bk` CLI or public command interface yet; the commands and results below are upstream `ba` 0.7.5 behavior only. They do not define or claim a `bk` interface.

All measurements and checks in this document were run on 2026-12-19 in the Linux x64 orb described under [Measured environment](#measured-environment). Other platforms and GPU paths were not tested.

## Pinned release

- Repository: `anomalyco/baku`
- Release: `v0.7.5` (2026-12-18)
- Commit: `96647733b5438ff77f45c22152ed730d3c9187bf`
- Version string reported by `ba --version`: `ba 0.7.5 (9664773 2026-12-18)`
- Tested asset: `baku-0.7.5-linux-x64.tar.zst`
- Download size: 342,579,648 bytes (327 MiB)
- SHA-256: `6fb277ebde27c2454645a63e68ce93a7a7e7de82766e4c98cf35bc5a19a32ac5`
- Unpacked size: 1,041,054,916 bytes (`du -sb`; 999 MiB allocated on disk per `du -sh`; `lib/` is 914,213,858 bytes and `bin/` is 126,780,752 bytes)

The upstream release also publishes `baku-0.7.5-darwin-arm64.tar.xz` and `baku-0.7.5-windows-x64.zip`. They were not downloaded or tested here.

## Prerequisites

- Linux x86_64. Upstream requires glibc 2.28 or newer.
- `gh` authenticated to GitHub for `gh release download`; the orb's `gh` was logged in.
- `sha256sum`, `zstd`, `tar`, and OpenSSL 3 for the checksum and signature checks below.
- The X11 and OpenGL client libraries stock Blender links against (`libX11`, `libXext`, `libSM`, `libICE`, `libGL`). In this orb `ldd` reported no missing entries for `ba-daemon`. Upstream's installer error text lists `libx11-6 libxext6 libsm6 libice6 libgl1` for Debian/Ubuntu if they are missing; that install command was not needed or exercised here.
- A writable, private runtime directory with room for UNIX sockets and short paths. Use `BAKU_RUNTIME_DIR` or `--runtime-dir`; this is separate from the install prefix.

## Install and verify

Set the version and paths. The install prefix follows upstream's versioned layout.

```sh
set -eu
VERSION=0.7.5
REPO=anomalyco/baku
PLATFORM=linux-x64
ARCHIVE="baku-${VERSION}-${PLATFORM}.tar.zst"
PREFIX="${BAKU_PREFIX:-$HOME/.local/share/baku}"
RELEASE_DIR="${TMPDIR:-/tmp}/baku-release-${VERSION}"
mkdir -p "$RELEASE_DIR"
```

Download only the Linux x64 archive, checksum manifest, and signatures with `gh release download`:

```sh
gh release download "v${VERSION}" --repo "$REPO" --dir "$RELEASE_DIR" \
  --pattern "$ARCHIVE" --pattern SHA256SUMS \
  --pattern SHA256SUMS.sig --pattern SHA256SUMS.sshsig --clobber
```

Verify the archive against the manifest. Expected output: `baku-0.7.5-linux-x64.tar.zst: OK`.

```sh
(cd "$RELEASE_DIR" && grep "  ${ARCHIVE}\$" SHA256SUMS | sha256sum -c -)
```

Verify the manifest's ed25519 signature with the release public key published in upstream's `install.sh` at `v0.7.5`. Expected output: `Signature Verified Successfully`.

```sh
printf -- '-----BEGIN PUBLIC KEY-----\n%s\n-----END PUBLIC KEY-----\n' \
  'MCowBQYDK2VwAyEAAt8jJobLcHiZpA1WliDab0u/OZu5Zi4y8ojh+4AwpPs=' \
  > "$RELEASE_DIR/release.pub"
openssl pkeyutl -verify -pubin -inkey "$RELEASE_DIR/release.pub" \
  -rawin -in "$RELEASE_DIR/SHA256SUMS" \
  -sigfile "$RELEASE_DIR/SHA256SUMS.sig"
```

`SHA256SUMS.sshsig` is downloaded for upstream's `ssh-keygen -Y verify` alternative. The OpenSSL path above was the one exercised here.

Unpack into the versioned prefix and link `ba`. Keep the extracted `bin/` and `lib/` directory together; `ba` locates its sibling `ba-daemon` relative to its installation path.

```sh
STAGE="$PREFIX/versions/.unpack-${VERSION}"
mkdir -p "$PREFIX/versions" "$HOME/.local/bin"
rm -rf "$STAGE" "$PREFIX/versions/${VERSION}"
mkdir -p "$STAGE"
zstd -dcq "$RELEASE_DIR/$ARCHIVE" | tar -xf - -C "$STAGE"
mv "$STAGE/baku-${VERSION}-${PLATFORM}" "$PREFIX/versions/${VERSION}"
rmdir "$STAGE"
ln -sfn "versions/${VERSION}" "$PREFIX/current"
ln -sfn "$PREFIX/current/bin/ba" "$HOME/.local/bin/ba"
```

Confirm the executable version, shared libraries, and that the symlinked entry point can start a daemon:

```sh
"$HOME/.local/bin/ba" --version
ldd "$PREFIX/current/bin/ba-daemon" | grep 'not found' || true
RT="${BAKU_RUNTIME_DIR:-/tmp/baku-runtime-check}"
mkdir -p "$RT"
"$HOME/.local/bin/ba" --runtime-dir "$RT" --session check session.reset --width 320 --height 180
"$HOME/.local/bin/ba" --runtime-dir "$RT" --session check session.shutdown
```

Stop and do not install if the checksum or signature fails. Keep the previous pin instead.

## Measured environment

- Orb: Debian GNU/Linux 13 (trixie), Linux 6.1.190+ x86_64
- Resources: 2 vCPU, 3.8 GiB RAM, no swap, 64 GB filesystem with 60 GB available
- GPU: none (`/dev/dri` absent, no `nvidia-smi`); `ba gpu status` showed two empty GPU slots, and new sessions reported `gpu.enabled: false` with reason `config gpu=auto: no usable GPU device` (or `env BAKU_GPU=0` when forced)
- Filesystem cache was warm; OS page cache was not dropped, so the cold-start time below is process/runtime startup, not cold-disk I/O

## Measurements

Each cold-start trial used a new empty runtime directory and `ba --runtime-dir "$RT" --session mN session.reset --width 640 --height 360`. The same session then created a cube named `Seat` with scale `[1.2, 0.8, 0.2]` and rendered the first CPU preview with `render.frame` (`engine: CYCLES`, `device: CPU`, `320x240`, `samples: 1`, view `[3,-5,4]` to `[0,0,0]`, PNG output outside the runtime directory).

| Measurement | Result |
| --- | --- |
| Download archive | 342,579,648 bytes (327 MiB) |
| Unpacked runtime | 1,041,054,916 bytes apparent (`du -sh`: 999 MiB allocated on disk) |
| Active runtime root, empty session | 80 KiB allocated on disk (671 bytes of file content); mostly empty `logs/`, `sessions/`, `scratch/`, `shader-cache/`, socket and lock directories/files |
| Cold start to usable session (`session.reset`) | 0.190 s, 0.177 s, 0.178 s (median 0.178 s) |
| Daemon RSS right after session reset | 253,536, 253,356, 253,324 KiB (~247.4 MiB); `/proc/<pid>/status` VmHWM matched VmRSS at this checkpoint |
| Time to first CPU preview | 0.622 s, 0.635 s, 0.619 s wall (median 0.622 s); server `elapsed_ms` 618.66, 631.44, 615.85; `render_ms` 551.10, 566.42, 546.67; `first_render_in_session: true` |
| Daemon RSS after first CPU preview | 425,620, 425,152, 425,544 KiB (~415.6 MiB); VmHWM matched VmRSS |
| Preview output | 320x240 RGBA PNG, 28,441 bytes, nonblank (ImageMagick mean 0.250241) |
| Durable cube scene `.blend` | 431,687 bytes |
| Temporary snapshot `.blend` | 431,687 bytes, stored under the runtime root's scratch directory |

**Sizing recommendation for this Phase 0 workload:** 2 vCPU, 4 GiB RAM, and 8 GiB free disk are sufficient on this orb for headless session editing and small CPU previews (observed peak ~0.42 GiB RSS and ~1.0 GiB unpacked runtime). The tested orb itself had 3.8 GiB RAM and 60 GB free. Larger scenes, many concurrent sessions, large previews, and GPU rendering were not measured.

## Phase 0 runtime checks

### Separate-shell reconnect and edit

Started session `lab` from one shell process, created a cube named `Seat` with scale `[1.2, 0.8, 0.2]`, then ran `session.info` from a separate shell process:

- The second shell reported the same daemon PID `4059` and `uptime_s: 8.786` without `session.open`; no second daemon started.
- `script.run` changed `Seat.scale` to `[1.4, 0.8, 0.2]` in ~6.55 ms. `scene.object_inspect` reported world bounds `[-0.7, -0.4, -0.1]` to `[0.7, 0.4, 0.1]`, and `snapshot.diff --name base` reported `objects.changed: ["Seat"]`.

Equivalent commands:

```sh
RT=/tmp/baku-phase0
ba --runtime-dir "$RT" --session lab session.reset --width 640 --height 360
ba --runtime-dir "$RT" --session lab script.run \
  --code "bpy.ops.mesh.primitive_cube_add({size: 1}); C.active_object.name = 'Seat'; C.active_object.scale = [1.2, 0.8, 0.2]; return true;"
# From another shell, reuse --session lab; do not call session.open.
ba --runtime-dir "$RT" --session lab session.info
ba --runtime-dir "$RT" --session lab script.run \
  --code "const ob = D.objects['Seat']; ob.scale = [1.4, 0.8, 0.2]; return [ob.scale[0], ob.scale[1], ob.scale[2]];"
ba --runtime-dir "$RT" --session lab scene.object_inspect --name Seat
```

### Snapshots and durable `.blend` files

- `snapshot.save --name base` took 1.03 ms and created a 431,687-byte `.blend` under the session's runtime `scratch/` directory.
- After the 1.2 m to 1.4 m edit, `snapshot.restore --name base` took 4.49 ms and returned `Seat` to scale `[1.2, 0.8, 0.2]` and world bounds `[-0.6, -0.4, -0.1]` to `[0.6, 0.4, 0.1]`.
- `session.save --path <path>/lab-scene.blend` wrote a 431,687-byte durable file.
- `session.shutdown` removed the snapshot scratch directory (`scratch/lab-4059` no longer existed) while the saved `lab-scene.blend` remained. Snapshots are temporary and session-scoped; durable state requires `session.save`.

### Shutdown and fresh-shell reopen without a GPU

- `session.shutdown` returned `bye: true`, `exited: true`, PID `4059`; `session.list` and `daemon list` were empty afterwards.
- A fresh shell opened the saved file with `BAKU_GPU=0 ba --runtime-dir "$RT" --session reopened session.open --path <path>/lab-scene.blend`. It completed in 0.188 s wall time with a new PID `4238`.
- `session.info` reported `gpu.enabled: false`, reason `env BAKU_GPU=0`, `dirty: false`, no snapshots, and one object.
- `scene.object_inspect --name Seat` confirmed part name `Seat`, type `MESH`, 8 vertices, 6 polygons, scale `[1.2, 0.8, 0.2]`, and world bounds `[-0.6, -0.4, -0.1]` to `[0.6, 0.4, 0.1]`.

### Job control

- Started a background `render.sequence` in session `jobs-a` (`100` frames, `320x240`, `16` samples, `device: CPU`); it returned a job ID immediately and quickly entered `running`.
- A background 2-frame render in session `jobs-b` (`160x120`, `1` sample) succeeded; `job.wait` returned `state: succeeded`, `frames_done: 2`, `total_frames: 2`, `timed_out: false` in 862.0 ms and wrote two PNGs.
- While `jobs-a` rendered, an unrelated synchronous `scene.inspect` in `jobs-b` returned in 0.789 s with 2 objects; `job.list` in each session listed only that session's job.
- `job.cancel` on the long `jobs-a` job was accepted; `job.wait` then returned `state: cancelled`, `stage: cancelled`, `cancel_requested: true`, `timed_out: false`; 0 frames had been written in `jobs-a`'s output directory.
- A background job holds its own session for scene work; use separate named sessions for concurrent work. `job.status` peeks without blocking, `job.wait` blocks with an optional timeout without cancelling on timeout, and `job.cancel` stops remaining work.

### Native geometry subscription across edits and reconnect

Tested a direct local client (Python socket) against a running session's UNIX socket, without the `ba` CLI or a farm broker. The session record `sessions/<name>.json` in the runtime root provides `socket_path`, `token`, and `protocol: 6`. The client sent a 4-byte big-endian JSON length followed by:

```json
{"protocol":6,"cmd":"session.watch","token":"<session token>","params":{"interval_ms":40}}
```

It read the same length-prefixed JSON frames and, for each entry in `meshes`, read exactly `bytes` raw payload bytes in order. Heartbeat frames (`{"idle": true}`) were skipped per the protocol. Results with session `watch`:

1. Initial snapshot: `schema: "baku.scene-delta/1"`, `revision: 1`, `frame: 1`, `blend_path: ""`, `camera: null`, one object `Seat` with 6 polygons, mesh hash `15fec639639f2c5b3eabd9020f3dd4c04c2136bde6a2a5bfcd4a705325046c3b`, and one 356-byte mesh payload (`V=8`, `T=12`).
2. Transform edit (`Seat.location[0] = 0.25`) from a separate `ba` process produced a patch at `revision: 2` with only `Seat` changed: matrix translation `[0.25, 0, 0]` and no mesh buffer.
3. Closing and reconnecting received a fresh complete snapshot at `revision: 1` with `Seat` already at translation `[0.25, 0, 0]` and the 356-byte mesh payload resent, not a patch.
4. Mesh edit (`Seat.data.vertices[0].co[2] += 0.1`) produced a patch at `revision: 2` with a new mesh hash `44770e23ef61951f0a5a0703205139b1778591ea64f3edd13109e740c1fc58ac` and a different 356-byte payload (`V=8`, `T=12`).
5. Mesh payloads validated as `length == 8 + 24*V + 13*T` with little-endian `u32 V, T` at offset 0 and all triangle indices below `V`.
6. A one-shot `{"protocol":6,"cmd":"scene.snapshot",...}` request on the direct socket also returned the current full state.

The `session.watch` operation is available through the socket protocol, but `session.watch` is not a CLI command in 0.7.5 (`ba describe session.watch` returned `UNKNOWN_COMMAND`). Binary `BKU1`, farm-broker watch, paired peers, and remote transport were not tested.

## Constraints and fallbacks

- **Platform scope:** only Linux x64 on Debian 13 was tested. Do not infer macOS arm64, Windows x64, GPU, farm, or remote behavior from these results. No `bk` interface is implemented or claimed.
- **CPU-only previews:** on this GPU-less session, `render.frame --preset workbench --device CPU` failed with exit 2 and `VALIDATION_ERROR` stating Workbench runs on the GPU. The direct socket `scene.preview` request returned `{"error":"[InternalError] renderer not installed"}`. Use `render.frame` with the scene engine and `engine: "CYCLES", device: "CPU"` (verified above) as the CPU preview path. GPU engines, GPU previews, and render workers were not tested.
- **Live geometry updates:** the direct local socket subscription tested above works without a GPU or broker. If it is unavailable, mismatched, or stale in a client, fall back to a fresh socket reconnect for a full snapshot, `scene.snapshot` for a one-shot refresh, or `scene.inspect`/`scene.object_inspect` after edits. Label the fallback as refresh-after-edit, not live GPU preview.
- **Snapshots are temporary:** `session.shutdown` deletes snapshots and scratch state. Save the durable `.blend` first with `session.save`; reopen it with `session.open` in a fresh shell/session. `session.open` replaces the scene; there is no live session resume from `.blend`.
- **Job isolation:** a running background job occupies its session for scene commands; use separate named sessions. `job.cancel` cancels remaining frames and may leave zero frames written if cancelled before the first frame completes. Do not rely on jobs surviving `session.shutdown` or daemon restart; check terminal status before relying on outputs.
- **Runtime directory:** keep `BAKU_RUNTIME_DIR` private and writable, with a short path for UNIX sockets. If the default `~/.baku` is not writable or socket binding is denied, point `BAKU_RUNTIME_DIR` at a writable directory such as `/tmp/baku` (upstream README's suggestion; the default `~/.baku` path was not used in these tests). Session records contain a local session token; do not log or expose that file.
- **CLI details observed:** `ba` writes JSON results by default. `--json` takes a parameters object (`--json '<object>'`, `-` for stdin, or `@file`), not an output-format selector; `session.reset --json` failed validation. Commands use dotted names such as `session.list`, `session.open`, and `session.save`.
- **Install failures:** stop on checksum or signature mismatch and keep the previous runtime pin. If `ldd` reports missing libraries, install the distribution's X11/OpenGL client libraries before use. `gh` authentication is required by `gh release download`; no credentials belong in this repository.

## Reproduce the measurements

```sh
RT=$(mktemp -d)
BA=/path/to/baku/current/bin/ba

# Cold start (new runtime root, new daemon)
$BA --runtime-dir "$RT" --session m1 session.reset --width 640 --height 360

# Create the test part
$BA --runtime-dir "$RT" --session m1 script.run \
  --code "bpy.ops.mesh.primitive_cube_add({size: 1}); C.active_object.name = 'Seat'; C.active_object.scale = [1.2, 0.8, 0.2]; return true;"

# First CPU preview
$BA --runtime-dir "$RT" --session m1 render.frame --json \
  '{"engine":"CYCLES","device":"CPU","width":320,"height":240,"samples":1,"view":{"location":[3,-5,4],"target":[0,0,0]},"attach":"none","path":"/tmp/baku-preview.png"}'

# Resident memory and runtime-root disk use while the session is running
PID=$($BA --runtime-dir "$RT" daemon list | jq -r '.sessions[0].pid')
grep -E '^(VmRSS|VmHWM):' "/proc/$PID/status"
du -sh "$RT"
$BA --runtime-dir "$RT" --session m1 session.shutdown
```
