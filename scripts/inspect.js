// Read-only scene geometry inspection for `ba script.run` (Psychoscript, no imports).
// Contract: parts sorted by name; issues counts are full, samples capped at 8.
// Geometry fingerprints hash evaluated local positions and topology (16 hex chars).
// Suspect normals are non-finite, zero, non-unit, or aligned against a valid face.
// Degenerate faces are relative-area collapsed; non-manifold edges have face uses != 2.
// Objects absent from the view-layer depsgraph keep identity with evaluated:false and
// null evaluated fields; complete:false marks bounds/triangles as partial aggregates.
// METRIC unit_settings.scale_length converts world bounds, matrix translations and
// sample locations to metres; `scale` exposes that factor for camera integration.

const MAX_SAMPLES = 8;
const TRIANGLE_EPSILON = 64 * Number.EPSILON;
const NORMAL_ZERO = 1e-6;
const NORMAL_UNIT_TOLERANCE = 1e-3;

const clean = (value) => (value === 0 ? 0 : value);

function idValue(raw) {
  if (raw === undefined || raw === null) return null;
  if (typeof raw === "string" || typeof raw === "boolean") return raw;
  if (typeof raw === "number") return Number.isFinite(raw) ? clean(raw) : String(raw);
  if (typeof raw === "object" && raw !== null && typeof raw.name === "string") return raw.name;
  return String(raw);
}

function labelValue(ob, raw) {
  if (raw === undefined || raw === null) return ob.name;
  if (typeof raw === "string") return raw;
  if (typeof raw === "number" || typeof raw === "boolean") return String(raw);
  if (typeof raw === "object" && raw !== null && typeof raw.name === "string") return raw.name;
  return String(raw);
}

function edgeKey(a, b) {
  return a < b ? a + "," + b : b + "," + a;
}

function geometryFingerprint(coords, edgeVerts, loopVert, polyStart, polyTotal) {
  let h1 = 0x9e3779b9 >>> 0;
  let h2 = 0x85ebca6b >>> 0;
  const mix = (value) => {
    const x = value >>> 0;
    h1 = Math.imul(h1 ^ x, 0x01000193) >>> 0;
    let k = Math.imul(x ^ (x >>> 16), 0x85ebca6b) >>> 0;
    k = Math.imul(k ^ (k >>> 13), 0xc2b2ae35) >>> 0;
    h2 = Math.imul(h2 ^ k, 0x27d4eb2d) >>> 0;
    h2 = ((h2 << 15) | (h2 >>> 17)) >>> 0;
  };
  const mixTyped = (typed) => {
    mix(typed.length);
    const words = new Uint32Array(typed.buffer, typed.byteOffset, typed.length);
    for (let i = 0; i < words.length; i++) mix(words[i]);
  };
  mix(0x47454f4d);
  mix(coords.length);
  mixTyped(coords);
  mixTyped(edgeVerts);
  mixTyped(loopVert);
  mixTyped(polyStart);
  mixTyped(polyTotal);
  const hex = (value) => ("00000000" + (value >>> 0).toString(16)).slice(-8);
  return hex(h1) + hex(h2);
}

C.view_layer.update();
const depsgraph = C.evaluated_depsgraph_get();
const unitSettings = C.scene.unit_settings;
let worldScale = 1;
if (
  unitSettings !== null &&
  unitSettings !== undefined &&
  unitSettings.system === "METRIC" &&
  Number.isFinite(unitSettings.scale_length) &&
  unitSettings.scale_length > 0
) {
  worldScale = unitSettings.scale_length;
}

const objects = [];
const seenNames = new Set();
const addObject = (ob) => {
  if (ob === null || ob === undefined) return;
  if (seenNames.has(ob.name)) return;
  seenNames.add(ob.name);
  objects.push(ob);
};

for (const ob of C.scene.objects) {
  if (ob.type !== "MESH") continue;
  addObject(ob);
  let parent = ob.parent;
  while (parent !== null && parent !== undefined) {
    if (parent.type === "EMPTY") addObject(parent);
    parent = parent.parent;
  }
}
objects.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));

const parts = [];

