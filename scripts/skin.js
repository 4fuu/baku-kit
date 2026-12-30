// Skin Phase 4 script for Baku 0.7.5 (Psychoscript, no Python).
// Contract: params.action selects the action. Expected validation failures return
// { ok: false, changed: false, error: { code, message, hint } } BEFORE any scene write.
// Once writing starts, throw on unexpected errors so Baku atomic rollback restores the scene.
// Read-only actions (inspect/audit) run under script.run rollback:true:
// they must not call bpy.ops, ba.* commands, session APIs or write files.
"use strict";

const req = typeof params !== "undefined" && params !== null && typeof params === "object" ? params : {};
const action = req.action;

function fail(code, message, hint) {
  return { ok: false, changed: false, error: { code: code || "INVALID_SKIN", message: message || "Invalid request", hint: hint || "" } };
}

function isFiniteNumber(x) {
  return typeof x === "number" && Number.isFinite(x);
}

function isInt(x) {
  return isFiniteNumber(x) && Math.floor(x) === x;
}

function cloneMap(m) {
  const out = {};
  for (const k of Object.keys(m)) out[k] = m[k];
  return out;
}

function sceneObjects() {
  const out = [];
  for (const ob of C.scene.objects) out.push(ob);
  return out;
}

function matchObject(ob, wanted) {
  if (wanted === undefined || wanted === null) return false;
  const text = String(wanted);
  if (ob["bk_id"] !== undefined && String(ob["bk_id"]) === text) return true;
  return ob.name === text;
}

function resolveMesh(paramNames) {
  const meshes = sceneObjects().filter(o => o.type === "MESH");
  let wanted;
  for (const p of paramNames) {
    if (req[p] !== undefined && req[p] !== null && req[p] !== "") { wanted = req[p]; break; }
  }
  if (wanted !== undefined) {
    const hits = meshes.filter(o => matchObject(o, wanted));
    if (hits.length === 1) return { ob: hits[0], name: hits[0].name, requested: wanted };
    if (hits.length > 1) return { error: fail("AMBIGUOUS_TARGET", "Multiple mesh objects match '" + String(wanted) + "'", "Pass an exact object name or bk_id.") };
    return { error: fail("TARGET_NOT_FOUND", "No mesh object matches '" + String(wanted) + "'", "Run `bk skin inspect` or `bk inspect` to list mesh objects.") };
  }
  if (meshes.length === 1) return { ob: meshes[0], name: meshes[0].name };
  if (meshes.length === 0) return { error: fail("TARGET_NOT_FOUND", "The scene has no mesh objects", "Create or import a mesh first.") };
  return { error: fail("AMBIGUOUS_TARGET", "The scene has " + meshes.length + " mesh objects; specify `part`", "Pass `part` as an object name or bk_id.") };
}

function resolveArmature(optional, allowModifierObject) {
  const rigs = sceneObjects().filter(o => o.type === "ARMATURE");
  const wanted = req.rig;
  if (wanted !== undefined && wanted !== null && wanted !== "") {
    const hits = rigs.filter(o => matchObject(o, wanted));
    if (hits.length === 1) return { ob: hits[0] };
    if (hits.length > 1) return { error: fail("AMBIGUOUS_TARGET", "Multiple armatures match '" + String(wanted) + "'", "Pass an exact object name or bk_id.") };
    return { error: fail("TARGET_NOT_FOUND", "No armature object matches '" + String(wanted) + "'", "Run `bk rig inspect` to list armatures.") };
  }
  if (allowModifierObject) {
    for (const p of allowModifierObject) {
      if (!p || !p.modifiers) continue;
      for (const m of p.modifiers) {
        if (m.type === "ARMATURE" && m.object && m.object.type === "ARMATURE") return { ob: m.object };
      }
    }
  }
  if (rigs.length === 1) return { ob: rigs[0] };
  if (rigs.length === 0) {
    if (optional) return { ob: null };
    return { error: fail("TARGET_NOT_FOUND", "The scene has no armature objects", "Pass `rig` or run `bk rig` first.") };
  }
  if (optional) return { ob: null };
  return { error: fail("AMBIGUOUS_TARGET", "The scene has " + rigs.length + " armatures; specify `rig`", "Pass `rig` as an object name or bk_id.") };
}

function boneNameSet(rigObj) {
  const set = {};
  for (const b of rigObj.data.bones) set[b.name] = true;
  return set;
}

function groupNameList(ob) {
  const names = [];
  for (let i = 0; i < ob.vertex_groups.length; i++) names.push(ob.vertex_groups[i].name);
  return names;
}

function readWeights(ob) {
  const names = groupNameList(ob);
  const out = [];
  const me = ob.data;
  for (let vi = 0; vi < me.vertices.length; vi++) {
    const groups = {};
    let sum = 0;
    const v = me.vertices[vi];
    for (const g of v.groups) {
      const w = g.weight;
      if (!(w > 0)) continue;
      const nm = names[g.group];
      if (nm === undefined) continue;
      groups[nm] = (groups[nm] || 0) + w;
      sum += w;
    }
    out.push({ sum: sum, groups: groups });
  }
  return out;
}

function weightStats(weights) {
  let minS = Infinity, maxS = -Infinity, total = 0;
  let maxInf = 0;
  for (const rec of weights) {
    if (rec.sum < minS) minS = rec.sum;
    if (rec.sum > maxS) maxS = rec.sum;
    total += rec.sum;
    const n = Object.keys(rec.groups).length;
    if (n > maxInf) maxInf = n;
  }
  if (weights.length === 0) { minS = 0; maxS = 0; total = 0; }
  return {
    min_weight_sum: minS,
    max_weight_sum: maxS,
    mean_weight_sum: weights.length ? total / weights.length : 0,
    max_influences_seen: maxInf,
  };
}

function clearVertexGroups(ob) {
  while (ob.vertex_groups.length > 0) {
    ob.vertex_groups.remove(ob.vertex_groups[ob.vertex_groups.length - 1]);
  }
}

function ensureVertexGroup(ob, name, nameToGroup) {
  if (nameToGroup[name]) return nameToGroup[name];
  const vg = ob.vertex_groups.new({ name: name });
  nameToGroup[name] = vg;
  return vg;
}

function removeVertexFromAllGroups(ob, vi) {
  const v = ob.data.vertices[vi];
  const idx = [];
  for (const g of v.groups) idx.push(g.group);
  for (const gi of idx) {
    if (gi >= 0 && gi < ob.vertex_groups.length) ob.vertex_groups[gi].remove([vi]);
  }
}

function setVertexWeight(vg, vi, weight) {
  if (weight > 0) vg.add({ index: [vi], weight: weight, type: "REPLACE" });
  else vg.remove([vi]);
}

function writeAllWeights(ob, weightsByVertex, groupOrder) {
  clearVertexGroups(ob);
  const nameToGroup = {};
  for (const name of groupOrder) ensureVertexGroup(ob, name, nameToGroup);
  for (let vi = 0; vi < weightsByVertex.length; vi++) {
    const groups = weightsByVertex[vi];
    for (const name of Object.keys(groups)) {
      const w = groups[name];
      if (!(w > 0)) continue;
      const vg = ensureVertexGroup(ob, name, nameToGroup);
      vg.add({ index: [vi], weight: w, type: "REPLACE" });
    }
  }
  return Object.keys(nameToGroup);
}

function ensureArmatureModifier(ob, rigObj) {
  let found = null;
  for (const m of ob.modifiers) {
    if (m.type === "ARMATURE") {
      if (!found) found = m;
      else if (m.object === rigObj) found = m;
    }
  }
  if (found) {
    found.object = rigObj;
    return { modifier: found.name, created: false };
  }
  const mod = ob.modifiers.new("Armature", "ARMATURE");
  mod.object = rigObj;
  return { modifier: mod.name, created: true };
}

function ensureParentedToRig(ob, rigObj) {
  if (ob.parent === rigObj) return false;
  ob.parent = rigObj;
  ob.matrix_parent_inverse = rigObj.matrix_world.inverted();
  return true;
}

// --- matrix helpers (4x4 row-major arrays, affine inverse) ---
function matToArray(m) {
  const out = [];
  for (let i = 0; i < 4; i++) {
    const row = [];
    for (let j = 0; j < 4; j++) row.push(m[i][j]);
    out.push(row);
  }
  return out;
}

function matMul(a, b) {
  const r = [[0, 0, 0, 0], [0, 0, 0, 0], [0, 0, 0, 0], [0, 0, 0, 0]];
  for (let i = 0; i < 4; i++) {
    for (let j = 0; j < 4; j++) {
      let s = 0;
      for (let k = 0; k < 4; k++) s += a[i][k] * b[k][j];
      r[i][j] = s;
    }
  }
  return r;
}

function matInv(m) {
  const a = m[0][0], b = m[0][1], c = m[0][2];
  const d = m[1][0], e = m[1][1], f = m[1][2];
  const g = m[2][0], h = m[2][1], i = m[2][2];
  const A = e * i - f * h;
  const B = -(d * i - f * g);
  const C = d * h - e * g;
  const det = a * A + b * B + c * C;
  if (!Number.isFinite(det) || Math.abs(det) < 1e-15) throw new Error("Singular 4x4 matrix in skinning");
  const r = [[0, 0, 0, 0], [0, 0, 0, 0], [0, 0, 0, 0], [0, 0, 0, 1]];
  r[0][0] = A / det;
  r[0][1] = -(b * i - c * h) / det;
  r[0][2] = (b * f - c * e) / det;
  r[1][0] = B / det;
  r[1][1] = (a * i - c * g) / det;
  r[1][2] = -(a * f - c * d) / det;
  r[2][0] = C / det;
  r[2][1] = -(a * h - b * g) / det;
  r[2][2] = (a * e - b * d) / det;
  const t = [m[0][3], m[1][3], m[2][3]];
  for (let row = 0; row < 3; row++) {
    r[row][3] = -(r[row][0] * t[0] + r[row][1] * t[1] + r[row][2] * t[2]);
  }
  return r;
}

function matApply(m, v) {
  return [
    m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2] + m[0][3],
    m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2] + m[1][3],
    m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2] + m[2][3],
  ];
}

function vSub(a, b) { return [a[0] - b[0], a[1] - b[1], a[2] - b[2]]; }
function vAdd(a, b) { return [a[0] + b[0], a[1] + b[1], a[2] + b[2]]; }
function vScale(a, s) { return [a[0] * s, a[1] * s, a[2] * s]; }
function vDot(a, b) { return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]; }
function vLen(a) { return Math.sqrt(vDot(a, a)); }
function vDist(a, b) { return vLen(vSub(a, b)); }

