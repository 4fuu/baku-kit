"""Independent pure-Python glTF 2.0 / GLB oracle for animation, skeleton and skinning checks.

Never calls Blender. Decodes binary accessors (packed, strided or sparse), samples
animation samplers (STEP, LINEAR translation/scale/weights and SLERP rotation),
computes node world matrices in glTF Y-up space and evaluates morph targets + linear
blend skinning (LBS) directly from GLB buffers. Coordinator-owned shared helper.
"""

import json
import math
from pathlib import Path
import struct

_COMPONENT = {
    5120: ("b", 1),
    5121: ("B", 1),
    5122: ("h", 2),
    5123: ("H", 2),
    5125: ("I", 4),
    5126: ("f", 4),
}
_WIDTH = {"SCALAR": 1, "VEC2": 2, "VEC3": 3, "VEC4": 4, "MAT4": 16}


def load_glb(path):
    raw = Path(path).read_bytes()
    if len(raw) < 20:
        raise ValueError("GLB shorter than 20-byte header")
    magic, version, total = struct.unpack_from("<4sII", raw, 0)
    if magic != b"glTF" or version != 2 or total != len(raw):
        raise ValueError(f"Invalid GLB header: magic={magic}, version={version}, total={total}, len={len(raw)}")
    jlen, jtype = struct.unpack_from("<I4s", raw, 12)
    if jtype != b"JSON":
        raise ValueError("First GLB chunk is not JSON")
    doc = json.loads(raw[20:20 + jlen])
    boff = 20 + jlen
    if boff + 8 <= len(raw):
        blen, btype = struct.unpack_from("<I4s", raw, boff)
        if btype != b"BIN\x00":
            raise ValueError("Second GLB chunk is not BIN")
        bin_data = raw[boff + 8:boff + 8 + blen]
    else:
        bin_data = b""
    return doc, bin_data


def read_accessor(doc, bin_data, idx):
    acc = doc["accessors"][idx]
    comp_type = acc["componentType"]
    fmt_char, comp_bytes = _COMPONENT[comp_type]
    width = _WIDTH[acc["type"]]
    normalized = acc.get("normalized", False)
    count = acc["count"]

    def convert(vals):
        out = []
        for v in vals:
            if not normalized:
                out.append(v)
            elif comp_type == 5121:
                out.append(v / 255.0)
            elif comp_type == 5123:
                out.append(v / 65535.0)
            elif comp_type == 5120:
                out.append(max(v / 127.0, -1.0))
            elif comp_type == 5122:
                out.append(max(v / 32767.0, -1.0))
            else:
                out.append(v)
        return out

    base = []
    if "bufferView" in acc:
        view = doc["bufferViews"][acc["bufferView"]]
        elem_bytes = comp_bytes * width
        stride = view.get("byteStride", elem_bytes)
        off = view.get("byteOffset", 0) + acc.get("byteOffset", 0)
        for i in range(count):
            vals = struct.unpack_from("<" + fmt_char * width, bin_data, off + i * stride)
            base.append(list(vals))
    else:
        base = [[0] * width for _ in range(count)]

    if "sparse" in acc:
        sp = acc["sparse"]
        iv = doc["bufferViews"][sp["indices"]["bufferView"]]
        vv = doc["bufferViews"][sp["values"]["bufferView"]]
        ifmt, icomp = _COMPONENT[sp["indices"]["componentType"]]
        ioff = iv.get("byteOffset", 0) + sp["indices"].get("byteOffset", 0)
        voff = vv.get("byteOffset", 0) + sp["values"].get("byteOffset", 0)
        for s in range(sp["count"]):
            target = struct.unpack_from("<" + ifmt, bin_data, ioff + s * icomp)[0]
            vals = struct.unpack_from("<" + fmt_char * width, bin_data, voff + s * width * comp_bytes)
            base[target] = convert(list(vals))
        return [row if width > 1 else row[0] for row in base]

    base = [convert(row) for row in base]
    return [row if width > 1 else row[0] for row in base]


def quat_normalize(q):
    n = math.sqrt(sum(x * x for x in q))
    return [x / n for x in q] if n else [1.0, 0.0, 0.0, 0.0]


def slerp(q0, q1, u):
    q0 = quat_normalize(q0)
    q1 = quat_normalize(q1)
    dot = sum(a * b for a, b in zip(q0, q1))
    if dot < 0.0:
        q1 = [-x for x in q1]
        dot = -dot
    if dot > 0.9995:
        return quat_normalize([a * (1 - u) + b * u for a, b in zip(q0, q1)])
    theta_0 = math.acos(min(1.0, dot))
    sin_0 = math.sin(theta_0)
    theta = theta_0 * u
    s0 = math.sin(theta_0 - theta) / sin_0
    s1 = math.sin(theta) / sin_0
    return quat_normalize([a * s0 + b * s1 for a, b in zip(q0, q1)])