for (const ob of objects) {
  const rawId = ob["bk_id"];
  const rawLabel = ob["bk_label"];
  const parent = ob.parent;
  const parentId = parent ? idValue(parent["bk_id"]) : null;
  const part = {
    id: idValue(rawId),
    label: labelValue(ob, rawLabel),
    name: ob.name,
    parent: parentId,
    type: ob.type,
    evaluated: false,
    matrix: null,
    bounds: null,
    triangles: null,
    geometry: null,
    issues: null,
  };
  parts.push(part);

  const evaluatedObject = depsgraph.objects.get(ob.name);
  if (evaluatedObject === null || evaluatedObject === undefined) continue;

  const ev = ob.evaluated_get(depsgraph);
  const matrixWorld = ev.matrix_world;
  const matrix = [];
  for (let r = 0; r < 4; r++) {
    for (let c = 0; c < 4; c++) {
      let value = matrixWorld[r][c];
      if (c === 3 && r < 3) value *= worldScale;
      matrix.push(clean(value));
    }
  }
  part.evaluated = true;
  part.matrix = matrix;

  if (ob.type === "EMPTY") {
    part.triangles = 0;
    continue;
  }

  const m00 = matrix[0], m01 = matrix[1], m02 = matrix[2], m03 = matrix[3];
  const m10 = matrix[4], m11 = matrix[5], m12 = matrix[6], m13 = matrix[7];
  const m20 = matrix[8], m21 = matrix[9], m22 = matrix[10], m23 = matrix[11];
  const worldOf = (x, y, z) => {
    const wx = worldScale * (m00 * x + m01 * y + m02 * z) + m03;
    const wy = worldScale * (m10 * x + m11 * y + m12 * z) + m13;
    const wz = worldScale * (m20 * x + m21 * y + m22 * z) + m23;
    if (!Number.isFinite(wx) || !Number.isFinite(wy) || !Number.isFinite(wz)) return null;
    return [clean(wx), clean(wy), clean(wz)];
  };

  const mesh = ev.to_mesh();
  try {
    const vertexCount = mesh.vertices.length;
    const edgeCount = mesh.edges.length;
    const loopCount = mesh.loops.length;
    const polygonCount = mesh.polygons.length;

    const coords = new Float32Array(vertexCount * 3);
    mesh.vertices.foreach_get("co", coords);
    const edgeVerts = new Int32Array(edgeCount * 2);
    mesh.edges.foreach_get("vertices", edgeVerts);
    const loopVert = new Int32Array(loopCount);
    mesh.loops.foreach_get("vertex_index", loopVert);
    const polyStart = new Int32Array(polygonCount);
    mesh.polygons.foreach_get("loop_start", polyStart);
    const polyTotal = new Int32Array(polygonCount);
    mesh.polygons.foreach_get("loop_total", polyTotal);
    const cornerNormals = new Float32Array(loopCount * 3);
    mesh.corner_normals.foreach_get("vector", cornerNormals);

    let triangles = 0;
    if (polygonCount > 0) {
      mesh.calc_loop_triangles();
      triangles = mesh.loop_triangles.length;
    }

    let minX = Infinity, minY = Infinity, minZ = Infinity;
    let maxX = -Infinity, maxY = -Infinity, maxZ = -Infinity;
    let finiteVertices = 0;
    for (let i = 0; i < vertexCount; i++) {
      const x = coords[3 * i];
      const y = coords[3 * i + 1];
      const z = coords[3 * i + 2];
      const w = worldOf(x, y, z);
      if (w === null) continue;
      finiteVertices++;
      if (w[0] < minX) minX = w[0];
      if (w[1] < minY) minY = w[1];
      if (w[2] < minZ) minZ = w[2];
      if (w[0] > maxX) maxX = w[0];
      if (w[1] > maxY) maxY = w[1];
      if (w[2] > maxZ) maxZ = w[2];
    }
    const bounds = finiteVertices > 0
      ? { min: [clean(minX), clean(minY), clean(minZ)], max: [clean(maxX), clean(maxY), clean(maxZ)] }
      : null;

    const issues = {
      suspect_normals: { count: 0, samples: [] },
      degenerate_faces: { count: 0, samples: [] },
      non_manifold_edges: { count: 0, samples: [] },
    };

    const edgeUse = new Int32Array(edgeCount);
    const edgeSeenFace = new Int32Array(edgeCount);
    for (let i = 0; i < edgeCount; i++) edgeSeenFace[i] = -1;
    const edgeMap = new Map();
    for (let i = 0; i < edgeCount; i++) {
      const key = edgeKey(edgeVerts[2 * i], edgeVerts[2 * i + 1]);
      if (!edgeMap.has(key)) edgeMap.set(key, i);
    }
    const syntheticMap = new Map();
    const syntheticEdges = [];

    for (let fi = 0; fi < polygonCount; fi++) {
      const start = polyStart[fi];
      const total = polyTotal[fi];
      const rangeOk = start >= 0 && total > 0 && start + total <= loopCount;

      let coordsOk = rangeOk;
      let cx = 0, cy = 0, cz = 0;
      if (coordsOk) {
        for (let k = 0; k < total; k++) {
          const vi = loopVert[start + k];
          if (vi < 0 || vi >= vertexCount) { coordsOk = false; break; }
          cx += coords[3 * vi];
          cy += coords[3 * vi + 1];
          cz += coords[3 * vi + 2];
        }
      }
      const centroidWorld = coordsOk
        ? worldOf(cx / total, cy / total, cz / total)
        : null;

      let degenerate = true;
      let area = null;
      let faceNormal = null;
      if (coordsOk && total >= 3) {
        const firstVi = loopVert[start];
        const x0 = coords[3 * firstVi];
        const y0 = coords[3 * firstVi + 1];
        const z0 = coords[3 * firstVi + 2];
        let prevX = x0, prevY = y0, prevZ = z0;
        let nx = 0, ny = 0, nz = 0;
        let maxEdge2 = 0;
        for (let k = 1; k < total; k++) {
          const vi = loopVert[start + k];
          const x = coords[3 * vi];
          const y = coords[3 * vi + 1];
          const z = coords[3 * vi + 2];
          if (k >= 2) {
            const ax = prevX - x0, ay = prevY - y0, az = prevZ - z0;
            const bx = x - x0, by = y - y0, bz = z - z0;
            nx += ay * bz - az * by;
            ny += az * bx - ax * bz;
            nz += ax * by - ay * bx;
          }
          const dx = x - prevX, dy = y - prevY, dz = z - prevZ;
          const d2 = dx * dx + dy * dy + dz * dz;
          if (d2 > maxEdge2) maxEdge2 = d2;
          prevX = x; prevY = y; prevZ = z;
        }
        const closeDx = x0 - prevX, closeDy = y0 - prevY, closeDz = z0 - prevZ;
        const closeD2 = closeDx * closeDx + closeDy * closeDy + closeDz * closeDz;
        if (closeD2 > maxEdge2) maxEdge2 = closeD2;

        const area2 = Math.sqrt(nx * nx + ny * ny + nz * nz);
        if (Number.isFinite(area2)) area = clean(area2 / 2);
        if (Number.isFinite(area2) && maxEdge2 > 0 && area2 > TRIANGLE_EPSILON * maxEdge2) {
          degenerate = false;
          faceNormal = [nx / area2, ny / area2, nz / area2];
        }
      }
      if (degenerate) {
        issues.degenerate_faces.count++;
        if (issues.degenerate_faces.samples.length < MAX_SAMPLES) {
          issues.degenerate_faces.samples.push({
            face: fi,
            area: area,
            location: centroidWorld,
          });
        }
      }

      if (rangeOk) {
        for (let k = 0; k < total; k++) {
          const loopIndex = start + k;
          const vi = loopVert[loopIndex];
          const viOk = vi >= 0 && vi < vertexCount;
          const nX = cornerNormals[3 * loopIndex];
          const nY = cornerNormals[3 * loopIndex + 1];
          const nZ = cornerNormals[3 * loopIndex + 2];
          const normalFinite = Number.isFinite(nX) && Number.isFinite(nY) && Number.isFinite(nZ);
          const length = normalFinite ? Math.sqrt(nX * nX + nY * nY + nZ * nZ) : NaN;
          let suspect = false;
          let reason = null;
          let dot = null;
          if (!normalFinite) {
            suspect = true;
            reason = "non_finite_normal";
          } else if (length < NORMAL_ZERO) {
            suspect = true;
            reason = "zero_normal";
          } else if (Math.abs(length - 1) > NORMAL_UNIT_TOLERANCE) {
            suspect = true;
            reason = "non_unit_normal";
          } else if (!degenerate && faceNormal !== null) {
            dot = (nX * faceNormal[0] + nY * faceNormal[1] + nZ * faceNormal[2]) / length;
            if (dot <= 0) {
              suspect = true;
              reason = "opposite_face_normal";
            }
          }
          if (suspect) {
            issues.suspect_normals.count++;
            if (issues.suspect_normals.samples.length < MAX_SAMPLES) {
              const normalOut = normalFinite
                ? [clean(nX), clean(nY), clean(nZ)]
                : [
                    Number.isFinite(nX) ? clean(nX) : null,
                    Number.isFinite(nY) ? clean(nY) : null,
                    Number.isFinite(nZ) ? clean(nZ) : null,
                  ];
              const location = viOk
                ? worldOf(coords[3 * vi], coords[3 * vi + 1], coords[3 * vi + 2])
                : null;
              issues.suspect_normals.samples.push({
                loop: loopIndex,
                face: fi,
                vertex: viOk ? vi : null,
                reason: reason,
                normal: normalOut,
                length: normalFinite ? clean(length) : null,
                dot: dot === null ? null : clean(dot),
                location: location,
              });
            }
          }

          const nextVi = loopVert[start + ((k + 1) % total)];
          if (vi === nextVi) continue;
          const key = edgeKey(vi, nextVi);
          if (edgeMap.has(key)) {
            const eidx = edgeMap.get(key);
            if (edgeSeenFace[eidx] !== fi) {
              edgeSeenFace[eidx] = fi;
              edgeUse[eidx]++;
            }
          } else {
            let synthetic = syntheticMap.get(key);
            if (synthetic === undefined) {
              synthetic = { u: vi < nextVi ? vi : nextVi, v: vi < nextVi ? nextVi : vi, uses: 0, lastFace: -1 };
              syntheticMap.set(key, synthetic);
              syntheticEdges.push(synthetic);
            }
            if (synthetic.lastFace !== fi) {
              synthetic.lastFace = fi;
              synthetic.uses++;
            }
          }
        }
      }
    }

    const edgeLocation = (u, v) => {
      if (u < 0 || v < 0 || u >= vertexCount || v >= vertexCount) return null;
      const ax = coords[3 * u], ay = coords[3 * u + 1], az = coords[3 * u + 2];
      const bx = coords[3 * v], by = coords[3 * v + 1], bz = coords[3 * v + 2];
      return worldOf((ax + bx) / 2, (ay + by) / 2, (az + bz) / 2);
    };
    const recordNonManifold = (edgeIndex, u, v, uses) => {
      issues.non_manifold_edges.count++;
      if (issues.non_manifold_edges.samples.length < MAX_SAMPLES) {
        issues.non_manifold_edges.samples.push({
          edge: edgeIndex,
          vertices: [u, v],
          uses: uses,
          location: edgeLocation(u, v),
        });
      }
    };
    for (let ei = 0; ei < edgeCount; ei++) {
      const uses = edgeUse[ei];
      if (uses !== 2) recordNonManifold(ei, edgeVerts[2 * ei], edgeVerts[2 * ei + 1], uses);
    }
    for (let i = 0; i < syntheticEdges.length; i++) {
      const s = syntheticEdges[i];
      if (s.uses !== 2) recordNonManifold(null, s.u, s.v, s.uses);
    }

    part.bounds = bounds;
    part.triangles = triangles;
    part.geometry = geometryFingerprint(coords, edgeVerts, loopVert, polyStart, polyTotal);
    part.issues = issues;
  } finally {
    ev.to_mesh_clear();
  }
}