function pointSegmentDistance(p, a, b) {
  const ab = vSub(b, a);
  const ap = vSub(p, a);
  const denom = vDot(ab, ab);
  let t = denom > 1e-18 ? vDot(ap, ab) / denom : 0;
  if (t < 0) t = 0;
  else if (t > 1) t = 1;
  const closest = vAdd(a, vScale(ab, t));
  return { distance: vDist(p, closest), point: closest, t: t };
}

function shapeAdjustedRest(ob) {
  const me = ob.data;
  const n = me.vertices.length;
  const out = [];
  const sk = me.shape_keys;
  const keyBlocks = [];
  const keyValues = [];
  if (sk && sk.key_blocks && sk.key_blocks.length > 1) {
    for (let k = 1; k < sk.key_blocks.length; k++) {
      const kb = sk.key_blocks[k];
      const val = Number(kb.value);
      if (Number.isFinite(val) && val !== 0) {
        keyBlocks.push(kb);
        keyValues.push(val);
      }
    }
  }
  for (let vi = 0; vi < n; vi++) {
    const co = me.vertices[vi].co;
    let x = co[0], y = co[1], z = co[2];
    for (let k = 0; k < keyBlocks.length; k++) {
      const kc = keyBlocks[k].data[vi].co;
      const v = keyValues[k];
      x += v * (kc[0] - co[0]);
      y += v * (kc[1] - co[1]);
      z += v * (kc[2] - co[2]);
    }
    out.push([x, y, z]);
  }
  return out;
}

function baseWorldCoords(ob) {
  const mw = matToArray(ob.matrix_world);
  const out = [];
  for (let vi = 0; vi < ob.data.vertices.length; vi++) {
    const co = ob.data.vertices[vi].co;
    out.push(matApply(mw, [co[0], co[1], co[2]]));
  }
  return out;
}

// --- action: inspect (read-only) ---
function skinInspect() {
  const meshRes = resolveMesh(["part", "mesh"]);
  if (meshRes.error) return meshRes.error;
  const ob = meshRes.ob;
  const rigRes = resolveArmature(true, [ob]);
  if (rigRes.error) return rigRes.error;
  const rigObj = rigRes.ob;
  const bones = rigObj ? boneNameSet(rigObj) : {};
  const weightsAll = readWeights(ob);
  const n = weightsAll.length;
  const fullLimit = req.full_limit !== undefined ? req.full_limit : 2000;
  if (!isInt(fullLimit) || fullLimit < 1) return fail("INVALID_SKIN", "full_limit must be a positive integer", "");
  let queryIndices = null;
  if (req.indices !== undefined) {
    if (!Array.isArray(req.indices)) return fail("INVALID_SKIN", "indices must be an array of vertex indices", "");
    queryIndices = [];
    for (const vi of req.indices) {
      if (!isInt(vi) || vi < 0 || vi >= n) return fail("INVALID_SKIN", "Vertex index out of range in indices: " + String(vi), "");
      queryIndices.push(vi);
    }
  }
  const groupNonNull = {};
  for (let i = 0; i < ob.vertex_groups.length; i++) groupNonNull[ob.vertex_groups[i].name] = 0;
  const unbound = [];
  const unnormalized = [];
  const hist = {};
  let maxInf = 0;
  let minSum = Infinity, maxSum = -Infinity, totalSum = 0;
  for (let vi = 0; vi < n; vi++) {
    const rec = weightsAll[vi];
    const names = Object.keys(rec.groups);
    for (const nm of names) {
      groupNonNull[nm] = (groupNonNull[nm] || 0) + 1;
    }
    const inf = names.length;
    hist[String(inf)] = (hist[String(inf)] || 0) + 1;
    if (inf > maxInf) maxInf = inf;
    if (rec.sum < minSum) minSum = rec.sum;
    if (rec.sum > maxSum) maxSum = rec.sum;
    totalSum += rec.sum;
    if (rec.sum < 1e-4) unbound.push(vi);
    if (Math.abs(rec.sum - 1) > 0.01) unnormalized.push(vi);
  }
  if (n === 0) { minSum = 0; maxSum = 0; }
  const groupSummary = [];
  for (let i = 0; i < ob.vertex_groups.length; i++) {
    const gname = ob.vertex_groups[i].name;
    groupSummary.push({
      name: gname,
      bone: rigObj ? (bones[gname] === true) : null,
      nonzero_vertices: groupNonNull[gname] || 0,
    });
  }
  const entries = [];
  let indicesToQuery = null;
  if (queryIndices) indicesToQuery = queryIndices;
  else if (n <= fullLimit) {
    indicesToQuery = [];
    for (let i = 0; i < n; i++) indicesToQuery.push(i);
  } else {
    indicesToQuery = [];
    for (let i = 0; i < Math.min(n, 20); i++) indicesToQuery.push(i);
  }
  for (const vi of indicesToQuery) {
    const rec = weightsAll[vi];
    entries.push({ index: vi, weight_sum: rec.sum, groups: cloneMap(rec.groups) });
  }
  const out = {
    ok: true,
    changed: false,
    action: "inspect",
    part: ob.name,
    rig: rigObj ? rigObj.name : null,
    vertex_count: n,
    vertex_groups: groupSummary,
    groups: groupSummary,
    weights: entries,
    truncated: !queryIndices && n > fullLimit,
    weight_sum: {
      min: minSum,
      max: maxSum,
      mean: n ? totalSum / n : 0,
    },
    unbound_vertices: unbound,
    unnormalized_vertices: unnormalized,
    max_influences_per_vertex: maxInf,
    influences_histogram: hist,
  };
  return out;
}

// --- action: generate (write) ---
function generateSegmentWeights(rigObj, ob, opts) {
  const bones = [];
  const allBones = rigObj.data.bones;
  if (opts.boneFilter) {
    for (const name of opts.boneFilter) {
      const b = allBones.get(name);
      if (!b) return { error: fail("INVALID_SKIN", "bone_filter contains unknown bone '" + name + "'", "Run `bk rig inspect` to list bones.") };
      bones.push(b);
    }
  } else {
    for (const b of allBones) {
      if (b.name === "root") continue;
      if (b.use_deform === false) continue;
      bones.push(b);
    }
  }
  if (bones.length === 0) return { error: fail("INVALID_SKIN", "No deformable bones available for skinning", "Pass bone_filter or add deform bones to the rig.") };
  const segs = [];
  for (const b of bones) {
    segs.push({ name: b.name, head: [b.head_local[0], b.head_local[1], b.head_local[2]], tail: [b.tail_local[0], b.tail_local[1], b.tail_local[2]] });
  }
  const obW = matToArray(ob.matrix_world);
  const rigWInv = matInv(matToArray(rigObj.matrix_world));
  const base = baseWorldCoords(ob);
  const n = base.length;
  const N = opts.maxInfluences;
  const eps = opts.eps;
  const power = opts.falloffPower;
  const radius = opts.radius;
  const weightsByVertex = [];
  const used = {};
  let minSum = Infinity, maxSum = -Infinity;
  const zeroVerts = [];
  for (let vi = 0; vi < n; vi++) {
    const pArm = matApply(rigWInv, base[vi]);
    const wx = base[vi][0];
    const side = wx > opts.sideMargin ? "L" : (wx < -opts.sideMargin ? "R" : null);
    const cand = [];
    for (const s of segs) {
      if (side === "L" && s.name.length >= 2 && s.name.slice(-2) === ".R") continue;
      if (side === "R" && s.name.length >= 2 && s.name.slice(-2) === ".L") continue;
      const d = pointSegmentDistance(pArm, s.head, s.tail).distance;
      let w = Math.pow(d + eps, -power);
      if (radius !== null && radius !== undefined) w *= Math.exp(-(d / radius) * (d / radius));
      if (!Number.isFinite(w)) w = 0;
      cand.push({ name: s.name, weight: w, distance: d });
    }
    cand.sort((a, b) => {
      if (b.weight !== a.weight) return b.weight - a.weight;
      return a.name < b.name ? -1 : (a.name > b.name ? 1 : 0);
    });
    const top = cand.slice(0, N);
    let sum = 0;
    for (const e of top) sum += e.weight;
    const groups = {};
    if (sum > 0) {
      for (const e of top) {
        const w = e.weight / sum;
        if (w > 0) {
          groups[e.name] = w;
          used[e.name] = true;
        }
      }
      const ssum = Object.keys(groups).length ? 1 : 0;
      if (ssum < minSum) minSum = ssum;
      if (ssum > maxSum) maxSum = ssum;
    } else {
      zeroVerts.push(vi);
      if (0 < minSum) minSum = 0;
      if (0 > maxSum) maxSum = 0;
    }
    weightsByVertex.push(groups);
  }
  if (n === 0) { minSum = 0; maxSum = 0; }
  const groupOrder = [];
  for (const s of segs) if (used[s.name]) groupOrder.push(s.name);
  return {
    weightsByVertex: weightsByVertex,
    groupOrder: groupOrder,
    minSum: minSum,
    maxSum: maxSum,
    zeroVerts: zeroVerts,
    vertices: n,
  };
}

