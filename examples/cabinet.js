"use strict";

// Baku Kit cabinet example (Baku Psychoscript, run with `bk run examples/cabinet.js`).
//
// Units and axes
//   metres, +Z up, +X width (cabinet centred on X=0), front toward -Y.
//
// Objects
//   All objects are top-level MESH parts with no parent, zero rotation and unit scale.
//   Moving parts carry origins at the hinge pivot (Door, Handle) or at the world
//   origin (Drawer and its followers) so the companion cabinet-motion.json can drive
//   them around its world pivot and along -Y without moving anything else.
//
//   Static:  CabinetCarcass, CabinetTop, CabinetShelf, CabinetCubbyShelf,
//            CabinetDrawerFrame, CabinetLeg_FL/FR/RL/RR
//   Moving:  Door (hinge target), Handle (door follower),
//            Drawer (rail target), DrawerHandle, DrawerSide_L, DrawerSide_R,
//            DrawerBottom, DrawerBack (drawer followers)
//
// The program only adds its own collection, materials, meshes and objects. It refuses
// before creating anything when a planned name or bk_id already exists in the file.

const BK_GENERATOR = "baku-kit/cabinet";
const BK_SCHEMA = 1;
const BK_ID_BASE = "baku-kit/cabinet/v1";

// Design dimensions in metres.
const CAB_WIDTH = 1.10;
const CAB_DEPTH = 0.44;
const CAB_BODY_BOTTOM = 0.180;
const CAB_BODY_TOP = 0.800;
const DOOR_PIVOT = [-0.540, -0.234, 0.492];

function bkFail(message) {
  throw new Error("cabinet: " + message);
}

// ---------------------------------------------------------------------------
// Small vector and mesh utilities
// ---------------------------------------------------------------------------

function bkVSub(a, b) { return [a[0] - b[0], a[1] - b[1], a[2] - b[2]]; }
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

function bkNewGeo() {
  return { vertices: [], faces: [], faceMaterials: [] };
}

function bkFace(geo, indices, materialIndex) {
  geo.faces.push(indices);
  geo.faceMaterials.push(materialIndex);
}

function bkBox(geo, center, half, radius, seg, materialSpec) {
  bkAddRoundedBox(geo, half[0], half[1], half[2], radius, seg, materialSpec, (pt) => [
    pt[0] + center[0], pt[1] + center[1], pt[2] + center[2]
  ]);
}

