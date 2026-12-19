"use strict";

// Baku Kit chair generator (Baku Psychoscript, run with ba script.run).
//
// Units and axes
//   metres, +Z up, +X width (seat symmetric about X=0), front toward -Y.
//
// Parameters (JSON object in the global `params`)
//   seat_width      number  metres, 0.34..0.62, default 0.46 (exact seat cushion width along X)
//   seat_height     number  metres, 0.36..0.56, default 0.46 (floor to top of seat cushion)
//   backrest_angle  number  degrees from vertical, 0..30, default 12 (positive reclines backward)
//   leg_style       string  "splayed" | "straight" | "sled", default "splayed"
//   material        string  "wood" | "metal" | "solid", default "wood"
//
// The program only adds its own collection, materials, meshes and objects. It refuses
// before creating anything when a planned name or bk_id already exists in the file.

const BK_GENERATOR = "baku-kit/chair";
const BK_SCHEMA = 1;
const BK_ID_BASE = "baku-kit/chair/v1";

const BK_DEFAULTS = {
  seat_width: 0.46,
  seat_height: 0.46,
  backrest_angle: 12,
  leg_style: "splayed",
  material: "wood"
};

const BK_PARAM_NAMES = ["seat_width", "seat_height", "backrest_angle", "leg_style", "material"];
const BK_LEG_STYLES = ["splayed", "straight", "sled"];
const BK_MATERIALS = ["wood", "metal", "solid"];

function bkFail(message) {
  throw new Error("chair: " + message);
}

function bkIsFiniteNumber(value) {
  return typeof value === "number" && value === value && value !== Infinity && value !== -Infinity;
}

function bkResolveParams(raw) {
  let source = raw;
  if (source === null || source === undefined) source = {};
  if (typeof source !== "object" || Array.isArray(source)) {
    bkFail("params must be a JSON object");
  }
  const keys = Object.keys(source);
  for (const key of keys) {
    if (!BK_PARAM_NAMES.includes(key)) {
      bkFail("unknown parameter '" + key + "'; accepted: " + BK_PARAM_NAMES.join(", "));
    }
  }

  function numberParam(key, min, max, unitHint) {
    const fallback = BK_DEFAULTS[key];
    if (!Object.prototype.hasOwnProperty.call(source, key) || source[key] === undefined || source[key] === null) {
      return fallback;
    }
    const value = source[key];
    if (!bkIsFiniteNumber(value)) {
      bkFail(key + " must be a finite number in " + (unitHint || "metres") + " (got " + String(value) + ")");
    }
    if (value < min || value > max) {
      let hint = "";
      if (unitHint === "metres" && Math.abs(value) > 1.5) {
        hint = "; dimensions are in metres, not centimetres (pass " + (value / 100).toFixed(2) + " for " + value + " cm)";
      }
      bkFail(key + " must be between " + min + " and " + max + " " + (unitHint || "metres") + " (got " + value + ")" + hint);
    }
    return value;
  }

  const out = {
    seat_width: numberParam("seat_width", 0.34, 0.62, "metres"),
    seat_height: numberParam("seat_height", 0.36, 0.56, "metres"),
    backrest_angle: numberParam("backrest_angle", 0, 30, "degrees"),
    leg_style: BK_DEFAULTS.leg_style,
    material: BK_DEFAULTS.material
  };

  if (Object.prototype.hasOwnProperty.call(source, "leg_style") && source.leg_style !== undefined && source.leg_style !== null) {
    if (typeof source.leg_style !== "string" || !BK_LEG_STYLES.includes(source.leg_style)) {
      bkFail("leg_style must be one of " + BK_LEG_STYLES.join(", ") + " (got " + JSON.stringify(source.leg_style) + ")");
    }
    out.leg_style = source.leg_style;
  }
  if (Object.prototype.hasOwnProperty.call(source, "material") && source.material !== undefined && source.material !== null) {
    if (typeof source.material !== "string" || !BK_MATERIALS.includes(source.material)) {
      bkFail("material must be one of " + BK_MATERIALS.join(", ") + " (got " + JSON.stringify(source.material) + ")");
    }
    out.material = source.material;
  }
  return out;
}

// ---------------------------------------------------------------------------
// Small vector and mesh utilities
// ---------------------------------------------------------------------------