function skinGenerate() {
  const meshRes = resolveMesh(["part", "mesh"]);
  if (meshRes.error) return meshRes.error;
  const ob = meshRes.ob;
  const rigRes = resolveArmature(false, [ob]);
  if (rigRes.error) return rigRes.error;
  const rigObj = rigRes.ob;
  const method = req.method === undefined ? "segment" : String(req.method);
  if (method !== "segment" && method !== "auto") return fail("INVALID_SKIN", "Unknown generate method '" + method + "'", "Use method \"segment\" or \"auto\".");
  const maxInfluences = req.max_influences === undefined ? 4 : req.max_influences;
  if (!isInt(maxInfluences) || maxInfluences < 1) return fail("INVALID_SKIN", "max_influences must be an integer >= 1", "");
  const falloffPower = req.falloff_power === undefined ? 4.0 : req.falloff_power;
  if (!isFiniteNumber(falloffPower) || falloffPower <= 0) return fail("INVALID_SKIN", "falloff_power must be a positive number", "");
  let radius = null;
  if (req.radius !== undefined && req.radius !== null) {
    if (!isFiniteNumber(req.radius) || req.radius <= 0) return fail("INVALID_SKIN", "radius must be a positive number in meters", "");
    radius = Number(req.radius);
  }
  let eps = 0.005;
  if (req.eps !== undefined && req.eps !== null) {
    if (!isFiniteNumber(req.eps) || req.eps <= 0) return fail("INVALID_SKIN", "eps must be a positive number", "");
    eps = Number(req.eps);
  }
  let sideMargin = 0.02;
  if (req.side_margin !== undefined && req.side_margin !== null) {
    if (!isFiniteNumber(req.side_margin) || req.side_margin < 0) return fail("INVALID_SKIN", "side_margin must be a non-negative number in meters", "");
    sideMargin = Number(req.side_margin);
  }
  let boneFilter = null;
  if (req.bone_filter !== undefined && req.bone_filter !== null) {
    if (!Array.isArray(req.bone_filter) || req.bone_filter.length === 0) return fail("INVALID_SKIN", "bone_filter must be a non-empty array of bone names", "");
    boneFilter = [];
    for (const name of req.bone_filter) {
      if (typeof name !== "string" || !name) return fail("INVALID_SKIN", "bone_filter entries must be bone names", "");
      if (!rigObj.data.bones.get(name)) return fail("INVALID_SKIN", "bone_filter contains unknown bone '" + name + "'", "Run `bk rig inspect` to list bones.");
      boneFilter.push(name);
    }
  }
  let result = null;
  let usedMethod = method;
  if (method === "segment") {
    result = generateSegmentWeights(rigObj, ob, {
      maxInfluences: maxInfluences,
      falloffPower: falloffPower,
      radius: radius,
      eps: eps,
      boneFilter: boneFilter,
      sideMargin: sideMargin,
    });
    if (result.error) return result.error;
    writeAllWeights(ob, result.weightsByVertex, result.groupOrder);
  } else {
    // ARMATURE_AUTO works headless in Baku 0.7.5; Blender creates the groups and modifier.
    for (const o of sceneObjects()) {
      try { o.select_set(false); } catch (e) {}
    }
    try { ob.select_set(true); } catch (e) {}
    try { rigObj.select_set(true); } catch (e) {}
    C.view_layer.objects.active = rigObj;
    const opRes = bpy.ops.object.parent_set({ type: "ARMATURE_AUTO" });
    if (opRes && opRes.length && opRes[0] !== "FINISHED") {
      throw new Error("ARMATURE_AUTO returned " + String(opRes));
    }
    const raw = readWeights(ob);
    const n = raw.length;
    const weightsByVertex = [];
    const used = {};
    const zeroVerts = [];
    let minSum = Infinity, maxSum = -Infinity;
    const allowedFilter = boneFilter ? {} : null;
    if (allowedFilter) for (const nm of boneFilter) allowedFilter[nm] = true;
    const autoBaseWorld = baseWorldCoords(ob);
    for (let vi = 0; vi < n; vi++) {
      const wx = autoBaseWorld[vi][0];
      const side = wx > sideMargin ? "L" : (wx < -sideMargin ? "R" : null);
      const entries = [];
      for (const nm of Object.keys(raw[vi].groups)) {
        if (allowedFilter && allowedFilter[nm] !== true) continue;
        if (side === "L" && nm.length >= 2 && nm.slice(-2) === ".R") continue;
        if (side === "R" && nm.length >= 2 && nm.slice(-2) === ".L") continue;
        entries.push({ name: nm, weight: raw[vi].groups[nm] });
      }
      entries.sort((a, b) => {
        if (b.weight !== a.weight) return b.weight - a.weight;
        return a.name < b.name ? -1 : (a.name > b.name ? 1 : 0);
      });
      const top = entries.slice(0, maxInfluences);
      let sum = 0;
      for (const e of top) sum += e.weight;
      const groups = {};
      if (sum > 0) {
        for (const e of top) {
          const w = e.weight / sum;
          if (w > 0) { groups[e.name] = w; used[e.name] = true; }
        }
        if (1 < minSum) minSum = 1;
        if (1 > maxSum) maxSum = 1;
      } else {
        zeroVerts.push(vi);
        if (0 < minSum) minSum = 0;
        if (0 > maxSum) maxSum = 0;
      }
      weightsByVertex.push(groups);
    }
    if (n === 0) { minSum = 0; maxSum = 0; }
    const groupOrder = [];
    for (const b of rigObj.data.bones) if (used[b.name]) groupOrder.push(b.name);
    for (const nm of Object.keys(used)) if (!groupOrder.includes(nm)) groupOrder.push(nm);
    writeAllWeights(ob, weightsByVertex, groupOrder);
    for (const o of sceneObjects()) {
      try { o.select_set(false); } catch (e) {}
    }
    result = {
      weightsByVertex: weightsByVertex,
      groupOrder: groupOrder,
      minSum: minSum,
      maxSum: maxSum,
      zeroVerts: zeroVerts,
      vertices: n,
    };
    usedMethod = "auto";
  }
  const modInfo = ensureArmatureModifier(ob, rigObj);
  let parented = false;
  try { parented = ensureParentedToRig(ob, rigObj); } catch (e) { throw e; }
  let minAfter = Infinity, maxAfter = -Infinity;
  for (const groups of result.weightsByVertex) {
    let s = 0;
    for (const k of Object.keys(groups)) s += groups[k];
    if (s < minAfter) minAfter = s;
    if (s > maxAfter) maxAfter = s;
  }
  if (result.vertices === 0) { minAfter = 0; maxAfter = 0; }
  const sample = [];
  for (let vi = 0; vi < Math.min(5, result.weightsByVertex.length); vi++) {
    sample.push({ index: vi, groups: cloneMap(result.weightsByVertex[vi]) });
  }
  return {
    ok: true,
    changed: true,
    action: "generate",
    part: ob.name,
    rig: rigObj.name,
    method: usedMethod,
    vertices: result.vertices,
    groups_created: result.groupOrder,
    max_influences: maxInfluences,
    side_margin: sideMargin,
    min_weight_sum: minAfter,
    max_weight_sum: maxAfter,
    zero_weight_vertices: result.zeroVerts,
    modifier: modInfo,
    parented: parented,
    sample_weights: sample,
  };
}

// --- action: mirror (write) ---
function mapMirrorBone(name) {
  if (name.length >= 2 && name.slice(-2) === ".L") return name.slice(0, -2) + ".R";
  if (name.length >= 2 && name.slice(-2) === ".R") return name.slice(0, -2) + ".L";
  return name;
}

function mirrorAxisIndex(axis) {
  const a = axis === undefined || axis === null ? "X" : String(axis).toUpperCase();
  if (a === "X") return 0;
  if (a === "Y") return 1;
  if (a === "Z") return 2;
  return -1;
}

function skinMirror() {
  const meshRes = resolveMesh(["part", "mesh"]);
  if (meshRes.error) return meshRes.error;
  const ob = meshRes.ob;
  const rigRes = resolveArmature(true, [ob]);
  if (rigRes.error) return rigRes.error;
  const axisIdx = mirrorAxisIndex(req.axis);
  if (axisIdx < 0) return fail("INVALID_SKIN", "axis must be X, Y or Z", "");
  const direction = req.direction === undefined ? "left_to_right" : String(req.direction);
  if (direction !== "left_to_right" && direction !== "right_to_left") {
    return fail("INVALID_SKIN", "direction must be left_to_right or right_to_left", "");
  }
  const planeOrigin = req.plane_origin === undefined ? 0.0 : req.plane_origin;
  if (!isFiniteNumber(planeOrigin)) return fail("INVALID_SKIN", "plane_origin must be a finite number", "");
  const tolerance = req.tolerance === undefined ? 1e-3 : req.tolerance;
  if (!isFiniteNumber(tolerance) || tolerance < 0) return fail("INVALID_SKIN", "tolerance must be a non-negative number", "");
  const normalize = req.normalize !== false;
  const strict = req.strict === true;
  const me = ob.data;
  const n = me.vertices.length;
  const coords = [];
  for (let vi = 0; vi < n; vi++) {
    const c = me.vertices[vi].co;
    coords.push([c[0], c[1], c[2]]);
  }
  const srcSign = direction === "left_to_right" ? 1 : -1;
  const source = [];
  const targetCandidates = [];
  for (let vi = 0; vi < n; vi++) {
    const d = coords[vi][axisIdx] - planeOrigin;
    if (d * srcSign > 1e-12) source.push(vi);
    if (d * srcSign <= 0) targetCandidates.push(vi);
  }
  if (source.length === 0) return fail("INVALID_SKIN", "No source-side vertices found for direction " + direction, "Check `plane_origin`, `axis` and mesh orientation.");
  if (targetCandidates.length === 0) return fail("INVALID_SKIN", "No target-side vertices found for direction " + direction, "Check `plane_origin`, `axis` and mesh orientation.");
  const sourceWeights = readWeights(ob);
  const pairs = [];
  const unmatched = [];
  let maxDist = 0;
  for (const svi of source) {
    const v = coords[svi];
    const mirrored = [v[0], v[1], v[2]];
    mirrored[axisIdx] = 2 * planeOrigin - v[axisIdx];
    let best = -1;
    let bestD = Infinity;
    for (const tvi of targetCandidates) {
      const tc = coords[tvi];
      const dx = mirrored[0] - tc[0], dy = mirrored[1] - tc[1], dz = mirrored[2] - tc[2];
      const d2 = dx * dx + dy * dy + dz * dz;
      if (d2 < bestD) { bestD = d2; best = tvi; }
    }
    const dist = Math.sqrt(bestD);
    if (best < 0 || dist > tolerance) {
      unmatched.push({ index: svi, position: [v[0], v[1], v[2]], nearest_distance: dist, mirror: mirrored });
    } else {
      if (dist > maxDist) maxDist = dist;
      pairs.push({ src: svi, dst: best, distance: dist });
    }
  }
  const targetSources = {};
  for (const pair of pairs) {
    if (!targetSources[pair.dst]) targetSources[pair.dst] = [];
    targetSources[pair.dst].push(pair.src);
  }
  const collisions = [];
  for (const dstText of Object.keys(targetSources)) {
    const srcs = targetSources[dstText];
    if (srcs.length > 1) {
      collisions.push({ target: Number(dstText), sources: srcs.slice() });
    }
  }
  if (strict && unmatched.length > 0) {
    return fail("INVALID_SKIN", "strict mirror found " + unmatched.length + " unmatched source vertices", "Increase tolerance or disable strict.");
  }
  if (strict && collisions.length > 0) {
    return fail("MIRROR_AMBIGUOUS", "strict mirror found " + collisions.length + " target vertices mapped from multiple source vertices", "Increase tolerance to reduce collisions or use strict:false to average colliding source weights.");
  }
  const nameToGroup = {};
  for (let i = 0; i < ob.vertex_groups.length; i++) nameToGroup[ob.vertex_groups[i].name] = ob.vertex_groups[i];
  const mergedByTarget = {};
  for (const pair of pairs) {
    const dst = pair.dst;
    if (!mergedByTarget[dst]) mergedByTarget[dst] = {};
    const srcGroups = sourceWeights[pair.src].groups;
    for (const nm of Object.keys(srcGroups)) {
      const targetName = mapMirrorBone(nm);
      mergedByTarget[dst][targetName] = (mergedByTarget[dst][targetName] || 0) + srcGroups[nm];
    }
  }
  const writes = [];
  const dstKeys = Object.keys(mergedByTarget).map(Number).sort((a, b) => a - b);
  for (const dst of dstKeys) {
    const mapped = mergedByTarget[dst];
    let sum = 0;
    for (const k of Object.keys(mapped)) sum += mapped[k];
    const finalMap = {};
    if (sum > 0) {
      for (const k of Object.keys(mapped)) {
        const nw = mapped[k] / sum;
        if (nw > 0) finalMap[k] = nw;
      }
    }
    writes.push({ dst: dst, mapped: finalMap });
  }
  for (const w of writes) {
    removeVertexFromAllGroups(ob, w.dst);
    for (const nm of Object.keys(w.mapped)) {
      const weight = w.mapped[nm];
      if (!(weight > 0)) continue;
      const vg = ensureVertexGroup(ob, nm, nameToGroup);
      vg.add({ index: [w.dst], weight: weight, type: "REPLACE" });
    }
  }
  const mappedCount = writes.length;
  return {
    ok: true,
    changed: true,
    action: "mirror",
    part: ob.name,
    rig: rigRes.ob ? rigRes.ob.name : null,
    axis: ["X", "Y", "Z"][axisIdx],
    plane_origin: planeOrigin,
    direction: direction,
    mirrored_vertices: mappedCount,
    matched_vertices: pairs.length,
    unmatched_vertices: unmatched,
    unmatched_count: unmatched.length,
    collision_count: collisions.length,
    collisions: collisions,
    max_mirror_distance: maxDist,
    normalized: true,
    normalize_requested: normalize,
  };
}