let sceneMinX = Infinity, sceneMinY = Infinity, sceneMinZ = Infinity;
let sceneMaxX = -Infinity, sceneMaxY = -Infinity, sceneMaxZ = -Infinity;
let haveBounds = false;
let complete = true;
let totalTriangles = 0;
for (const part of parts) {
  if (!part.evaluated) complete = false;
  if (part.triangles !== null) totalTriangles += part.triangles;
  const b = part.bounds;
  if (b === null) continue;
  haveBounds = true;
  if (b.min[0] < sceneMinX) sceneMinX = b.min[0];
  if (b.min[1] < sceneMinY) sceneMinY = b.min[1];
  if (b.min[2] < sceneMinZ) sceneMinZ = b.min[2];
  if (b.max[0] > sceneMaxX) sceneMaxX = b.max[0];
  if (b.max[1] > sceneMaxY) sceneMaxY = b.max[1];
  if (b.max[2] > sceneMaxZ) sceneMaxZ = b.max[2];
}

const idGroups = new Map();
for (const part of parts) {
  if (part.id === null) continue;
  const key = typeof part.id + ":" + String(part.id);
  let group = idGroups.get(key);
  if (group === undefined) {
    group = { value: part.id, count: 0 };
    idGroups.set(key, group);
  }
  group.count++;
}
const duplicateIds = [];
idGroups.forEach((group) => {
  if (group.count > 1) duplicateIds.push(group.value);
});
duplicateIds.sort((a, b) => {
  const sa = String(a), sb = String(b);
  return sa < sb ? -1 : sa > sb ? 1 : 0;
});

return {
  parts: parts,
  bounds: haveBounds
    ? { min: [clean(sceneMinX), clean(sceneMinY), clean(sceneMinZ)], max: [clean(sceneMaxX), clean(sceneMaxY), clean(sceneMaxZ)] }
    : null,
  triangles: totalTriangles,
  complete: complete,
  scale: clean(worldScale),
  duplicate_ids: duplicateIds,
};