// Closed rounded box built as a cube grid projected onto the Minkowski sum of
// an inner box and a sphere. materialSpec is a material index or a function
// receiving the box side ("+X", "-X", "+Y", "-Y", "+Z", "-Z").
function bkAddRoundedBox(geo, hx, hy, hz, radius, seg, materialSpec, deformFn) {
  const base = geo.vertices.length;
  const r = Math.min(radius, hx, hy, hz);
  const ax = hx - r, ay = hy - r, az = hz - r;
  const points = [];
  const lookup = new Map();
  const matFor = typeof materialSpec === "function" ? materialSpec : function () { return materialSpec; };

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

  function quad(a, b, c, d, side) {
    bkFace(geo, [a, b, c, d], matFor(side));
  }

  for (let a = 0; a < seg; a++) {
    for (let b = 0; b < seg; b++) {
      // +X / -X
      quad(vert(seg, a, b), vert(seg, a + 1, b), vert(seg, a + 1, b + 1), vert(seg, a, b + 1), "+X");
      quad(vert(0, a, b), vert(0, a, b + 1), vert(0, a + 1, b + 1), vert(0, a + 1, b), "-X");
      // +Y / -Y
      quad(vert(a, seg, b), vert(a, seg, b + 1), vert(a + 1, seg, b + 1), vert(a + 1, seg, b), "+Y");
      quad(vert(a, 0, b), vert(a + 1, 0, b), vert(a + 1, 0, b + 1), vert(a, 0, b + 1), "-Y");
      // +Z / -Z
      quad(vert(a, b, seg), vert(a + 1, b, seg), vert(a + 1, b + 1, seg), vert(a, b + 1, seg), "+Z");
      quad(vert(a, b, 0), vert(a, b + 1, 0), vert(a + 1, b + 1, 0), vert(a + 1, b, 0), "-Z");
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
      const projected = bkVSub(prevNormal, [t[0] * dot, t[1] * dot, t[2] * dot]);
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
      geo.vertices.push([
        p[0] + r * (ca * N[0] + sa * B[0]),
        p[1] + r * (ca * N[1] + sa * B[1]),
        p[2] + r * (ca * N[2] + sa * B[2])
      ]);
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

// ---------------------------------------------------------------------------
// Materials
// ---------------------------------------------------------------------------

function bkSetInput(node, name, value) {
  if (!node) return;
  const sock = node.inputs.get(name);
  if (sock) sock.default_value = value;
}

// Build a Principled material with a procedural variation routed through
// MixRGB(MULTIPLY, constant base, grayscale ramp) so the native glTF exporter
// still reads the intended constant baseColorFactor while Blender renders the
// grain/paint variation and bump.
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
  }

  mat["bk_id"] = BK_ID_BASE + "/material/" + def.idSuffix;
  mat["bk_label"] = def.label;
  mat["bk_role"] = def.role;
  return mat;
}

function bkMaterialDefinitions() {
  return [
    {
      key: "walnut",
      name: "BK_Cabinet_Wood_Walnut",
      idSuffix: "wood_walnut",
      label: "Cabinet Walnut Body",
      role: "wood.walnut",
      baseColor: [0.122, 0.050, 0.021],
      metallic: 0.0,
      roughness: 0.36,
      coat: 0.22,
      coatRoughness: 0.15,
      specular: 0.5,
      noise: {
        mappingScale: [4.5, 4.5, 1.2],
        scale: 3.0,
        detail: 5.0,
        noiseRoughness: 0.56,
        distortion: 1.35,
        variation: [0.60, 1.22],
        rampPos: [0.30, 0.72],
        bumpStrength: 0.18,
        bumpDistance: 0.0011
      }
    },
    {
      key: "oak",
      name: "BK_Cabinet_Wood_Oak_Interior",
      idSuffix: "wood_oak",
      label: "Cabinet Pale Oak Interior",
      role: "wood.oak",
      baseColor: [0.42, 0.285, 0.135],
      metallic: 0.0,
      roughness: 0.48,
      coat: 0.10,
      coatRoughness: 0.22,
      specular: 0.45,
      noise: {
        mappingScale: [5.0, 5.0, 1.4],
        scale: 3.4,
        detail: 4.0,
        noiseRoughness: 0.58,
        distortion: 1.15,
        variation: [0.72, 1.16],
        rampPos: [0.30, 0.72],
        bumpStrength: 0.14,
        bumpDistance: 0.0009
      }
    },
    {
      key: "sage",
      name: "BK_Cabinet_Paint_Sage",
      idSuffix: "paint_sage",
      label: "Cabinet Door Paint (Sage Green)",
      role: "paint.sage",
      baseColor: [0.105, 0.155, 0.105],
      metallic: 0.0,
      roughness: 0.42,
      coat: 0.18,
      coatRoughness: 0.22,
      specular: 0.45,
      noise: {
        mappingScale: [1.0, 1.0, 1.0],
        scale: 38.0,
        detail: 3.0,
        noiseRoughness: 0.55,
        distortion: 0.2,
        variation: [0.92, 1.06],
        rampPos: [0.30, 0.70],
        bumpStrength: 0.05,
        bumpDistance: 0.00035
      }
    },
    {
      key: "cream",
      name: "BK_Cabinet_Paint_Cream",
      idSuffix: "paint_cream",
      label: "Cabinet Drawer Paint (Warm Cream)",
      role: "paint.cream",
      baseColor: [0.58, 0.48, 0.32],
      metallic: 0.0,
      roughness: 0.44,
      coat: 0.16,
      coatRoughness: 0.24,
      specular: 0.45,
      noise: {
        mappingScale: [1.0, 1.0, 1.0],
        scale: 40.0,
        detail: 3.0,
        noiseRoughness: 0.55,
        distortion: 0.2,
        variation: [0.93, 1.05],
        rampPos: [0.30, 0.70],
        bumpStrength: 0.05,
        bumpDistance: 0.00035
      }
    },
    {
      key: "brass",
      name: "BK_Cabinet_Hardware_Brass",
      idSuffix: "hardware_brass",
      label: "Cabinet Hardware (Aged Brass)",
      role: "hardware.brass",
      baseColor: [0.63, 0.45, 0.19],
      metallic: 1.0,
      roughness: 0.26,
      coat: 0.08,
      coatRoughness: 0.10,
      noise: {
        mappingScale: [1.0, 1.0, 1.0],
        scale: 90.0,
        detail: 2.0,
        noiseRoughness: 0.5,
        distortion: 0.0,
        variation: [0.90, 1.06],
        rampPos: [0.30, 0.70],
        bumpStrength: 0.06,
        bumpDistance: 0.0004
      }
    }
  ];
}

// ---------------------------------------------------------------------------
// Geometry builders (all coordinates in metres, world space before origin shift)
// ---------------------------------------------------------------------------

function bkAddCarcass(geo, W, OAK) {
  // Bottom panel: top face is the pale oak interior floor.
  bkBox(geo, [0, 0, 0.192], [0.550, 0.220, 0.012], 0.004, 4, (side) => side === "+Z" ? OAK : W);
  // Left and right sides: inner faces are pale oak.
  bkBox(geo, [-0.538, 0, 0.490], [0.012, 0.220, 0.286], 0.004, 4, (side) => side === "+X" ? OAK : W);
  bkBox(geo, [0.538, 0, 0.490], [0.012, 0.220, 0.286], 0.004, 4, (side) => side === "-X" ? OAK : W);
  // Back panel: interior face (-Y) is pale oak, exterior back is walnut.
  bkBox(geo, [0, 0.208, 0.490], [0.526, 0.012, 0.286], 0.003, 4, (side) => side === "-Y" ? OAK : W);
  // Vertical divider between the door bay and the drawer bay.
  bkBox(geo, [0.044, -0.012, 0.490], [0.012, 0.208, 0.286], 0.004, 4, (side) => side === "+X" || side === "-X" ? OAK : W);
}

function bkAddTop(geo, W, OAK) {
  // Slightly overhanging top slab with a rounded chamfer; underside pale oak.
  bkBox(geo, [0, 0, 0.788], [0.558, 0.228, 0.012], 0.008, 5, (side) => side === "-Z" ? OAK : W);
}

function bkAddFixedShelf(geo, x0, x1, y0, y1, z0, z1, OAK) {
  bkBox(geo, [(x0 + x1) / 2, (y0 + y1) / 2, (z0 + z1) / 2], [(x1 - x0) / 2, (y1 - y0) / 2, (z1 - z0) / 2], 0.005, 4, OAK);
}

function bkAddDrawerFrame(geo, OAK) {
  // Drawer-bay floor (also the open cubby ceiling) and two side-mounted runners.
  bkBox(geo, [0.291, -0.008, 0.593], [0.237, 0.206, 0.013], 0.005, 4, OAK);
  bkBox(geo, [0.062, -0.008, 0.617], [0.008, 0.206, 0.011], 0.004, 3, OAK);
  bkBox(geo, [0.518, -0.008, 0.617], [0.008, 0.206, 0.011], 0.004, 3, OAK);
}

// Turned tapered leg with a brass ferrule and subtle collar, in world coordinates.
function bkAddLeg(geo, top, bottom, rTop, rBottom, materialWood, materialBrass) {
  const stations = [0, 0.025, 0.050, 0.060, 0.072, 0.095, 0.15, 0.23, 0.33, 0.45,
    0.57, 0.69, 0.79, 0.87, 0.905, 0.92, 0.955, 0.98, 1.0];
  const sides = 16;
  const axis = bkVSub(bottom, top);
  const T = bkVNorm(axis);
  const ref = Math.abs(T[2]) < 0.9 ? [0, 0, 1] : [0, 1, 0];
  const N = bkVNorm(bkVCross(T, ref));
  const B = bkVNorm(bkVCross(T, N));
  const ferruleStart = 0.915;
  const base = geo.vertices.length;

  for (let i = 0; i < stations.length; i++) {
    const t = stations[i];
    const s = t * t * (3 - 2 * t);
    let r = rTop + (rBottom - rTop) * s;
    r += 0.0016 * Math.sin(Math.PI * Math.pow(t, 0.8)) * (1 - t);
    if (t < 0.075) r += 0.0013 * Math.exp(-Math.pow((t - 0.048) / 0.015, 2));
    if (t >= ferruleStart - 1e-9) r += 0.0010;
    const c = [
      top[0] + axis[0] * t,
      top[1] + axis[1] * t,
      top[2] + axis[2] * t
    ];
    for (let k = 0; k < sides; k++) {
      const a = 2 * Math.PI * k / sides;
      const ca = Math.cos(a);
      const sa = Math.sin(a);
      const lx = r * ca;
      const ly = r * sa;
      geo.vertices.push([
        c[0] + lx * N[0] + ly * B[0],
        c[1] + lx * N[1] + ly * B[1],
        c[2] + lx * N[2] + ly * B[2]
      ]);
    }
  }

  for (let i = 0; i < stations.length - 1; i++) {
    const mat = stations[i + 1] > ferruleStart + 1e-9 ? materialBrass : materialWood;
    for (let k = 0; k < sides; k++) {
      const k2 = (k + 1) % sides;
      const a = base + i * sides + k;
      const b = base + i * sides + k2;
      const c = base + (i + 1) * sides + k2;
      const d = base + (i + 1) * sides + k;
      bkFace(geo, [a, b, c, d], mat);
    }
  }
  const startCap = [];
  for (let k = sides - 1; k >= 0; k--) startCap.push(base + k);
  bkFace(geo, startCap, materialWood);
  const endCap = [];
  const lastBase = base + (stations.length - 1) * sides;
  for (let k = 0; k < sides; k++) endCap.push(lastBase + k);
  bkFace(geo, endCap, materialBrass);
}

function bkAddDoor(geo, SAGE, OAK, BRASS) {
  // Painted face and sides with a pale oak back, plus a framed raised field.
  bkBox(geo, [-0.253, -0.234, 0.492], [0.287, 0.012, 0.278], 0.006, 4, (side) => side === "+Y" ? OAK : SAGE);
  bkBox(geo, [-0.248, -0.247, 0.492], [0.239, 0.002, 0.223], 0.002, 3, SAGE);

  // Two brass hinge barrels on the pivot axis and their front hinge plates.
  const pivot = DOOR_PIVOT;
  const hingeZ = [0.322, 0.662];
  for (let i = 0; i < hingeZ.length; i++) {
    const z = hingeZ[i];
    bkAddCylinder(geo, [pivot[0], pivot[1], z - 0.025], [pivot[0], pivot[1], z + 0.025], 0.0075, 0.0075, 16, BRASS);
    bkBox(geo, [-0.511, -0.24725, z], [0.019, 0.00125, 0.022], 0.0012, 2, BRASS);
  }
}

function bkAddHandle(geo, BRASS) {
  // Vertical brass bar pull on the door's right stile.
  const x = 0.012;
  const yFace = -0.246;
  bkBox(geo, [x, -0.279, 0.492], [0.0075, 0.0075, 0.085], 0.0075, 5, BRASS);
  const zPosts = [0.450, 0.534];
  for (let i = 0; i < zPosts.length; i++) {
    const z = zPosts[i];
    bkAddCylinder(geo, [x, yFace - 0.0025, z], [x, yFace + 0.002, z], 0.011, 0.011, 16, BRASS);
    bkAddCylinder(geo, [x, yFace - 0.003, z], [x, -0.279, z], 0.0045, 0.0045, 12, BRASS);
  }
}

function bkAddDrawerFront(geo, CREAM, OAK) {
  // Painted front face and sides with a pale oak inner face and raised field.
  bkBox(geo, [0.290, -0.234, 0.688], [0.250, 0.012, 0.082], 0.006, 4, (side) => side === "+Y" ? OAK : CREAM);
  bkBox(geo, [0.290, -0.247, 0.688], [0.218, 0.002, 0.050], 0.002, 3, CREAM);
}

function bkAddDrawerHandle(geo, BRASS) {
  // Horizontal brass bar pull on the drawer front field.
  const yFace = -0.249;
  const z = 0.688;
  bkBox(geo, [0.290, -0.281, z], [0.060, 0.0075, 0.0075], 0.0075, 5, BRASS);
  const xPosts = [0.250, 0.330];
  for (let i = 0; i < xPosts.length; i++) {
    const x = xPosts[i];
    bkAddCylinder(geo, [x, yFace - 0.0025, z], [x, yFace + 0.002, z], 0.011, 0.011, 16, BRASS);
    bkAddCylinder(geo, [x, yFace - 0.003, z], [x, -0.281, z], 0.0045, 0.0045, 12, BRASS);
  }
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
  const origin = spec.origin || [0, 0, 0];
  const shifted = [];
  for (let i = 0; i < spec.geo.vertices.length; i++) {
    const v = spec.geo.vertices[i];
    shifted.push([v[0] - origin[0], v[1] - origin[1], v[2] - origin[2]]);
  }
  const mesh = D.meshes.new(spec.meshName);
  mesh.from_pydata(shifted, [], spec.geo.faces);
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
  ob.parent = null;
  ob.location = origin;
  ob.rotation_euler = [0, 0, 0];
  ob.scale = [1, 1, 1];
  ob["bk_id"] = spec.bkId;
  ob["bk_label"] = spec.label;
  ob["bk_role"] = spec.role;
  ob["bk_generator"] = BK_GENERATOR;
  ob["bk_units"] = "meters";
  return ob;
}

function bkBuild() {
  // Design metrics shared with cabinet-motion.json.
  const bodyWidth = CAB_WIDTH;
  const bodyDepth = CAB_DEPTH;
  const bodyBottom = CAB_BODY_BOTTOM;
  const bodyTop = CAB_BODY_TOP;
  const legHeight = bodyBottom;
  const totalHeight = bodyTop;

  const defs = bkMaterialDefinitions();
  const materialNames = defs.map((d) => d.name);

  const partSpecs = [
    { name: "CabinetCarcass", suffix: "cabinet.carcass", role: "cabinet.carcass", label: "Cabinet Carcass" },
    { name: "CabinetTop", suffix: "cabinet.top", role: "cabinet.top", label: "Cabinet Top" },
    { name: "CabinetShelf", suffix: "cabinet.shelf", role: "cabinet.shelf", label: "Cabinet Door-Bay Shelf" },
    { name: "CabinetCubbyShelf", suffix: "cabinet.cubby_shelf", role: "cabinet.cubby_shelf", label: "Cabinet Cubby Shelf" },
    { name: "CabinetDrawerFrame", suffix: "cabinet.drawer_frame", role: "cabinet.drawer_frame", label: "Cabinet Drawer Inner Frame" },
    { name: "CabinetLeg_FL", suffix: "cabinet.leg.fl", role: "cabinet.leg.fl", label: "Cabinet Front Left Leg" },
    { name: "CabinetLeg_FR", suffix: "cabinet.leg.fr", role: "cabinet.leg.fr", label: "Cabinet Front Right Leg" },
    { name: "CabinetLeg_RL", suffix: "cabinet.leg.rl", role: "cabinet.leg.rl", label: "Cabinet Rear Left Leg" },
    { name: "CabinetLeg_RR", suffix: "cabinet.leg.rr", role: "cabinet.leg.rr", label: "Cabinet Rear Right Leg" },
    { name: "Door", suffix: "door", role: "door", label: "Cabinet Door" },
    { name: "Handle", suffix: "door.handle", role: "door.handle", label: "Cabinet Door Handle" },
    { name: "Drawer", suffix: "drawer.front", role: "drawer.front", label: "Cabinet Drawer Front" },
    { name: "DrawerHandle", suffix: "drawer.handle", role: "drawer.handle", label: "Cabinet Drawer Handle" },
    { name: "DrawerSide_L", suffix: "drawer.side_l", role: "drawer.side_l", label: "Cabinet Drawer Left Side" },
    { name: "DrawerSide_R", suffix: "drawer.side_r", role: "drawer.side_r", label: "Cabinet Drawer Right Side" },
    { name: "DrawerBottom", suffix: "drawer.bottom", role: "drawer.bottom", label: "Cabinet Drawer Bottom" },
    { name: "DrawerBack", suffix: "drawer.back", role: "drawer.back", label: "Cabinet Drawer Back" }
  ];

  const objectNames = partSpecs.map((part) => part.name);
  const meshNames = partSpecs.map((part) => part.name + "_Mesh");
  const ids = [BK_ID_BASE + "/collection/cabinet"];
  for (const part of partSpecs) {
    ids.push(BK_ID_BASE + "/object/" + part.suffix);
    ids.push(BK_ID_BASE + "/mesh/" + part.suffix);
  }
  for (const def of defs) ids.push(BK_ID_BASE + "/material/" + def.idSuffix);

  bkCheckCollisions({
    collectionName: "BK_Cabinet",
    objectNames: objectNames,
    meshNames: meshNames,
    materialNames: materialNames,
    ids: ids
  });

  const matsByKey = {};
  for (const def of defs) matsByKey[def.key] = bkMakeMaterial(def);
  const walnut = matsByKey.walnut;
  const oak = matsByKey.oak;
  const sage = matsByKey.sage;
  const cream = matsByKey.cream;
  const brass = matsByKey.brass;
  const allMaterials = [walnut, oak, sage, cream, brass];

  const collection = D.collections.new("BK_Cabinet");
  collection["bk_id"] = BK_ID_BASE + "/collection/cabinet";
  collection["bk_label"] = "Baku Cabinet";
  collection["bk_generator"] = BK_GENERATOR;
  collection["bk_schema"] = BK_SCHEMA;
  collection["bk_kind"] = "cabinet";
  collection["bk_units"] = "meters";
  collection["bk_up_axis"] = "Z";
  collection["bk_width_axis"] = "X";
  collection["bk_front_axis"] = "-Y";
  collection["bk_width"] = bodyWidth;
  collection["bk_depth"] = bodyDepth;
  collection["bk_height"] = totalHeight;
  C.scene.collection.children.link(collection);

  // Geometry per object. Material indices refer to each object's slot list.
  const geos = {};
  geos.CabinetCarcass = bkNewGeo();
  bkAddCarcass(geos.CabinetCarcass, 0, 1);

  geos.CabinetTop = bkNewGeo();
  bkAddTop(geos.CabinetTop, 0, 1);

  geos.CabinetShelf = bkNewGeo();
  bkAddFixedShelf(geos.CabinetShelf, -0.528, 0.034, -0.210, 0.198, 0.480, 0.500, 0);

  geos.CabinetCubbyShelf = bkNewGeo();
  bkAddFixedShelf(geos.CabinetCubbyShelf, 0.054, 0.528, -0.210, 0.198, 0.386, 0.406, 0);

  geos.CabinetDrawerFrame = bkNewGeo();
  bkAddDrawerFrame(geos.CabinetDrawerFrame, 0);

  const legDefs = [
    { name: "CabinetLeg_FL", suffix: "cabinet.leg.fl", role: "cabinet.leg.fl", label: "Cabinet Front Left Leg", sx: -1, sy: -1 },
    { name: "CabinetLeg_FR", suffix: "cabinet.leg.fr", role: "cabinet.leg.fr", label: "Cabinet Front Right Leg", sx: 1, sy: -1 },
    { name: "CabinetLeg_RL", suffix: "cabinet.leg.rl", role: "cabinet.leg.rl", label: "Cabinet Rear Left Leg", sx: -1, sy: 1 },
    { name: "CabinetLeg_RR", suffix: "cabinet.leg.rr", role: "cabinet.leg.rr", label: "Cabinet Rear Right Leg", sx: 1, sy: 1 }
  ];
  for (const ld of legDefs) {
    const geo = bkNewGeo();
    const top = [ld.sx * 0.470, ld.sy * 0.150, legHeight + 0.002];
    const footX = ld.sx * 0.505;
    const footY = ld.sy * 0.175;
    const horizontal = Math.hypot(footX - top[0], footY - top[1]);
    const sinTilt = horizontal / Math.hypot(horizontal, top[2]);
    const footZ = 0.0140 * sinTilt + 0.0002;
    bkAddLeg(geo, top, [footX, footY, footZ], 0.022, 0.013, 0, 1);
    geos[ld.name] = geo;
  }

  geos.Door = bkNewGeo();
  bkAddDoor(geos.Door, 0, 1, 2);

  geos.Handle = bkNewGeo();
  bkAddHandle(geos.Handle, 0);

  geos.Drawer = bkNewGeo();
  bkAddDrawerFront(geos.Drawer, 0, 1);

  geos.DrawerHandle = bkNewGeo();
  bkAddDrawerHandle(geos.DrawerHandle, 0);

  // Drawer box: a real open tray with sides, bottom and back in pale oak.
  geos.DrawerSide_L = bkNewGeo();
  bkBox(geos.DrawerSide_L, [0.084, -0.042, 0.682], [0.006, 0.180, 0.070], 0.003, 3, 0);
  geos.DrawerSide_R = bkNewGeo();
  bkBox(geos.DrawerSide_R, [0.496, -0.042, 0.682], [0.006, 0.180, 0.070], 0.003, 3, 0);
  geos.DrawerBottom = bkNewGeo();
  bkBox(geos.DrawerBottom, [0.290, -0.048, 0.618], [0.200, 0.174, 0.006], 0.002, 3, 0);
  geos.DrawerBack = bkNewGeo();
  bkBox(geos.DrawerBack, [0.290, 0.132, 0.682], [0.200, 0.006, 0.070], 0.002, 3, 0);

  const materialsByPart = {
    CabinetCarcass: [walnut, oak],
    CabinetTop: [walnut, oak],
    CabinetShelf: [oak],
    CabinetCubbyShelf: [oak],
    CabinetDrawerFrame: [oak],
    CabinetLeg_FL: [walnut, brass],
    CabinetLeg_FR: [walnut, brass],
    CabinetLeg_RL: [walnut, brass],
    CabinetLeg_RR: [walnut, brass],
    Door: [sage, oak, brass],
    Handle: [brass],
    Drawer: [cream, oak],
    DrawerHandle: [brass],
    DrawerSide_L: [oak],
    DrawerSide_R: [oak],
    DrawerBottom: [oak],
    DrawerBack: [oak]
  };

  const originsByPart = {
    Door: DOOR_PIVOT,
    Handle: DOOR_PIVOT
  };

  const createdObjects = [];
  for (const part of partSpecs) {
    const geo = geos[part.name];
    if (!geo) bkFail("internal missing geometry for " + part.name);
    const origin = originsByPart[part.name] || [0, 0, 0];
    const bkId = BK_ID_BASE + "/object/" + part.suffix;
    const meshBkId = BK_ID_BASE + "/mesh/" + part.suffix;
    const materials = materialsByPart[part.name];
    const ob = bkAttachMeshObject({
      name: part.name,
      meshName: part.name + "_Mesh",
      bkId: bkId,
      meshBkId: meshBkId,
      label: part.label,
      role: part.role,
      collection: collection,
      origin: origin,
      materials: materials,
      geo: geo
    });
    createdObjects.push({
      name: part.name,
      bk_id: bkId,
      label: part.label,
      role: part.role,
      type: "MESH",
      parent: null,
      location: origin,
      rotation: [0, 0, 0],
      scale: [1, 1, 1],
      materials: materials.map((m) => m.name),
      vertices: ob.data.vertices.length,
      faces: ob.data.polygons.length
    });
  }

  C.view_layer.update();

  return {
    ok: true,
    generator: BK_GENERATOR,
    schema: BK_SCHEMA,
    units: "meters",
    axes: { up: "Z", width: "X", front: "-Y" },
    dimensions: {
      width: bodyWidth,
      depth: bodyDepth,
      height: totalHeight,
      body_height: bodyTop - bodyBottom,
      leg_height: legHeight,
      door: [0.574, 0.024, 0.556],
      drawer_front: [0.500, 0.024, 0.164],
      drawer_box: [0.424, 0.360, 0.140]
    },
    collection: "BK_Cabinet",
    materials: defs.map((d) => ({ name: d.name, role: d.role, label: d.label })),
    objects: createdObjects,
    counts: {
      objects: createdObjects.length,
      meshes: createdObjects.length,
      materials: allMaterials.length
    }
  };
}

return bkBuild();