// --- action: transfer (write) ---
function sourceWorldPositions(ob) {
  const mw = matToArray(ob.matrix_world);
  const out = [];
  for (let vi = 0; vi < ob.data.vertices.length; vi++) {
    const c = ob.data.vertices[vi].co;
    out.push(matApply(mw, [c[0], c[1], c[2]]));
  }
  return out;
}

function closestPointTriangle(p, a, b, c) {
  const ab = vSub(b, a), ac = vSub(c, a), ap = vSub(p, a);
  const d1 = vDot(ab, ap), d2 = vDot(ac, ap);
  if (d1 <= 0 && d2 <= 0) return { point: a, bary: [1, 0, 0] };
  const bp = vSub(p, b);
  const d3 = vDot(ab, bp), d4 = vDot(ac, bp);
  if (d3 >= 0 && d4 <= d3) return { point: b, bary: [0, 1, 0] };
  const vc = d1 * d4 - d3 * d2;
  if (vc <= 0 && d1 >= 0 && d3 <= 0) {
    const v = d1 / (d1 - d3);
    return { point: vAdd(a, vScale(ab, v)), bary: [1 - v, v, 0] };
  }
  const cp = vSub(p, c);
  const d5 = vDot(ab, cp), d6 = vDot(ac, cp);
  if (d6 >= 0 && d5 <= d6) return { point: c, bary: [0, 0, 1] };
  const vb = d5 * d2 - d1 * d6;
  if (vb <= 0 && d2 >= 0 && d6 <= 0) {
    const w = d2 / (d2 - d6);
    return { point: vAdd(a, vScale(ac, w)), bary: [1 - w, 0, w] };
  }
  const va = d3 * d6 - d5 * d4;
  if (va <= 0 && (d4 - d3) >= 0 && (d5 - d6) >= 0) {
    const w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
    return { point: vAdd(b, vScale(vSub(c, b), w)), bary: [0, 1 - w, w] };
  }
  const denom = 1.0 / (va + vb + vc);
  const vv = vb * denom, ww = vc * denom;
  return { point: vAdd(a, vAdd(vScale(ab, vv), vScale(ac, ww))), bary: [1 - vv - ww, vv, ww] };
}

function sourceTriangles(ob) {
  const me = ob.data;
  const tris = [];
  for (const poly of me.polygons) {
    let verts = null;
    try { verts = Array.from(poly.vertices); } catch (e) { verts = null; }
    if (!verts) {
      verts = [];
      const start = poly.loop_start;
      const total = poly.loop_total;
      for (let i = 0; i < total; i++) verts.push(me.loops[start + i].vertex_index);
    }
    for (let i = 1; i + 1 < verts.length; i++) tris.push([verts[0], verts[i], verts[i + 1]]);
  }
  return tris;
}

function filterTopWeights(groups, maxInfluences, normalize) {
  const entries = [];
  for (const nm of Object.keys(groups)) {
    const w = groups[nm];
    if (w > 0) entries.push({ name: nm, weight: w });
  }
  entries.sort((a, b) => {
    if (b.weight !== a.weight) return b.weight - a.weight;
    return a.name < b.name ? -1 : (a.name > b.name ? 1 : 0);
  });
  const top = entries.slice(0, maxInfluences);
  let sum = 0;
  for (const e of top) sum += e.weight;
  const out = {};
  if (sum > 0) {
    for (const e of top) {
      const w = normalize ? e.weight / sum : e.weight;
      if (w > 0) out[e.name] = w;
    }
  }
  return out;
}

function skinTransfer() {
  if (req.source === undefined || req.source === null || req.source === "") {
    return fail("INVALID_SKIN", "transfer requires `source`", "Pass the source mesh object name or bk_id.");
  }
  if (req.target === undefined || req.target === null || req.target === "") {
    return fail("INVALID_SKIN", "transfer requires `target`", "Pass the target mesh object name or bk_id.");
  }
  const meshes = sceneObjects().filter(o => o.type === "MESH");
  const srcHits = meshes.filter(o => matchObject(o, req.source));
  if (srcHits.length !== 1) {
    if (srcHits.length > 1) return fail("AMBIGUOUS_TARGET", "Multiple meshes match source '" + String(req.source) + "'", "");
    return fail("TARGET_NOT_FOUND", "No mesh matches source '" + String(req.source) + "'", "");
  }
  const tgtHits = meshes.filter(o => matchObject(o, req.target));
  if (tgtHits.length !== 1) {
    if (tgtHits.length > 1) return fail("AMBIGUOUS_TARGET", "Multiple meshes match target '" + String(req.target) + "'", "");
    return fail("TARGET_NOT_FOUND", "No mesh matches target '" + String(req.target) + "'", "");
  }
  const src = srcHits[0];
  const tgt = tgtHits[0];
  if (src === tgt) return fail("INVALID_SKIN", "source and target must be different mesh objects", "");
  const rigRes = resolveArmature(false, [tgt, src]);
  if (rigRes.error) return rigRes.error;
  const rigObj = rigRes.ob;
  const method = req.method === undefined ? "nearest_vertex" : String(req.method);
  if (method !== "nearest_vertex" && method !== "nearest_surface") {
    return fail("INVALID_SKIN", "Unknown transfer method '" + method + "'", "Use nearest_vertex or nearest_surface.");
  }
  const maxInfluences = req.max_influences === undefined ? 4 : req.max_influences;
  if (!isInt(maxInfluences) || maxInfluences < 1) return fail("INVALID_SKIN", "max_influences must be an integer >= 1", "");
  const normalize = req.normalize !== false;
  let maxDistanceLimit = Infinity;
  if (req.max_distance !== undefined && req.max_distance !== null) {
    if (!isFiniteNumber(req.max_distance) || req.max_distance < 0) return fail("INVALID_SKIN", "max_distance must be a non-negative number", "");
    maxDistanceLimit = Number(req.max_distance);
  }
  const bones = boneNameSet(rigObj);
  const srcWeightsRaw = readWeights(src);
  const srcWeights = [];
  for (let vi = 0; vi < srcWeightsRaw.length; vi++) {
    const filtered = {};
    for (const nm of Object.keys(srcWeightsRaw[vi].groups)) {
      if (bones[nm] === true) filtered[nm] = srcWeightsRaw[vi].groups[nm];
    }
    srcWeights.push(filtered);
  }
  const skipped = {};
  for (const rec of srcWeightsRaw) {
    for (const nm of Object.keys(rec.groups)) {
      if (bones[nm] !== true) skipped[nm] = true;
    }
  }
  const srcPos = sourceWorldPositions(src);
  const tgtPos = sourceWorldPositions(tgt);
  const srcN = srcPos.length;
  const tgtN = tgtPos.length;
  if (srcN === 0) return fail("INVALID_SKIN", "source mesh has no vertices", "");
  if (tgtN === 0) return fail("INVALID_SKIN", "target mesh has no vertices", "");
  let tris = null;
  if (method === "nearest_surface") {
    tris = sourceTriangles(src);
    if (tris.length === 0) return fail("INVALID_SKIN", "nearest_surface requires source mesh faces", "Use method nearest_vertex for point clouds.");
  }
  const outWeights = [];
  const unbound = [];
  let maxNearest = 0;
  let transferredCount = 0;
  const used = {};
  for (let ti = 0; ti < tgtN; ti++) {
    const p = tgtPos[ti];
    if (method === "nearest_vertex") {
      let best = -1;
      let bestD2 = Infinity;
      for (let si = 0; si < srcN; si++) {
        const q = srcPos[si];
        const dx = p[0] - q[0], dy = p[1] - q[1], dz = p[2] - q[2];
        const d2 = dx * dx + dy * dy + dz * dz;
        if (d2 < bestD2) { bestD2 = d2; best = si; }
      }
      const dist = Math.sqrt(bestD2);
      if (dist > maxNearest) maxNearest = dist;
      if (dist > maxDistanceLimit || best < 0) {
        outWeights.push({});
        unbound.push(ti);
        continue;
      }
      const top = filterTopWeights(srcWeights[best], maxInfluences, normalize);
      outWeights.push(top);
      if (Object.keys(top).length === 0) unbound.push(ti);
      else {
        transferredCount++;
        for (const nm of Object.keys(top)) used[nm] = true;
      }
    } else {
      let bestD2 = Infinity;
      let bestTri = null;
      let bestBary = null;
      const temp = {};
      for (const tri of tris) {
        const a = srcPos[tri[0]], b = srcPos[tri[1]], c = srcPos[tri[2]];
        const cp = closestPointTriangle(p, a, b, c);
        const d = vSub(p, cp.point);
        const d2 = vDot(d, d);
        if (d2 < bestD2) {
          bestD2 = d2;
          bestTri = tri;
          bestBary = cp.bary;
        }
      }
      const dist = Math.sqrt(bestD2);
      if (dist > maxNearest) maxNearest = dist;
      if (!bestTri || dist > maxDistanceLimit) {
        outWeights.push({});
        unbound.push(ti);
        continue;
      }
      for (let k = 0; k < 3; k++) {
        const bw = bestBary[k];
        if (!(bw > 0)) continue;
        const sw = srcWeights[bestTri[k]];
        for (const nm of Object.keys(sw)) {
          temp[nm] = (temp[nm] || 0) + bw * sw[nm];
        }
      }
      const top = filterTopWeights(temp, maxInfluences, normalize);
      outWeights.push(top);
      if (Object.keys(top).length === 0) unbound.push(ti);
      else {
        transferredCount++;
        for (const nm of Object.keys(top)) used[nm] = true;
      }
    }
  }
  const groupOrder = [];
  for (const b of rigObj.data.bones) if (used[b.name]) groupOrder.push(b.name);
  for (const nm of Object.keys(used)) if (!groupOrder.includes(nm)) groupOrder.push(nm);
  writeAllWeights(tgt, outWeights, groupOrder);
  const modInfo = ensureArmatureModifier(tgt, rigObj);
  let minSum = Infinity, maxSum = -Infinity;
  for (const groups of outWeights) {
    let s = 0;
    for (const nm of Object.keys(groups)) s += groups[nm];
    if (s < minSum) minSum = s;
    if (s > maxSum) maxSum = s;
  }
  if (tgtN === 0) { minSum = 0; maxSum = 0; }
  return {
    ok: true,
    changed: true,
    action: "transfer",
    source: src.name,
    target: tgt.name,
    rig: rigObj.name,
    method: method,
    transferred_vertices: transferredCount,
    vertices: tgtN,
    groups: groupOrder,
    skipped_source_groups: Object.keys(skipped),
    unbound_after_transfer: unbound,
    max_distance: maxNearest,
    max_influences: maxInfluences,
    min_weight_sum: minSum,
    max_weight_sum: maxSum,
    modifier: modInfo,
  };
}