def quat_to_mat3(q):
    x, y, z, w = quat_normalize(q)
    return [
        [1 - 2 * (y * y + z * z), 2 * (x * y - z * w), 2 * (x * z + y * w)],
        [2 * (x * y + z * w), 1 - 2 * (x * x + z * z), 2 * (y * z - x * w)],
        [2 * (x * z - y * w), 2 * (y * z + x * w), 1 - 2 * (x * x + y * y)],
    ]


def trs_to_mat4(t, q, s):
    r = quat_to_mat3(q)
    return [
        [r[i][j] * s[j] for j in range(3)] + [t[i]] for i in range(3)
    ] + [[0.0, 0.0, 0.0, 1.0]]


def mat4_mul(a, b):
    return [[sum(a[i][k] * b[k][j] for k in range(4)) for j in range(4)] for i in range(4)]


def mat4_apply_point(m, p):
    return [sum(m[r][c] * p[c] for c in range(3)) + m[r][3] for r in range(3)]


def mat4_apply_dir(m, p):
    return [sum(m[r][c] * p[c] for c in range(3)) for r in range(3)]


def blender_vec_to_gltf(v):
    """Convert a Blender metric (x, y, z) vector to glTF Y-up (x, z, -y)."""
    return [v[0], v[2], -v[1]]


def gltf_vec_to_blender(v):
    return [v[0], -v[2], v[1]]