function bkVSub(a, b) { return [a[0] - b[0], a[1] - b[1], a[2] - b[2]]; }
function bkVScale(a, s) { return [a[0] * s, a[1] * s, a[2] * s]; }
function bkVCross(a, b) {
  return [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
}
function bkVLen(a) { return Math.sqrt(a[0] * a[0] + a[1] * a[1] + a[2] * a[2]); }
function bkVNorm(a) {
  const l = bkVLen(a);
  if (l < 1e-12) return [0, 0, 1];
  return [a[0] / l, a[1] / l, a[2] / l];
}
function bkSgn(x) { return x < 0 ? -1 : 1; }
function bkClamp(x, lo, hi) { return Math.max(lo, Math.min(hi, x)); }

function bkNewGeo() {
  return { vertices: [], faces: [], faceMaterials: [] };
}

function bkFace(geo, indices, materialIndex) {
  geo.faces.push(indices);
  geo.faceMaterials.push(materialIndex);
}

// Closed rounded box built as a cube grid projected onto the Minkowski sum of
// an inner box and a sphere (same construction as Baku's cloth studio example).
function bkAddRoundedBox(geo, hx, hy, hz, radius, seg, materialIndex, deformFn) {
  const base = geo.vertices.length;
  const r = Math.min(radius, hx, hy, hz);
  const ax = hx - r, ay = hy - r, az = hz - r;
  const points = [];
  const lookup = new Map();

  function vert(i, j, k) {
    const key = i + "," + j + "," + k;
    const hit = lookup.get(key);
    if (hit !== undefined) return base + hit;
    const raw = [(2 * i / seg - 1) * hx, (2 * j / seg - 1) * hy, (2 * k / seg - 1) * hz];
    const core = [
      Math.max(-ax, Math.min(ax, raw[0])),
      Math.max(-ay, Math.min(ay, raw[1])),
      Math.max(-az, Math.min(az, raw[2]))
    ];
    const dx = raw[0] - core[0], dy = raw[1] - core[1], dz = raw[2] - core[2];
    const len = Math.hypot(dx, dy, dz);
    const scale = len > 1e-12 ? r / len : 0;
    let p = [core[0] + dx * scale, core[1] + dy * scale, core[2] + dz * scale];
    if (deformFn) p = deformFn(p);
    const idx = points.length;
    points.push(p);
    lookup.set(key, idx);
    return base + idx;
  }

  function quad(a, b, c, d) { bkFace(geo, [a, b, c, d], materialIndex); }

  for (let a = 0; a < seg; a++) {
    for (let b = 0; b < seg; b++) {
      // +X / -X
      quad(vert(seg, a, b), vert(seg, a + 1, b), vert(seg, a + 1, b + 1), vert(seg, a, b + 1));
      quad(vert(0, a, b), vert(0, a, b + 1), vert(0, a + 1, b + 1), vert(0, a + 1, b));
      // +Y / -Y
      quad(vert(a, seg, b), vert(a, seg, b + 1), vert(a + 1, seg, b + 1), vert(a + 1, seg, b));
      quad(vert(a, 0, b), vert(a + 1, 0, b), vert(a + 1, 0, b + 1), vert(a, 0, b + 1));
      // +Z / -Z
      quad(vert(a, b, seg), vert(a + 1, b, seg), vert(a + 1, b + 1, seg), vert(a, b + 1, seg));
      quad(vert(a, b, 0), vert(a, b + 1, 0), vert(a + 1, b + 1, 0), vert(a + 1, b, 0));
    }
  }
  for (let i = 0; i < points.length; i++) geo.vertices.push(points[i]);
}

function bkTubeRadiusAt(spec, i, n) {
  if (typeof spec === "number") return spec;
  if (typeof spec === "function") return spec(i, n);
  if (Array.isArray(spec)) return spec[Math.min(i, spec.length - 1)];
  return 0.01;
}

// Closed swept tube (open ends are capped). path is an array of XYZ points.
// opts: { capStartMaterial, capEndMaterial }
function bkAddTube(geo, path, radiusSpec, sides, closed, materialIndex, opts) {
  const n = path.length;
  if (n < 2) bkFail("internal tube path is too short");
  if (closed && n < 3) bkFail("internal closed tube path needs at least 3 points");
  const options = opts || {};
  const capStartMat = options.capStartMaterial === undefined ? materialIndex : options.capStartMaterial;
  const capEndMat = options.capEndMaterial === undefined ? materialIndex : options.capEndMaterial;

  const tangents = [];
  for (let i = 0; i < n; i++) {
    let prev, next;
    if (closed) {
      prev = path[(i - 1 + n) % n];
      next = path[(i + 1) % n];
    } else {
      prev = path[i === 0 ? 0 : i - 1];
      next = path[i === n - 1 ? n - 1 : i + 1];
    }
    tangents.push(bkVNorm(bkVSub(next, prev)));
  }

  const normals = [];
  const binormals = [];
  let prevNormal = null;
  for (let i = 0; i < n; i++) {
    const t = tangents[i];
    let nrm;
    if (prevNormal === null) {
      const ref = Math.abs(t[2]) < 0.9 ? [0, 0, 1] : [0, 1, 0];
      nrm = bkVNorm(bkVCross(t, ref));
    } else {
      const dot = prevNormal[0] * t[0] + prevNormal[1] * t[1] + prevNormal[2] * t[2];
      const projected = bkVSub(prevNormal, bkVScale(t, dot));
      if (bkVLen(projected) < 1e-8) {
        const ref = Math.abs(t[2]) < 0.9 ? [0, 0, 1] : [0, 1, 0];
        nrm = bkVNorm(bkVCross(t, ref));
      } else {
        nrm = bkVNorm(projected);
      }
    }
    const bin = bkVNorm(bkVCross(t, nrm));
    normals.push(nrm);
    binormals.push(bin);
    prevNormal = nrm;
  }

  const base = geo.vertices.length;
  for (let i = 0; i < n; i++) {
    const p = path[i];
    const r = bkTubeRadiusAt(radiusSpec, i, n);
    const N = normals[i];
    const B = binormals[i];
    for (let k = 0; k < sides; k++) {
      const a = 2 * Math.PI * k / sides;
      const ca = Math.cos(a);
      const sa = Math.sin(a);
      const x = p[0] + r * (ca * N[0] + sa * B[0]);
      const y = p[1] + r * (ca * N[1] + sa * B[1]);
      const z = p[2] + r * (ca * N[2] + sa * B[2]);
      geo.vertices.push([x, y, z]);
    }
  }

  const ringCount = closed ? n : n - 1;
  for (let i = 0; i < ringCount; i++) {
    const next = (i + 1) % n;
    for (let k = 0; k < sides; k++) {
      const k2 = (k + 1) % sides;
      const a = base + i * sides + k;
      const b = base + i * sides + k2;
      const c = base + next * sides + k2;
      const d = base + next * sides + k;
      bkFace(geo, [a, b, c, d], materialIndex);
    }
  }

  if (!closed) {
    const startCap = [];
    for (let k = sides - 1; k >= 0; k--) startCap.push(base + k);
    bkFace(geo, startCap, capStartMat);
    const endCap = [];
    for (let k = 0; k < sides; k++) endCap.push(base + (n - 1) * sides + k);
    bkFace(geo, endCap, capEndMat);
  }
}

function bkAddCylinder(geo, a, b, radiusA, radiusB, sides, materialIndex, opts) {
  bkAddTube(geo, [a, b], [radiusA, radiusB], sides, false, materialIndex, opts);
}

// Uniform Catmull-Rom through control points; evaluates samples points per span.
function bkCatmullRom(points, samplesPerSpan) {
  if (points.length < 2) return points.slice();
  const out = [];
  const samples = samplesPerSpan || 8;
  for (let i = 0; i < points.length - 1; i++) {
    const p0 = points[Math.max(0, i - 1)];
    const p1 = points[i];
    const p2 = points[i + 1];
    const p3 = points[Math.min(points.length - 1, i + 2)];
    for (let s = 0; s < samples; s++) {
      const t = s / samples;
      const t2 = t * t;
      const t3 = t2 * t;
      const q = [];
      for (let c = 0; c < p1.length; c++) {
        q.push(0.5 * (
          2 * p1[c] +
          (-p0[c] + p2[c]) * t +
          (2 * p0[c] - 5 * p1[c] + 4 * p2[c] - p3[c]) * t2 +
          (-p0[c] + 3 * p1[c] - 3 * p2[c] + p3[c]) * t3
        ));
      }
      out.push(q);
    }
  }
  out.push(points[points.length - 1]);
  return out;
}

// Round the corners of a 2D polyline with quadratic Bezier arcs.
function bkRoundedPolyline2D(points, radius, steps) {
  const n = points.length;
  if (n < 3) return points.map((p) => [p[0], p[1]]);
  const stepCount = steps || 8;
  const out = [];
  out.push([points[0][0], points[0][1]]);
  for (let i = 1; i < n - 1; i++) {
    const prev = points[i - 1];
    const cur = points[i];
    const next = points[i + 1];
    const v1 = [prev[0] - cur[0], prev[1] - cur[1]];
    const v2 = [next[0] - cur[0], next[1] - cur[1]];
    const l1 = Math.hypot(v1[0], v1[1]);
    const l2 = Math.hypot(v2[0], v2[1]);
    const d = Math.min(radius, 0.45 * l1, 0.45 * l2);
    const a = [cur[0] + v1[0] / l1 * d, cur[1] + v1[1] / l1 * d];
    const b = [cur[0] + v2[0] / l2 * d, cur[1] + v2[1] / l2 * d];
    out.push(a);
    for (let s = 1; s < stepCount; s++) {
      const t = s / stepCount;
      const u = 1 - t;
      out.push([
        u * u * a[0] + 2 * u * t * cur[0] + t * t * b[0],
        u * u * a[1] + 2 * u * t * cur[1] + t * t * b[1]
      ]);
    }
    out.push(b);
  }
  out.push([points[n - 1][0], points[n - 1][1]]);
  // Drop consecutive duplicates.
  const clean = [];
  for (let i = 0; i < out.length; i++) {
    if (i === 0 || Math.hypot(out[i][0] - out[i - 1][0], out[i][1] - out[i - 1][1]) > 1e-9) clean.push(out[i]);
  }
  return clean;
}

function bkRoundedRectPath(hx, hy, radius, cornerSteps, z) {
  const r = Math.min(radius, hx, hy);
  const pts = [];
  const corners = [
    [hx - r, -(hy - r), -Math.PI / 2],
    [hx - r, hy - r, 0],
    [-(hx - r), hy - r, Math.PI / 2],
    [-(hx - r), -(hy - r), Math.PI]
  ];
  for (let c = 0; c < 4; c++) {
    const corner = corners[c];
    for (let s = 0; s <= cornerSteps; s++) {
      const a = corner[2] + (Math.PI / 2) * (s / cornerSteps);
      pts.push([corner[0] + r * Math.cos(a), corner[1] + r * Math.sin(a), z]);
    }
  }
  return pts;
}

// ---------------------------------------------------------------------------
// Materials
// ---------------------------------------------------------------------------

function bkSetInput(node, name, value) {
  if (!node) return;
  const sock = node.inputs.get(name);
  if (sock) sock.default_value = value;
}

// Build a Principled material with an optional procedural variation. The base
// colour is routed through MixRGB(MULTIPLY, constant fallback, grayscale ramp)
// so the native glTF exporter still reads the intended constant baseColorFactor
// while Blender renders the grain/fibre/leather variation and bump.
function bkMakeMaterial(def) {
  const mat = D.materials.new(def.name);
  mat.use_nodes = true;
  const nt = mat.node_tree;
  const bsdf = nt.nodes.get("Principled BSDF");
  if (!bsdf) bkFail("created material has no Principled BSDF node");

  const base = def.baseColor;
  bkSetInput(bsdf, "Base Color", [base[0], base[1], base[2], 1.0]);
  bkSetInput(bsdf, "Metallic", def.metallic);
  bkSetInput(bsdf, "Roughness", def.roughness);
  bkSetInput(bsdf, "IOR", 1.45);
  if (def.specular !== undefined) bkSetInput(bsdf, "Specular IOR Level", def.specular);
  if (def.coat !== undefined) bkSetInput(bsdf, "Coat Weight", def.coat);
  if (def.coatRoughness !== undefined) bkSetInput(bsdf, "Coat Roughness", def.coatRoughness);
  if (def.sheen !== undefined) bkSetInput(bsdf, "Sheen Weight", def.sheen);
  if (def.sheenRoughness !== undefined) bkSetInput(bsdf, "Sheen Roughness", def.sheenRoughness);
  if (def.sheenTint !== undefined) bkSetInput(bsdf, "Sheen Tint", def.sheenTint);

  mat.diffuse_color = [base[0], base[1], base[2], 1.0];
  mat.metallic = def.metallic;
  mat.roughness = def.roughness;

  if (def.noise) {
    const spec = def.noise;
    const tc = nt.nodes.new("ShaderNodeTexCoord");
    const mapping = nt.nodes.new("ShaderNodeMapping");
    bkSetInput(mapping, "Scale", spec.mappingScale || [1, 1, 1]);
    nt.links.new(tc.outputs.get("Object"), mapping.inputs.get("Vector"));

    const noise = nt.nodes.new("ShaderNodeTexNoise");
    bkSetInput(noise, "Scale", spec.scale);
    bkSetInput(noise, "Detail", spec.detail === undefined ? 4.0 : spec.detail);
    bkSetInput(noise, "Roughness", spec.noiseRoughness === undefined ? 0.55 : spec.noiseRoughness);
    bkSetInput(noise, "Distortion", spec.distortion === undefined ? 0.0 : spec.distortion);
    nt.links.new(mapping.outputs.get("Vector"), noise.inputs.get("Vector"));

    const ramp = nt.nodes.new("ShaderNodeValToRGB");
    const dark = spec.variation[0];
    const light = spec.variation[1];
    ramp.color_ramp.elements[0].position = spec.rampPos[0];
    ramp.color_ramp.elements[0].color = [dark, dark, dark, 1.0];
    ramp.color_ramp.elements[1].position = spec.rampPos[1];
    ramp.color_ramp.elements[1].color = [light, light, light, 1.0];
    nt.links.new(noise.outputs.get("Fac"), ramp.inputs.get("Fac"));

    const mix = nt.nodes.new("ShaderNodeMixRGB");
    mix.blend_type = "MULTIPLY";
    bkSetInput(mix, "Fac", 1.0);
    bkSetInput(mix, "Color1", [base[0], base[1], base[2], 1.0]);
    nt.links.new(ramp.outputs.get("Color"), mix.inputs.get("Color2"));
    nt.links.new(mix.outputs.get("Color"), bsdf.inputs.get("Base Color"));

    if (spec.bumpStrength > 0) {
      const bump = nt.nodes.new("ShaderNodeBump");
      bkSetInput(bump, "Strength", spec.bumpStrength);
      bkSetInput(bump, "Distance", spec.bumpDistance);
      nt.links.new(noise.outputs.get("Fac"), bump.inputs.get("Height"));
      nt.links.new(bump.outputs.get("Normal"), bsdf.inputs.get("Normal"));
    }
  } else if (def.bumpStrength && def.bumpStrength > 0) {
    const noise = nt.nodes.new("ShaderNodeTexNoise");
    bkSetInput(noise, "Scale", def.bumpScale || 180.0);
    bkSetInput(noise, "Detail", 2.0);
    bkSetInput(noise, "Roughness", 0.5);
    const bump = nt.nodes.new("ShaderNodeBump");
    bkSetInput(bump, "Strength", def.bumpStrength);
    bkSetInput(bump, "Distance", def.bumpDistance || 0.0006);
    nt.links.new(noise.outputs.get("Fac"), bump.inputs.get("Height"));
    nt.links.new(bump.outputs.get("Normal"), bsdf.inputs.get("Normal"));
  }

  mat["bk_id"] = BK_ID_BASE + "/material/" + def.idSuffix;
  mat["bk_label"] = def.label;
  mat["bk_role"] = def.role;
  mat["bk_preset"] = def.preset;
  return mat;
}

function bkMaterialDefinitions(preset) {
  if (preset === "wood") {
    return [
      {
        key: "frame",
        name: "BK_Chair_Wood_Frame",
        idSuffix: "wood_frame",
        label: "Chair Wood Frame (Walnut)",
        role: "frame",
        preset: preset,
        baseColor: [0.128, 0.052, 0.020],
        metallic: 0.0,
        roughness: 0.34,
        coat: 0.28,
        coatRoughness: 0.12,
        specular: 0.5,
        noise: {
          mappingScale: [5.5, 5.5, 1.5],
          scale: 2.8,
          detail: 5.0,
          noiseRoughness: 0.56,
          distortion: 1.35,
          variation: [0.58, 1.24],
          rampPos: [0.30, 0.72],
          bumpStrength: 0.22,
          bumpDistance: 0.0012
        }
      },
      {
        key: "upholstery",
        name: "BK_Chair_Wood_Upholstery",
        idSuffix: "wood_upholstery",
        label: "Chair Upholstery (Oatmeal Wool)",
        role: "upholstery",
        preset: preset,
        baseColor: [0.43, 0.34, 0.235],
        metallic: 0.0,
        roughness: 0.82,
        specular: 0.32,
        sheen: 0.65,
        sheenRoughness: 0.45,
        sheenTint: [1.0, 0.93, 0.83, 1.0],
        noise: {
          mappingScale: [1.0, 1.0, 1.0],
          scale: 125.0,
          detail: 3.0,
          noiseRoughness: 0.65,
          distortion: 0.25,
          variation: [0.68, 1.16],
          rampPos: [0.32, 0.68],
          bumpStrength: 0.42,
          bumpDistance: 0.0011
        }
      },
      {
        key: "hardware",
        name: "BK_Chair_Wood_Hardware",
        idSuffix: "wood_hardware",
        label: "Chair Hardware (Antique Brass)",
        role: "hardware",
        preset: preset,
        baseColor: [0.63, 0.45, 0.19],
        metallic: 1.0,
        roughness: 0.27,
        coat: 0.10,
        coatRoughness: 0.10,
        noise: {
          mappingScale: [1.0, 1.0, 1.0],
          scale: 90.0,
          detail: 2.0,
          noiseRoughness: 0.5,
          distortion: 0.0,
          variation: [0.90, 1.06],
          rampPos: [0.30, 0.70],
          bumpStrength: 0.07,
          bumpDistance: 0.00045
        }
      }
    ];
  }
  if (preset === "metal") {
    return [
      {
        key: "frame",
        name: "BK_Chair_Metal_Frame",
        idSuffix: "metal_frame",
        label: "Chair Metal Frame (Brushed Steel)",
        role: "frame",
        preset: preset,
        baseColor: [0.43, 0.45, 0.47],
        metallic: 1.0,
        roughness: 0.29,
        coat: 0.12,
        coatRoughness: 0.14,
        noise: {
          mappingScale: [22.0, 22.0, 2.0],
          scale: 3.0,
          detail: 3.0,
          noiseRoughness: 0.6,
          distortion: 0.3,
          variation: [0.88, 1.08],
          rampPos: [0.28, 0.72],
          bumpStrength: 0.09,
          bumpDistance: 0.0004
        }
      },
      {
        key: "upholstery",
        name: "BK_Chair_Metal_Upholstery",
        idSuffix: "metal_upholstery",
        label: "Chair Upholstery (Black Saddle Leather)",
        role: "upholstery",
        preset: preset,
        baseColor: [0.022, 0.018, 0.015],
        metallic: 0.0,
        roughness: 0.43,
        specular: 0.45,
        coat: 0.24,
        coatRoughness: 0.20,
        sheen: 0.10,
        sheenRoughness: 0.40,
        noise: {
          mappingScale: [1.0, 1.0, 1.0],
          scale: 105.0,
          detail: 4.0,
          noiseRoughness: 0.62,
          distortion: 0.45,
          variation: [0.62, 1.18],
          rampPos: [0.36, 0.66],
          bumpStrength: 0.28,
          bumpDistance: 0.0007
        }
      },
      {
        key: "hardware",
        name: "BK_Chair_Metal_Hardware",
        idSuffix: "metal_hardware",
        label: "Chair Hardware (Dark Bronze)",
        role: "hardware",
        preset: preset,
        baseColor: [0.34, 0.22, 0.085],
        metallic: 1.0,
        roughness: 0.31,
        coat: 0.10,
        coatRoughness: 0.12,
        noise: {
          mappingScale: [1.0, 1.0, 1.0],
          scale: 110.0,
          detail: 2.0,
          noiseRoughness: 0.5,
          distortion: 0.2,
          variation: [0.88, 1.08],
          rampPos: [0.30, 0.70],
          bumpStrength: 0.08,
          bumpDistance: 0.0005
        }
      }
    ];
  }
  return [
    {
      key: "frame",
      name: "BK_Chair_Solid_Frame",
      idSuffix: "solid_frame",
      label: "Chair Solid Frame (Deep Teal Lacquer)",
      role: "frame",
      preset: preset,
      baseColor: [0.016, 0.112, 0.098],
      metallic: 0.0,
      roughness: 0.25,
      specular: 0.5,
      coat: 0.58,
      coatRoughness: 0.07
    },
    {
      key: "upholstery",
      name: "BK_Chair_Solid_Upholstery",
      idSuffix: "solid_upholstery",
      label: "Chair Solid Upholstery (Deep Teal)",
      role: "upholstery",
      preset: preset,
      baseColor: [0.030, 0.160, 0.138],
      metallic: 0.0,
      roughness: 0.63,
      specular: 0.32,
      sheen: 0.28,
      sheenRoughness: 0.5,
      sheenTint: [0.78, 1.0, 0.94, 1.0]
    },
    {
      key: "hardware",
      name: "BK_Chair_Solid_Hardware",
      idSuffix: "solid_hardware",
      label: "Chair Solid Hardware (Warm Cream)",
      role: "hardware",
      preset: preset,
      baseColor: [0.58, 0.50, 0.37],
      metallic: 0.0,
      roughness: 0.42,
      specular: 0.42,
      coat: 0.12,
      coatRoughness: 0.25
    }
  ];
}

// ---------------------------------------------------------------------------
// Geometry builders
// ---------------------------------------------------------------------------

// Tapered leg with a turned collar, subtle entasis and a proud ferrule band.
// top/bottom are in object-local coordinates; the top is the object origin.
function bkAddLeg(geo, top, bottom, rTop, rBottom, shape, materialFrame, materialAccent) {
  const stations = [0, 0.025, 0.050, 0.060, 0.072, 0.095, 0.15, 0.23, 0.33, 0.45,
    0.57, 0.69, 0.79, 0.87, 0.905, 0.92, 0.955, 0.98, 1.0];
  const sides = shape === "square" ? 20 : 16;
  const axis = bkVSub(bottom, top);
  const T = bkVNorm(axis);
  const ref = Math.abs(T[2]) < 0.9 ? [0, 0, 1] : [0, 1, 0];
  const N = bkVNorm(bkVCross(T, ref));
  const B = bkVNorm(bkVCross(T, N));
  const ferruleStart = 0.92;
  const base = geo.vertices.length;

  for (let i = 0; i < stations.length; i++) {
    const t = stations[i];
    const s = t * t * (3 - 2 * t);
    let r = rTop + (rBottom - rTop) * s;
    r += 0.0018 * Math.sin(Math.PI * Math.pow(t, 0.8)) * (1 - t);
    if (t < 0.075) r += 0.0014 * Math.exp(-Math.pow((t - 0.048) / 0.015, 2));
    if (t >= ferruleStart - 1e-9) r += 0.0012;
    const c = [
      top[0] + axis[0] * t,
      top[1] + axis[1] * t,
      top[2] + axis[2] * t
    ];
    for (let k = 0; k < sides; k++) {
      const a = 2 * Math.PI * k / sides;
      const ca = Math.cos(a);
      const sa = Math.sin(a);
      let lx, ly;
      if (shape === "square") {
        lx = r * bkSgn(ca) * Math.pow(Math.abs(ca), 0.58);
        ly = r * bkSgn(sa) * Math.pow(Math.abs(sa), 0.58);
      } else {
        lx = r * ca;
        ly = r * sa;
      }
      geo.vertices.push([
        c[0] + lx * N[0] + ly * B[0],
        c[1] + lx * N[1] + ly * B[1],
        c[2] + lx * N[2] + ly * B[2]
      ]);
    }
  }

  for (let i = 0; i < stations.length - 1; i++) {
    const mat = stations[i] >= ferruleStart - 1e-9 ? materialAccent : materialFrame;
    for (let k = 0; k < sides; k++) {
      const k2 = (k + 1) % sides;
      const a = base + i * sides + k;
      const b = base + i * sides + k2;
      const c = base + (i + 1) * sides + k2;
      const d = base + (i + 1) * sides + k;
      bkFace(geo, [a, b, c, d], mat);
    }
  }
  // Start (top) cap faces -T; end (bottom) cap faces +T.
  const startCap = [];
  for (let k = sides - 1; k >= 0; k--) startCap.push(base + k);
  bkFace(geo, startCap, materialFrame);
  const endCap = [];
  const lastBase = base + (stations.length - 1) * sides;
  for (let k = 0; k < sides; k++) endCap.push(lastBase + k);
  bkFace(geo, endCap, materialAccent);
}

function bkAddCushion(geo, W, D, H, cushionThickness) {
  // Face materials: 0 upholstery, 1 accent piping. The piping sits on the
  // mid-height silhouette and defines the exact outer width/depth of the seat.
  const pipeR = 0.0030;
  const hx = W / 2 - pipeR;
  const hy = D / 2 - pipeR;
  const hz = cushionThickness / 2;
  const centerZ = H - hz;
  function deform(p) {
    const sx = p[0] / hx;
    const sy = p[1] / hy;
    const topness = Math.max(0, p[2] / hz);
    const drop = (
      0.0055 * Math.pow(Math.abs(sx), 4.0) +
      0.0045 * Math.pow(Math.max(0, -sy), 3.0) +
      0.0020 * Math.pow(Math.max(0, sy), 3.0)
    ) * topness * topness;
    return [p[0], p[1], centerZ + p[2] - drop];
  }
  bkAddRoundedBox(geo, hx, hy, hz, 0.026, 10, 0, deform);

  const path = bkRoundedRectPath(hx, hy, 0.026, 8, centerZ);
  bkAddTube(geo, path, pipeR, 8, true, 1);
}

// Backrest shell parameters are shared between shell, piping and the support frame.
function bkBackrestGeometry(W) {
  const pipeR = 0.0032;
  const outerWidth = W * 0.92;
  const shellWidth = outerWidth - 2 * pipeR; // body silhouette inside the piping
  const shellHeight = 0.360;
  const shellBottom = 0.050;
  const shellThickness = 0.044;
  const silN = 3.2;
  const secM = 3.0;
  const wrap = shellWidth * 0.13;
  const lumbar = 0.009;
  const zCenter = shellBottom + shellHeight / 2;
  const halfW = shellWidth / 2;

  function heightAt(u) {
    const au = Math.min(1, Math.abs(u));
    const raw = shellHeight * Math.pow(Math.max(0, 1 - Math.pow(au, silN)), 1 / silN);
    return Math.max(0.008, raw);
  }
  function thicknessAt(h) {
    return Math.min(shellThickness, Math.max(0.006, h * 0.94));
  }
  function offsetY(x, zRel) {
    const u = bkClamp(x / halfW, -1, 1);
    const v = bkClamp((zRel + shellHeight / 2) / shellHeight, 0, 1);
    const lumb = Math.exp(-Math.pow((v - 0.36) / 0.30, 2));
    return -wrap * u * u - lumbar * lumb;
  }
  function backY(x, zRel) {
    const u = bkClamp(x / halfW, -1, 1);
    const h = heightAt(u);
    const th = thicknessAt(h);
    const hz = h / 2;
    const ratio = bkClamp(zRel / hz, -0.999, 0.999);
    const yMag = (th / 2) * Math.pow(Math.max(0, 1 - Math.pow(Math.abs(ratio), secM)), 1 / secM);
    return yMag + offsetY(x, zRel);
  }

  return {
    outerWidth, shellWidth, shellHeight, shellBottom, shellThickness, silN, secM, wrap, lumbar,
    pipeR, zCenter, halfW, heightAt, thicknessAt, offsetY, backY
  };
}

function bkAddBackrestShell(geo, bg) {
  const U = 32;
  const V = 24;
  const base = geo.vertices.length;
  for (let i = 0; i <= U; i++) {
    const u = -1 + 2 * i / U;
    const x = u * bg.halfW;
    const h = bg.heightAt(u);
    const th = bg.thicknessAt(h);
    for (let k = 0; k < V; k++) {
      const a = 2 * Math.PI * k / V;
      const ca = Math.cos(a);
      const sa = Math.sin(a);
      const yLocal = (th / 2) * bkSgn(ca) * Math.pow(Math.abs(ca), 2 / bg.secM);
      const zLocal = (h / 2) * bkSgn(sa) * Math.pow(Math.abs(sa), 2 / bg.secM);
      const y = yLocal + bg.offsetY(x, zLocal);
      geo.vertices.push([x, y, bg.zCenter + zLocal]);
    }
  }
  for (let i = 0; i < U; i++) {
    for (let k = 0; k < V; k++) {
      const k2 = (k + 1) % V;
      const a = base + i * V + k;
      const b = base + i * V + k2;
      const c = base + (i + 1) * V + k2;
      const d = base + (i + 1) * V + k;
      bkFace(geo, [a, b, c, d], 0);
    }
  }
  // Left cap (-X) is reversed; right cap (+X) keeps winding.
  const leftCap = [];
  for (let k = V - 1; k >= 0; k--) leftCap.push(base + k);
  bkFace(geo, leftCap, 0);
  const rightCap = [];
  const rightBase = base + U * V;
  for (let k = 0; k < V; k++) rightCap.push(rightBase + k);
  bkFace(geo, rightCap, 0);

  // Piping around the silhouette rim (mid-thickness boundary).
  const P = 112;
  const pipePath = [];
  for (let i = 0; i < P; i++) {
    const phi = 2 * Math.PI * i / P;
    const cp = Math.cos(phi);
    const sp = Math.sin(phi);
    const x = bg.halfW * bkSgn(cp) * Math.pow(Math.abs(cp), 2 / bg.silN);
    const zRel = (bg.shellHeight / 2) * bkSgn(sp) * Math.pow(Math.abs(sp), 2 / bg.silN);
    const y = bg.offsetY(x, zRel);
    pipePath.push([x, y, bg.zCenter + zRel]);
  }
  bkAddTube(geo, pipePath, bg.pipeR, 8, true, 1);
}

function bkAddBackrestFrame(geo, bg) {
  // Curved cradle behind the shell.
  const tubeR = 0.0095;
  const cradleZRel = -bg.shellHeight / 2 + 0.30 * bg.shellHeight;
  const cradleZ = bg.zCenter + cradleZRel;
  const cradlePath = [];
  const cradleSteps = 32;
  for (let i = 0; i <= cradleSteps; i++) {
    const u = -0.84 + 1.68 * i / cradleSteps;
    const x = u * bg.halfW;
    const y = bg.backY(x, cradleZRel) + tubeR * 0.58;
    cradlePath.push([x, y, cradleZ]);
  }
  bkAddTube(geo, cradlePath, tubeR, 12, false, 0);

  // Two wishbone arms from the hinge barrel up behind the shell.
  const armEndU = 0.43;
  const armEmbed = 0.002;
  for (const sx of [-1, 1]) {
    const x0 = sx * 0.23 * bg.halfW;
    const x1 = sx * 0.30 * bg.halfW;
    const z1 = 0.075;
    const y1 = bg.backY(x1, z1 - bg.zCenter) + (0.0115 - 0.0020 / 3) - armEmbed;
    const x2 = sx * 0.37 * bg.halfW;
    const z2 = cradleZ - 0.040;
    const y2 = bg.backY(x2, z2 - bg.zCenter) + (0.0115 - 0.0040 / 3) - armEmbed;
    const x3 = sx * armEndU * bg.halfW;
    const z3 = cradleZ;
    const y3 = bg.backY(x3, cradleZRel) + (0.0115 - 0.0020) - armEmbed;
    const controls = [
      [x0, 0.0, 0.0],
      [x1, y1, z1],
      [x2, y2, z2],
      [x3, y3, z3]
    ];
    const path = bkCatmullRom(controls, 7);
    const armRadii = [];
    for (let i = 0; i < path.length; i++) {
      const t = path.length > 1 ? i / (path.length - 1) : 0;
      armRadii.push(0.0115 - 0.0020 * t);
    }
    bkAddTube(geo, path, armRadii, 12, false, 0);
  }

  // Hinge barrel along local X through the pivot origin, plus two end collars.
  bkAddCylinder(geo, [-0.062, 0, 0], [0.062, 0, 0], 0.0132, 0.0132, 18, 1);
  bkAddCylinder(geo, [-0.069, 0, 0], [-0.058, 0, 0], 0.0172, 0.0172, 18, 1);
  bkAddCylinder(geo, [0.058, 0, 0], [0.069, 0, 0], 0.0172, 0.0172, 18, 1);
}

// ---------------------------------------------------------------------------
// Scene assembly
// ---------------------------------------------------------------------------

function bkExistingBkId(datablock) {
  if (!datablock || typeof datablock.keys !== "function") return null;
  let keys;
  try {
    keys = datablock.keys();
  } catch (e) {
    return null;
  }
  if (!keys) return null;
  for (let i = 0; i < keys.length; i++) {
    if (keys[i] === "bk_id") {
      const value = datablock["bk_id"];
      return value === null || value === undefined ? null : String(value);
    }
  }
  return null;
}

function bkScanExistingIds(intoSet, collection) {
  for (const item of collection.values()) {
    const id = bkExistingBkId(item);
    if (id !== null) intoSet.add(id);
  }
}

function bkCheckCollisions(plan) {
  const problems = [];
  for (const name of plan.objectNames) {
    if (D.objects.get(name) !== null) problems.push("object '" + name + "'");
  }
  for (const name of plan.meshNames) {
    if (D.meshes.get(name) !== null) problems.push("mesh '" + name + "'");
  }
  for (const name of plan.materialNames) {
    if (D.materials.get(name) !== null) problems.push("material '" + name + "'");
  }
  if (D.collections.get(plan.collectionName) !== null) {
    problems.push("collection '" + plan.collectionName + "'");
  }
  const existing = new Set();
  bkScanExistingIds(existing, D.objects);
  bkScanExistingIds(existing, D.meshes);
  bkScanExistingIds(existing, D.materials);
  bkScanExistingIds(existing, D.collections);
  for (const id of plan.ids) {
    if (existing.has(id)) problems.push("bk_id '" + id + "'");
  }
  if (problems.length > 0) {
    bkFail("refusing collision with existing Blender data: " + problems.join("; "));
  }
}

function bkAttachMeshObject(spec) {
  const mesh = D.meshes.new(spec.meshName);
  mesh.from_pydata(spec.geo.vertices, [], spec.geo.faces);
  if (spec.geo.faceMaterials.length !== spec.geo.faces.length) {
    bkFail("internal mesh material count mismatch for " + spec.name);
  }
  for (let i = 0; i < spec.materials.length; i++) mesh.materials.append(spec.materials[i]);
  const matIdx = new Int32Array(spec.geo.faces.length);
  for (let i = 0; i < spec.geo.faceMaterials.length; i++) {
    matIdx[i] = spec.geo.faceMaterials[i];
  }
  mesh.polygons.foreach_set("material_index", matIdx);
  mesh.shade_smooth();
  mesh.update();
  mesh["bk_id"] = spec.meshBkId;
  mesh["bk_label"] = spec.label + " Mesh";
  mesh["bk_object_id"] = spec.bkId;

  const ob = D.objects.new(spec.name, mesh);
  spec.collection.objects.link(ob);
  if (spec.parent) ob.parent = spec.parent;
  ob.location = spec.location || [0, 0, 0];
  if (spec.rotation) ob.rotation_euler = spec.rotation;
  ob["bk_id"] = spec.bkId;
  ob["bk_label"] = spec.label;
  ob["bk_role"] = spec.role;
  if (spec.extraProps) {
    const extraKeys = Object.keys(spec.extraProps);
    for (const key of extraKeys) ob[key] = spec.extraProps[key];
  }
  return ob;
}

function bkBuild(rawParams) {
  const p = bkResolveParams(rawParams);

  // Derived design dimensions (metres).
  const W = p.seat_width;
  const H = p.seat_height;
  const seatDepth = W * 0.96;
  const cushionThickness = 0.070;
  const apronThickness = 0.032;
  const apronWidth = W - 0.020;
  const apronDepth = seatDepth - 0.020;
  const apronTop = H - cushionThickness + 0.006;
  const apronBottom = apronTop - apronThickness;
  const apronCenterZ = (apronTop + apronBottom) / 2;
  const legTopZ = apronBottom + 0.012;
  const hingeY = seatDepth / 2 + 0.004;
  const hingeZ = H - 0.070;
  const angleRad = p.backrest_angle * Math.PI / 180;
  const bg = bkBackrestGeometry(W);

  const NAME = {
    collection: "BK_Chair",
    root: "BK_Chair_Root",
    cushion: "BK_Chair_Seat_Cushion",
    apron: "BK_Chair_Seat_Apron",
    pivot: "BK_Chair_Backrest_Pivot",
    shell: "BK_Chair_Backrest_Shell",
    frame: "BK_Chair_Backrest_Frame"
  };

  const legInventory = p.leg_style === "sled"
    ? [
        { name: "BK_Chair_Leg_Rail_L", suffix: "leg.rail_l" },
        { name: "BK_Chair_Leg_Rail_R", suffix: "leg.rail_r" },
        { name: "BK_Chair_Leg_Crossbar_F", suffix: "leg.crossbar_f" },
        { name: "BK_Chair_Leg_Crossbar_R", suffix: "leg.crossbar_r" }
      ]
    : [
        { name: "BK_Chair_Leg_FL", suffix: "leg.fl" },
        { name: "BK_Chair_Leg_FR", suffix: "leg.fr" },
        { name: "BK_Chair_Leg_RL", suffix: "leg.rl" },
        { name: "BK_Chair_Leg_RR", suffix: "leg.rr" },
        { name: "BK_Chair_Stretcher_L", suffix: "stretcher.l" },
        { name: "BK_Chair_Stretcher_R", suffix: "stretcher.r" }
      ];
  const baseParts = [
    { name: NAME.cushion, suffix: "seat.cushion" },
    { name: NAME.apron, suffix: "seat.apron" },
    { name: NAME.shell, suffix: "backrest.shell" },
    { name: NAME.frame, suffix: "backrest.frame" }
  ].concat(legInventory);

  const defs = bkMaterialDefinitions(p.material);
  const materialNames = defs.map((d) => d.name);

  const objectNames = [NAME.root, NAME.pivot].concat(baseParts.map((part) => part.name));
  const meshNames = baseParts.map((part) => part.name + "_Mesh");
  const ids = [
    BK_ID_BASE + "/collection/chair",
    BK_ID_BASE + "/object/root",
    BK_ID_BASE + "/object/backrest.pivot"
  ];
  for (const part of baseParts) {
    ids.push(BK_ID_BASE + "/object/" + part.suffix);
    ids.push(BK_ID_BASE + "/mesh/" + part.suffix);
  }
  for (const dn of defs) ids.push(BK_ID_BASE + "/material/" + dn.idSuffix);

  const plan = {
    collectionName: NAME.collection,
    objectNames: objectNames,
    meshNames: meshNames,
    materialNames: materialNames,
    ids: ids
  };
  bkCheckCollisions(plan);

  // Create materials first so mesh slots can reference them.
  const matsByKey = {};
  for (const def of defs) matsByKey[def.key] = bkMakeMaterial(def);
  const matFrame = matsByKey.frame;
  const matUpholstery = matsByKey.upholstery;
  const matHardware = matsByKey.hardware;
  const allMaterials = [matFrame, matUpholstery, matHardware];

  const unitSettings = C.scene.unit_settings;
  let worldScale = 1;
  if (
    unitSettings !== null &&
    unitSettings !== undefined &&
    unitSettings.system === "METRIC" &&
    bkIsFiniteNumber(unitSettings.scale_length) &&
    unitSettings.scale_length > 0
  ) {
    worldScale = unitSettings.scale_length;
  }
  const rootScale = 1 / worldScale;

  // Collection.
  const collection = D.collections.new(NAME.collection);
  collection["bk_id"] = BK_ID_BASE + "/collection/chair";
  collection["bk_label"] = "Baku Chair";
  collection["bk_preset"] = p.material;
  collection["bk_leg_style"] = p.leg_style;
  C.scene.collection.children.link(collection);

  // Root empty carrying the retained parameters.
  const root = D.objects.new(NAME.root, null);
  collection.objects.link(root);
  root.empty_display_type = "PLAIN_AXES";
  root.empty_display_size = 0.12;
  root.location = [0, 0, 0];
  root.scale = [rootScale, rootScale, rootScale];
  root["bk_id"] = BK_ID_BASE + "/object/root";
  root["bk_label"] = "Baku Chair";
  root["bk_role"] = "root";
  root["bk_kind"] = "chair";
  root["bk_generator"] = BK_GENERATOR;
  root["bk_schema"] = BK_SCHEMA;
  root["bk_units"] = "meters";
  root["bk_up_axis"] = "Z";
  root["bk_width_axis"] = "X";
  root["bk_front_axis"] = "-Y";
  root["bk_leg_style"] = p.leg_style;
  root["bk_material"] = p.material;
  root["bk_params"] = JSON.stringify(p);
  root["bk_param_seat_width"] = p.seat_width;
  root["bk_param_seat_height"] = p.seat_height;
  root["bk_param_backrest_angle"] = p.backrest_angle;
  root["bk_param_leg_style"] = p.leg_style;
  root["bk_param_material"] = p.material;
  root["bk_seat_depth"] = seatDepth;

  const createdObjects = [];
  const createdMeshes = [];
  createdObjects.push({
    name: NAME.root,
    bk_id: BK_ID_BASE + "/object/root",
    label: "Baku Chair",
    role: "root",
    type: "EMPTY",
    parent: null,
    materials: [],
    vertices: 0,
    faces: 0
  });
  function addObject(spec) {
    const ob = bkAttachMeshObject(spec);
    createdObjects.push({
      name: spec.name,
      bk_id: spec.bkId,
      label: spec.label,
      role: spec.role,
      type: "MESH",
      parent: spec.parent ? spec.parent.name : null,
      materials: spec.materials.map((m) => m.name),
      vertices: spec.geo.vertices.length,
      faces: spec.geo.faces.length
    });
    createdMeshes.push(spec.meshName);
    return ob;
  }

  // Seat cushion (upholstery + piping accent).
  const cushionGeo = bkNewGeo();
  bkAddCushion(cushionGeo, W, seatDepth, H, cushionThickness);
  addObject({
    name: NAME.cushion,
    meshName: NAME.cushion + "_Mesh",
    bkId: BK_ID_BASE + "/object/seat.cushion",
    meshBkId: BK_ID_BASE + "/mesh/seat.cushion",
    label: "Seat Cushion",
    role: "seat.cushion",
    collection: collection,
    parent: root,
    location: [0, 0, 0],
    materials: [matUpholstery, matHardware],
    geo: cushionGeo
  });

  // Seat apron/frame.
  const apronGeo = bkNewGeo();
  bkAddRoundedBox(apronGeo, apronWidth / 2, apronDepth / 2, apronThickness / 2, 0.022, 8, 0, (pt) => [pt[0], pt[1], pt[2] + apronCenterZ]);
  // Rear hinge rail: part of the apron frame; the backrest hinge and arms
  // overlap this solid rail at every recline angle so the back physically joins the seat.
  bkAddRoundedBox(apronGeo, 0.085, 0.021, 0.015, 0.010, 6, 0, (pt) => [pt[0], pt[1] + apronDepth / 2 - 0.001, pt[2] + hingeZ]);
  addObject({
    name: NAME.apron,
    meshName: NAME.apron + "_Mesh",
    bkId: BK_ID_BASE + "/object/seat.apron",
    meshBkId: BK_ID_BASE + "/mesh/seat.apron",
    label: "Seat Frame",
    role: "seat.apron",
    collection: collection,
    parent: root,
    location: [0, 0, 0],
    materials: [matFrame],
    geo: apronGeo
  });

  // Legs.
  if (p.leg_style === "sled") {
    const xRunner = W / 2 - 0.052;
    const yTopF = -(seatDepth / 2 - 0.080);
    const yTopR = seatDepth / 2 - 0.080;
    const yFloorF = -(seatDepth / 2 - 0.012);
    const yFloorR = seatDepth / 2 - 0.012;
    const rTube = 0.0145;
    const floorZ = rTube;
    const corners = bkRoundedPolyline2D([[yTopF, legTopZ], [yFloorF, floorZ], [yFloorR, floorZ], [yTopR, legTopZ]], 0.065, 8);
    const runnerPath = corners.map((pt) => [0, pt[0], pt[1]]);
    const railSpecs = [
      { name: "BK_Chair_Leg_Rail_L", suffix: "leg.rail_l", role: "leg.sled.rail_l", label: "Left Sled Runner", x: -xRunner },
      { name: "BK_Chair_Leg_Rail_R", suffix: "leg.rail_r", role: "leg.sled.rail_r", label: "Right Sled Runner", x: xRunner }
    ];
    for (const rs of railSpecs) {
      const railGeo = bkNewGeo();
      bkAddTube(railGeo, runnerPath, rTube, 14, false, 0);
      addObject({
        name: rs.name,
        meshName: rs.name + "_Mesh",
        bkId: BK_ID_BASE + "/object/" + rs.suffix,
        meshBkId: BK_ID_BASE + "/mesh/" + rs.suffix,
        label: rs.label,
        role: rs.role,
        collection: collection,
        parent: root,
        location: [rs.x, 0, 0],
        materials: [matFrame],
        geo: railGeo
      });
    }
    const zBar = legTopZ - 0.018;
    const yBarF = yTopF - 0.0032;
    const yBarR = yTopR + 0.0032;
    const barSpecs = [
      { name: "BK_Chair_Leg_Crossbar_F", suffix: "leg.crossbar_f", role: "leg.sled.crossbar_f", label: "Front Sled Crossbar", y: yBarF },
      { name: "BK_Chair_Leg_Crossbar_R", suffix: "leg.crossbar_r", role: "leg.sled.crossbar_r", label: "Rear Sled Crossbar", y: yBarR }
    ];
    for (const bs of barSpecs) {
      const barGeo = bkNewGeo();
      bkAddCylinder(barGeo, [-xRunner, 0, 0], [xRunner, 0, 0], 0.0105, 0.0105, 12, 0);
      addObject({
        name: bs.name,
        meshName: bs.name + "_Mesh",
        bkId: BK_ID_BASE + "/object/" + bs.suffix,
        meshBkId: BK_ID_BASE + "/mesh/" + bs.suffix,
        label: bs.label,
        role: bs.role,
        collection: collection,
        parent: root,
        location: [0, bs.y, zBar],
        materials: [matFrame],
        geo: barGeo
      });
    }
  } else {
    const splayed = p.leg_style === "splayed";
    const topInsetX = splayed ? 0.070 : 0.060;
    const topInsetY = splayed ? 0.068 : 0.060;
    const footInsetX = splayed ? 0.020 : topInsetX;
    const footInsetY = splayed ? 0.006 : topInsetY;
    const topX = W / 2 - topInsetX;
    const topY = seatDepth / 2 - topInsetY;
    const footX = W / 2 - footInsetX;
    const footY = seatDepth / 2 - footInsetY;
    const rTop = splayed ? 0.0225 : 0.0210;
    const rBottom = splayed ? 0.0125 : 0.0135;
    const legDefs = [
      { name: "BK_Chair_Leg_FL", suffix: "leg.fl", role: "leg.fl", label: "Front Left Leg", sx: -1, sy: -1 },
      { name: "BK_Chair_Leg_FR", suffix: "leg.fr", role: "leg.fr", label: "Front Right Leg", sx: 1, sy: -1 },
      { name: "BK_Chair_Leg_RL", suffix: "leg.rl", role: "leg.rl", label: "Rear Left Leg", sx: -1, sy: 1 },
      { name: "BK_Chair_Leg_RR", suffix: "leg.rr", role: "leg.rr", label: "Rear Right Leg", sx: 1, sy: 1 }
    ];
    const footDx = footX - topX;
    const footDy = footY - topY;
    const footLen = Math.hypot(footDx, footDy, legTopZ);
    const sinTilt = Math.hypot(footDx, footDy) / footLen;
    const footClearance = (rBottom + 0.0012) * sinTilt;
    const legDrop = legTopZ - footClearance;
    for (const ld of legDefs) {
      const dx = ld.sx * footDx;
      const dy = ld.sy * footDy;
      const legGeo = bkNewGeo();
      bkAddLeg(legGeo, [0, 0, 0], [dx, dy, -legDrop], rTop, rBottom, splayed ? "round" : "square", 0, 1);
      addObject({
        name: ld.name,
        meshName: ld.name + "_Mesh",
        bkId: BK_ID_BASE + "/object/" + ld.suffix,
        meshBkId: BK_ID_BASE + "/mesh/" + ld.suffix,
        label: ld.label,
        role: ld.role,
        collection: collection,
        parent: root,
        location: [ld.sx * topX, ld.sy * topY, legTopZ],
        materials: [matFrame, matHardware],
        geo: legGeo
      });
    }

    // Side stretchers at 72% of the leg drop.
    const tS = 0.72;
    const stretchZ = legTopZ + (footClearance - legTopZ) * tS;
    const stretchX = topX + footDx * tS;
    const stretchY = topY + footDy * tS;
    const stretcherDefs = [
      { name: "BK_Chair_Stretcher_L", suffix: "stretcher.l", role: "stretcher.l", label: "Left Side Stretcher", sx: -1 },
      { name: "BK_Chair_Stretcher_R", suffix: "stretcher.r", role: "stretcher.r", label: "Right Side Stretcher", sx: 1 }
    ];
    for (const sd of stretcherDefs) {
      const sGeo = bkNewGeo();
      bkAddCylinder(sGeo, [0, -(stretchY), 0], [0, stretchY, 0], 0.0075, 0.0075, 12, 0);
      addObject({
        name: sd.name,
        meshName: sd.name + "_Mesh",
        bkId: BK_ID_BASE + "/object/" + sd.suffix,
        meshBkId: BK_ID_BASE + "/mesh/" + sd.suffix,
        label: sd.label,
        role: sd.role,
        collection: collection,
        parent: root,
        location: [sd.sx * stretchX, 0, stretchZ],
        materials: [matFrame],
        geo: sGeo
      });
    }
  }

  // Backrest pivot (empty at the hinge axis, rotated about local X).
  const pivot = D.objects.new(NAME.pivot, null);
  collection.objects.link(pivot);
  pivot.empty_display_type = "PLAIN_AXES";
  pivot.empty_display_size = 0.08;
  pivot.parent = root;
  pivot.location = [0, hingeY, hingeZ];
  pivot.rotation_euler = [-angleRad, 0, 0];
  pivot["bk_id"] = BK_ID_BASE + "/object/backrest.pivot";
  pivot["bk_label"] = "Backrest Hinge";
  pivot["bk_role"] = "backrest.pivot";
  createdObjects.push({
    name: NAME.pivot,
    bk_id: BK_ID_BASE + "/object/backrest.pivot",
    label: "Backrest Hinge",
    role: "backrest.pivot",
    type: "EMPTY",
    parent: NAME.root,
    materials: [],
    vertices: 0,
    faces: 0
  });

  const shellGeo = bkNewGeo();
  bkAddBackrestShell(shellGeo, bg);
  addObject({
    name: NAME.shell,
    meshName: NAME.shell + "_Mesh",
    bkId: BK_ID_BASE + "/object/backrest.shell",
    meshBkId: BK_ID_BASE + "/mesh/backrest.shell",
    label: "Backrest Shell",
    role: "backrest.shell",
    collection: collection,
    parent: pivot,
    location: [0, 0, 0],
    materials: [matUpholstery, matHardware],
    geo: shellGeo
  });

  const frameGeo = bkNewGeo();
  bkAddBackrestFrame(frameGeo, bg);
  addObject({
    name: NAME.frame,
    meshName: NAME.frame + "_Mesh",
    bkId: BK_ID_BASE + "/object/backrest.frame",
    meshBkId: BK_ID_BASE + "/mesh/backrest.frame",
    label: "Backrest Support",
    role: "backrest.frame",
    collection: collection,
    parent: pivot,
    location: [0, 0, 0],
    materials: [matFrame, matHardware],
    geo: frameGeo
  });

  C.view_layer.update();

  return {
    ok: true,
    generator: BK_GENERATOR,
    schema: BK_SCHEMA,
    params: p,
    units: "meters",
    axes: { up: "Z", width: "X", front: "-Y" },
    derived: {
      seat_depth: seatDepth,
      cushion_thickness: cushionThickness,
      apron_thickness: apronThickness,
      backrest_width: bg.outerWidth,
      backrest_height: bg.shellHeight,
      hinge: [0, hingeY, hingeZ],
      leg_top_z: legTopZ
    },
    collection: NAME.collection,
    root: NAME.root,
    roots: [NAME.root],
    materials: defs.map((d) => ({ name: d.name, role: d.role, preset: d.preset, label: d.label })),
    objects: createdObjects,
    counts: {
      objects: createdObjects.length,
      meshes: createdMeshes.length,
      materials: allMaterials.length
    }
  };
}

return bkBuild(params);