// --- action: audit (read-only) ---
const POSE_PRESETS = {
  elbow_bend: {
    "forearm.L": [80, 0, 0],
    "forearm.R": [80, 0, 0],
  },
  squat: {
    "thigh.L": [-65, 0, 0],
    "thigh.R": [-65, 0, 0],
    "shin.L": [85, 0, 0],
    "shin.R": [85, 0, 0],
  },
};

function parseRotateValue(val, label) {
  let arr = null;
  if (Array.isArray(val)) arr = val;
  else if (val && typeof val === "object" && Array.isArray(val.rotate_euler_deg)) arr = val.rotate_euler_deg;
  if (!arr || arr.length !== 3) return { error: fail("INVALID_SKIN", label + " must provide rotate_euler_deg as [rx, ry, rz]", "") };
  const out = [];
  for (const x of arr) {
    if (!isFiniteNumber(x)) return { error: fail("INVALID_SKIN", label + " rotate_euler_deg entries must be finite numbers", "") };
    out.push(Number(x));
  }
  return { value: out };
}

function buildAuditPoses(rigObj) {
  const boneNames = boneNameSet(rigObj);
  const scenarios = [];
  const addBuiltin = (name) => {
    const preset = POSE_PRESETS[name];
    if (!preset) return { error: fail("INVALID_SKIN", "Unknown built-in pose '" + String(name) + "'", "Use elbow_bend, squat or pass an explicit pose.") };
    const bones = {};
    for (const bn of Object.keys(preset)) {
      if (boneNames[bn] === true) bones[bn] = preset[bn].slice();
    }
    scenarios.push({ pose_name: name, bones: bones, source: "preset" });
    return { ok: true };
  };
  const addExplicit = (item, idx) => {
    if (typeof item === "string") return addBuiltin(item);
    if (!item || typeof item !== "object") return { error: fail("INVALID_SKIN", "poses[" + idx + "] must be an object or preset name", "") };
    const name = item.name ? String(item.name) : ("custom_" + idx);
    const bonesIn = item.bones !== undefined ? item.bones : null;
    const bones = {};
    if (bonesIn && typeof bonesIn === "object") {
      for (const bn of Object.keys(bonesIn)) {
        if (boneNames[bn] !== true) return { error: fail("INVALID_SKIN", "Pose '" + name + "' references unknown bone '" + bn + "'", "Check `bk rig inspect` for bone names.") };
        const parsed = parseRotateValue(bonesIn[bn], "bones['" + bn + "']");
        if (parsed.error) return parsed;
        bones[bn] = parsed.value;
      }
    } else if (item.bone !== undefined && item.rotate_euler_deg !== undefined) {
      const bn = String(item.bone);
      if (boneNames[bn] !== true) return { error: fail("INVALID_SKIN", "Pose '" + name + "' references unknown bone '" + bn + "'", "") };
      const parsed = parseRotateValue(item, "pose '" + name + "'");
      if (parsed.error) return parsed;
      bones[bn] = parsed.value;
    } else {
      return { error: fail("INVALID_SKIN", "Pose '" + name + "' requires a `bones` map", "") };
    }
    scenarios.push({ pose_name: name, bones: bones, source: "explicit" });
    return { ok: true };
  };
  if (Array.isArray(req.poses) && req.poses.length > 0) {
    for (let i = 0; i < req.poses.length; i++) {
      const r = addExplicit(req.poses[i], i);
      if (r.error) return r;
    }
  } else if (Array.isArray(req.scenarios) && req.scenarios.length > 0) {
    for (let i = 0; i < req.scenarios.length; i++) {
      const r = addExplicit(req.scenarios[i], i);
      if (r.error) return r;
    }
  } else if (typeof req.pose === "string" && req.pose.length > 0) {
    const r = addBuiltin(req.pose);
    if (r.error) return r;
  } else {
    const r1 = addBuiltin("elbow_bend");
    if (r1.error) return r1;
    const r2 = addBuiltin("squat");
    if (r2.error) return r2;
  }
  return { scenarios: scenarios };
}

function sideOfX(x, margin) {
  if (x > margin) return "L";
  if (x < -margin) return "R";
  return null;
}