class ClipSampler:
    """Samples one named glTF animation from a parsed GLB at arbitrary time t (seconds)."""

    def __init__(self, doc, bin_data, clip_name=None, animation_index=None):
        self.doc = doc
        self.bin = bin_data
        anims = doc.get("animations", [])
        if animation_index is not None:
            self.anim = anims[animation_index]
        else:
            matches = [a for a in anims if a.get("name") == clip_name]
            if len(matches) != 1:
                raise ValueError(f"Expected one animation named {clip_name!r}, found {len(matches)}")
            self.anim = matches[0]
        self.parent_of = {}
        for i, n in enumerate(doc["nodes"]):
            for c in n.get("children", []):
                self.parent_of[c] = i
        self.node_names = [n.get("name") for n in doc["nodes"]]
        self.node_index_by_name = {}
        for i, name in enumerate(self.node_names):
            if name is not None:
                self.node_index_by_name.setdefault(name, []).append(i)
        self._sampler_cache = {}

    def _sampler(self, index):
        if index not in self._sampler_cache:
            s = self.anim["samplers"][index]
            times = read_accessor(self.doc, self.bin, s["input"])
            vals = read_accessor(self.doc, self.bin, s["output"])
            self._sampler_cache[index] = (times, vals, s.get("interpolation", "LINEAR"))
        return self._sampler_cache[index]

    def _value_at(self, sampler_index, t, is_rotation, per_target_width=1):
        times, vals, interp = self._sampler(sampler_index)
        if interp == "STEP" or t <= times[0] or len(times) == 1:
            idx = 0
            if t > times[0] and interp == "STEP":
                idx = max(k for k in range(len(times)) if times[k] <= t)
            elif t >= times[-1]:
                idx = len(times) - 1
            v = vals[idx]
            if per_target_width > 1:
                return vals[idx * per_target_width:(idx + 1) * per_target_width]
            return list(v) if isinstance(v, list) else v
        if t >= times[-1]:
            last = len(times) - 1
            if per_target_width > 1:
                return vals[last * per_target_width:(last + 1) * per_target_width]
            return list(vals[last])
        i1 = next(k for k in range(1, len(times)) if times[k] >= t)
        i0 = i1 - 1
        u = 0.0 if times[i1] == times[i0] else (t - times[i0]) / (times[i1] - times[i0])
        if per_target_width > 1:
            w0 = vals[i0 * per_target_width:(i0 + 1) * per_target_width]
            w1 = vals[i1 * per_target_width:(i1 + 1) * per_target_width]
            return [a * (1 - u) + b * u for a, b in zip(w0, w1)]
        v0, v1 = vals[i0], vals[i1]
        if is_rotation:
            return slerp(v0, v1, u)
        return [a * (1 - u) + b * u for a, b in zip(v0, v1)]

    def evaluate(self, t):
        doc = self.doc
        locals_trs = {}
        weights = {}
        for i, n in enumerate(doc["nodes"]):
            locals_trs[i] = [
                list(n.get("translation", [0.0, 0.0, 0.0])),
                list(n.get("rotation", [0.0, 0.0, 0.0, 1.0])),
                list(n.get("scale", [1.0, 1.0, 1.0])),
            ]
        for ch in self.anim["channels"]:
            path = ch["target"]["path"]
            node = ch["target"]["node"]
            if path == "weights":
                prim = doc["meshes"][doc["nodes"][node]["mesh"]]["primitives"][0]
                n_targets = len(prim.get("targets", []))
                weights[node] = self._value_at(ch["sampler"], t, False, n_targets)
            elif path in ("translation", "rotation", "scale"):
                v = self._value_at(ch["sampler"], t, path == "rotation")
                tr, ro, sc = locals_trs[node]
                if path == "translation":
                    tr = v
                elif path == "rotation":
                    ro = v
                else:
                    sc = v
                locals_trs[node] = [tr, ro, sc]
            else:
                raise ValueError(f"Unsupported channel path for sampling: {path}")

        world = {}

        def compute_world(i):
            if i in world:
                return world[i]
            m = trs_to_mat4(*locals_trs[i])
            parent = self.parent_of.get(i)
            if parent is not None:
                m = mat4_mul(compute_world(parent), m)
            world[i] = m
            return m

        for i in range(len(doc["nodes"])):
            compute_world(i)
        return world, weights

    def node_positions(self, t):
        world, _ = self.evaluate(t)
        return {self.node_names[i]: [world[i][r][3] for r in range(3)] for i in range(len(self.node_names)) if self.node_names[i] is not None}

    def node_world_matrix(self, t, node_name):
        world, _ = self.evaluate(t)
        matches = [i for i, n in enumerate(self.doc["nodes"]) if n.get("name") == node_name and "mesh" not in n]
        if len(matches) != 1:
            raise ValueError(f"Expected one non-mesh node named {node_name}, found {len(matches)}")
        return world[matches[0]]

    def skinned_vertices(self, t):
        """Return list of world-space (glTF Y-up) skinned vertex positions per skinned mesh.

        Returns a list of dicts {node, vertices: [[x,y,z], ...]} ordered by mesh node name.
        Follows glTF 2.0: morphs applied first, then LBS with jointWorld * IBM, and the
        skinned mesh node's own world transform is ignored.
        """
        world, weights = self.evaluate(t)
        out = []
        for node_idx, node in enumerate(self.doc["nodes"]):
            if "mesh" not in node or node.get("skin") is None:
                continue
            mesh = self.doc["meshes"][node["mesh"]]
            skin = self.doc["skins"][node["skin"]]
            joints = skin["joints"]
            ibm_data = read_accessor(self.doc, self.bin, skin["inverseBindMatrices"])
            ibms = []
            for k in range(len(joints)):
                flat = ibm_data[k]
                # glTF MAT4 floats are column-major: element (r, c) is flat[c*4 + r].
                ibms.append([[flat[c * 4 + r] for c in range(4)] for r in range(4)])
            joint_mats = [mat4_mul(world[j], ibms[k]) for k, j in enumerate(joints)]
            mw = weights.get(node_idx, [0.0] * len(skin["joints"]))
            mesh_verts = []
            for prim in mesh["primitives"]:
                if "POSITION" not in prim["attributes"]:
                    continue
                pos = read_accessor(self.doc, self.bin, prim["attributes"]["POSITION"])
                targs = prim.get("targets", [])
                targ_pos = [read_accessor(self.doc, self.bin, tg["POSITION"]) for tg in targs if "POSITION" in tg]
                jidx = read_accessor(self.doc, self.bin, prim["attributes"]["JOINTS_0"]) if "JOINTS_0" in prim["attributes"] else None
                jw = read_accessor(self.doc, self.bin, prim["attributes"]["WEIGHTS_0"]) if "WEIGHTS_0" in prim["attributes"] else None
                for vi in range(len(pos)):
                    p = list(pos[vi])
                    if mw and targ_pos:
                        for ti in range(min(len(mw), len(targ_pos))):
                            tw = mw[ti]
                            if tw:
                                for c in range(3):
                                    p[c] += tw * targ_pos[ti][vi][c]
                    if jidx is not None and jw is not None:
                        accp = [0.0, 0.0, 0.0]
                        for jn, wt in zip(jidx[vi], jw[vi]):
                            if wt > 0:
                                jp = mat4_apply_point(joint_mats[jn], p)
                                for c in range(3):
                                    accp[c] += wt * jp[c]
                        mesh_verts.append(accp)
                    else:
                        mesh_verts.append(mat4_apply_point(world[node_idx], p))
            out.append({"node": node.get("name"), "vertices": mesh_verts})
        out.sort(key=lambda r: r["node"] or "")
        return out