function skinAudit() {
  const meshRes = resolveMesh(["part", "mesh"]);
  if (meshRes.error) return meshRes.error;
  const ob = meshRes.ob;
  const rigRes = resolveArmature(false, [ob]);
  if (rigRes.error) return rigRes.error;
  const rigObj = rigRes.ob;
  const unboundThreshold = req.unbound_threshold === undefined ? 0.05 : req.unbound_threshold;
  const sumTolerance = req.sum_tolerance === undefined ? 0.05 : req.sum_tolerance;
  const maxLbsError = req.max_lbs_error === undefined ? 0.002 : req.max_lbs_error;
  const crossSideThreshold = req.cross_side_threshold === undefined ? 0.15 : req.cross_side_threshold;
  const sideMargin = req.side_margin === undefined ? 0.02 : req.side_margin;
  const foldFactor = req.fold_factor === undefined ? 2.0 : req.fold_factor;
  const foldEpsilon = req.fold_epsilon === undefined ? 0.05 : req.fold_epsilon;
  const distantRatio = req.distant_bone_ratio === undefined ? 6.0 : req.distant_bone_ratio;
  const distantMinDistance = req.distant_bone_min_distance === undefined ? 0.2 : req.distant_bone_min_distance;
  const distantWeightThreshold = req.distant_weight_threshold === undefined ? 0.1 : req.distant_weight_threshold;
  for (const pair of [["unbound_threshold", unboundThreshold], ["sum_tolerance", sumTolerance], ["max_lbs_error", maxLbsError], ["cross_side_threshold", crossSideThreshold], ["side_margin", sideMargin], ["fold_factor", foldFactor], ["fold_epsilon", foldEpsilon], ["distant_bone_ratio", distantRatio], ["distant_bone_min_distance", distantMinDistance], ["distant_weight_threshold", distantWeightThreshold]]) {
    if (!isFiniteNumber(pair[1]) || pair[1] < 0) return fail("INVALID_SKIN", pair[0] + " must be a non-negative finite number", "");
  }
  let influenceLimit = null;
  if (req.max_influences !== undefined && req.max_influences !== null) {
    if (!isInt(req.max_influences) || req.max_influences < 1) return fail("INVALID_SKIN", "max_influences must be an integer >= 1", "");
    influenceLimit = req.max_influences;
  }
  const built = buildAuditPoses(rigObj);
  if (built.error) return built.error;
  const scenarios = built.scenarios;
  const weightsAll = readWeights(ob);
  const n = weightsAll.length;
  const bones = boneNameSet(rigObj);
  const faceBones = {};
  if (C.scene["bk_face_bones"]) {
    try {
      const parsed = JSON.parse(String(C.scene["bk_face_bones"]));
      if (Array.isArray(parsed)) for (const bn of parsed) faceBones[String(bn)] = true;
    } catch (e) {}
  }
  const limbPattern = /(arm|hand|thigh|shin|leg|foot|toe|wrist|ankle|shoulder|clavicle)\.(L|R)$/i;
  function isCrossSideCandidate(name) {
    if (faceBones[name] === true) return false;
    if (name.length < 2) return false;
    if (name.slice(-2) !== ".L" && name.slice(-2) !== ".R") return false;
    if (limbPattern.test(name)) return true;
    if (name.length >= 4 && name.slice(0, 4).toLowerCase() === "eye.") return false;
    return true;
  }
  const boneList = [];
  for (const b of rigObj.data.bones) boneList.push(b);
  // rest segments in armature space
  const segs = {};
  let minB = [Infinity, Infinity, Infinity], maxB = [-Infinity, -Infinity, -Infinity];
  for (const b of boneList) {
    const h = [b.head_local[0], b.head_local[1], b.head_local[2]];
    const t = [b.tail_local[0], b.tail_local[1], b.tail_local[2]];
    segs[b.name] = { head: h, tail: t };
    for (let a = 0; a < 3; a++) {
      if (h[a] < minB[a]) minB[a] = h[a];
      if (h[a] > maxB[a]) maxB[a] = h[a];
      if (t[a] < minB[a]) minB[a] = t[a];
      if (t[a] > maxB[a]) maxB[a] = t[a];
    }
  }
  const rigDiag = vLen(vSub(maxB, minB));
  const minSupportWeight = 1e-6;
  // rest geometry
  const restLocal = shapeAdjustedRest(ob);
  const obW = matToArray(ob.matrix_world);
  const rigW = matToArray(rigObj.matrix_world);
  const rigWInv = matInv(rigW);
  const obWInv = matInv(obW);
  const restArm = [];
  const restWorld = [];
  for (let vi = 0; vi < n; vi++) {
    const wpos = matApply(obW, restLocal[vi]);
    restWorld.push(wpos);
    restArm.push(matApply(rigWInv, wpos));
  }
  // nearest rest bone segment distance per vertex (all rig bones)
  const vertexNearestBoneDist = [];
  const vertexBoneDists = [];
  for (let vi = 0; vi < n; vi++) {
    const dists = {};
    let minD = Infinity;
    for (const b of boneList) {
      const s = segs[b.name];
      const d = pointSegmentDistance(restArm[vi], s.head, s.tail).distance;
      dists[b.name] = d;
      if (d < minD) minD = d;
    }
    vertexBoneDists.push(dists);
    vertexNearestBoneDist.push(minD);
  }
  // weight stats independent of pose
  const globalStats = weightStats(weightsAll);
  const zeroSumVerts = [];
  for (let vi = 0; vi < n; vi++) {
    let total = 0;
    for (const nm of Object.keys(weightsAll[vi].groups)) total += weightsAll[vi].groups[nm];
    if (total <= 1e-12) zeroSumVerts.push(vi);
  }
  // save pose channels
  const savedPose = [];
  for (const pb of rigObj.pose.bones) {
    savedPose.push({
      pb: pb,
      mode: pb.rotation_mode,
      euler: [pb.rotation_euler[0], pb.rotation_euler[1], pb.rotation_euler[2]],
      quat: [pb.rotation_quaternion[0], pb.rotation_quaternion[1], pb.rotation_quaternion[2], pb.rotation_quaternion[3]],
      loc: [pb.location[0], pb.location[1], pb.location[2]],
      scale: [pb.scale[0], pb.scale[1], pb.scale[2]],
    });
  }
  let modifierCount = 0;
  let preserveVolume = null;
  for (const m of ob.modifiers) {
    if (m.type === "ARMATURE") {
      if (m.object === rigObj || preserveVolume === null) {
        modifierCount++;
        if (preserveVolume === null || m.object === rigObj) preserveVolume = m.use_deform_preserve_volume === true;
      }
    }
  }
  const outScenarios = [];
  const deg2rad = Math.PI / 180;
  try {
    for (const sc of scenarios) {
      for (const sp of savedPose) {
        sp.pb.rotation_mode = "XYZ";
        sp.pb.rotation_euler = [0, 0, 0];
        sp.pb.rotation_quaternion = [1, 0, 0, 0];
        sp.pb.location = [0, 0, 0];
        sp.pb.scale = [1, 1, 1];
      }
      const applied = {};
      for (const bn of Object.keys(sc.bones)) {
        const pb = rigObj.pose.bones.get(bn);
        if (!pb) continue;
        const e = sc.bones[bn];
        pb.rotation_mode = "XYZ";
        pb.rotation_euler = [e[0] * deg2rad, e[1] * deg2rad, e[2] * deg2rad];
        applied[bn] = [e[0], e[1], e[2]];
      }
      C.view_layer.update();
      const dg = C.evaluated_depsgraph_get();
      const rigEv = rigObj.evaluated_get(dg);
      const rigEvW = matToArray(rigEv.matrix_world);
      const rigEvWInv = matInv(rigEvW);
      const evOb = ob.evaluated_get(dg);
      const evMesh = evOb.to_mesh();
      const evW = matToArray(evOb.matrix_world);
      const evCount = evMesh.vertices.length;
      const evalWorld = [];
      for (let vi = 0; vi < evCount; vi++) {
        const c = evMesh.vertices[vi].co;
        evalWorld.push(matApply(evW, [c[0], c[1], c[2]]));
      }
      evOb.to_mesh_clear();
      // pose data
      const P = {};
      const Rinv = {};
      const Pinv = {};
      const J = {};
      for (const b of boneList) {
        const pbEv = rigEv.pose.bones.get(b.name);
        const Pm = matToArray(pbEv.matrix);
        const Rm = matToArray(b.matrix_local);
        P[b.name] = Pm;
        Rinv[b.name] = matInv(Rm);
        Pinv[b.name] = matInv(Pm);
        J[b.name] = matMul(Pm, Rinv[b.name]);
      }
      const unboundVertices = [];
      const badInfluences = [];
      const unnormalizedVertices = [];
      const exceedsLimit = [];
      const maxInfs = [];
      let localMaxLbs = 0;
      for (let vi = 0; vi < n; vi++) {
        const rec = weightsAll[vi];
        const allGroups = rec.groups;
        const groupNames = Object.keys(allGroups);
        let totalSum = 0;
        let boneSum = 0;
        const boneGroups = {};
        const orphanGroups = {};
        for (const nm of groupNames) {
          const w = allGroups[nm];
          if (!(w > 0)) continue;
          totalSum += w;
          if (bones[nm] === true) {
            boneSum += w;
            boneGroups[nm] = w;
          } else {
            orphanGroups[nm] = w;
          }
        }
        const boneGroupNames = Object.keys(boneGroups);
        const evaluated = evalWorld[vi];
        const restW = restWorld[vi];
        const restA = restArm[vi];
        const baseEntry = {
          index: vi,
          position: [restW[0], restW[1], restW[2]],
          pose_position: [evaluated[0], evaluated[1], evaluated[2]],
          groups: cloneMap(allGroups),
          weight_sum: totalSum,
          bound_weight_sum: boneSum,
        };
        if (influenceLimit !== null && boneGroupNames.length > influenceLimit) {
          exceedsLimit.push({ index: vi, influences: boneGroupNames.length, limit: influenceLimit, groups: cloneMap(allGroups) });
        }
        // (1) unbound: no effective bone weight
        const isUnbound = boneSum < unboundThreshold;
        if (isUnbound) {
          unboundVertices.push({
            index: vi,
            position: [restW[0], restW[1], restW[2]],
            weight_sum: totalSum,
            bound_weight_sum: boneSum,
            groups: cloneMap(allGroups),
            orphan_groups: cloneMap(orphanGroups),
          });
          badInfluences.push({
            index: vi,
            kind: "unbound_vertex",
            metric: "weight_sum",
            value: boneSum,
            threshold: unboundThreshold,
            position: [restW[0], restW[1], restW[2]],
            pose_position: [evaluated[0], evaluated[1], evaluated[2]],
            groups: cloneMap(allGroups),
            detail: { total_weight_sum: totalSum, orphan_groups: cloneMap(orphanGroups) },
          });
        }
        // (2) unnormalized weight sum
        if (!isUnbound && Math.abs(totalSum - 1) > sumTolerance) {
          unnormalizedVertices.push({ index: vi, weight_sum: totalSum, groups: cloneMap(allGroups) });
          badInfluences.push({
            index: vi,
            kind: "unnormalized_weights",
            metric: "weight_sum",
            value: totalSum,
            threshold: sumTolerance,
            position: [restW[0], restW[1], restW[2]],
            pose_position: [evaluated[0], evaluated[1], evaluated[2]],
            groups: cloneMap(allGroups),
            detail: { expected: 1, deviation: totalSum - 1 },
          });
        }
        // orphan groups carrying weight
        let orphanSum = 0;
        for (const nm of Object.keys(orphanGroups)) orphanSum += orphanGroups[nm];
        if (orphanSum > 0) {
          badInfluences.push({
            index: vi,
            kind: "orphan_group",
            metric: "orphan_weight",
            value: orphanSum,
            threshold: 0,
            position: [restW[0], restW[1], restW[2]],
            pose_position: [evaluated[0], evaluated[1], evaluated[2]],
            groups: cloneMap(allGroups),
            detail: { orphan_groups: cloneMap(orphanGroups) },
          });
        }
        // (A) independent LBS prediction vs Blender evaluated
        let pLbsArm = [restA[0], restA[1], restA[2]];
        if (boneSum > 0) {
          let acc = [0, 0, 0];
          for (const nm of boneGroupNames) {
            const nw = boneGroups[nm] / boneSum;
            const pb = matApply(J[nm], restA);
            acc[0] += nw * pb[0];
            acc[1] += nw * pb[1];
            acc[2] += nw * pb[2];
          }
          pLbsArm = acc;
        }
        const pLbsWorld = matApply(rigEvW, pLbsArm);
        const evalArm = matApply(rigEvWInv, evaluated);
        const lbsErr = vDist(pLbsWorld, evaluated);
        if (lbsErr > localMaxLbs) localMaxLbs = lbsErr;
        if (lbsErr > maxLbsError) {
          badInfluences.push({
            index: vi,
            kind: "lbs_mismatch",
            metric: "lbs_error",
            value: lbsErr,
            threshold: maxLbsError,
            position: [restW[0], restW[1], restW[2]],
            pose_position: [evaluated[0], evaluated[1], evaluated[2]],
            predicted_position: [pLbsWorld[0], pLbsWorld[1], pLbsWorld[2]],
            groups: cloneMap(allGroups),
            detail: { modifier_count: modifierCount, preserve_volume: preserveVolume },
          });
        }
        // (B) cross-side influence
        const side = sideOfX(restW[0], sideMargin);
        if (side) {
          const oppSuffix = side === "L" ? ".R" : ".L";
          let opposite = 0;
          const oppGroups = {};
          for (const nm of groupNames) {
            if (nm.length >= 2 && nm.slice(-2) === oppSuffix && isCrossSideCandidate(nm)) {
              const w = allGroups[nm];
              if (w > 0) {
                opposite += w;
                oppGroups[nm] = w;
              }
            }
          }
          if (opposite > crossSideThreshold) {
            badInfluences.push({
              index: vi,
              kind: "cross_side_influence",
              metric: "opposite_side_weight",
              value: opposite,
              threshold: crossSideThreshold,
              position: [restW[0], restW[1], restW[2]],
              pose_position: [evaluated[0], evaluated[1], evaluated[2]],
              groups: cloneMap(allGroups),
              detail: { side: side, opposite_groups: oppGroups },
            });
          }
        }
        // (C2, extra) anatomically distant bone influence
        if (boneSum > 0) {
          let worst = null;
          for (const nm of boneGroupNames) {
            const nw = boneGroups[nm] / boneSum;
            if (nw < distantWeightThreshold) continue;
            const d = vertexBoneDists[vi][nm];
            const near = Math.max(vertexNearestBoneDist[vi], 0.02);
            const ratio = d / near;
            if (d > distantMinDistance && ratio > distantRatio) {
              if (!worst || ratio > worst.ratio) {
                worst = { bone: nm, weight: nw, distance: d, nearest_distance: vertexNearestBoneDist[vi], ratio: ratio };
              }
            }
          }
          if (worst) {
            badInfluences.push({
              index: vi,
              kind: "distant_influence",
              metric: "rest_bone_distance_ratio",
              value: worst.ratio,
              threshold: distantRatio,
              position: [restW[0], restW[1], restW[2]],
              pose_position: [evaluated[0], evaluated[1], evaluated[2]],
              groups: cloneMap(allGroups),
              detail: worst,
            });
          }
        }
        // (C) displacement / fold check relative to dominant bone
        if (boneSum > 0 && boneGroupNames.length > 0) {
          let dom = boneGroupNames[0];
          for (const nm of boneGroupNames) {
            if (boneGroups[nm] > boneGroups[dom]) dom = nm;
            else if (boneGroups[nm] === boneGroups[dom] && nm < dom) dom = nm;
          }
          // actual deviation of the evaluated vertex expressed in the dominant bone's rest-local frame
          const relPose = matApply(Pinv[dom], evalArm);
          const relRest = matApply(Rinv[dom], restA);
          const actualDev = vDist(relPose, relRest);
          let expectedSpread = 0;
          const domP = matApply(J[dom], restA);
          for (const nm of boneGroupNames) {
            if (nm === dom) continue;
            const nw = boneGroups[nm] / boneSum;
            const gp = matApply(J[nm], restA);
            expectedSpread += nw * vDist(gp, domP);
          }
          if (actualDev > expectedSpread * foldFactor + foldEpsilon) {
            badInfluences.push({
              index: vi,
              kind: "displacement_fold",
              metric: "relative_displacement",
              value: actualDev,
              threshold: expectedSpread * foldFactor + foldEpsilon,
              position: [restW[0], restW[1], restW[2]],
              pose_position: [evaluated[0], evaluated[1], evaluated[2]],
              groups: cloneMap(allGroups),
              detail: { dominant_bone: dom, expected_spread: expectedSpread, fold_factor: foldFactor, fold_epsilon: foldEpsilon },
            });
          }
        }
        maxInfs.push(boneGroupNames.length);
      }
      let scMaxInf = 0;
      for (const x of maxInfs) if (x > scMaxInf) scMaxInf = x;
      outScenarios.push({
        pose_name: sc.pose_name,
        applied_bones: applied,
        unbound_count: unboundVertices.length,
        unbound_vertices: unboundVertices,
        bad_influence_count: badInfluences.length,
        bad_influences: badInfluences,
        unnormalized_count: unnormalizedVertices.length,
        unnormalized_vertices: unnormalizedVertices,
        max_weight_sum: globalStats.max_weight_sum,
        min_weight_sum: globalStats.min_weight_sum,
        max_influences_per_vertex: scMaxInf,
        exceeds_influence_limit: exceedsLimit,
        max_lbs_error: localMaxLbs,
      });
    }
  } finally {
    for (const sp of savedPose) {
      sp.pb.rotation_mode = sp.mode;
      sp.pb.rotation_euler = sp.euler;
      sp.pb.rotation_quaternion = sp.quat;
      sp.pb.location = sp.loc;
      sp.pb.scale = sp.scale;
    }
    try { C.view_layer.update(); } catch (e) {}
  }
  return {
    ok: true,
    changed: false,
    action: "audit",
    part: ob.name,
    rig: rigObj.name,
    modifier_count: modifierCount,
    preserve_volume: preserveVolume,
    rig_scale: rigDiag,
    thresholds: {
      unbound_threshold: unboundThreshold,
      sum_tolerance: sumTolerance,
      max_lbs_error: maxLbsError,
      cross_side_threshold: crossSideThreshold,
      side_margin: sideMargin,
      fold_factor: foldFactor,
      fold_epsilon: foldEpsilon,
      distant_bone_ratio: distantRatio,
      distant_bone_min_distance: distantMinDistance,
      distant_weight_threshold: distantWeightThreshold,
      max_influences: influenceLimit,
    },
    scenarios: outScenarios,
  };
}

// --- action: set_weights (write) ---
function skinSetWeights() {
  const meshRes = resolveMesh(["part", "mesh"]);
  if (meshRes.error) return meshRes.error;
  const ob = meshRes.ob;
  const n = ob.data.vertices.length;
  const existingNames = {};
  for (let i = 0; i < ob.vertex_groups.length; i++) existingNames[ob.vertex_groups[i].name] = true;
  const createGroups = req.allow_orphan_group === true || req.create_groups === true;
  const clear = req.clear === true || req.replace_all === true;
  const assignments = [];
  function addAssignment(vi, group, weight, origin) {
    if (!isInt(vi) || vi < 0 || vi >= n) {
      return fail("INVALID_SKIN", "Vertex index out of range in " + origin + ": " + String(vi), "Valid range is 0.." + (n - 1) + ".");
    }
    if (typeof group !== "string" || group.length === 0) {
      return fail("INVALID_SKIN", "group/bone name is required in " + origin, "");
    }
    if (!isFiniteNumber(weight) || weight < 0) {
      return fail("INVALID_SKIN", "Weight must be a finite number >= 0 in " + origin + ": " + String(weight), "");
    }
    if (!existingNames[group] && !createGroups) {
      return fail("INVALID_SKIN", "Vertex group '" + group + "' does not exist on " + ob.name, "Create the group first or pass allow_orphan_group: true.");
    }
    assignments.push({ vertex: vi, group: group, weight: Number(weight) });
    return null;
  }
  if (req.assignments !== undefined && req.assignments !== null) {
    if (!Array.isArray(req.assignments)) return fail("INVALID_SKIN", "assignments must be an array", "");
    for (let i = 0; i < req.assignments.length; i++) {
      const item = req.assignments[i];
      if (!item || typeof item !== "object") return fail("INVALID_SKIN", "assignments[" + i + "] must be an object", "");
      const vi = item.vertex !== undefined ? item.vertex : item.index;
      const grp = item.group !== undefined ? item.group : item.bone;
      const err = addAssignment(vi, grp, item.weight, "assignments[" + i + "]");
      if (err) return err;
    }
  }
  if (req.group !== undefined && req.group !== null) {
    if (!Array.isArray(req.indices) || req.indices.length === 0) return fail("INVALID_SKIN", "group form requires a non-empty `indices` array", "");
    if (req.weights === undefined || req.weights === null) return fail("INVALID_SKIN", "group form requires `weights` (number or array)", "");
    let weightList;
    if (Array.isArray(req.weights)) {
      if (req.weights.length !== req.indices.length) return fail("INVALID_SKIN", "weights array length must match indices length", "");
      weightList = req.weights;
    } else {
      weightList = [];
      for (let i = 0; i < req.indices.length; i++) weightList.push(req.weights);
    }
    for (let i = 0; i < req.indices.length; i++) {
      const err = addAssignment(req.indices[i], req.group, weightList[i], "group/indices[" + i + "]");
      if (err) return err;
    }
  }
  if (assignments.length === 0) return fail("INVALID_SKIN", "No weight assignments were provided", "Pass `assignments` or `group` + `indices` + `weights`.");
  // All validation passed; begin writes.
  const targetVerts = {};
  for (const a of assignments) targetVerts[a.vertex] = true;
  if (clear) {
    for (const viText of Object.keys(targetVerts)) {
      removeVertexFromAllGroups(ob, Number(viText));
    }
  }
  const nameToGroup = {};
  for (let i = 0; i < ob.vertex_groups.length; i++) nameToGroup[ob.vertex_groups[i].name] = ob.vertex_groups[i];
  const groupsCreated = [];
  for (const a of assignments) {
    if (!nameToGroup[a.group]) {
      const vg = ensureVertexGroup(ob, a.group, nameToGroup);
      groupsCreated.push(a.group);
    }
    const vg = nameToGroup[a.group];
    if (a.weight > 0) vg.add({ index: [a.vertex], weight: a.weight, type: "REPLACE" });
    else vg.remove([a.vertex]);
  }
  const weightsAfter = readWeights(ob);
  let minS = Infinity, maxS = -Infinity, totalS = 0;
  const zeroVerts = [];
  for (const viText of Object.keys(targetVerts)) {
    const vi = Number(viText);
    const s = weightsAfter[vi].sum;
    if (s < minS) minS = s;
    if (s > maxS) maxS = s;
    totalS += s;
    if (s <= 1e-12) zeroVerts.push(vi);
  }
  const touched = Object.keys(targetVerts).length;
  if (touched === 0) { minS = 0; maxS = 0; }
  return {
    ok: true,
    changed: true,
    action: "set_weights",
    part: ob.name,
    assignments_applied: assignments.length,
    vertices_updated: touched,
    updated_vertices: Object.keys(targetVerts).map(Number).sort((a, b) => a - b),
    groups_created: groupsCreated,
    clear: clear,
    min_weight_sum: minS,
    max_weight_sum: maxS,
    mean_weight_sum: touched ? totalS / touched : 0,
    zero_weight_vertices: zeroVerts,
  };
}

// --- action: normalize (write) ---
function skinNormalize() {
  const meshRes = resolveMesh(["part", "mesh"]);
  if (meshRes.error) return meshRes.error;
  const ob = meshRes.ob;
  const n = ob.data.vertices.length;
  let maxInfluences = null;
  if (req.max_influences !== undefined && req.max_influences !== null) {
    if (!isInt(req.max_influences) || req.max_influences < 1) return fail("INVALID_SKIN", "max_influences must be an integer >= 1", "");
    maxInfluences = req.max_influences;
  }
  let filter = null;
  const existingNames = {};
  for (let i = 0; i < ob.vertex_groups.length; i++) existingNames[ob.vertex_groups[i].name] = true;
  if (req.group_filter !== undefined && req.group_filter !== null) {
    if (!Array.isArray(req.group_filter) || req.group_filter.length === 0) return fail("INVALID_SKIN", "group_filter must be a non-empty array of group names", "");
    filter = {};
    for (const nm of req.group_filter) {
      if (typeof nm !== "string" || !nm) return fail("INVALID_SKIN", "group_filter entries must be group names", "");
      if (!existingNames[nm]) return fail("INVALID_SKIN", "group_filter references missing group '" + nm + "'", "");
      filter[nm] = true;
    }
  }
  const skipZero = req.skip_zero !== false;
  const weightsBefore = readWeights(ob);
  const beforeStats = weightStats(weightsBefore);
  const zeroVerts = [];
  const plans = [];
  for (let vi = 0; vi < n; vi++) {
    const rec = weightsBefore[vi];
    if (rec.sum <= 1e-12) {
      zeroVerts.push(vi);
      if (!skipZero) return fail("INVALID_SKIN", "Vertex " + vi + " has zero total weight and skip_zero is false", "Pass skip_zero: true or bind the vertex first.");
      continue;
    }
    const entries = [];
    for (const nm of Object.keys(rec.groups)) {
      const w = rec.groups[nm];
      if (!(w > 0)) continue;
      if (filter && filter[nm] !== true) continue;
      entries.push({ name: nm, weight: w });
    }
    if (entries.length === 0) continue;
    entries.sort((a, b) => {
      if (b.weight !== a.weight) return b.weight - a.weight;
      return a.name < b.name ? -1 : (a.name > b.name ? 1 : 0);
    });
    let kept = entries;
    const dropped = [];
    if (maxInfluences !== null && entries.length > maxInfluences) {
      kept = entries.slice(0, maxInfluences);
      for (let i = maxInfluences; i < entries.length; i++) dropped.push(entries[i]);
    }
    let sum = 0;
    for (const e of kept) sum += e.weight;
    if (sum <= 1e-12) {
      zeroVerts.push(vi);
      if (!skipZero) return fail("INVALID_SKIN", "Vertex " + vi + " has zero total weight and skip_zero is false", "Pass skip_zero: true or bind the vertex first.");
      continue;
    }
    const newGroups = {};
    for (const e of kept) newGroups[e.name] = e.weight / sum;
    plans.push({ vi: vi, newGroups: newGroups, dropped: dropped });
  }
  if (!skipZero && zeroVerts.length > 0 && plans.length === 0) {
    return fail("INVALID_SKIN", "Scene has zero-weight vertices and skip_zero is false", "Pass skip_zero: true or bind the vertices first.");
  }
  const nameToGroup = {};
  for (let i = 0; i < ob.vertex_groups.length; i++) nameToGroup[ob.vertex_groups[i].name] = ob.vertex_groups[i];
  let updated = 0;
  const zeroSet = {};
  for (const vi of zeroVerts) zeroSet[vi] = true;
  for (let vi = 0; vi < n; vi++) {
    if (zeroSet[vi]) continue;
    const rec = weightsBefore[vi];
    const entries = [];
    for (const nm of Object.keys(rec.groups)) {
      const w = rec.groups[nm];
      if (!(w > 0)) continue;
      if (filter && filter[nm] !== true) continue;
      entries.push({ name: nm, weight: w });
    }
    if (entries.length === 0) continue;
    entries.sort((a, b) => {
      if (b.weight !== a.weight) return b.weight - a.weight;
      return a.name < b.name ? -1 : (a.name > b.name ? 1 : 0);
    });
    let kept = entries;
    if (maxInfluences !== null && entries.length > maxInfluences) kept = entries.slice(0, maxInfluences);
    for (let i = 0; i < entries.length; i++) {
      let isKept = false;
      for (const k of kept) if (k.name === entries[i].name) { isKept = true; break; }
      if (!isKept) {
        const vg = nameToGroup[entries[i].name];
        if (vg) vg.remove([vi]);
      }
    }
    let sum = 0;
    for (const e of kept) sum += e.weight;
    if (sum <= 1e-12) continue;
    for (const e of kept) {
      const vg = nameToGroup[e.name];
      if (vg) vg.add({ index: [vi], weight: e.weight / sum, type: "REPLACE" });
    }
    updated++;
  }
  const weightsAfter = readWeights(ob);
  const afterStats = weightStats(weightsAfter);
  const zeroAfter = [];
  for (let vi = 0; vi < n; vi++) {
    if (weightsAfter[vi].sum <= 1e-12) zeroAfter.push(vi);
  }
  return {
    ok: true,
    changed: updated > 0,
    action: "normalize",
    part: ob.name,
    max_influences: maxInfluences,
    vertices_updated: updated,
    before: beforeStats,
    after: afterStats,
    min_weight_sum: afterStats.min_weight_sum,
    max_weight_sum: afterStats.max_weight_sum,
    mean_weight_sum: afterStats.mean_weight_sum,
    zero_weight_vertices: zeroAfter,
    skip_zero: skipZero,
  };
}

// --- action: limit (write) ---
function skinLimit() {
  const meshRes = resolveMesh(["part", "mesh"]);
  if (meshRes.error) return meshRes.error;
  const ob = meshRes.ob;
  const n = ob.data.vertices.length;
  const maxInfluences = req.max_influences === undefined ? 4 : req.max_influences;
  if (!isInt(maxInfluences) || maxInfluences < 1) return fail("INVALID_SKIN", "max_influences must be an integer >= 1", "");
  const normalize = req.normalize !== false;
  const enforce = req.enforce !== false;
  const weightsBefore = readWeights(ob);
  const beforeStats = weightStats(weightsBefore);
  let exceeding = 0;
  const violations = [];
  const plans = [];
  for (let vi = 0; vi < n; vi++) {
    const rec = weightsBefore[vi];
    const entries = [];
    for (const nm of Object.keys(rec.groups)) {
      const w = rec.groups[nm];
      if (w > 0) entries.push({ name: nm, weight: w });
    }
    entries.sort((a, b) => {
      if (b.weight !== a.weight) return b.weight - a.weight;
      return a.name < b.name ? -1 : (a.name > b.name ? 1 : 0);
    });
    if (entries.length > maxInfluences) {
      exceeding++;
      const names = [];
      for (const e of entries) names.push({ group: e.name, weight: e.weight });
      violations.push({ index: vi, influences: entries.length, limit: maxInfluences, weight_sum: rec.sum, groups: names });
    }
    plans.push({ vi: vi, entries: entries, exceeds: entries.length > maxInfluences, sum: rec.sum });
  }
  if (!enforce) {
    const out = {
      ok: true,
      changed: false,
      action: "limit",
      part: ob.name,
      max_influences: maxInfluences,
      enforced: false,
      normalize: normalize,
      before: {
        max_influences_seen: beforeStats.max_influences_seen,
        vertices_exceeding: exceeding,
        min_weight_sum: beforeStats.min_weight_sum,
        max_weight_sum: beforeStats.max_weight_sum,
        mean_weight_sum: beforeStats.mean_weight_sum,
      },
      after: {
        max_influences_seen: beforeStats.max_influences_seen,
        vertices_exceeding: exceeding,
        min_weight_sum: beforeStats.min_weight_sum,
        max_weight_sum: beforeStats.max_weight_sum,
        mean_weight_sum: beforeStats.mean_weight_sum,
      },
      violations: violations,
    };
    return out;
  }
  const nameToGroup = {};
  for (let i = 0; i < ob.vertex_groups.length; i++) nameToGroup[ob.vertex_groups[i].name] = ob.vertex_groups[i];
  const zeroVerts = [];
  let modified = 0;
  for (const plan of plans) {
    const vi = plan.vi;
    const entries = plan.entries;
    const kept = entries.slice(0, maxInfluences);
    const dropped = entries.slice(maxInfluences);
    let changedThis = false;
    for (const e of dropped) {
      const vg = nameToGroup[e.name];
      if (vg) { vg.remove([vi]); changedThis = true; }
    }
    if (kept.length === 0) {
      zeroVerts.push(vi);
      continue;
    }
    let sum = 0;
    for (const e of kept) sum += e.weight;
    if (sum <= 0) {
      zeroVerts.push(vi);
      continue;
    }
    if (normalize) {
      for (const e of kept) {
        const vg = nameToGroup[e.name];
        const nw = e.weight / sum;
        if (vg && Math.abs(nw - e.weight) > 1e-15) {
          vg.add({ index: [vi], weight: nw, type: "REPLACE" });
          changedThis = true;
        }
      }
    }
    if (changedThis) modified++;
  }
  const weightsAfter = readWeights(ob);
  const afterStats = weightStats(weightsAfter);
  const zeroAfter = [];
  let stillExceeding = 0;
  for (let vi = 0; vi < n; vi++) {
    const count = Object.keys(weightsAfter[vi].groups).length;
    if (count > maxInfluences) stillExceeding++;
    if (weightsAfter[vi].sum <= 1e-12) zeroAfter.push(vi);
  }
  return {
    ok: true,
    changed: modified > 0,
    action: "limit",
    part: ob.name,
    max_influences: maxInfluences,
    enforced: true,
    normalize: normalize,
    vertices_modified: modified,
    before: {
      max_influences_seen: beforeStats.max_influences_seen,
      vertices_exceeding: exceeding,
      min_weight_sum: beforeStats.min_weight_sum,
      max_weight_sum: beforeStats.max_weight_sum,
      mean_weight_sum: beforeStats.mean_weight_sum,
    },
    after: {
      max_influences_seen: afterStats.max_influences_seen,
      vertices_exceeding: stillExceeding,
      min_weight_sum: afterStats.min_weight_sum,
      max_weight_sum: afterStats.max_weight_sum,
      mean_weight_sum: afterStats.mean_weight_sum,
    },
    violations: violations,
    zero_weight_vertices: zeroAfter,
  };
}

if (action === "inspect") return skinInspect();
if (action === "generate") return skinGenerate();
if (action === "mirror") return skinMirror();
if (action === "transfer") return skinTransfer();
if (action === "audit") return skinAudit();
if (action === "set_weights") return skinSetWeights();
if (action === "normalize") return skinNormalize();
if (action === "limit") return skinLimit();
return fail("NOT_IMPLEMENTED", "Unknown skin action: " + String(action), "Valid actions: inspect, generate, mirror, transfer, audit, set_weights, normalize, limit.");
