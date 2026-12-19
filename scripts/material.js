"use strict";

// Baku Kit PBR material authoring and slot assignment (Baku Psychoscript, ba script.run).
//
// Interface: params = {op, part, ...options}.
//   op: "create" | "update" | "assign" | "inspect"
//   part: unique nonempty string bk_id of an active-scene MESH part
//   slot: explicit zero-based material slot index (required except inspect)
//   faces: explicit face scope ("all", [indices], {by:"indices",indices}, or
//          {by:"region",min,max,space?}) required for create, update and assign
// See docs/material.md for options, channel/colorspace rules, presets, procedural
// patterns/effects, copy-on-write semantics and failure conventions.
//
// Units are metres in world space, +Z up, +X width, front -Y. Bump distance,
// subsurface scale and dirt AO distance are in metres; procedural scale_m is
// the period in object-space mesh metres. External textures must be absolute
// paths. Base color and emission maps are sRGB; metallic, roughness, normal,
// AO, alpha and height maps are Non-Color. Normal maps use +Y (OpenGL) tangent
// space. Shared mesh data and shared materials are copied before modification.
//
// All validation, face resolution, image probing, UV checks and name/ID
// collision preflight run before the first scene write. Those failures return
// {ok:false, changed:false, error:{code,message,hint,details?}}. Once commit
// starts, failures throw so script.run rolls the whole write batch back.

const BK_GENERATOR = "baku-kit/material";
const BK_SCHEMA = 1;
const BK_ID_BASE = "baku-kit/material/v1";
const BK_OPERATIONS = ["create", "update", "assign", "inspect"];
const BK_MUTATING = ["create", "update", "assign"];
const BK_PRESETS = ["wood", "metal", "glass", "plastic", "stone", "fabric", "skin", "eyes"];
const BK_PATTERNS = ["wood", "marble", "brushed", "weave", "checker", "noise", "voronoi", "gradient"];
const BK_EFFECTS = ["blend", "scratches", "edge_wear", "rust", "dirt"];
const BK_TEXTURE_CHANNELS = ["base_color", "metallic", "roughness", "normal", "ao", "emission", "alpha", "height"];
const BK_PBR_KEYS = [
  "base_color", "metallic", "roughness", "ior", "alpha", "specular", "transmission",
  "coat", "coat_roughness", "sheen", "sheen_roughness", "subsurface", "subsurface_scale_m",
  "subsurface_radius", "emission_color", "emission_strength", "anisotropic"
];
const BK_PRINCIPLED_SOCKETS = {
  base_color: "Base Color",
  metallic: "Metallic",
  roughness: "Roughness",
  ior: "IOR",
  alpha: "Alpha",
  specular: "Specular IOR Level",
  transmission: "Transmission Weight",
  coat: "Coat Weight",
  coat_roughness: "Coat Roughness",
  sheen: "Sheen Weight",
  sheen_roughness: "Sheen Roughness",
  subsurface: "Subsurface Weight",
  subsurface_scale_m: "Subsurface Scale",
  subsurface_radius: "Subsurface Radius",
  emission_color: "Emission Color",
  emission_strength: "Emission Strength",
  anisotropic: "Anisotropic"
};
const BK_PRINCIPLED_SCALAR_SOCKET_NAMES = BK_PBR_KEYS.map((key) => BK_PRINCIPLED_SOCKETS[key]);
const BK_COMMON_KEYS = ["op", "part"];
const BK_CREATE_KEYS = ["slot", "faces", "name", "preset", "textures", "pattern", "effects"].concat(BK_PBR_KEYS);
const BK_OP_KEYS = {
  create: BK_CREATE_KEYS,
  update: BK_CREATE_KEYS,
  assign: ["slot", "faces"],
  inspect: ["slot"]
};
const BK_COLORSPACE = {
  base_color: "sRGB", emission: "sRGB",
  metallic: "Non-Color", roughness: "Non-Color", normal: "Non-Color",
  ao: "Non-Color", alpha: "Non-Color", height: "Non-Color"
};
const BK_MAX_EFFECTS = 16;
const BK_MAX_FACE_SAMPLES = 64;
const BK_MAX_NAME = 63;
const BK_PORTABLE_NODES = [
  "BSDF_PRINCIPLED", "OUTPUT_MATERIAL", "TEX_IMAGE", "NORMAL_MAP", "UVMAP",
  "SEPARATE_COLOR"
];
const BK_PBR_DEFAULTS = {
  base_color: [0.8, 0.8, 0.8],
  metallic: 0,
  roughness: 0.5,
  ior: 1.5,
  alpha: 1,
  specular: 0.5,
  transmission: 0,
  coat: 0,
  coat_roughness: 0.03,
  sheen: 0,
  sheen_roughness: 0.5,
  subsurface: 0,
  subsurface_scale_m: 0.001,
  subsurface_radius: [1, 0.2, 0.1],
  emission_color: [0, 0, 0],
  emission_strength: 0,
  anisotropic: 0
};

const bkFloat32Scratch = new Float32Array(1);

// ---------------------------------------------------------------------------
// Errors, coercion and validation
// ---------------------------------------------------------------------------

function bkFail(code, message, hint, details) {
  const err = new Error("material: " + message);
  err.bkMaterial = true;
  err.bkCode = code;
  err.bkMessage = message;
  err.bkHint = hint;
  err.bkDetails = details;
  return err;
}

function bkIsObject(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function bkIsFiniteNumber(value) {
  return typeof value === "number" && value === value && value !== Infinity && value !== -Infinity;
}

function bkClean(value) {
  return value === 0 ? 0 : value;
}

function bkFloat32(value) {
  bkFloat32Scratch[0] = value;
  return bkFloat32Scratch[0];
}

function bkFormatValue(value) {
  if (value === undefined) return "undefined";
  let text;
  try {
    text = JSON.stringify(value);
  } catch (err) {
    text = undefined;
  }
  return text === undefined ? String(value) : text;
}

function bkDeepClone(value) {
  return JSON.parse(JSON.stringify(value));
}

function bkResolveFiniteNumber(source, key, fallback, min, max, hint) {
  if (source[key] === undefined || source[key] === null) return fallback;
  const value = source[key];
  if (!bkIsFiniteNumber(value)) {
    throw bkFail("INVALID_OPTION",
      key + " must be a finite number (got " + bkFormatValue(value) + ")",
      hint || ("Pass a finite number for " + key), { option: key });
  }
  if (min !== null && value < min) {
    throw bkFail("INVALID_OPTION",
      key + " must be at least " + min + " (got " + bkFormatValue(value) + ")",
      hint || ("Pass a number >= " + min + " for " + key), { option: key, minimum: min });
  }
  if (max !== null && value > max) {
    throw bkFail("INVALID_OPTION",
      key + " must be at most " + max + " (got " + bkFormatValue(value) + ")",
      hint || ("Pass a number <= " + max + " for " + key), { option: key, maximum: max });
  }
  return bkClean(value);
}

function bkResolveUnitInterval(source, key, fallback, hint) {
  return bkResolveFiniteNumber(source, key, fallback, 0, 1, hint);
}

function bkResolvePositiveNumber(source, key, fallback, hint) {
  const value = bkResolveFiniteNumber(source, key, fallback, null, null, hint);
  if (value <= 0) {
    throw bkFail("INVALID_OPTION",
      key + " must be greater than zero (got " + bkFormatValue(value) + ")",
      hint || ("Pass a positive value in metres for " + key), { option: key });
  }
  return value;
}

function bkResolveNonNegativeNumber(source, key, fallback, hint) {
  return bkResolveFiniteNumber(source, key, fallback, 0, null, hint);
}

function bkResolveVec3(raw, key, positiveOnly, hint) {
  if (!Array.isArray(raw) || raw.length !== 3 ||
      !bkIsFiniteNumber(raw[0]) || !bkIsFiniteNumber(raw[1]) || !bkIsFiniteNumber(raw[2])) {
    throw bkFail("INVALID_OPTION",
      key + " must be a finite [x,y,z] vector (got " + bkFormatValue(raw) + ")",
      hint || ("Pass three finite numbers for " + key), { option: key });
  }
  const out = [bkClean(raw[0]), bkClean(raw[1]), bkClean(raw[2])];
  if (positiveOnly && (out[0] <= 0 || out[1] <= 0 || out[2] <= 0)) {
    throw bkFail("INVALID_OPTION",
      key + " components must be greater than zero (got " + bkFormatValue(raw) + ")",
      hint || ("Pass positive values for " + key), { option: key });
  }
  return out;
}

function bkValidateKeys(source, allowed, context) {
  const keys = Object.keys(source);
  for (let i = 0; i < keys.length; i++) {
    if (allowed.indexOf(keys[i]) === -1) {
      throw bkFail("INVALID_PARAMS",
        "unknown " + context + " '" + keys[i] + "'; accepted: " + allowed.join(", "),
        "Remove the unknown key or check docs/material.md for supported options");
    }
  }
}

function bkResolveSlotIndex(raw, field, required) {
  if (raw === undefined || raw === null) {
    if (required) {
      throw bkFail("INVALID_PARAMS", "slot is required",
        "Pass an explicit zero-based material slot index", { option: "slot" });
    }
    return null;
  }
  if (!bkIsFiniteNumber(raw) || !Number.isInteger(raw) || raw < 0) {
    throw bkFail("INVALID_OPTION",
      "slot must be a nonnegative integer (got " + bkFormatValue(raw) + ")",
      "Pass an explicit zero-based material slot index", { option: "slot" });
  }
  return bkClean(raw);
}

// ---------------------------------------------------------------------------
// Colour conversion (inputs are sRGB; Blender sockets are linear)
// ---------------------------------------------------------------------------

function bkSrgbChannelToLinear(c) {
  if (c <= 0.04045) return c / 12.92;
  return Math.pow((c + 0.055) / 1.055, 2.4);
}

function bkLinearChannelToSrgb(c) {
  if (c <= 0.0031308) return c * 12.92;
  return 1.055 * Math.pow(c, 1 / 2.4) - 0.055;
}

function bkSrgbToLinear(color) {
  return [
    bkClean(bkSrgbChannelToLinear(color[0])),
    bkClean(bkSrgbChannelToLinear(color[1])),
    bkClean(bkSrgbChannelToLinear(color[2]))
  ];
}

function bkLinearToSrgb(color) {
  return [
    bkClean(bkLinearChannelToSrgb(color[0])),
    bkClean(bkLinearChannelToSrgb(color[1])),
    bkClean(bkLinearChannelToSrgb(color[2]))
  ];
}

function bkClamp01(value) {
  if (!Number.isFinite(value)) return 0;
  if (value < 0) return 0;
  if (value > 1) return 1;
  return value;
}

function bkResolveColorSrgb(raw, field) {
  if (typeof raw === "string") {
    const text = raw.trim();
    const match = /^#([0-9a-fA-F]{3}|[0-9a-fA-F]{6})$/.exec(text);
    if (!match) {
      throw bkFail("INVALID_OPTION",
        field + " must be a #RGB or #RRGGBB sRGB hex color (got " + bkFormatValue(raw) + ")",
        "Pass an sRGB color such as \"#8B5A2B\" or an [r,g,b] array in sRGB 0..1",
        { option: field });
    }
    let hex = match[1];
    if (hex.length === 3) hex = hex[0] + hex[0] + hex[1] + hex[1] + hex[2] + hex[2];
    return [
      parseInt(hex.slice(0, 2), 16) / 255,
      parseInt(hex.slice(2, 4), 16) / 255,
      parseInt(hex.slice(4, 6), 16) / 255
    ];
  }
  if (Array.isArray(raw) && (raw.length === 3 || raw.length === 4)) {
    if (!bkIsFiniteNumber(raw[0]) || !bkIsFiniteNumber(raw[1]) || !bkIsFiniteNumber(raw[2]) ||
        raw[0] < 0 || raw[0] > 1 || raw[1] < 0 || raw[1] > 1 || raw[2] < 0 || raw[2] > 1) {
      throw bkFail("INVALID_OPTION",
        field + " must be an sRGB [r,g,b] array with components from 0 to 1 (got " + bkFormatValue(raw) + ")",
        "Pass sRGB channels 0..1 or a hex string such as \"#8B5A2B\"", { option: field });
    }
    return [bkClean(raw[0]), bkClean(raw[1]), bkClean(raw[2])];
  }
  throw bkFail("INVALID_OPTION",
    field + " must be an sRGB hex string or [r,g,b] array (got " + bkFormatValue(raw) + ")",
    "Pass an sRGB color such as \"#8B5A2B\" or an [r,g,b] array in sRGB 0..1",
    { option: field });
}

function bkResolveColorSrgbWithDefault(source, key, fallback, hint) {
  if (source[key] === undefined || source[key] === null) return fallback.slice();
  return bkResolveColorSrgb(source[key], key);
}

// ---------------------------------------------------------------------------
// Preset, pattern, texture and effect specifications
// ---------------------------------------------------------------------------

const BK_PATTERN_DEFAULTS = {
  wood: {
    colors: [[0.419608, 0.247059, 0.113725], [0.72549, 0.521569, 0.321569]],
    scale_m: 0.35, detail: 3, distortion: 2.5, direction: "Y", contrast: 0.5,
    rotation_deg: [0, 0, 0], bump_strength: 0.25, bump_distance_m: 0.001
  },
  marble: {
    colors: [[0.435294, 0.427451, 0.411765], [0.658824, 0.647059, 0.619608]],
    scale_m: 0.35, detail: 5, distortion: 1.5, direction: "X", contrast: 0.5,
    rotation_deg: [0, 0, 0], bump_strength: 0.2, bump_distance_m: 0.0008
  },
  brushed: {
    colors: [[0.72549, 0.741176, 0.764706], [0.847059, 0.862745, 0.882353]],
    scale_m: 0.15, detail: 2, distortion: 0, direction: "X", contrast: 0.5,
    rotation_deg: [0, 0, 0], bump_strength: 0.15, bump_distance_m: 0.0005
  },
  weave: {
    colors: [[0.176471, 0.309804, 0.423529], [0.294118, 0.45098, 0.580392]],
    scale_m: 0.012, detail: 1, distortion: 0, direction: "X", contrast: 0.5,
    rotation_deg: [0, 0, 0], bump_strength: 0.3, bump_distance_m: 0.0004
  },
  checker: {
    colors: [[0.85098, 0.85098, 0.85098], [0.290196, 0.290196, 0.290196]],
    scale_m: 0.1, detail: 0, distortion: 0, direction: "X", contrast: 0.5,
    rotation_deg: [0, 0, 0], bump_strength: 0, bump_distance_m: 0
  },
  noise: {
    colors: [[0.501961, 0.501961, 0.501961], [0.690196, 0.690196, 0.690196]],
    scale_m: 0.1, detail: 4, distortion: 0.5, direction: "X", contrast: 0.5,
    rotation_deg: [0, 0, 0], bump_strength: 0.1, bump_distance_m: 0.0005
  },
  voronoi: {
    colors: [[0.368627, 0.415686, 0.447059], [0.658824, 0.705882, 0.737255]],
    scale_m: 0.04, detail: 2, distortion: 0, direction: "X", contrast: 0.5,
    rotation_deg: [0, 0, 0], bump_strength: 0.15, bump_distance_m: 0.0005
  },
  gradient: {
    colors: [[0.164706, 0.164706, 0.164706], [0.815686, 0.815686, 0.815686]],
    scale_m: 0.5, detail: 0, distortion: 0, direction: "X", contrast: 0.5,
    rotation_deg: [0, 0, 0], bump_strength: 0, bump_distance_m: 0
  }
};

const BK_PATTERN_KEYS = [
  "type", "colors", "scale_m", "detail", "distortion", "direction", "contrast",
  "rotation_deg", "bump_strength", "bump_distance_m"
];

const BK_PRESET_DEFS = {
  wood: {
    base_color: [0.545098, 0.352941, 0.168627], metallic: 0, roughness: 0.55, ior: 1.5,
    alpha: 1, specular: 0.5, transmission: 0, coat: 0, coat_roughness: 0.03,
    sheen: 0, sheen_roughness: 0.5, subsurface: 0, subsurface_scale_m: 0.001,
    subsurface_radius: [1, 0.2, 0.1], emission_color: [0, 0, 0], emission_strength: 0,
    anisotropic: 0,
    pattern: { type: "wood" }
  },
  metal: {
    base_color: [0.768627, 0.780392, 0.8], metallic: 1, roughness: 0.28, ior: 1.5,
    alpha: 1, specular: 0.5, transmission: 0, coat: 0, coat_roughness: 0.03,
    sheen: 0, sheen_roughness: 0.5, subsurface: 0, subsurface_scale_m: 0.001,
    subsurface_radius: [1, 0.2, 0.1], emission_color: [0, 0, 0], emission_strength: 0,
    anisotropic: 0.25,
    pattern: { type: "brushed" }
  },
  glass: {
    base_color: [0.917647, 0.956863, 0.968627], metallic: 0, roughness: 0.03, ior: 1.45,
    alpha: 1, specular: 0.5, transmission: 1, coat: 0, coat_roughness: 0.03,
    sheen: 0, sheen_roughness: 0.5, subsurface: 0, subsurface_scale_m: 0.001,
    subsurface_radius: [1, 0.2, 0.1], emission_color: [0, 0, 0], emission_strength: 0,
    anisotropic: 0,
    pattern: null
  },
  plastic: {
    base_color: [0.760784, 0.231373, 0.2], metallic: 0, roughness: 0.32, ior: 1.5,
    alpha: 1, specular: 0.5, transmission: 0, coat: 0.25, coat_roughness: 0.08,
    sheen: 0, sheen_roughness: 0.5, subsurface: 0, subsurface_scale_m: 0.001,
    subsurface_radius: [1, 0.2, 0.1], emission_color: [0, 0, 0], emission_strength: 0,
    anisotropic: 0,
    pattern: null
  },
  stone: {
    base_color: [0.54902, 0.541176, 0.521569], metallic: 0, roughness: 0.85, ior: 1.5,
    alpha: 1, specular: 0.5, transmission: 0, coat: 0, coat_roughness: 0.03,
    sheen: 0, sheen_roughness: 0.5, subsurface: 0, subsurface_scale_m: 0.001,
    subsurface_radius: [1, 0.2, 0.1], emission_color: [0, 0, 0], emission_strength: 0,
    anisotropic: 0,
    pattern: { type: "marble" }
  },
  fabric: {
    base_color: [0.211765, 0.360784, 0.490196], metallic: 0, roughness: 0.9, ior: 1.5,
    alpha: 1, specular: 0.4, transmission: 0, coat: 0, coat_roughness: 0.03,
    sheen: 0.6, sheen_roughness: 0.4, subsurface: 0, subsurface_scale_m: 0.001,
    subsurface_radius: [1, 0.2, 0.1], emission_color: [0, 0, 0], emission_strength: 0,
    anisotropic: 0,
    pattern: { type: "weave" }
  },
  skin: {
    base_color: [0.776471, 0.545098, 0.419608], metallic: 0, roughness: 0.45, ior: 1.4,
    alpha: 1, specular: 0.4, transmission: 0, coat: 0, coat_roughness: 0.03,
    sheen: 0, sheen_roughness: 0.5, subsurface: 0.35, subsurface_scale_m: 0.004,
    subsurface_radius: [1, 0.35, 0.18], emission_color: [0, 0, 0], emission_strength: 0,
    anisotropic: 0,
    pattern: { type: "noise", scale_m: 0.012, detail: 4, distortion: 0.4, bump_strength: 0.1, bump_distance_m: 0.0002 }
  },
  eyes: {
    base_color: [0.247059, 0.435294, 0.556863], metallic: 0, roughness: 0.12, ior: 1.4,
    alpha: 1, specular: 0.6, transmission: 0, coat: 1, coat_roughness: 0.03,
    sheen: 0, sheen_roughness: 0.5, subsurface: 0, subsurface_scale_m: 0.001,
    subsurface_radius: [1, 0.2, 0.1], emission_color: [0, 0, 0], emission_strength: 0,
    anisotropic: 0,
    pattern: { type: "voronoi", scale_m: 0.004, detail: 2, bump_strength: 0.02, bump_distance_m: 0.00005 }
  }
};

function bkResolvePattern(raw, field) {
  if (!bkIsObject(raw)) {
    throw bkFail("INVALID_OPTION",
      field + " must be an object with a type (got " + bkFormatValue(raw) + ")",
      "Pass a pattern object such as {\"type\":\"wood\",\"colors\":[\"#6B3F1D\",\"#B98552\"],\"scale_m\":0.35}",
      { option: field });
  }
  bkValidateKeys(raw, BK_PATTERN_KEYS, "pattern parameter");
  const type = raw.type;
  if (typeof type !== "string" || BK_PATTERNS.indexOf(type) === -1) {
    if (typeof type !== "string") {
      throw bkFail("INVALID_OPTION", "pattern.type must be a string (got " + bkFormatValue(type) + ")",
        "Use one of: " + BK_PATTERNS.join(", "), { option: "pattern.type" });
    }
    throw bkFail("UNSUPPORTED_PATTERN",
      "unsupported pattern type '" + type + "'; supported: " + BK_PATTERNS.join(", "),
      "Use one of: " + BK_PATTERNS.join(", "), { type: type });
  }
  const def = BK_PATTERN_DEFAULTS[type];
  let colors = def.colors.map((c) => c.slice());
  if (raw.colors !== undefined && raw.colors !== null) {
    if (!Array.isArray(raw.colors) || raw.colors.length !== 2) {
      throw bkFail("INVALID_OPTION",
        "pattern.colors must be an array of two sRGB colors (got " + bkFormatValue(raw.colors) + ")",
        "Pass [colorA, colorB] using hex strings or [r,g,b] arrays in sRGB 0..1",
        { option: "pattern.colors" });
    }
    colors = [
      bkResolveColorSrgb(raw.colors[0], "pattern.colors[0]"),
      bkResolveColorSrgb(raw.colors[1], "pattern.colors[1]")
    ];
  }
  const scaleM = bkResolvePositiveNumber(raw, "scale_m", def.scale_m,
    "Pass the procedural period in object-space metres, greater than zero");
  const detail = bkResolveFiniteNumber(raw, "detail", def.detail, 0, 16,
    "Pass pattern detail from 0 to 16");
  const distortion = bkResolveFiniteNumber(raw, "distortion", def.distortion, 0, 20,
    "Pass pattern distortion from 0 to 20");
  let direction = raw.direction === undefined || raw.direction === null ? def.direction : raw.direction;
  if (typeof direction !== "string" || ["X", "Y", "Z", "DIAGONAL"].indexOf(direction) === -1) {
    throw bkFail("INVALID_OPTION",
      "pattern.direction must be X, Y, Z or DIAGONAL (got " + bkFormatValue(direction) + ")",
      "Choose the grain or band direction", { option: "pattern.direction" });
  }
  const contrast = bkResolveUnitInterval(raw, "contrast", def.contrast,
    "Pass pattern contrast from 0 to 1");
  let rotation = def.rotation_deg.slice();
  if (raw.rotation_deg !== undefined && raw.rotation_deg !== null) {
    rotation = bkResolveVec3(raw.rotation_deg, "pattern.rotation_deg", false,
      "Pass pattern rotation in degrees as [x,y,z]");
  }
  const bumpStrength = bkResolveUnitInterval(raw, "bump_strength", def.bump_strength,
    "Pass pattern bump strength from 0 to 1");
  const bumpDistance = bkResolveNonNegativeNumber(raw, "bump_distance_m", def.bump_distance_m,
    "Pass pattern bump distance in metres");
  return {
    type: type,
    colors: colors,
    scale_m: scaleM,
    detail: detail,
    distortion: distortion,
    direction: direction,
    contrast: contrast,
    rotation_deg: rotation,
    bump_strength: bumpStrength,
    bump_distance_m: bumpDistance
  };
}

function bkTextureAllowedKeys(channel) {
  if (channel === "base_color") {
    return ["path", "uv", "interpolation", "extension", "alpha", "alpha_mode", "mapping"];
  }
  if (channel === "normal") {
    return ["path", "uv", "interpolation", "extension", "strength", "convention", "alpha_mode", "mapping"];
  }
  if (channel === "height") {
    return ["path", "uv", "channel", "interpolation", "extension", "strength", "distance_m", "alpha_mode", "mapping"];
  }
  if (channel === "alpha") {
    return ["path", "uv", "channel", "interpolation", "extension", "alpha_mode", "mapping"];
  }
  return ["path", "uv", "channel", "interpolation", "extension", "alpha_mode", "mapping"];
}

function bkIsAbsolutePath(path) {
  if (typeof path !== "string" || path.length === 0) return false;
  if (path.slice(0, 2) === "//") return false;
  if (path.charAt(0) === "/") return true;
  return /^[A-Za-z]:[\\/]/.test(path);
}

function bkResolveBlenderPath(raw) {
  if (typeof raw !== "string" || raw.length === 0) return null;
  if (bkIsAbsolutePath(raw)) return raw;
  try {
    const abs = bpy.path.abspath(raw);
    if (typeof abs === "string" && bkIsAbsolutePath(abs)) return abs;
  } catch (err) {
    // unresolved blend-relative or working-directory path
  }
  return null;
}

function bkResolveAlphaMode(raw, channel, hasChannelSelector) {
  if (raw.alpha_mode !== undefined && raw.alpha_mode !== null) {
    if (typeof raw.alpha_mode !== "string") {
      throw bkFail("INVALID_OPTION",
        "alpha_mode must be a string (got " + bkFormatValue(raw.alpha_mode) + ")",
        "Use straight, premultiplied, channel_packed or none", { option: "alpha_mode" });
    }
    const key = raw.alpha_mode.toLowerCase();
    const table = {
      straight: "STRAIGHT",
      premultiplied: "PREMUL",
      premul: "PREMUL",
      channel_packed: "CHANNEL_PACKED",
      packed: "CHANNEL_PACKED",
      none: "NONE"
    };
    if (table[key] === undefined) {
      throw bkFail("INVALID_OPTION",
        "alpha_mode must be straight, premultiplied, channel_packed or none (got " + bkFormatValue(raw.alpha_mode) + ")",
        "Use straight, premultiplied, channel_packed or none", { option: "alpha_mode" });
    }
    return table[key];
  }
  if (hasChannelSelector) return "CHANNEL_PACKED";
  if (channel === "base_color" && raw.alpha === true) return "STRAIGHT";
  return "STRAIGHT";
}

function bkResolveTextureSpec(channel, raw) {
  if (!bkIsObject(raw)) {
    throw bkFail("INVALID_OPTION",
      "textures." + channel + " must be an object with an absolute path (got " + bkFormatValue(raw) + ")",
      "Pass {\"path\":\"/absolute/path/to/texture.png\"} for channel " + channel,
      { channel: channel });
  }
  const allowed = bkTextureAllowedKeys(channel);
  const keys = Object.keys(raw);
  for (let i = 0; i < keys.length; i++) {
    if (allowed.indexOf(keys[i]) === -1) {
      throw bkFail("INVALID_PARAMS",
        "unknown textures." + channel + " parameter '" + keys[i] + "'; accepted: " + allowed.join(", "),
        "Remove the unknown key or check docs/material.md for texture channel options",
        { channel: channel, option: keys[i] });
    }
  }
  const path = raw.path;
  if (!bkIsAbsolutePath(path)) {
    throw bkFail("INVALID_TEXTURE_PATH",
      "textures." + channel + ".path must be an absolute file path (got " + bkFormatValue(path) + ")",
      "Pass an absolute path beginning with / so saved scenes do not depend on the working directory",
      { channel: channel, path: path === undefined ? null : path });
  }
  let uv = null;
  if (raw.uv !== undefined && raw.uv !== null) {
    if (typeof raw.uv !== "string" || raw.uv.length === 0) {
      throw bkFail("INVALID_OPTION",
        "textures." + channel + ".uv must be a nonempty UV layer name (got " + bkFormatValue(raw.uv) + ")",
        "Pass the name of an existing UV layer on the target mesh", { channel: channel, option: "uv" });
    }
    uv = raw.uv;
  }
  let selector = null;
  if (raw.channel !== undefined && raw.channel !== null) {
    if (typeof raw.channel !== "string" ||
        ["r", "g", "b", "a", "red", "green", "blue", "alpha"].indexOf(raw.channel.toLowerCase()) === -1) {
      throw bkFail("INVALID_OPTION",
        "textures." + channel + ".channel must be r, g, b or a (got " + bkFormatValue(raw.channel) + ")",
        "Select a packed texture channel with channel: \"r\", \"g\", \"b\" or \"a\"",
        { channel: channel, option: "channel" });
    }
    const map = { red: "r", green: "g", blue: "b", alpha: "a" };
    const lower = raw.channel.toLowerCase();
    selector = map[lower] || lower;
  }
  let interpolation = "Linear";
  if (raw.interpolation !== undefined && raw.interpolation !== null) {
    if (typeof raw.interpolation !== "string") {
      throw bkFail("INVALID_OPTION", "texture interpolation must be a string",
        "Use Linear, Closest, Cubic or Smart", { channel: channel });
    }
    const map = { linear: "Linear", closest: "Closest", cubic: "Cubic", smart: "Smart" };
    const found = map[raw.interpolation.toLowerCase()];
    if (!found) {
      throw bkFail("INVALID_OPTION",
        "textures." + channel + ".interpolation must be Linear, Closest, Cubic or Smart (got " + bkFormatValue(raw.interpolation) + ")",
        "Use Linear, Closest, Cubic or Smart", { channel: channel });
    }
    interpolation = found;
  }
  let extension = "REPEAT";
  if (raw.extension !== undefined && raw.extension !== null) {
    if (typeof raw.extension !== "string") {
      throw bkFail("INVALID_OPTION", "texture extension must be a string",
        "Use REPEAT, EXTEND, CLIP or MIRROR", { channel: channel });
    }
    const map = { repeat: "REPEAT", extend: "EXTEND", clip: "CLIP", mirror: "MIRROR" };
    const found = map[raw.extension.toLowerCase()];
    if (!found) {
      throw bkFail("INVALID_OPTION",
        "textures." + channel + ".extension must be REPEAT, EXTEND, CLIP or MIRROR (got " + bkFormatValue(raw.extension) + ")",
        "Use REPEAT, EXTEND, CLIP or MIRROR", { channel: channel });
    }
    extension = found;
  }
  let alpha = false;
  if (raw.alpha !== undefined && raw.alpha !== null) {
    if (typeof raw.alpha !== "boolean") {
      throw bkFail("INVALID_OPTION",
        "textures." + channel + ".alpha must be a boolean (got " + bkFormatValue(raw.alpha) + ")",
        "Pass true to drive Principled Alpha from this image's alpha channel", { channel: channel });
    }
    alpha = raw.alpha;
  }
  let strength = null;
  if (channel === "normal") {
    strength = bkResolveUnitInterval(raw, "strength", 1,
      "Pass normal map strength from 0 to 1");
  } else if (channel === "height") {
    strength = bkResolveUnitInterval(raw, "strength", 0.5,
      "Pass height bump strength from 0 to 1");
  }
  let distanceM = null;
  if (channel === "height") {
    distanceM = bkResolvePositiveNumber(raw, "distance_m", 0.001,
      "Pass height bump distance in metres, greater than zero");
  }
  let convention = null;
  if (channel === "normal") {
    convention = "+Y";
    if (raw.convention !== undefined && raw.convention !== null) {
      if (typeof raw.convention !== "string") {
        throw bkFail("INVALID_OPTION", "normal convention must be a string",
          "Use +Y (OpenGL tangent space)", { channel: channel });
      }
      const norm = raw.convention.trim().toLowerCase();
      if (norm === "+y" || norm === "opengl" || norm === "opengl+y" || norm === "opengl +y") {
        convention = "+Y";
      } else {
        throw bkFail("UNSUPPORTED_NORMAL_CONVENTION",
          "normal map convention '" + raw.convention + "' is not supported; +Y (OpenGL) is required",
          "Convert the tangent-space normal map to +Y (OpenGL) before assigning it",
          { channel: channel, convention: raw.convention });
      }
    }
  }
  let mapping = null;
  if (raw.mapping !== undefined && raw.mapping !== null) {
    if (!bkIsObject(raw.mapping)) {
      throw bkFail("INVALID_OPTION",
        "textures." + channel + ".mapping must be an object (got " + bkFormatValue(raw.mapping) + ")",
        "Pass location, rotation_deg and scale arrays", { channel: channel });
    }
    bkValidateKeys(raw.mapping, ["location", "rotation_deg", "scale"], "texture mapping parameter");
    mapping = {
      location: raw.mapping.location === undefined || raw.mapping.location === null
        ? [0, 0, 0] : bkResolveVec3(raw.mapping.location, "mapping.location", false, "Pass UV offset as [u,v,w]"),
      rotation_deg: raw.mapping.rotation_deg === undefined || raw.mapping.rotation_deg === null
        ? [0, 0, 0] : bkResolveVec3(raw.mapping.rotation_deg, "mapping.rotation_deg", false, "Pass UV rotation in degrees as [x,y,z]"),
      scale: raw.mapping.scale === undefined || raw.mapping.scale === null
        ? [1, 1, 1] : bkResolveVec3(raw.mapping.scale, "mapping.scale", false, "Pass UV scale as [u,v,w]")
    };
    if (mapping.scale[0] === 0 || mapping.scale[1] === 0 || mapping.scale[2] === 0) {
      throw bkFail("INVALID_OPTION", "textures." + channel + ".mapping.scale components must be nonzero",
        "Pass nonzero UV scale values", { channel: channel });
    }
  }
  const hasChannelSelector = selector !== null;
  const colorspace = BK_COLORSPACE[channel];
  const alphaMode = bkResolveAlphaMode(raw, channel, hasChannelSelector);
  return {
    path: path,
    uv: uv,
    channel: selector,
    interpolation: interpolation,
    extension: extension,
    alpha: alpha,
    alpha_mode: alphaMode,
    strength: strength,
    distance_m: distanceM,
    convention: convention,
    colorspace: colorspace,
    mapping: mapping
  };
}

const BK_EFFECT_DEFAULTS = {
  blend: { color: [0.501961, 0.501961, 0.501961], amount: 0.5, mode: "mix", scale_m: 0.1, detail: 2 },
  scratches: { color: [0.847059, 0.847059, 0.847059], amount: 0.35, scale_m: 0.08, depth_m: 0.0008, roughness: 0.65, direction: "X" },
  edge_wear: { color: [0.839216, 0.807843, 0.752941], amount: 0.5, scale_m: 0.06, depth_m: 0.0005, roughness: 0.7 },
  rust: {
    color: [0.541176, 0.231373, 0.086275], dark_color: [0.305882, 0.141176, 0.062745],
    amount: 0.4, scale_m: 0.06, depth_m: 0.001, roughness: 0.85, metallic: 0
  },
  dirt: { color: [0.164706, 0.129412, 0.094118], amount: 0.25, scale_m: 0.05, depth_m: 0.0004, ao_distance_m: 0.05, roughness: 0.85 }
};

const BK_EFFECT_KEYS = {
  blend: ["type", "color", "amount", "mode", "scale_m", "detail"],
  scratches: ["type", "color", "amount", "scale_m", "depth_m", "roughness", "direction"],
  edge_wear: ["type", "color", "amount", "scale_m", "depth_m", "roughness"],
  rust: ["type", "color", "dark_color", "amount", "scale_m", "depth_m", "roughness", "metallic"],
  dirt: ["type", "color", "amount", "scale_m", "depth_m", "ao_distance_m", "roughness"]
};

function bkResolveEffect(raw, index) {
  const field = "effects[" + index + "]";
  if (!bkIsObject(raw)) {
    throw bkFail("INVALID_OPTION",
      field + " must be an object with a type (got " + bkFormatValue(raw) + ")",
      "Pass an effect such as {\"type\":\"scratches\",\"amount\":0.3,\"scale_m\":0.08}",
      { effect_index: index });
  }
  const type = raw.type;
  if (typeof type !== "string" || BK_EFFECTS.indexOf(type) === -1) {
    if (typeof type !== "string") {
      throw bkFail("INVALID_OPTION", field + ".type must be a string (got " + bkFormatValue(type) + ")",
        "Use one of: " + BK_EFFECTS.join(", "), { effect_index: index });
    }
    throw bkFail("UNSUPPORTED_EFFECT",
      "unsupported effect type '" + type + "'; supported: " + BK_EFFECTS.join(", "),
      "Use one of: " + BK_EFFECTS.join(", "), { effect_index: index, type: type });
  }
  const keys = Object.keys(raw);
  const allowed = BK_EFFECT_KEYS[type];
  for (let i = 0; i < keys.length; i++) {
    if (allowed.indexOf(keys[i]) === -1) {
      throw bkFail("INVALID_PARAMS",
        "unknown " + field + " parameter '" + keys[i] + "'; accepted: " + allowed.join(", "),
        "Remove the unknown key or check docs/material.md for effect options",
        { effect_index: index, option: keys[i] });
    }
  }
  const def = BK_EFFECT_DEFAULTS[type];
  const out = { type: type };
  out.color = bkResolveColorSrgbWithDefault(raw, "color", def.color, "Pass the effect color in sRGB");
  out.amount = bkResolveUnitInterval(raw, "amount", def.amount, "Pass effect amount from 0 to 1");
  out.scale_m = bkResolvePositiveNumber(raw, "scale_m", def.scale_m, "Pass effect scale in metres, greater than zero");
  out.depth_m = bkResolveNonNegativeNumber(raw, "depth_m", def.depth_m, "Pass effect bump depth in metres");
  if (type === "blend") {
    let mode = raw.mode === undefined || raw.mode === null ? def.mode : raw.mode;
    if (typeof mode !== "string") {
      throw bkFail("INVALID_OPTION", field + ".mode must be a string",
        "Use mix, multiply, add or screen", { effect_index: index });
    }
    mode = mode.toLowerCase();
    if (["mix", "multiply", "add", "screen"].indexOf(mode) === -1) {
      throw bkFail("INVALID_OPTION",
        field + ".mode must be mix, multiply, add or screen (got " + bkFormatValue(raw.mode) + ")",
        "Use mix, multiply, add or screen", { effect_index: index });
    }
    out.mode = mode;
    out.detail = bkResolveFiniteNumber(raw, "detail", def.detail, 0, 16, "Pass blend mask detail from 0 to 16");
  } else if (type === "scratches") {
    let direction = raw.direction === undefined || raw.direction === null ? def.direction : raw.direction;
    if (typeof direction !== "string" || ["X", "Y", "Z"].indexOf(direction) === -1) {
      throw bkFail("INVALID_OPTION", field + ".direction must be X, Y or Z",
        "Choose the scratch line direction", { effect_index: index });
    }
    out.direction = direction;
    out.roughness = bkResolveUnitInterval(raw, "roughness", def.roughness, "Pass scratch roughness target from 0 to 1");
  } else if (type === "edge_wear") {
    out.roughness = bkResolveUnitInterval(raw, "roughness", def.roughness, "Pass edge wear roughness target from 0 to 1");
  } else if (type === "rust") {
    out.dark_color = bkResolveColorSrgbWithDefault(raw, "dark_color", def.dark_color, "Pass the dark rust color in sRGB");
    out.roughness = bkResolveUnitInterval(raw, "roughness", def.roughness, "Pass rust roughness target from 0 to 1");
    out.metallic = bkResolveUnitInterval(raw, "metallic", def.metallic, "Pass rust metallic target from 0 to 1");
  } else {
    out.ao_distance_m = bkResolvePositiveNumber(raw, "ao_distance_m", def.ao_distance_m,
      "Pass dirt AO distance in metres, greater than zero");
    out.roughness = bkResolveUnitInterval(raw, "roughness", def.roughness, "Pass dirt roughness target from 0 to 1");
  }
  return out;
}

function bkPresetBaseSpec(preset) {
  const def = BK_PRESET_DEFS[preset];
  const spec = {
    preset: preset,
    textures: {},
    pattern: def.pattern === null ? null : bkResolvePattern(def.pattern, "preset.pattern"),
    effects: []
  };
  for (let i = 0; i < BK_PBR_KEYS.length; i++) {
    const key = BK_PBR_KEYS[i];
    const value = def[key];
    spec[key] = Array.isArray(value) ? value.slice() : value;
  }
  return spec;
}

function bkGenericBaseSpec() {
  const spec = { preset: null, textures: {}, pattern: null, effects: [] };
  for (let i = 0; i < BK_PBR_KEYS.length; i++) {
    const key = BK_PBR_KEYS[i];
    const value = BK_PBR_DEFAULTS[key];
    spec[key] = Array.isArray(value) ? value.slice() : value;
  }
  return spec;
}

function bkResolvePbrField(key, raw) {
  if (key === "base_color") return bkResolveColorSrgb(raw.base_color, "base_color");
  if (key === "emission_color") return bkResolveColorSrgb(raw.emission_color, "emission_color");
  if (key === "subsurface_radius") return bkResolveVec3(raw.subsurface_radius, "subsurface_radius", true,
    "Pass positive relative subsurface radii as [r,g,b]");
  if (key === "ior") return bkResolveFiniteNumber(raw, "ior", 1.5, 1, 3, "Pass IOR from 1 to 3");
  if (key === "subsurface_scale_m") return bkResolvePositiveNumber(raw, "subsurface_scale_m", 0.001,
    "Pass subsurface scale in metres, greater than zero");
  if (key === "emission_strength") return bkResolveFiniteNumber(raw, "emission_strength", 0, 0, null,
    "Pass emission strength >= 0");
  return bkResolveUnitInterval(raw, key, BK_PBR_DEFAULTS[key]);
}

function bkResolveMaterialSpec(raw, existingSpec, op) {
  let spec;
  if (raw.preset !== undefined && raw.preset !== null) {
    if (typeof raw.preset !== "string") {
      throw bkFail("INVALID_OPTION", "preset must be a string (got " + bkFormatValue(raw.preset) + ")",
        "Use one of: " + BK_PRESETS.join(", "), { option: "preset" });
    }
    if (BK_PRESETS.indexOf(raw.preset) === -1) {
      throw bkFail("UNSUPPORTED_PRESET",
        "unsupported preset '" + raw.preset + "'; supported: " + BK_PRESETS.join(", "),
        "Use one of: " + BK_PRESETS.join(", "), { preset: raw.preset });
    }
    spec = bkPresetBaseSpec(raw.preset);
  } else if (existingSpec !== null && existingSpec !== undefined) {
    spec = bkDeepClone(existingSpec);
  } else {
    spec = bkGenericBaseSpec();
  }
  if (!bkIsObject(spec.textures)) spec.textures = {};
  if (!Array.isArray(spec.effects)) spec.effects = [];
  if (spec.pattern === undefined) spec.pattern = null;

  for (let i = 0; i < BK_PBR_KEYS.length; i++) {
    const key = BK_PBR_KEYS[i];
    if (raw[key] !== undefined && raw[key] !== null) {
      spec[key] = bkResolvePbrField(key, raw);
    }
  }

  let explicitBaseTexture = false;
  let explicitPattern = false;
  if (raw.pattern !== undefined && raw.pattern !== null) explicitPattern = true;
  if (raw.textures !== undefined && raw.textures !== null) {
    if (!bkIsObject(raw.textures)) {
      throw bkFail("INVALID_OPTION",
        "textures must be an object mapping channels to texture specs (got " + bkFormatValue(raw.textures) + ")",
        "Pass textures keyed by base_color, metallic, roughness, normal, ao, emission, alpha or height",
        { option: "textures" });
    }
    if (raw.textures.base_color !== undefined && raw.textures.base_color !== null) explicitBaseTexture = true;
  }
  if (explicitBaseTexture && explicitPattern) {
    throw bkFail("INVALID_OPTION",
      "textures.base_color and pattern are mutually exclusive",
      "Use textures.base_color for an image base color or pattern for procedural base color; set the other to null to replace it",
      { option: "textures.base_color" });
  }

  if (raw.textures !== undefined) {
    if (raw.textures === null) {
      spec.textures = {};
    } else {
      const tkeys = Object.keys(raw.textures);
      for (let i = 0; i < tkeys.length; i++) {
        const channel = tkeys[i];
        if (BK_TEXTURE_CHANNELS.indexOf(channel) === -1) {
          throw bkFail("INVALID_PARAMS",
            "unknown texture channel '" + channel + "'; accepted: " + BK_TEXTURE_CHANNELS.join(", "),
            "Use base_color, metallic, roughness, normal, ao, emission, alpha or height",
            { channel: channel });
        }
        if (raw.textures[channel] === null) {
          delete spec.textures[channel];
        } else {
          spec.textures[channel] = bkResolveTextureSpec(channel, raw.textures[channel]);
        }
      }
    }
  }

  if (raw.pattern !== undefined) {
    if (raw.pattern === null) {
      spec.pattern = null;
    } else {
      spec.pattern = bkResolvePattern(raw.pattern, "pattern");
    }
  }
  if (spec.textures.base_color && explicitBaseTexture) {
    spec.pattern = null;
  } else if (spec.pattern && explicitPattern) {
    delete spec.textures.base_color;
  }
  if (spec.pattern && spec.textures.base_color) {
    throw bkFail("INVALID_OPTION",
      "base_color texture and procedural pattern cannot both drive Base Color",
      "Set textures.base_color or pattern to null, or keep only one",
      { option: "pattern" });
  }

  if (raw.effects !== undefined) {
    if (raw.effects === null) {
      spec.effects = [];
    } else {
      if (!Array.isArray(raw.effects)) {
        throw bkFail("INVALID_OPTION",
          "effects must be an array of effect objects (got " + bkFormatValue(raw.effects) + ")",
          "Pass effects such as [{\"type\":\"scratches\"},{\"type\":\"rust\"}]", { option: "effects" });
      }
      if (raw.effects.length > BK_MAX_EFFECTS) {
        throw bkFail("INVALID_OPTION",
          "effects has " + raw.effects.length + " entries; maximum is " + BK_MAX_EFFECTS,
          "Split the material into base PBR plus at most " + BK_MAX_EFFECTS + " effects",
          { count: raw.effects.length });
      }
      const effects = [];
      for (let i = 0; i < raw.effects.length; i++) effects.push(bkResolveEffect(raw.effects[i], i));
      spec.effects = effects;
    }
  }

  if (spec.preset === undefined) spec.preset = null;
  if (op === "update" && raw.preset === undefined && existingSpec && existingSpec.preset !== undefined) {
    spec.preset = existingSpec.preset;
  }
  return spec;
}

// ---------------------------------------------------------------------------
// Scene, target, mesh and material inspection
// ---------------------------------------------------------------------------

function bkIdValue(raw) {
  if (raw === undefined || raw === null) return null;
  if (typeof raw === "string" || typeof raw === "boolean") return raw;
  if (typeof raw === "number") return Number.isFinite(raw) ? bkClean(raw) : String(raw);
  if (typeof raw === "object" && raw !== null && typeof raw.name === "string") return raw.name;
  return String(raw);
}

function bkLabelValue(ob, raw) {
  if (raw === undefined || raw === null) return ob.name;
  if (typeof raw === "string") return raw;
  if (typeof raw === "number" || typeof raw === "boolean") return String(raw);
  if (typeof raw === "object" && raw !== null && typeof raw.name === "string") return raw.name;
  return String(raw);
}

function bkUnitScale() {
  const settings = C.scene.unit_settings;
  if (
    settings !== null &&
    settings !== undefined &&
    settings.system === "METRIC" &&
    bkIsFiniteNumber(settings.scale_length) &&
    settings.scale_length > 0
  ) {
    return settings.scale_length;
  }
  return 1;
}

function bkSceneObjects() {
  const objects = [];
  const seen = new Set();
  const add = (ob) => {
    if (ob === null || ob === undefined || seen.has(ob.name)) return;
    seen.add(ob.name);
    objects.push(ob);
  };
  for (const ob of C.scene.objects) {
    if (ob.type !== "MESH") continue;
    add(ob);
    let parent = ob.parent;
    while (parent !== null && parent !== undefined) {
      if (parent.type === "EMPTY") add(parent);
      parent = parent.parent;
    }
  }
  objects.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  return objects;
}

function bkResolveMeshPart(rawId, field) {
  const objects = bkSceneObjects();
  const matches = [];
  for (let i = 0; i < objects.length; i++) {
    const id = bkIdValue(objects[i]["bk_id"]);
    if (typeof id === "string" && id === rawId) matches.push(objects[i]);
  }
  if (matches.length === 0) {
    throw bkFail("TARGET_NOT_FOUND",
      field + " bk_id '" + rawId + "' did not match any scene part",
      "Use scripts/inspect.js to list part ids; managed ids are nonempty strings on bk_id",
      { target: rawId });
  }
  if (matches.length > 1) {
    const names = matches.slice(0, 8).map((ob) => ob.name);
    throw bkFail("DUPLICATE_TARGET_ID",
      field + " bk_id '" + rawId + "' matches " + matches.length + " parts: " + names.join(", "),
      "Make bk_id unique before assigning materials; duplicated single-part matches are rejected",
      { names: names, count: matches.length });
  }
  const source = matches[0];
  if (source.type !== "MESH") {
    throw bkFail("TARGET_NOT_MESH",
      field + " bk_id '" + rawId + "' names " + source.type + " '" + source.name + "', not a mesh",
      "Choose a MESH part with material slots; empties have no faces to shade",
      { target: rawId, name: source.name, type: source.type });
  }
  return source;
}

function bkIdCharValid(ch) {
  const code = ch.charCodeAt(0);
  return (code >= 48 && code <= 57) || (code >= 65 && code <= 90) ||
    (code >= 97 && code <= 122) || code === 46 || code === 95 || code === 45;
}

function bkSlug(text) {
  let out = "";
  let lastUnderscore = false;
  for (let i = 0; i < text.length && out.length < 24; i++) {
    const ch = text.charAt(i);
    if (bkIdCharValid(ch)) {
      out += ch;
      lastUnderscore = false;
    } else if (!lastUnderscore && out.length > 0) {
      out += "_";
      lastUnderscore = true;
    }
  }
  while (out.length > 0 && out.charAt(out.length - 1) === "_") out = out.slice(0, out.length - 1);
  return out.length > 0 ? out.slice(0, 24) : "part";
}

function bkHash8(text) {
  let h = 0x811c9dc5 >>> 0;
  for (let i = 0; i < text.length; i++) {
    h ^= text.charCodeAt(i);
    h = Math.imul(h, 0x01000193) >>> 0;
  }
  let hex = (h >>> 0).toString(16);
  while (hex.length < 8) hex = "0" + hex;
  return hex;
}

function bkTruncateName(text, max) {
  if (text.length <= max) return text;
  return text.slice(0, max);
}

function bkMaterialBkId(name) {
  return BK_ID_BASE + "/material/" + name;
}

function bkPartInfo(ob, id) {
  const me = ob.data;
  let label = bkLabelValue(ob, ob["bk_label"]);
  if (typeof label !== "string" || label.length === 0) label = ob.name;
  const info = {
    id: id,
    name: ob.name,
    label: label,
    type: "MESH",
    mesh_name: me.name,
    mesh_users: me.users,
    vertices: me.vertices.length,
    faces: me.polygons.length
  };
  return info;
}

function bkMeshSlots(ob, me) {
  const slots = [];
  const slotCount = ob.material_slots.length;
  for (let i = 0; i < slotCount; i++) {
    const slot = ob.material_slots[i];
    const dataMat = i < me.materials.length ? me.materials[i] : null;
    const effective = slot.material;
    slots.push({
      index: i,
      link: slot.link,
      name: effective !== null && effective !== undefined ? effective.name : null,
      material: effective,
      data_material: dataMat,
      slot_name: typeof slot.name === "string" ? slot.name : null
    });
  }
  return slots;
}


function bkUvLayerNames(me) {
  const names = [];
  for (let i = 0; i < me.uv_layers.length; i++) names.push(me.uv_layers[i].name);
  return names;
}

function bkMeshInfo(ob) {
  const me = ob.data;
  const nf = me.polygons.length;
  const idx = new Int32Array(nf);
  if (nf > 0) me.polygons.foreach_get("material_index", idx);
  const slots = bkMeshSlots(ob, me);
  const counts = new Array(slots.length).fill(0);
  for (let i = 0; i < nf; i++) {
    const s = idx[i];
    if (s >= 0 && s < counts.length) counts[s]++;
  }
  return {
    object: ob,
    mesh: me,
    face_count: nf,
    face_indices: idx,
    slots: slots,
    slot_face_counts: counts,
    uv_layers: bkUvLayerNames(me)
  };
}

function bkEffectiveMaterial(meshInfo, slotIndex) {
  if (slotIndex < 0 || slotIndex >= meshInfo.slots.length) return null;
  return meshInfo.slots[slotIndex].material;
}

function bkInputDefault(socket) {
  if (!socket) return null;
  try {
    const value = socket.default_value;
    if (value === null || value === undefined) return null;
    if (typeof value === "number" || typeof value === "string" || typeof value === "boolean") return value;
    if (typeof value === "object") {
      try {
        const arr = Array.from(value);
        return arr.map((v) => bkIsFiniteNumber(v) ? bkClean(v) : v);
      } catch (err) {
        return null;
      }
    }
  } catch (err) {
    return null;
  }
  return null;
}

function bkFindNodeByType(tree, type) {
  for (const node of tree.nodes) {
    if (node.type === type) return node;
  }
  return null;
}

function bkInputLinkTo(tree, node, input) {
  for (const link of tree.links) {
    if (link.to_node === node && link.to_socket === input) return link;
  }
  return null;
}

function bkActivePrincipled(tree) {
  if (!tree) return null;
  let chosen = null;
  for (const node of tree.nodes) {
    if (node.type !== "OUTPUT_MATERIAL") continue;
    let isActive = false;
    try { isActive = node.is_active_output === true; } catch (err) { isActive = false; }
    if (isActive) {
      chosen = node;
      break;
    }
    if (chosen === null) chosen = node;
  }
  if (chosen === null) return null;
  const surface = chosen.inputs.get("Surface");
  if (!surface) return null;
  const link = bkInputLinkTo(tree, chosen, surface);
  if (!link || !link.from_node || link.from_node.type !== "BSDF_PRINCIPLED") return null;
  return link.from_node;
}


function bkMaterialNodeSummary(mat) {
  const out = {
    use_nodes: !!mat.use_nodes,
    node_count: 0,
    link_count: 0,
    node_types: [],
    nodes: []
  };
  if (!mat.use_nodes || !mat.node_tree) return out;
  const tree = mat.node_tree;
  out.node_count = tree.nodes.length;
  out.link_count = tree.links.length;
  const typeCount = {};
  for (const node of tree.nodes) {
    typeCount[node.type] = (typeCount[node.type] || 0) + 1;
    if (out.nodes.length < 64) out.nodes.push({ name: node.name, type: node.type });
  }
  out.node_types = Object.keys(typeCount).sort();
  out.type_counts = typeCount;
  return out;
}

function bkReadImageInfo(image) {
  if (!image) return null;
  let path = null;
  try { path = image.filepath_raw || image.filepath || null; } catch (err) { path = null; }
  let resolved = path;
  if (typeof path === "string" && path.length > 0) {
    const abs = bkResolveBlenderPath(path);
    if (abs !== null) resolved = abs;
  }
  let colorspace = null;
  try { colorspace = image.colorspace_settings ? image.colorspace_settings.name : null; } catch (err) { colorspace = null; }
  let alphaMode = null;
  try { alphaMode = image.alpha_mode || null; } catch (err) { alphaMode = null; }
  let packed = false;
  try {
    packed = (image.packed_file !== null && image.packed_file !== undefined) ||
      (image.packed_files !== null && image.packed_files !== undefined && image.packed_files.length > 0);
  } catch (err) {
    packed = false;
  }
  let size = null;
  try { size = [image.size[0], image.size[1]]; } catch (err) { size = null; }
  let dirty = false;
  try { dirty = !!image.is_dirty; } catch (err) { dirty = false; }
  let source = null;
  try { source = image.source; } catch (err) { source = null; }
  return {
    name: image.name,
    filepath_raw: path,
    resolved_path: resolved,
    source: source,
    packed: packed,
    dirty: dirty,
    size: size,
    missing: size === null || size[0] <= 0 || size[1] <= 0,
    colorspace: colorspace,
    alpha_mode: alphaMode,
    channels: (() => { try { return image.channels; } catch (err) { return null; } })()
  };
}

function bkDescribeMaterial(mat, uvLayers) {
  const summary = bkMaterialNodeSummary(mat);
  const out = {
    name: mat.name,
    bk_id: (() => {
      const id = bkIdValue(mat["bk_id"]);
      return typeof id === "string" ? id : null;
    })(),
    users: mat.users,
    use_fake_user: !!mat.use_fake_user,
    preset: (() => {
      const value = mat["bk_preset"];
      return typeof value === "string" ? value : null;
    })(),
    generator: (() => {
      const value = mat["bk_generator"];
      return typeof value === "string" ? value : null;
    })(),
    normal_convention: "OpenGL +Y",
    node_count: summary.node_count,
    link_count: summary.link_count,
    node_types: summary.node_types,
    nodes: summary.nodes,
    images: [],
    channels: {},
    pbr: {},
    uv_layers: uvLayers.slice(),
    texture_uvs: [],
    packed: null,
    alpha: { source: "value", alpha_mode: "STRAIGHT", value: 1 },
    losses_hint: null
  };
  try {
    const preset = mat["bk_preset"];
    if (typeof preset === "string") out.preset = preset;
    const generator = mat["bk_generator"];
    if (typeof generator === "string") out.generator = generator;
    const packedRaw = mat["bk_packed"];
    if (typeof packedRaw === "string" && packedRaw.length > 0) {
      try { out.packed = JSON.parse(packedRaw); } catch (err) { out.packed = null; }
    }
  } catch (err) {
    // ignore missing custom properties
  }
  let storedAlpha = null;
  try {
    const alphaRaw = mat["bk_alpha"];
    if (typeof alphaRaw === "string" && alphaRaw.length > 0) {
      const parsedAlpha = JSON.parse(alphaRaw);
      if (bkIsObject(parsedAlpha)) storedAlpha = parsedAlpha;
    }
  } catch (err) {
    storedAlpha = null;
  }
  if (!mat.use_nodes || !mat.node_tree) return out;
  const tree = mat.node_tree;
  const bsdf = bkActivePrincipled(tree) || bkFindNodeByType(tree, "BSDF_PRINCIPLED");
  const normalNode = bkFindNodeByType(tree, "NORMAL_MAP");
  if (normalNode) {
    let space = null;
    try { space = normalNode.space; } catch (err) { space = null; }
    let uv = null;
    try { uv = typeof normalNode.uv_map === "string" && normalNode.uv_map.length > 0 ? normalNode.uv_map : null; } catch (err) { uv = null; }
    out.normal_map = { name: normalNode.name, space: space, uv_map: uv, convention: "+Y" };
    if (uv) out.texture_uvs.push(uv);
  }
  const seenImages = new Set();
  for (const node of tree.nodes) {
    if (node.type === "TEX_IMAGE" && node.image) {
      const info = bkReadImageInfo(node.image);
      info.node = node.name;
      if (!seenImages.has(info.name + "|" + info.resolved_path)) {
        seenImages.add(info.name + "|" + info.resolved_path);
        out.images.push(info);
      }
      try {
        if (typeof node.interpolation === "string") info.interpolation = node.interpolation;
        if (typeof node.extension === "string") info.extension = node.extension;
      } catch (err) {
        // ignore
      }
    }
    if (node.type === "UVMAP") {
      try {
        if (typeof node.uv_map === "string" && node.uv_map.length > 0 && out.texture_uvs.indexOf(node.uv_map) === -1) {
          out.texture_uvs.push(node.uv_map);
        }
      } catch (err) {
        // ignore
      }
    }
  }
  if (bsdf) {
    const read = (name) => {
      const socket = bsdf.inputs.get(name);
      if (!socket) return { linked: false, value: null, source: null };
      const link = bkInputLinkTo(tree, bsdf, socket);
      if (!link) return { linked: false, value: bkInputDefault(socket), source: null };
      const from = link.from_node;
      const entry = { linked: true, value: bkInputDefault(socket), source_node: from.name, source_type: from.type, source_socket: link.from_socket.name };
      if (from.type === "TEX_IMAGE" && from.image) {
        const info = bkReadImageInfo(from.image);
        entry.image = info;
        entry.source_type = "TEX_IMAGE";
      } else if (from.type === "NORMAL_MAP") {
        entry.space = (() => { try { return from.space; } catch (err) { return null; } })();
        const colorLink = bkInputLinkTo(tree, from, from.inputs.get("Color"));
        if (colorLink && colorLink.from_node.type === "TEX_IMAGE" && colorLink.from_node.image) {
          entry.image = bkReadImageInfo(colorLink.from_node.image);
        }
      } else if (from.type === "SEPARATE_COLOR") {
        const colorLink = bkInputLinkTo(tree, from, from.inputs.get("Color"));
        if (colorLink && colorLink.from_node.type === "TEX_IMAGE" && colorLink.from_node.image) {
          entry.image = bkReadImageInfo(colorLink.from_node.image);
          entry.channel = link.from_socket.name === "Red" ? "r" : (link.from_socket.name === "Green" ? "g" : "b");
        }
      } else if (from.type === "RGB_TO_BW") {
        const colorLink = bkInputLinkTo(tree, from, from.inputs.get("Color"));
        if (colorLink && colorLink.from_node.type === "TEX_IMAGE" && colorLink.from_node.image) {
          entry.image = bkReadImageInfo(colorLink.from_node.image);
        }
      }
      return entry;
    };
    const pbrNames = {
      base_color: "Base Color",
      metallic: "Metallic",
      roughness: "Roughness",
      ior: "IOR",
      alpha: "Alpha",
      specular: "Specular IOR Level",
      transmission: "Transmission Weight",
      coat: "Coat Weight",
      coat_roughness: "Coat Roughness",
      sheen: "Sheen Weight",
      sheen_roughness: "Sheen Roughness",
      subsurface: "Subsurface Weight",
      subsurface_scale_m: "Subsurface Scale",
      subsurface_radius: "Subsurface Radius",
      emission_color: "Emission Color",
      emission_strength: "Emission Strength",
      anisotropic: "Anisotropic"
    };
    const pkeys = Object.keys(pbrNames);
    for (let i = 0; i < pkeys.length; i++) {
      const key = pkeys[i];
      const socket = bsdf.inputs.get(pbrNames[key]);
      if (!socket) continue;
      const entry = read(pbrNames[key]);
      let value = entry.value;
      if ((key === "base_color" || key === "emission_color") && Array.isArray(value) && value.length >= 3) {
        value = bkLinearToSrgb([bkClamp01(value[0]), bkClamp01(value[1]), bkClamp01(value[2])]);
        entry.srgb = value;
      }
      out.pbr[key] = { linked: entry.linked, value: value, srgb: entry.srgb || null, source_node: entry.source_node || null, source_type: entry.source_type || null, channel: entry.channel || null, image: entry.image || null };
      if (entry.linked) out.channels[key] = entry;
    }
    const alphaEntry = out.pbr.alpha;
    if (alphaEntry) {
      if (alphaEntry.linked && alphaEntry.image) {
        out.alpha = {
          source: alphaEntry.channel ? "texture_channel" : "texture_alpha",
          alpha_mode: alphaEntry.image.alpha_mode,
          path: alphaEntry.image.resolved_path,
          channel: alphaEntry.channel || null,
          value: alphaEntry.value
        };
      } else if (alphaEntry.linked && alphaEntry.source_type === "TEX_IMAGE") {
        out.alpha = { source: "texture_alpha", alpha_mode: "STRAIGHT", path: alphaEntry.image ? alphaEntry.image.resolved_path : null, value: alphaEntry.value };
      } else {
        out.alpha = { source: "value", alpha_mode: "STRAIGHT", value: alphaEntry.value === null ? 1 : alphaEntry.value };
      }
      if (storedAlpha !== null) {
        storedAlpha.path_resolved = out.alpha.path || storedAlpha.path_resolved || null;
        storedAlpha.linked = !!alphaEntry.linked;
        out.alpha = storedAlpha;
      }
    }
    if (out.channels.base_color && out.channels.base_color.image) {
      out.channels.base_color = {
        source: "texture",
        colorspace: out.channels.base_color.image.colorspace,
        image: out.channels.base_color.image,
        linked: true
      };
    } else if (out.pbr.base_color && out.pbr.base_color.linked) {
      out.channels.base_color = {
        source: "node",
        source_type: out.pbr.base_color.source_type,
        source_node: out.pbr.base_color.source_node,
        color_srgb: out.pbr.base_color.srgb,
        linked: true
      };
    } else {
      out.channels.base_color = {
        source: "value",
        color_srgb: out.pbr.base_color ? out.pbr.base_color.srgb : null,
        linked: false
      };
    }
    const channelKeys = ["metallic", "roughness", "ao", "normal", "emission", "alpha", "height"];
    for (let i = 0; i < channelKeys.length; i++) {
      const key = channelKeys[i];
      if (key === "base_color" || out.channels[key]) continue;
      if (key === "normal" && out.normal_map) {
        out.channels.normal = { source: "normal_map", convention: "+Y", space: out.normal_map.space, uv: out.normal_map.uv_map };
      } else if (key === "emission" && out.pbr.emission_color && out.pbr.emission_color.linked) {
        out.channels.emission = { source: "texture", image: out.pbr.emission_color.image };
      } else {
        out.channels[key] = { source: "value" };
      }
    }
    if (out.pbr.metallic && out.pbr.metallic.image) {
      out.channels.metallic = { source: "texture", image: out.pbr.metallic.image, channel: out.pbr.metallic.channel || null, colorspace: out.pbr.metallic.image.colorspace };
    }
    if (out.pbr.roughness && out.pbr.roughness.image) {
      out.channels.roughness = { source: "texture", image: out.pbr.roughness.image, channel: out.pbr.roughness.channel || null, colorspace: out.pbr.roughness.image.colorspace };
    }
  }
  const types = summary.node_types;
  const procedural = [];
  for (let i = 0; i < types.length; i++) {
    if (BK_PORTABLE_NODES.indexOf(types[i]) === -1) procedural.push(types[i]);
  }
  out.procedural_node_types = procedural.sort();
  return out;
}

function bkBuildLosses(report, captureNotes) {
  const losses = [];
  if (report && report.procedural_node_types && report.procedural_node_types.length > 0) {
    losses.push({
      format: "glb",
      kind: "procedural_shader_nodes",
      detail: "procedural shader nodes (" + report.procedural_node_types.join(", ") +
        ") are stored in the .blend shader graph and will be reduced or lost in glTF export; scripts/material.js does not bake maps",
      nodes: report.procedural_node_types.slice()
    });
  }
  if (captureNotes && captureNotes.length > 0) {
    for (let i = 0; i < captureNotes.length; i++) losses.push(captureNotes[i]);
  }
  return losses;
}

function bkBuildChecks(plan, report, cowInfo) {
  const checks = [];
  const s = plan.spec;
  if (s) {
    const texKeys = Object.keys(s.textures || {});
    for (let i = 0; i < texKeys.length; i++) {
      const channel = texKeys[i];
      const t = s.textures[channel];
      let actual = null;
      if (report && report.images) {
        for (let j = 0; j < report.images.length; j++) {
          if (report.images[j].resolved_path === t.path || report.images[j].filepath_raw === t.path) {
            actual = report.images[j].colorspace;
            break;
          }
        }
        if (actual === null && channel === "base_color" && report.channels && report.channels.base_color && report.channels.base_color.image) {
          actual = report.channels.base_color.image.colorspace;
        }
      }
      checks.push({
        rule: "material.texture_colorspace",
        status: actual === t.colorspace ? "pass" : "warn",
        severity: "required",
        part: plan.params.part,
        material: report ? report.name : plan.materialName,
        slot: plan.slot,
        measured: actual,
        unit: "colorspace",
        threshold: t.colorspace,
        evidence: { channel: channel, path: t.path, expected: t.colorspace, alpha_mode: t.alpha_mode, uv: t.uv }
      });
    }
    const normalTex = s.textures.normal;
    if (normalTex) {
      checks.push({
        rule: "material.normal_convention",
        status: "pass",
        severity: "required",
        part: plan.params.part,
        material: report ? report.name : plan.materialName,
        slot: plan.slot,
        measured: "+Y",
        unit: "tangent-space convention",
        threshold: "+Y",
        evidence: { path: normalTex.path, colorspace: normalTex.colorspace, strength: normalTex.strength, convention: normalTex.convention }
      });
    }
    if (texKeys.length > 0) {
      checks.push({
        rule: "material.uv_layers",
        status: "pass",
        severity: "required",
        part: plan.params.part,
        material: report ? report.name : plan.materialName,
        slot: plan.slot,
        measured: plan.meshInfo ? plan.meshInfo.uv_layers.length : 0,
        unit: "layers",
        threshold: 1,
        evidence: {
          available: plan.meshInfo ? plan.meshInfo.uv_layers.slice() : [],
          used: plan.effectiveSpec ? Object.keys(plan.effectiveSpec.textures).map((k) => plan.effectiveSpec.textures[k].uv) : []
        }
      });
    }
    checks.push({
      rule: "material.slot_assignment",
      status: "pass",
      severity: "required",
      part: plan.params.part,
      material: report ? report.name : plan.materialName,
      slot: plan.slot,
      measured: plan.faces ? plan.faces.count : 0,
      unit: "faces",
      threshold: 1,
      evidence: { op: plan.params.op, slot: plan.slot, face_count: plan.faces ? plan.faces.count : 0 }
    });
  }
  if (!s && plan.op === "assign") {
    checks.push({
      rule: "material.slot_assignment",
      status: "pass",
      severity: "required",
      part: plan.params.part,
      material: report ? report.name : plan.materialName,
      slot: plan.slot,
      measured: plan.faces ? plan.faces.count : 0,
      unit: "faces",
      threshold: 1,
      evidence: { op: "assign", slot: plan.slot, face_count: plan.faces ? plan.faces.count : 0 }
    });
  }
  if (cowInfo) {
    checks.push({
      rule: "material.copy_on_write",
      status: "pass",
      severity: "required",
      part: plan.params.part,
      material: report ? report.name : plan.materialName,
      slot: plan.slot,
      measured: { mesh_copied: !!cowInfo.mesh_copied, material_copied: !!cowInfo.material_copied },
      unit: "copy flags",
      threshold: { shared_mesh_copied: true, shared_material_copied: true },
      evidence: cowInfo
    });
  }
  if (report) {
    const losses = bkBuildLosses(report, plan.captureNotes);
    if (losses.length > 0) {
      checks.push({
        rule: "material.procedural_fidelity",
        status: "warn",
        severity: "optional",
        part: plan.params.part,
        material: report.name,
        slot: plan.slot,
        measured: report.procedural_node_types ? report.procedural_node_types.length : 0,
        unit: "procedural node types",
        threshold: 0,
        evidence: { losses: losses }
      });
    }
  }
  return checks;
}

// ---------------------------------------------------------------------------
// Capturing an existing material for update merging
// ---------------------------------------------------------------------------

function bkImagePathForSpec(image) {
  return bkResolveImagePath(image);
}

function bkAddCaptureNote(notes, note) {
  for (let i = 0; i < notes.length; i++) {
    if (notes[i].format === note.format && notes[i].kind === note.kind && notes[i].detail === note.detail) return;
  }
  notes.push(note);
}

function bkUpstreamNodesFromInput(tree, bsdf, inputName) {
  const out = [];
  if (!tree || !bsdf) return out;
  const input = bsdf.inputs.get(inputName);
  if (!input) return out;
  const first = bkInputLinkTo(tree, bsdf, input);
  if (!first) return out;
  const seen = new Set();
  const stack = [first.from_node];
  while (stack.length > 0) {
    const node = stack.pop();
    if (!node || seen.has(node)) continue;
    seen.add(node);
    out.push(node);
    for (const nodeInput of node.inputs) {
      const link = bkInputLinkTo(tree, node, nodeInput);
      if (link && link.from_node) stack.push(link.from_node);
    }
  }
  return out;
}

function bkNormalNodeInfo(nmap) {
  if (!nmap) return null;
  let strength = 1;
  try {
    const socket = nmap.inputs.get("Strength");
    const value = socket ? bkInputDefault(socket) : null;
    if (bkIsFiniteNumber(value)) strength = bkClamp01(value);
    else if (Array.isArray(value) && value.length > 0 && bkIsFiniteNumber(value[0])) strength = bkClamp01(value[0]);
  } catch (err) {
    strength = 1;
  }
  let uv = null;
  try { uv = typeof nmap.uv_map === "string" && nmap.uv_map.length > 0 ? nmap.uv_map : null; } catch (err) { uv = null; }
  return { strength: strength, uv_map: uv, node_name: nmap.name };
}

function bkCaptureNormalMapInfo(tree, bsdf) {
  if (!tree) return null;
  if (bsdf) {
    const nodes = bkUpstreamNodesFromInput(tree, bsdf, "Normal");
    for (let i = 0; i < nodes.length; i++) {
      if (nodes[i].type === "NORMAL_MAP") return bkNormalNodeInfo(nodes[i]);
    }
  }
  for (const node of tree.nodes) {
    if (node.type === "NORMAL_MAP") return bkNormalNodeInfo(node);
  }
  return null;
}

function bkCaptureTextureNodeSpec(tree, node, channel, options, notes) {
  const opts = options || {};
  if (!node || node.type !== "TEX_IMAGE" || !node.image) {
    return {
      ok: false,
      conflict: {
        channel: channel,
        kind: "live_binding_missing_image",
        message: "live texture node for " + channel + " has no image datablock",
        node: node ? node.name : null
      }
    };
  }
  const image = node.image;
  const path = bkResolveImagePath(image);
  if (!path) {
    let raw = null;
    try { raw = image.filepath_raw || image.filepath || null; } catch (err) { raw = null; }
    return {
      ok: false,
      conflict: {
        channel: channel,
        kind: "live_binding_unresolved_path",
        message: "live texture binding for " + channel + " cannot be resolved against the current blend directory",
        node: node.name, raw_path: raw
      }
    };
  }
  let colorspace = null;
  try { colorspace = image.colorspace_settings ? image.colorspace_settings.name : null; } catch (err) { colorspace = null; }
  const required = BK_COLORSPACE[channel];
  if (colorspace !== required) {
    return {
      ok: false,
      conflict: {
        channel: channel,
        kind: "live_binding_colorspace",
        message: "live texture binding for " + channel + " uses " + String(colorspace) + " instead of " + required,
        node: node.name, path: path, colorspace: colorspace, required: required
      }
    };
  }
  let size = null;
  try { size = [image.size[0], image.size[1]]; } catch (err) { size = null; }
  if (!size || !(size[0] > 0) || !(size[1] > 0)) {
    return {
      ok: false,
      conflict: {
        channel: channel,
        kind: "live_binding_missing_file",
        message: "live texture binding for " + channel + " has no readable image data at " + path,
        node: node.name, path: path, size: size
      }
    };
  }
  const rawSpec = { path: path };
  let uvName = null;
  let mapping = null;
  const vecInput = node.inputs ? node.inputs.get("Vector") : null;
  const vecLink = vecInput ? bkInputLinkTo(tree, node, vecInput) : null;
  if (vecLink) {
    const vnode = vecLink.from_node;
    if (vnode.type === "UVMAP") {
      try { uvName = vnode.uv_map || null; } catch (err) { uvName = null; }
    } else if (vnode.type === "MAPPING") {
      const mapVecInput = vnode.inputs ? vnode.inputs.get("Vector") : null;
      const mapVecLink = mapVecInput ? bkInputLinkTo(tree, vnode, mapVecInput) : null;
      if (mapVecLink && mapVecLink.from_node.type === "UVMAP") {
        try { uvName = mapVecLink.from_node.uv_map || null; } catch (err) { uvName = null; }
      }
      const readVec = (name, fallback) => {
        const socket = vnode.inputs ? vnode.inputs.get(name) : null;
        const value = socket ? bkInputDefault(socket) : null;
        if (Array.isArray(value) && value.length >= 3 &&
            bkIsFiniteNumber(value[0]) && bkIsFiniteNumber(value[1]) && bkIsFiniteNumber(value[2])) {
          return [value[0], value[1], value[2]];
        }
        return fallback.slice();
      };
      const location = readVec("Location", [0, 0, 0]);
      const rotationRad = readVec("Rotation", [0, 0, 0]);
      const round6 = (value) => Math.round(value * 1e6) / 1e6;
      const rotationDeg = [
        round6((rotationRad[0] * 180) / Math.PI),
        round6((rotationRad[1] * 180) / Math.PI),
        round6((rotationRad[2] * 180) / Math.PI)
      ];
      const scale = readVec("Scale", [1, 1, 1]);
      mapping = { location: location, rotation_deg: rotationDeg, scale: scale };
    } else if (notes) {
      bkAddCaptureNote(notes, {
        format: "blend",
        kind: "unmanaged_texture_mapping_replaced",
        detail: "texture " + channel + " used a " + vnode.type +
          " vector chain that update did not preserve; rebuilt with default UV mapping"
      });
    }
  }
  if (!uvName && opts.fallbackUv) uvName = opts.fallbackUv;
  if (uvName) rawSpec.uv = uvName;
  if (mapping) rawSpec.mapping = mapping;
  try {
    if (typeof node.interpolation === "string" && node.interpolation.length > 0) rawSpec.interpolation = node.interpolation;
  } catch (err) { /* default interpolation */ }
  try {
    if (typeof node.extension === "string" && node.extension.length > 0) rawSpec.extension = node.extension;
  } catch (err) { /* default extension */ }
  let imageAlphaMode = null;
  try { imageAlphaMode = image.alpha_mode || null; } catch (err) { imageAlphaMode = null; }
  const alphaMap = {
    straight: "straight", premul: "premultiplied", premultiplied: "premultiplied",
    channel_packed: "channel_packed", none: "none"
  };
  if (imageAlphaMode !== null) {
    const mappedAlpha = alphaMap[String(imageAlphaMode).toLowerCase()];
    if (mappedAlpha) rawSpec.alpha_mode = mappedAlpha;
  }
  if (opts.selector) rawSpec.channel = opts.selector;
  if (channel === "normal") {
    rawSpec.strength = opts.strength !== undefined && opts.strength !== null ? bkClamp01(opts.strength) : 1;
    rawSpec.convention = "+Y";
  } else if (channel === "height") {
    if (opts.strength !== undefined && opts.strength !== null) rawSpec.strength = opts.strength;
    if (opts.distanceM !== undefined && opts.distanceM !== null) rawSpec.distance_m = opts.distanceM;
  }
  try {
    return { ok: true, tex: bkResolveTextureSpec(channel, rawSpec), node_name: node.name, path: path };
  } catch (err) {
    if (err && err.bkMaterial) {
      return {
        ok: false,
        conflict: {
          channel: channel,
          kind: "live_binding_invalid",
          message: err.bkMessage || "invalid live texture binding",
          node: node.name, path: path
        }
      };
    }
    throw err;
  }
}

function bkFindNamedUpstreamTexture(tree, bsdf, inputName, channel, storedTex) {
  const nodes = bkUpstreamNodesFromInput(tree, bsdf, inputName);
  const wanted = "Texture " + channel;
  let generatedFallback = null;
  for (let i = 0; i < nodes.length; i++) {
    const node = nodes[i];
    if (node.type !== "TEX_IMAGE" || !node.image) continue;
    if (node.name === wanted) return node;
    if (storedTex && storedTex.path) {
      const resolved = bkResolveImagePath(node.image);
      if (resolved !== null && resolved === storedTex.path) return node;
    }
    if (storedTex && generatedFallback === null &&
        typeof node.name === "string" && node.name.indexOf("Texture ") === 0) {
      generatedFallback = node;
    }
  }
  return generatedFallback;
}

function bkFindNamedReachableTexture(tree, bsdf, channel, storedTex) {
  const inputName = channel === "height" ? "Normal" : "Base Color";
  return bkFindNamedUpstreamTexture(tree, bsdf, inputName, channel, storedTex);
}

function bkDetectTextureSelector(tree, node, channel, storedTex) {
  if (storedTex && ["metallic", "roughness", "ao", "height", "alpha"].indexOf(channel) !== -1) {
    return storedTex.channel === undefined ? null : storedTex.channel;
  }
  if (channel === "base_color" || channel === "emission" || channel === "normal") return null;
  for (const link of tree.links) {
    if (link.from_node !== node || link.from_socket.name !== "Color") continue;
    if (link.to_node.type !== "SEPARATE_COLOR") continue;
    for (const out of tree.links) {
      if (out.from_node !== link.to_node) continue;
      const name = out.from_socket.name;
      if (name === "Red") return "r";
      if (name === "Green") return "g";
      if (name === "Blue") return "b";
      if (name === "Alpha") return "a";
    }
  }
  return null;
}

function bkCaptureNamedChannel(tree, bsdf, channel, storedTex, notes) {
  if (!tree || !bsdf) return null;
  let node = null;
  if (channel === "ao" || channel === "height") {
    node = bkFindNamedReachableTexture(tree, bsdf, channel, storedTex);
  } else {
    const inputNames = {
      base_color: "Base Color", metallic: "Metallic", roughness: "Roughness",
      emission: "Emission Color", normal: "Normal", alpha: "Alpha"
    };
    node = bkFindNamedUpstreamTexture(tree, bsdf, inputNames[channel], channel, storedTex);
  }
  if (!node) return null;
  const options = {};
  if (channel === "normal") {
    const normalInfo = bkCaptureNormalMapInfo(tree, bsdf);
    if (normalInfo) {
      options.strength = normalInfo.strength;
      options.fallbackUv = normalInfo.uv_map;
    }
  } else if (channel === "height") {
    options.selector = bkDetectTextureSelector(tree, node, channel, storedTex);
    if (storedTex) {
      options.strength = storedTex.strength;
      options.distanceM = storedTex.distance_m;
    }
  } else {
    options.selector = bkDetectTextureSelector(tree, node, channel, storedTex);
  }
  return bkCaptureTextureNodeSpec(tree, node, channel, options, notes);
}

function bkStoredGraphPresent(tree, bsdf, stored) {
  if (!tree || !bsdf || !stored) return false;
  const baseNodes = bkUpstreamNodesFromInput(tree, bsdf, "Base Color");
  const hasPrefix = (prefix) => {
    for (let i = 0; i < baseNodes.length; i++) {
      if (typeof baseNodes[i].name === "string" && baseNodes[i].name.indexOf(prefix) === 0) return true;
    }
    return false;
  };
  if (stored.pattern !== null && stored.pattern !== undefined && !hasPrefix("Pattern ")) return false;
  if (Array.isArray(stored.effects) && stored.effects.length > 0 && !hasPrefix("Effect ")) return false;
  if (stored.textures && stored.textures.ao) {
    let foundAo = false;
    for (let i = 0; i < baseNodes.length; i++) {
      if (baseNodes[i].name === "AO Multiply") { foundAo = true; break; }
    }
    if (!foundAo) return false;
  }
  return true;
}

function bkReconcileUpdateBase(existingMaterial, stored, source) {
  const merged = bkDeepClone(stored);
  if (!bkIsObject(merged.textures)) merged.textures = {};
  if (!Array.isArray(merged.effects)) merged.effects = [];
  if (merged.pattern === undefined) merged.pattern = null;
  const conflicts = [];
  const notes = [];
  const live = bkCaptureMaterial(existingMaterial);
  const tree = existingMaterial && existingMaterial.use_nodes ? existingMaterial.node_tree : null;
  const bsdf = tree ? (bkActivePrincipled(tree) || bkFindNodeByType(tree, "BSDF_PRINCIPLED")) : null;

  for (let i = 0; i < BK_PBR_KEYS.length; i++) {
    const key = BK_PBR_KEYS[i];
    if (!(source[key] !== undefined && source[key] !== null) && live.spec[key] !== undefined) {
      merged[key] = Array.isArray(live.spec[key]) ? live.spec[key].slice() : live.spec[key];
    }
  }

  let explicitTexturesAll = false;
  const explicitTextures = {};
  if (source.textures === null) {
    explicitTexturesAll = true;
  } else if (bkIsObject(source.textures)) {
    const keys = Object.keys(source.textures);
    for (let i = 0; i < keys.length; i++) explicitTextures[keys[i]] = true;
  }
  const explicitPatternNonNull = source.pattern !== undefined && source.pattern !== null;
  const channels = ["base_color", "metallic", "roughness", "emission", "normal"];
  for (let ci = 0; ci < channels.length; ci++) {
    const channel = channels[ci];
    if (explicitTexturesAll || explicitTextures[channel]) continue;
    if (channel === "base_color" && explicitPatternNonNull) continue;
    const lc = live.channels[channel] || { status: "none" };
    if (lc.status === "texture") {
      if (channel === "base_color" && (merged.pattern !== null || merged.effects.length > 0)) {
        conflicts.push({
          channel: channel,
          kind: "procedural_record_vs_live_texture",
          message: "stored metadata expects a procedural Base Color graph but the live node tree links a direct image texture",
          record_pattern: merged.pattern !== null ? merged.pattern.type : null,
          record_effects: merged.effects.map((effect) => effect.type),
          live_path: lc.tex.path
        });
        continue;
      }
      merged.textures[channel] = lc.tex;
      continue;
    }
    if (lc.status === "conflict") {
      conflicts.push(lc.conflict || {
        channel: channel, kind: "live_binding_conflict",
        message: "live binding for " + channel + " could not be captured"
      });
      continue;
    }
    if (lc.status === "unmanaged") {
      const named = bkCaptureNamedChannel(tree, bsdf, channel, merged.textures[channel], notes);
      if (named) {
        if (named.ok) merged.textures[channel] = named.tex;
        else conflicts.push(named.conflict);
        continue;
      }
      if (merged.textures[channel]) {
        conflicts.push({
          channel: channel,
          kind: "live_chain_replaced_texture",
          message: "stored metadata records a texture for " + channel +
            " but the live node tree uses a " + (lc.node_type || "non-image") + " chain that cannot be rebuilt safely",
          record_path: merged.textures[channel].path,
          live_node_type: lc.node_type || null,
          live_node_name: lc.node_name || null
        });
        continue;
      }
      if (channel === "base_color") {
        const expected = merged.pattern !== null || merged.effects.length > 0 || !!merged.textures.ao;
        if (!expected) {
          conflicts.push({
            channel: channel, kind: "live_chain_unrecognized",
            message: "live Base Color is linked to an unrecognized " + (lc.node_type || "node") +
              " chain not recorded in material metadata",
            live_node_type: lc.node_type || null, live_node_name: lc.node_name || null
          });
        } else if (!bkStoredGraphPresent(tree, bsdf, merged)) {
          conflicts.push({
            channel: channel, kind: "recorded_graph_missing",
            message: "stored metadata describes procedural Base Color nodes that are not present in the live node tree",
            record_pattern: merged.pattern !== null ? merged.pattern.type : null,
            record_effects: merged.effects.map((effect) => effect.type),
            live_node_type: lc.node_type || null
          });
        }
        continue;
      }
      if (channel === "normal" &&
          (merged.pattern !== null || merged.effects.length > 0 || !!merged.textures.height)) {
        const normalNodes = bkUpstreamNodesFromInput(tree, bsdf, "Normal");
        let managedBump = false;
        for (let ni = 0; ni < normalNodes.length; ni++) {
          const nodeName = normalNodes[ni].name;
          if (nodeName === "Pattern Bump" || nodeName === "Height Bump") managedBump = true;
          if (typeof nodeName === "string" && nodeName.indexOf("Effect ") === 0 &&
              normalNodes[ni].type === "BUMP") managedBump = true;
        }
        if (managedBump && bkStoredGraphPresent(tree, bsdf, merged)) continue;
        conflicts.push({
          channel: channel, kind: "recorded_graph_missing",
          message: "stored metadata describes procedural normal/bump nodes that are not present in the live node tree",
          record_pattern: merged.pattern !== null ? merged.pattern.type : null,
          record_effects: merged.effects.map((effect) => effect.type),
          record_height: !!merged.textures.height,
          live_node_type: lc.node_type || null
        });
        continue;
      }
      if ((channel === "metallic" || channel === "roughness") && merged.effects.length > 0) {
        if (!bkStoredGraphPresent(tree, bsdf, merged)) {
          conflicts.push({
            channel: channel, kind: "recorded_graph_missing",
            message: "stored metadata describes procedural effect nodes that are not present in the live node tree",
            record_effects: merged.effects.map((effect) => effect.type),
            live_node_type: lc.node_type || null
          });
        }
        continue;
      }
      conflicts.push({
        channel: channel, kind: "live_chain_unrecognized",
        message: "live " + channel + " is linked to an unrecognized " + (lc.node_type || "node") + " chain",
        live_node_type: lc.node_type || null, live_node_name: lc.node_name || null
      });
      continue;
    }
    if (merged.textures[channel]) delete merged.textures[channel];
    if (channel === "base_color" && (merged.pattern !== null || merged.effects.length > 0 || merged.textures.ao)) {
      conflicts.push({
        channel: channel, kind: "recorded_graph_disconnected",
        message: "stored metadata describes procedural Base Color nodes but the live Base Color input is not linked",
        record_pattern: merged.pattern !== null ? merged.pattern.type : null,
        record_effects: merged.effects.map((effect) => effect.type)
      });
    }
  }

  if (!explicitTexturesAll && !explicitTextures.alpha) {
    const alphaExplicitViaBase = !!explicitTextures.base_color;
    const storedAlphaTex = merged.textures.alpha;
    const storedBaseAlpha = !!(merged.textures.base_color && merged.textures.base_color.alpha);
    const al = live.channels.alpha || { status: "none" };
    delete merged.textures.alpha;
    if (merged.textures.base_color) delete merged.textures.base_color.alpha;
    if (!alphaExplicitViaBase) {
      if (al.status === "base_color") {
        if (!merged.textures.base_color) {
          conflicts.push({
            channel: "alpha", kind: "alpha_without_base_texture",
            message: "live Alpha is driven by the Base Color image alpha but no live Base Color texture binding was captured"
          });
        } else {
          merged.textures.base_color.alpha = true;
          merged.textures.base_color.alpha_mode = "STRAIGHT";
        }
      } else if (al.status === "texture") {
        merged.textures.alpha = al.tex;
      } else if (al.status === "conflict") {
        conflicts.push(al.conflict || {
          channel: "alpha", kind: "live_binding_conflict",
          message: "live Alpha binding could not be captured"
        });
      } else if (al.status === "unmanaged") {
        conflicts.push({
          channel: "alpha", kind: "live_chain_unrecognized",
          message: "live Alpha is linked to an unrecognized " + (al.node_type || "node") + " chain",
          live_node_type: al.node_type || null, live_node_name: al.node_name || null,
          record_path: storedAlphaTex ? storedAlphaTex.path : null,
          record_base_alpha: storedBaseAlpha
        });
      }
    }
  }

  const extraChannels = ["ao", "height"];
  for (let i = 0; i < extraChannels.length; i++) {
    const channel = extraChannels[i];
    if (explicitTexturesAll || explicitTextures[channel]) continue;
    const recorded = merged.textures[channel];
    if (!recorded) continue;
    const named = bkCaptureNamedChannel(tree, bsdf, channel, recorded, notes);
    if (!named) {
      conflicts.push({
        channel: channel, kind: "recorded_texture_node_missing",
        message: "stored metadata records a " + channel + " texture but no reachable 'Texture " + channel + "' node exists in the live tree",
        record_path: recorded.path
      });
    } else if (named.ok) {
      merged.textures[channel] = named.tex;
    } else {
      conflicts.push(named.conflict);
    }
  }

  return { spec: merged, notes: notes, conflicts: conflicts };
}

function bkCaptureMaterial(mat) {
  const notes = [];
  const channels = {};
  const addNote = (note) => bkAddCaptureNote(notes, note);
  const recordChannel = (channel, info) => { channels[channel] = info; };
  const spec = bkGenericBaseSpec();
  if (!mat.use_nodes || !mat.node_tree) {
    addNote({
      format: "blend",
      kind: "unmanaged_material_replaced",
      detail: "existing material had no node tree; update rebuilt it from default Principled values"
    });
    return { spec: spec, notes: notes, channels: channels };
  }
  const tree = mat.node_tree;
  const bsdf = bkActivePrincipled(tree) || bkFindNodeByType(tree, "BSDF_PRINCIPLED");
  if (!bsdf) {
    addNote({
      format: "blend",
      kind: "unmanaged_material_replaced",
      detail: "existing material had no Principled BSDF; update rebuilt it from defaults"
    });
    return { spec: spec, notes: notes, channels: channels };
  }
  const readValue = (name, fallback) => {
    const socket = bsdf.inputs.get(name);
    if (!socket) return fallback;
    const val = bkInputDefault(socket);
    return val === null ? fallback : val;
  };
  const baseLinear = readValue("Base Color", [0.8, 0.8, 0.8, 1]);
  if (Array.isArray(baseLinear)) spec.base_color = bkLinearToSrgb([
    bkClamp01(baseLinear[0] || 0), bkClamp01(baseLinear[1] || 0), bkClamp01(baseLinear[2] || 0)
  ]);
  const emissionLinear = readValue("Emission Color", [1, 1, 1, 1]);
  if (Array.isArray(emissionLinear)) spec.emission_color = bkLinearToSrgb([
    bkClamp01(emissionLinear[0] || 0), bkClamp01(emissionLinear[1] || 0), bkClamp01(emissionLinear[2] || 0)
  ]);
  const numeric = {
    metallic: "Metallic", roughness: "Roughness", ior: "IOR", alpha: "Alpha",
    specular: "Specular IOR Level", transmission: "Transmission Weight", coat: "Coat Weight",
    coat_roughness: "Coat Roughness", sheen: "Sheen Weight", sheen_roughness: "Sheen Roughness",
    subsurface: "Subsurface Weight", subsurface_scale_m: "Subsurface Scale",
    emission_strength: "Emission Strength", anisotropic: "Anisotropic"
  };
  const nkeys = Object.keys(numeric);
  for (let i = 0; i < nkeys.length; i++) {
    const value = readValue(numeric[nkeys[i]], spec[nkeys[i]]);
    if (bkIsFiniteNumber(value)) spec[nkeys[i]] = bkClean(value);
  }
  const radius = readValue("Subsurface Radius", spec.subsurface_radius);
  if (Array.isArray(radius) && radius.length >= 3) {
    const r0 = radius[0] > 0 ? radius[0] : 1;
    const r1 = radius[1] > 0 ? radius[1] : 0.2;
    const r2 = radius[2] > 0 ? radius[2] : 0.1;
    spec.subsurface_radius = [bkClean(r0), bkClean(r1), bkClean(r2)];
  }
  if (!(spec.subsurface_scale_m > 0)) spec.subsurface_scale_m = 0.001;

  const captureScalarTex = (inputName, channel) => {
    const input = bsdf.inputs.get(inputName);
    if (!input) {
      recordChannel(channel, { status: "none" });
      return null;
    }
    const link = bkInputLinkTo(tree, bsdf, input);
    if (!link) {
      recordChannel(channel, { status: "none" });
      return null;
    }
    let node = link.from_node;
    let socket = link.from_socket;
    let selector = null;
    if (node.type === "SEPARATE_COLOR") {
      selector = socket.name === "Red" ? "r" : (socket.name === "Green" ? "g" :
        (socket.name === "Blue" ? "b" : (socket.name === "Alpha" ? "a" : null)));
      const colorLink = bkInputLinkTo(tree, node, node.inputs.get("Color"));
      if (!colorLink) {
        recordChannel(channel, { status: "unmanaged", node_type: node.type, node_name: node.name });
        return null;
      }
      node = colorLink.from_node;
      socket = colorLink.from_socket;
    } else if (node.type === "RGB_TO_BW") {
      const colorLink = bkInputLinkTo(tree, node, node.inputs.get("Color"));
      if (!colorLink) {
        recordChannel(channel, { status: "unmanaged", node_type: node.type, node_name: node.name });
        return null;
      }
      node = colorLink.from_node;
      socket = colorLink.from_socket;
    }
    if (node.type !== "TEX_IMAGE" || !node.image) {
      recordChannel(channel, { status: "unmanaged", node_type: node.type, node_name: node.name });
      return null;
    }
    const captured = bkCaptureTextureNodeSpec(tree, node, channel, { selector: selector }, notes);
    if (!captured.ok) {
      recordChannel(channel, {
        status: "conflict", conflict: captured.conflict,
        node_type: node.type, node_name: node.name
      });
      return null;
    }
    recordChannel(channel, { status: "texture", tex: captured.tex, node_name: node.name });
    return captured.tex;
  };
  const noteUncaptured = (inputName, channel, captured) => {
    if (captured) return;
    const input = bsdf.inputs.get(inputName);
    if (!input) return;
    const link = bkInputLinkTo(tree, bsdf, input);
    if (!link) return;
    addNote({
      format: "blend",
      kind: "unmanaged_input_chain_replaced",
      detail: "update rebuilt " + inputName + " for " + channel + " from captured defaults and did not preserve the " +
        link.from_node.type + " node chain"
    });
  };

  const baseTex = captureScalarTex("Base Color", "base_color");
  if (baseTex) spec.textures.base_color = baseTex;
  noteUncaptured("Base Color", "base_color", baseTex);
  const metalTex = captureScalarTex("Metallic", "metallic");
  if (metalTex) spec.textures.metallic = metalTex;
  noteUncaptured("Metallic", "metallic", metalTex);
  const roughTex = captureScalarTex("Roughness", "roughness");
  if (roughTex) spec.textures.roughness = roughTex;
  noteUncaptured("Roughness", "roughness", roughTex);
  const emissionTex = captureScalarTex("Emission Color", "emission");
  if (emissionTex) spec.textures.emission = emissionTex;
  noteUncaptured("Emission Color", "emission", emissionTex);

  const normalInput = bsdf.inputs.get("Normal");
  if (!normalInput) {
    recordChannel("normal", { status: "none" });
  } else {
    const nlink = bkInputLinkTo(tree, bsdf, normalInput);
    if (!nlink) {
      recordChannel("normal", { status: "none" });
    } else if (nlink.from_node.type === "NORMAL_MAP") {
      const nmap = nlink.from_node;
      const colorInput = nmap.inputs.get("Color");
      const clink = colorInput ? bkInputLinkTo(tree, nmap, colorInput) : null;
      if (clink && clink.from_node.type === "TEX_IMAGE" && clink.from_node.image) {
        const normalInfo = bkNormalNodeInfo(nmap);
        const captured = bkCaptureTextureNodeSpec(tree, clink.from_node, "normal", {
          selector: null, strength: normalInfo.strength, fallbackUv: normalInfo.uv_map
        }, notes);
        if (captured.ok) {
          spec.textures.normal = captured.tex;
          recordChannel("normal", { status: "texture", tex: captured.tex, node_name: clink.from_node.name });
        } else {
          recordChannel("normal", {
            status: "conflict", conflict: captured.conflict,
            node_type: clink.from_node.type, node_name: clink.from_node.name
          });
        }
      } else {
        recordChannel("normal", {
          status: "unmanaged", node_type: "NORMAL_MAP", node_name: nmap.name
        });
        addNote({
          format: "blend",
          kind: "unmanaged_normal_chain_replaced",
          detail: "normal input used a non-image node chain that update did not preserve; rebuild with explicit normal texture or effects"
        });
      }
    } else {
      recordChannel("normal", {
        status: "unmanaged", node_type: nlink.from_node.type, node_name: nlink.from_node.name
      });
      addNote({
        format: "blend",
        kind: "unmanaged_normal_chain_replaced",
        detail: "normal input used a " + nlink.from_node.type + " node chain that update did not preserve; rebuild with explicit pattern/effects"
      });
    }
  }

  const alphaInput = bsdf.inputs.get("Alpha");
  if (!alphaInput) {
    recordChannel("alpha", { status: "none" });
  } else {
    const alink = bkInputLinkTo(tree, bsdf, alphaInput);
    if (!alink) {
      recordChannel("alpha", { status: "none" });
    } else {
      const from = alink.from_node;
      let node = from;
      let selector = null;
      let unmanagedNode = null;
      if (node.type === "SEPARATE_COLOR") {
        const outName = alink.from_socket.name;
        selector = outName === "Red" ? "r" : (outName === "Green" ? "g" :
          (outName === "Blue" ? "b" : (outName === "Alpha" ? "a" : null)));
        const colorLink = bkInputLinkTo(tree, node, node.inputs.get("Color"));
        if (!colorLink) unmanagedNode = node;
        else node = colorLink.from_node;
      } else if (node.type === "RGB_TO_BW") {
        const colorLink = bkInputLinkTo(tree, node, node.inputs.get("Color"));
        if (!colorLink) unmanagedNode = node;
        else node = colorLink.from_node;
      }
      if (unmanagedNode !== null) {
        recordChannel("alpha", { status: "unmanaged", node_type: unmanagedNode.type, node_name: unmanagedNode.name });
      } else if (node.type === "TEX_IMAGE" && node.image) {
        const path = bkResolveImagePath(node.image);
        const baseTexNode = (spec.textures.base_color && spec.textures.base_color.path === path) ||
          node.name === "Texture base_color";
        if (selector === null && path && baseTexNode &&
            (from.type === "TEX_IMAGE" || from.type === "RGB_TO_BW")) {
          if (spec.textures.base_color) {
            spec.textures.base_color.alpha = true;
            spec.textures.base_color.alpha_mode = "STRAIGHT";
          }
          recordChannel("alpha", { status: "base_color", node_name: node.name, path: path });
        } else {
          if (selector === null && alink.from_socket && alink.from_socket.name === "Alpha") selector = "a";
          const captured = bkCaptureTextureNodeSpec(tree, node, "alpha", { selector: selector }, notes);
          if (captured.ok) {
            spec.textures.alpha = captured.tex;
            recordChannel("alpha", { status: "texture", tex: captured.tex, node_name: node.name });
          } else {
            recordChannel("alpha", {
              status: "conflict", conflict: captured.conflict,
              node_type: node.type, node_name: node.name
            });
          }
        }
      } else {
        recordChannel("alpha", { status: "unmanaged", node_type: node.type, node_name: node.name });
      }
    }
  }

  const unmanagedTypes = [];
  for (const node of tree.nodes) {
    const type = node.type;
    if (["BSDF_PRINCIPLED", "OUTPUT_MATERIAL", "TEX_IMAGE", "UVMAP", "NORMAL_MAP",
      "SEPARATE_COLOR", "RGB_TO_BW", "MAPPING", "MIX_RGB", "RGB", "VALUE"].indexOf(type) === -1) {
      if (unmanagedTypes.indexOf(type) === -1) unmanagedTypes.push(type);
    }
  }
  if (unmanagedTypes.length > 0) {
    addNote({
      format: "blend",
      kind: "unmanaged_nodes_replaced",
      detail: "update rebuilt the material and did not preserve existing nodes: " + unmanagedTypes.sort().join(", ")
    });
  }
  return { spec: spec, notes: notes, channels: channels };
}

// ---------------------------------------------------------------------------
// Face scope resolution
// ---------------------------------------------------------------------------

function bkVec3MinMax(raw, field) {
  const v = bkResolveVec3(raw, field, false);
  return v;
}


function bkMeshPolygonArrays(me) {
  const nf = me.polygons.length;
  const loopStart = new Int32Array(nf);
  const loopTotal = new Int32Array(nf);
  if (nf > 0) {
    me.polygons.foreach_get("loop_start", loopStart);
    me.polygons.foreach_get("loop_total", loopTotal);
  }
  const nloops = me.loops.length;
  const loopVert = new Int32Array(nloops);
  if (nloops > 0) me.loops.foreach_get("vertex_index", loopVert);
  const nv = me.vertices.length;
  const coords = new Float32Array(nv * 3);
  if (nv > 0) me.vertices.foreach_get("co", coords);
  return { loopStart: loopStart, loopTotal: loopTotal, loopVert: loopVert, coords: coords };
}

function bkWorldMatrixMetric(ob, scale) {
  const mw = ob.matrix_world;
  const m = new Array(16);
  for (let r = 0; r < 3; r++) {
    for (let c = 0; c < 4; c++) {
      const value = mw[r][c] * scale;
      if (!bkIsFiniteNumber(value)) {
        throw bkFail("INVALID_TARGET", "target world transform contains non-finite values",
          "Repair the target object's transform before assigning materials");
      }
      m[r * 4 + c] = value;
    }
  }
  m[12] = 0; m[13] = 0; m[14] = 0; m[15] = 1;
  return m;
}

function bkResolveFaceScope(raw, ob, me, nf) {
  let requested;
  let indices = null;
  if (raw === "all") {
    requested = { by: "all" };
    if (nf === 0) {
      throw bkFail("EMPTY_FACE_SCOPE", "face scope 'all' is empty because the target has no faces",
        "Choose a MESH part with at least one polygon", { requested: "all" });
    }
    indices = [];
    for (let i = 0; i < nf; i++) indices.push(i);
  } else if (Array.isArray(raw)) {
    indices = bkValidateFaceIndices(raw, nf, "faces");
    requested = bkFaceRequestSummary(indices, { by: "indices" });
  } else if (bkIsObject(raw)) {
    const by = raw.by;
    if (by === "indices") {
      bkValidateKeys(raw, ["by", "indices"], "face scope parameter");
      indices = bkValidateFaceIndices(raw.indices, nf, "faces.indices");
      requested = bkFaceRequestSummary(indices, { by: "indices" });
    } else if (by === "region") {
      bkValidateKeys(raw, ["by", "min", "max", "space"], "face scope parameter");
      if (raw.min === undefined || raw.min === null || raw.max === undefined || raw.max === null) {
        throw bkFail("INVALID_OPTION", "region face scope requires min and max [x,y,z]",
          "Pass min and max world or local coordinates in metres", { option: "faces" });
      }
      const min = bkVec3MinMax(raw.min, "faces.min");
      const max = bkVec3MinMax(raw.max, "faces.max");
      for (let i = 0; i < 3; i++) {
        if (min[i] > max[i]) {
          throw bkFail("INVALID_OPTION",
            "faces.min[" + i + "] must not exceed faces.max[" + i + "] (got " + min[i] + " > " + max[i] + ")",
            "Pass min <= max for every axis of the region", { axis: i, min: min, max: max });
        }
      }
      let space = raw.space === undefined || raw.space === null ? "world" : raw.space;
      if (space !== "world" && space !== "local") {
        throw bkFail("INVALID_OPTION",
          "faces.space must be world or local (got " + bkFormatValue(raw.space) + ")",
          "Choose world metres or local scaled mesh coordinates", { option: "faces.space" });
      }
      const scale = bkUnitScale();
      const m = space === "world" ? bkWorldMatrixMetric(ob, scale) : null;
      const geom = bkMeshPolygonArrays(me);
      const selected = [];
      for (let fi = 0; fi < nf; fi++) {
        const start = geom.loopStart[fi];
        const total = geom.loopTotal[fi];
        if (!(total > 0)) continue;
        let cx = 0, cy = 0, cz = 0;
        let ok = true;
        for (let k = 0; k < total; k++) {
          const vi = geom.loopVert[start + k];
          if (vi < 0 || vi * 3 + 2 >= geom.coords.length) { ok = false; break; }
          cx += geom.coords[vi * 3];
          cy += geom.coords[vi * 3 + 1];
          cz += geom.coords[vi * 3 + 2];
        }
        if (!ok) continue;
        cx /= total; cy /= total; cz /= total;
        let p;
        if (space === "world") {
          p = [
            m[0] * cx + m[1] * cy + m[2] * cz + m[3],
            m[4] * cx + m[5] * cy + m[6] * cz + m[7],
            m[8] * cx + m[9] * cy + m[10] * cz + m[11]
          ];
        } else {
          p = [cx * scale, cy * scale, cz * scale];
        }
        if (p[0] >= min[0] && p[0] <= max[0] &&
            p[1] >= min[1] && p[1] <= max[1] &&
            p[2] >= min[2] && p[2] <= max[2]) {
          selected.push(fi);
        }
      }
      if (selected.length === 0) {
        throw bkFail("EMPTY_FACE_SCOPE",
          "region face scope selected no faces of part '" + bkIdValue(ob["bk_id"]) + "'",
          "Expand min/max in metres or use faces:'all'", { min: min, max: max, space: space });
      }
      indices = selected;
      requested = { by: "region", min: min, max: max, space: space };
    } else {
      throw bkFail("INVALID_OPTION",
        "faces.by must be indices or region (got " + bkFormatValue(by) + ")",
        "Pass faces:'all', an index array, {by:'indices',indices:[...]} or {by:'region',min,max}",
        { option: "faces" });
    }
  } else {
    throw bkFail("INVALID_OPTION",
      "faces must be 'all', an array of face indices or a scope object (got " + bkFormatValue(raw) + ")",
      "Pass faces:'all', [0,1,...], {by:'indices',indices:[...]} or {by:'region',min,max}",
      { option: "faces" });
  }
  indices.sort((a, b) => a - b);
  return {
    requested: requested,
    indices: indices,
    count: indices.length,
    head: indices.slice(0, BK_MAX_FACE_SAMPLES),
    truncated: indices.length > BK_MAX_FACE_SAMPLES
  };
}

function bkValidateFaceIndices(raw, nf, field) {
  if (!Array.isArray(raw)) {
    throw bkFail("INVALID_OPTION", field + " must be an array of face indices (got " + bkFormatValue(raw) + ")",
      "Pass zero-based polygon indices such as [0,1,2]", { option: field });
  }
  if (raw.length === 0) {
    throw bkFail("EMPTY_FACE_SCOPE", field + " is empty",
      "Pass at least one valid face index or faces:'all'", { option: field });
  }
  const seen = new Set();
  const indices = [];
  for (let i = 0; i < raw.length; i++) {
    const value = raw[i];
    if (!bkIsFiniteNumber(value) || !Number.isInteger(value)) {
      throw bkFail("INVALID_OPTION",
        field + "[" + i + "] must be a nonnegative integer face index (got " + bkFormatValue(value) + ")",
        "Use zero-based polygon indices from the target mesh", { option: field, index: i });
    }
    if (value < 0 || value >= nf) {
      throw bkFail("FACES_OUT_OF_RANGE",
        field + "[" + i + "] = " + value + " is outside the target's " + nf + " faces",
        "Use zero-based face indices from 0 to " + Math.max(0, nf - 1),
        { option: field, index: i, value: value, face_count: nf });
    }
    if (seen.has(value)) {
      throw bkFail("INVALID_OPTION",
        field + " repeats face index " + value,
        "List each face index once; face scopes are sets of faces", { option: field, value: value });
    }
    seen.add(value);
    indices.push(value);
  }
  return indices;
}

function bkFaceRequestSummary(indices, base) {
  return {
    by: base.by || "indices",
    count: indices.length,
    indices: indices.slice(0, BK_MAX_FACE_SAMPLES),
    truncated: indices.length > BK_MAX_FACE_SAMPLES
  };
}

function bkFaceScopeResult(plan, changedCount) {
  const faces = plan.faces;
  const out = {
    requested: faces.requested,
    count: faces.count,
    indices: faces.head.slice(),
    truncated: faces.truncated,
    slot_face_count: plan.slotFaces ? plan.slotFaces.count : null,
    changed_count: changedCount === undefined ? null : changedCount
  };
  return out;
}

// ---------------------------------------------------------------------------
// Occupancy, collision checks and image probing
// ---------------------------------------------------------------------------

function bkExistingBkId(datablock) {
  if (!datablock || typeof datablock.keys !== "function") return null;
  let keys;
  try {
    keys = datablock.keys();
  } catch (err) {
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

function bkSceneOccupancy() {
  const occ = {
    objects: new Map(),
    meshes: new Map(),
    materials: new Map(),
    collections: new Map(),
    ids: new Map()
  };
  function scan(kind, coll) {
    for (const item of coll.values()) {
      const name = String(item.name);
      if (!occ[kind].has(name)) occ[kind].set(name, "scene");
      const id = bkExistingBkId(item);
      if (id !== null && !occ.ids.has(id)) occ.ids.set(id, "scene " + kind + " '" + name + "'");
    }
  }
  scan("objects", D.objects);
  scan("meshes", D.meshes);
  scan("materials", D.materials);
  scan("collections", D.collections);
  return occ;
}

function bkCheckMaterialCollisions(plan, excludeMaterial) {
  const occ = bkSceneOccupancy();
  const problems = [];
  const add = (text) => { if (problems.indexOf(text) === -1) problems.push(text); };
  const claims = [];
  if (plan.materialName) {
    claims.push({ kind: "material", name: plan.materialName, id: plan.materialId, exclude: excludeMaterial || null });
  }
  for (let i = 0; i < claims.length; i++) {
    const claim = claims[i];
    if (claim.name !== null && claim.name !== undefined) {
      const existing = D.materials.get(claim.name);
      if (existing !== null && existing !== undefined && existing !== claim.exclude) {
        add("material '" + claim.name + "'");
      }
    }
    if (claim.id !== null && claim.id !== undefined) {
      const existingId = occ.ids.get(claim.id);
      if (existingId !== undefined) {
        const currentId = claim.exclude ? bkExistingBkId(claim.exclude) : null;
        if (!(claim.exclude && currentId === claim.id)) add("bk_id '" + claim.id + "'");
      }
    }
  }
  if (problems.length > 0) {
    throw bkFail("COLLISION",
      "refusing collision with existing Blender data: " + problems.join("; "),
      "Choose a different material name, remove the colliding datablock, or let update derive a new copy name",
      { problems: problems });
  }
}

function bkResolveImagePath(image) {
  if (!image) return null;
  let raw = null;
  try { raw = image.filepath_raw || null; } catch (err) { raw = null; }
  if (typeof raw !== "string" || raw.length === 0) {
    try { raw = image.filepath || null; } catch (err) { raw = null; }
  }
  return bkResolveBlenderPath(raw);
}

function bkFindImageByPath(path) {
  for (const image of D.images) {
    const resolved = bkResolveImagePath(image);
    if (resolved === path) return image;
  }
  return null;
}

function bkProbeImage(path, channel) {
  const existing = bkFindImageByPath(path);
  if (existing) {
    const info = bkReadImageInfo(existing);
    return {
      existing: true,
      name: existing.name,
      size: info.size,
      colorspace: info.colorspace,
      alpha_mode: info.alpha_mode,
      packed: info.packed,
      has_data: true
    };
  }
  let img = null;
  try {
    img = D.images.load(path);
    const info = bkReadImageInfo(img);
    const result = {
      existing: false,
      name: img.name,
      size: info.size,
      colorspace: info.colorspace,
      alpha_mode: info.alpha_mode,
      packed: info.packed,
      has_data: true
    };
    D.images.remove(img);
    img = null;
    if (!result.size || result.size[0] <= 0 || result.size[1] <= 0) {
      throw bkFail("TEXTURE_LOAD_FAILED",
        "texture for " + channel + " loaded with empty dimensions: " + path,
        "Check that the file is a readable PNG, JPEG or EXR image", { channel: channel, path: path });
    }
    return result;
  } catch (err) {
    if (img !== null) {
      try { D.images.remove(img); } catch (cleanupErr) { /* ignore */ }
    }
    if (err && err.bkMaterial) throw err;
    throw bkFail("TEXTURE_LOAD_FAILED",
      "could not load texture for " + channel + ": " + path + " (" + String(err && err.message ? err.message : err).trim() + ")",
      "Pass an absolute path to an existing readable image file for every texture channel",
      { channel: channel, path: path });
  }
}

function bkPlanTextures(spec, meshInfo) {
  const effective = bkDeepClone(spec);
  const texturePlans = [];
  const probes = {};
  const pathUsage = {};
  const packedMap = {};
  const errors = [];
  const channels = Object.keys(effective.textures);
  for (let i = 0; i < channels.length; i++) {
    const channel = channels[i];
    const tex = effective.textures[channel];
    let uv = tex.uv;
    if (uv === null || uv === undefined) {
      if (meshInfo.uv_layers.length === 0) {
        throw bkFail("MISSING_UV",
          "textures." + channel + " requires a UV layer but target mesh '" + meshInfo.mesh.name + "' has none",
          "Add a UV layer to the target mesh with scripts/edit.js or UV tooling before assigning image textures",
          { channel: channel, mesh: meshInfo.mesh.name });
      }
      uv = meshInfo.uv_layers[0];
    } else if (meshInfo.uv_layers.indexOf(uv) === -1) {
      throw bkFail("UV_LAYER_NOT_FOUND",
        "textures." + channel + ".uv names missing UV layer '" + uv + "' on target mesh '" + meshInfo.mesh.name + "'",
        "Use one of the target mesh's UV layers: " + meshInfo.uv_layers.join(", "),
        { channel: channel, uv: uv, available: meshInfo.uv_layers.slice() });
    }
    tex.uv = uv;
    if (!probes[tex.path]) {
      probes[tex.path] = bkProbeImage(tex.path, channel);
    }
    const probe = probes[tex.path];
    if (!probe.size || probe.size[0] <= 0 || probe.size[1] <= 0) {
      errors.push("texture '" + tex.path + "' has empty dimensions");
    }
    if (!pathUsage[tex.path]) {
      pathUsage[tex.path] = {
        path: tex.path,
        colorspaces: {},
        alphaModes: {},
        channels: [],
        probe: probe
      };
    }
    const usage = pathUsage[tex.path];
    usage.colorspaces[tex.colorspace] = true;
    usage.alphaModes[tex.alpha_mode] = true;
    if (usage.channels.indexOf(channel) === -1) usage.channels.push(channel);
    if (tex.channel) {
      if (!packedMap[tex.path]) {
        packedMap[tex.path] = {
          path: tex.path,
          channels: { r: [], g: [], b: [], a: [] },
          alpha_mode: tex.alpha_mode,
          colorspace: tex.colorspace
        };
      }
      packedMap[tex.path].channels[tex.channel].push(channel);
      if (packedMap[tex.path].alpha_mode !== tex.alpha_mode) {
        errors.push("packed texture '" + tex.path + "' mixes alpha modes " + packedMap[tex.path].alpha_mode + " and " + tex.alpha_mode);
      }
    }
    texturePlans.push({
      channel: channel,
      path: tex.path,
      uv: uv,
      channel_selector: tex.channel,
      colorspace: tex.colorspace,
      alpha_mode: tex.alpha_mode,
      alpha: tex.alpha,
      interpolation: tex.interpolation,
      extension: tex.extension,
      strength: tex.strength,
      distance_m: tex.distance_m,
      convention: tex.convention,
      mapping: tex.mapping
    });
  }
  const paths = Object.keys(pathUsage);
  for (let i = 0; i < paths.length; i++) {
    const usage = pathUsage[paths[i]];
    const cs = Object.keys(usage.colorspaces);
    if (cs.length > 1) {
      errors.push("texture '" + paths[i] + "' is used as both " + cs.join(" and ") + " by channels " + usage.channels.join(", "));
      throw bkFail("COLORSPACE_CONFLICT",
        "texture '" + paths[i] + "' cannot be both sRGB and Non-Color: used by " + usage.channels.join(", "),
        "Use separate image files for base color/emission (sRGB) and data maps (Non-Color)",
        { path: paths[i], channels: usage.channels.slice(), colorspaces: cs });
    }
    const am = Object.keys(usage.alphaModes);
    if (am.length > 1) {
      throw bkFail("TEXTURE_ALPHA_CONFLICT",
        "texture '" + paths[i] + "' requires conflicting alpha modes " + am.join(" and ") + " for channels " + usage.channels.join(", "),
        "Use separate image datablocks/files or an explicit matching alpha_mode for shared channels",
        { path: paths[i], channels: usage.channels.slice(), alpha_modes: am });
    }
  }
  return {
    effectiveSpec: effective,
    texturePlans: texturePlans,
    probes: probes,
    pathUsage: pathUsage,
    packed: packedMap,
    errors: errors
  };
}

function bkDerivedMaterialName(oldName, partId, slot) {
  const suffix = "_" + bkHash8(oldName + "|" + partId + "|" + slot);
  const base = bkTruncateName(oldName, BK_MAX_NAME - suffix.length);
  let candidate = base + suffix;
  let n = 2;
  while (D.materials.get(candidate) !== null && D.materials.get(candidate) !== undefined) {
    const tag = "_" + bkHash8(oldName + "|" + partId + "|" + slot) + "_" + n;
    candidate = bkTruncateName(oldName, BK_MAX_NAME - tag.length) + tag;
    n++;
  }
  return candidate;
}

// ---------------------------------------------------------------------------
// Shader node graph construction
// ---------------------------------------------------------------------------

function bkNodeInput(node, name) {
  for (const input of node.inputs) {
    if (input.name === name || input.identifier === name) return input;
  }
  throw bkFail("INTERNAL_ERROR",
    "shader node " + node.name + " has no input '" + name + "'",
    "Report this as a scripts/material.js bug");
}

function bkNodeOutput(node, name) {
  for (const output of node.outputs) {
    if (output.name === name || output.identifier === name) return output;
  }
  throw bkFail("INTERNAL_ERROR",
    "shader node " + node.name + " has no output '" + name + "'",
    "Report this as a scripts/material.js bug");
}

function bkNewNode(ctx, type, name) {
  let node;
  try {
    node = ctx.nodes.new(type);
  } catch (err) {
    throw bkFail("INTERNAL_ERROR",
      "could not create shader node " + type + ": " + String(err && err.message ? err.message : err),
      "Check that Baku 0.7.5 supports this shader node type");
  }
  if (name) {
    try { node.name = name; } catch (err) { /* auto-suffixed name is fine */ }
    try { node.label = name; } catch (err) { /* optional label */ }
  }
  if (ctx && ctx.nodeRegions && typeof ctx.nodeRegions.set === "function") {
    try { ctx.nodeRegions.set(node.name, ctx.currentRegion || "root"); } catch (err) { /* optional */ }
  }
  return node;
}

function bkConnect(ctx, from, to, context) {
  if (!from || !to) {
    throw bkFail("INTERNAL_ERROR",
      "cannot link " + context + ": missing socket",
      "Report this as a scripts/material.js bug");
  }
  try {
    return ctx.links.new(from, to);
  } catch (err) {
    throw bkFail("INTERNAL_ERROR",
      "could not link " + context + ": " + String(err && err.message ? err.message : err),
      "Check shader socket compatibility in Baku 0.7.5");
  }
}

function bkSetSocketInput(socket, value) {
  try {
    socket.default_value = value;
  } catch (err) {
    if (Array.isArray(value) && value.length === 3) {
      socket.default_value = [value[0], value[1], value[2]];
      return;
    }
    throw bkFail("INTERNAL_ERROR",
      "could not set shader socket value: " + String(err && err.message ? err.message : err),
      "Report this as a scripts/material.js bug");
  }
}

function bkSetColorInput(socket, srgb, alpha) {
  const lin = bkSrgbToLinear(srgb);
  bkSetSocketInput(socket, [lin[0], lin[1], lin[2], alpha === undefined ? 1 : alpha]);
}

function bkMathNode(ctx, operation, a, b, name) {
  const node = bkNewNode(ctx, "ShaderNodeMath", name);
  node.operation = operation;
  const inputA = node.inputs[0];
  const inputB = node.inputs[1];
  if (typeof a === "number") bkSetSocketInput(inputA, bkClean(a));
  else bkConnect(ctx, a, inputA, name + " A");
  if (typeof b === "number") bkSetSocketInput(inputB, bkClean(b));
  else bkConnect(ctx, b, inputB, name + " B");
  return node.outputs[0];
}

function bkMapRangeNode(ctx, valueSocket, fromMin, fromMax, toMin, toMax, name) {
  const node = bkNewNode(ctx, "ShaderNodeMapRange", name);
  bkConnect(ctx, valueSocket, node.inputs[0], name + " Value");
  bkSetSocketInput(node.inputs[1], fromMin);
  bkSetSocketInput(node.inputs[2], fromMax);
  bkSetSocketInput(node.inputs[3], toMin);
  bkSetSocketInput(node.inputs[4], toMax);
  try { node.clamp = true; } catch (err) { /* clamp property optional */ }
  return node.outputs[0];
}

function bkRgbNode(ctx, srgb, name) {
  const node = bkNewNode(ctx, "ShaderNodeRGB", name);
  bkSetColorInput(node.outputs[0], srgb, 1);
  return node.outputs[0];
}

function bkValueNode(ctx, value, name) {
  const node = bkNewNode(ctx, "ShaderNodeValue", name);
  bkSetSocketInput(node.outputs[0], bkClean(value));
  return node.outputs[0];
}

function bkColorRampNode(ctx, factorSocket, colorA, colorB, posA, posB, name) {
  const node = bkNewNode(ctx, "ShaderNodeValToRGB", name);
  try { node.color_ramp.interpolation = "LINEAR"; } catch (err) { /* default linear */ }
  const elements = node.color_ramp.elements;
  const e0 = elements[0];
  const e1 = elements[1];
  e0.position = posA;
  e1.position = posB;
  const a = bkSrgbToLinear(colorA);
  const b = bkSrgbToLinear(colorB);
  e0.color = [a[0], a[1], a[2], 1];
  e1.color = [b[0], b[1], b[2], 1];
  bkConnect(ctx, factorSocket, node.inputs.get("Factor"), name + " Factor");
  return node.outputs.get("Color");
}

function bkMixColorNode(ctx, mode, factor, color1, color2, name) {
  const node = bkNewNode(ctx, "ShaderNodeMixRGB", name);
  node.blend_type = mode;
  const fac = node.inputs.get("Fac");
  if (typeof factor === "number") bkSetSocketInput(fac, factor);
  else bkConnect(ctx, factor, fac, name + " Factor");
  bkConnect(ctx, color1, node.inputs.get("Color1"), name + " Color1");
  bkConnect(ctx, color2, node.inputs.get("Color2"), name + " Color2");
  return node.outputs.get("Color");
}

function bkMixScalarNode(ctx, baseSocket, targetValue, maskSocket, name) {
  const inv = bkMathNode(ctx, "SUBTRACT", 1, maskSocket, name + " Invert");
  const a = bkMathNode(ctx, "MULTIPLY", baseSocket, inv, name + " Base");
  const b = bkMathNode(ctx, "MULTIPLY", targetValue, maskSocket, name + " Target");
  return bkMathNode(ctx, "ADD", a, b, name + " Result");
}

function bkRgbToBwNode(ctx, colorSocket, name) {
  const node = bkNewNode(ctx, "ShaderNodeRGBToBW", name);
  bkConnect(ctx, colorSocket, node.inputs.get("Color"), name + " Color");
  return node.outputs.get("Val");
}

function bkColorFromScalarNode(ctx, scalarSocket, name) {
  const node = bkNewNode(ctx, "ShaderNodeCombineColor", name);
  bkConnect(ctx, scalarSocket, node.inputs.get("Red"), name + " Red");
  bkConnect(ctx, scalarSocket, node.inputs.get("Green"), name + " Green");
  bkConnect(ctx, scalarSocket, node.inputs.get("Blue"), name + " Blue");
  return node.outputs.get("Color");
}

function bkSeparateColorNode(ctx, colorSocket, name) {
  const node = bkNewNode(ctx, "ShaderNodeSeparateColor", name);
  bkConnect(ctx, colorSocket, node.inputs.get("Color"), name + " Color");
  return node;
}

function bkObjectCoordsNode(ctx, scaleVec, rotationDeg, name) {
  const coord = bkNewNode(ctx, "ShaderNodeTexCoord", name + " Coordinates");
  const mapping = bkNewNode(ctx, "ShaderNodeMapping", name + " Mapping");
  try { mapping.vector_type = "POINT"; } catch (err) { /* default POINT */ }
  bkConnect(ctx, coord.outputs.get("Object"), mapping.inputs.get("Vector"), name + " Mapping Vector");
  const rot = [
    (rotationDeg[0] * Math.PI) / 180,
    (rotationDeg[1] * Math.PI) / 180,
    (rotationDeg[2] * Math.PI) / 180
  ];
  bkSetSocketInput(mapping.inputs.get("Location"), [0, 0, 0]);
  bkSetSocketInput(mapping.inputs.get("Rotation"), rot);
  bkSetSocketInput(mapping.inputs.get("Scale"), scaleVec);
  return mapping.outputs.get("Vector");
}

function bkUniformScaleVec(scaleM) {
  return [1 / scaleM, 1 / scaleM, 1 / scaleM];
}

function bkPatternBuild(ctx, pattern, namePrefix) {
  const type = pattern.type;
  const s = pattern.scale_m;
  const rotation = pattern.rotation_deg;
  let colors = pattern.colors;
  const posA = 0.5 - 0.45 * pattern.contrast;
  const posB = 0.5 + 0.45 * pattern.contrast;
  let factor = null;
  let color = null;
  let height = null;
  if (type === "wood") {
    const scaleVec = [1 / s, 1 / (s * 5), 1 / s];
    if (pattern.direction === "X") { scaleVec[0] = 1 / (s * 5); scaleVec[1] = 1 / s; }
    else if (pattern.direction === "Z") { scaleVec[2] = 1 / (s * 5); }
    const vec = bkObjectCoordsNode(ctx, scaleVec, rotation, namePrefix);
    const wave = bkNewNode(ctx, "ShaderNodeTexWave", namePrefix + " Grain");
    try { wave.wave_type = "BANDS"; } catch (err) { /* default BANDS */ }
    try { wave.bands_direction = pattern.direction === "DIAGONAL" ? "DIAGONAL" : pattern.direction; } catch (err) { /* default X */ }
    try { wave.wave_profile = "SIN"; } catch (err) { /* default SIN */ }
    bkConnect(ctx, vec, bkNodeInput(wave, "Vector"), namePrefix + " Vector");
    bkSetSocketInput(bkNodeInput(wave, "Scale"), 1);
    bkSetSocketInput(bkNodeInput(wave, "Distortion"), pattern.distortion);
    bkSetSocketInput(bkNodeInput(wave, "Detail"), pattern.detail);
    bkSetSocketInput(bkNodeInput(wave, "Detail Scale"), 1);
    bkSetSocketInput(bkNodeInput(wave, "Detail Roughness"), 0.5);
    factor = bkNodeOutput(wave, "Factor");
    color = bkColorRampNode(ctx, factor, colors[0], colors[1], posA, posB, namePrefix + " Color Ramp");
    height = factor;
  } else if (type === "marble" || type === "noise") {
    const vec = bkObjectCoordsNode(ctx, bkUniformScaleVec(s), rotation, namePrefix);
    const noise = bkNewNode(ctx, "ShaderNodeTexNoise", namePrefix + " Noise");
    bkConnect(ctx, vec, bkNodeInput(noise, "Vector"), namePrefix + " Vector");
    bkSetSocketInput(bkNodeInput(noise, "Scale"), 1);
    bkSetSocketInput(bkNodeInput(noise, "Detail"), pattern.detail);
    bkSetSocketInput(bkNodeInput(noise, "Roughness"), 0.55);
    bkSetSocketInput(bkNodeInput(noise, "Distortion"), pattern.distortion);
    factor = bkNodeOutput(noise, "Factor");
    color = bkColorRampNode(ctx, factor, colors[0], colors[1], posA, posB, namePrefix + " Color Ramp");
    height = factor;
  } else if (type === "brushed") {
    const scaleVec = [1 / s, 1 / s, 1 / s];
    if (pattern.direction === "X") { scaleVec[0] = 1 / (s * 8); }
    else if (pattern.direction === "Y") { scaleVec[1] = 1 / (s * 8); }
    else if (pattern.direction === "Z") { scaleVec[2] = 1 / (s * 8); }
    const vec = bkObjectCoordsNode(ctx, scaleVec, rotation, namePrefix);
    const noise = bkNewNode(ctx, "ShaderNodeTexNoise", namePrefix + " Brush Noise");
    bkConnect(ctx, vec, bkNodeInput(noise, "Vector"), namePrefix + " Vector");
    bkSetSocketInput(bkNodeInput(noise, "Scale"), 1);
    bkSetSocketInput(bkNodeInput(noise, "Detail"), pattern.detail);
    bkSetSocketInput(bkNodeInput(noise, "Roughness"), 0.6);
    bkSetSocketInput(bkNodeInput(noise, "Distortion"), 0);
    factor = bkNodeOutput(noise, "Factor");
    color = bkColorRampNode(ctx, factor, colors[0], colors[1], posA, posB, namePrefix + " Color Ramp");
    height = factor;
  } else if (type === "weave") {
    const vec = bkObjectCoordsNode(ctx, bkUniformScaleVec(s), rotation, namePrefix);
    const waveX = bkNewNode(ctx, "ShaderNodeTexWave", namePrefix + " Warp");
    const waveY = bkNewNode(ctx, "ShaderNodeTexWave", namePrefix + " Weft");
    try { waveX.wave_type = "BANDS"; waveY.wave_type = "BANDS"; } catch (err) { /* default */ }
    try { waveX.bands_direction = "X"; waveY.bands_direction = "Z"; } catch (err) { /* default */ }
    try { waveX.wave_profile = "SIN"; waveY.wave_profile = "SIN"; } catch (err) { /* default */ }
    bkConnect(ctx, vec, bkNodeInput(waveX, "Vector"), namePrefix + " Warp Vector");
    bkConnect(ctx, vec, bkNodeInput(waveY, "Vector"), namePrefix + " Weft Vector");
    bkSetSocketInput(bkNodeInput(waveX, "Scale"), 1);
    bkSetSocketInput(bkNodeInput(waveY, "Scale"), 1);
    bkSetSocketInput(bkNodeInput(waveX, "Distortion"), 0);
    bkSetSocketInput(bkNodeInput(waveY, "Distortion"), 0);
    bkSetSocketInput(bkNodeInput(waveX, "Detail"), 0);
    bkSetSocketInput(bkNodeInput(waveY, "Detail"), 0);
    factor = bkMathNode(ctx, "MULTIPLY", bkNodeOutput(waveX, "Factor"), bkNodeOutput(waveY, "Factor"), namePrefix + " Weave Factor");
    color = bkColorRampNode(ctx, factor, colors[0], colors[1], posA, posB, namePrefix + " Color Ramp");
    height = factor;
  } else if (type === "checker") {
    const vec = bkObjectCoordsNode(ctx, bkUniformScaleVec(s), rotation, namePrefix);
    const checker = bkNewNode(ctx, "ShaderNodeTexChecker", namePrefix + " Checker");
    bkConnect(ctx, vec, bkNodeInput(checker, "Vector"), namePrefix + " Vector");
    bkSetSocketInput(bkNodeInput(checker, "Scale"), 1);
    bkSetColorInput(bkNodeInput(checker, "Color1"), colors[0], 1);
    bkSetColorInput(bkNodeInput(checker, "Color2"), colors[1], 1);
    color = bkNodeOutput(checker, "Color");
    height = bkNodeOutput(checker, "Factor");
  } else if (type === "voronoi") {
    const vec = bkObjectCoordsNode(ctx, bkUniformScaleVec(s), rotation, namePrefix);
    const vor = bkNewNode(ctx, "ShaderNodeTexVoronoi", namePrefix + " Cells");
    try { vor.feature = "F1"; vor.distance = "EUCLIDEAN"; } catch (err) { /* defaults */ }
    bkConnect(ctx, vec, bkNodeInput(vor, "Vector"), namePrefix + " Vector");
    bkSetSocketInput(bkNodeInput(vor, "Scale"), 1);
    factor = bkNodeOutput(vor, "Distance");
    color = bkColorRampNode(ctx, factor, colors[0], colors[1], Math.max(0.02, posA * 0.7), Math.min(0.98, posB * 1.2), namePrefix + " Color Ramp");
    height = factor;
  } else {
    const vec = bkObjectCoordsNode(ctx, bkUniformScaleVec(s), rotation, namePrefix);
    const grad = bkNewNode(ctx, "ShaderNodeTexGradient", namePrefix + " Gradient");
    bkConnect(ctx, vec, bkNodeInput(grad, "Vector"), namePrefix + " Vector");
    factor = bkNodeOutput(grad, "Factor");
    color = bkColorRampNode(ctx, factor, colors[0], colors[1], posA, posB, namePrefix + " Color Ramp");
    height = factor;
  }
  return { color: color, height: height, factor: factor };
}

function bkAcquireImage(ctx, plan, texturePlan) {
  const key = texturePlan.path + "|" + texturePlan.colorspace + "|" + texturePlan.alpha_mode;
  if (ctx.imageCache.has(key)) return ctx.imageCache.get(key);
  let image = null;
  for (const candidate of D.images) {
    if (bkResolveImagePath(candidate) === texturePlan.path) {
      const info = bkReadImageInfo(candidate);
      if (info.colorspace === texturePlan.colorspace && info.alpha_mode === texturePlan.alpha_mode) {
        image = candidate;
        break;
      }
    }
  }
  let created = false;
  if (image === null) {
    try {
      image = D.images.load(texturePlan.path);
    } catch (err) {
      throw bkFail("TEXTURE_LOAD_FAILED",
        "could not load texture for " + texturePlan.channel + ": " + texturePlan.path + " (" + String(err && err.message ? err.message : err).trim() + ")",
        "Pass an absolute path to an existing readable image file for every texture channel",
        { channel: texturePlan.channel, path: texturePlan.path });
    }
    created = true;
    try {
      image.colorspace_settings.name = texturePlan.colorspace;
    } catch (err) {
      throw bkFail("INTERNAL_ERROR",
        "could not set image colorspace to " + texturePlan.colorspace + ": " + String(err && err.message ? err.message : err),
        "Check Baku image colorspace support");
    }
    try {
      image.alpha_mode = texturePlan.alpha_mode;
    } catch (err) {
      throw bkFail("INTERNAL_ERROR",
        "could not set image alpha_mode to " + texturePlan.alpha_mode + ": " + String(err && err.message ? err.message : err),
        "Check Baku image alpha_mode support");
    }
  }
  const entry = { image: image, created: created, colorspace: texturePlan.colorspace, alpha_mode: texturePlan.alpha_mode };
  ctx.imageCache.set(key, entry);
  ctx.createdImages.push(entry);
  return entry;
}

function bkTextureVector(ctx, texturePlan, name) {
  let uvNode = ctx.uvNodes.get(texturePlan.uv);
  if (!uvNode) {
    uvNode = bkNewNode(ctx, "ShaderNodeUVMap", "UV " + texturePlan.uv);
    try { uvNode.uv_map = texturePlan.uv; } catch (err) {
      throw bkFail("INTERNAL_ERROR", "could not set UVMap node uv_map", "Report this as a scripts/material.js bug");
    }
    ctx.uvNodes.set(texturePlan.uv, uvNode);
  }
  const uvOut = uvNode.outputs.get("UV");
  if (!texturePlan.mapping) return uvOut;
  const map = bkNewNode(ctx, "ShaderNodeMapping", name + " Mapping");
  try { map.vector_type = "POINT"; } catch (err) { /* default POINT */ }
  bkConnect(ctx, uvOut, map.inputs.get("Vector"), name + " Mapping Vector");
  const m = texturePlan.mapping;
  const rot = [(m.rotation_deg[0] * Math.PI) / 180, (m.rotation_deg[1] * Math.PI) / 180, (m.rotation_deg[2] * Math.PI) / 180];
  bkSetSocketInput(map.inputs.get("Location"), m.location);
  bkSetSocketInput(map.inputs.get("Rotation"), rot);
  bkSetSocketInput(map.inputs.get("Scale"), m.scale);
  return map.outputs.get("Vector");
}

function bkTextureImageNode(ctx, texturePlan) {
  const key = texturePlan.path + "|" + texturePlan.uv + "|" + texturePlan.interpolation + "|" +
    texturePlan.extension + "|" + JSON.stringify(texturePlan.mapping || null);
  if (ctx.imageNodesByKey.has(key)) return ctx.imageNodesByKey.get(key);
  const acquired = bkAcquireImage(ctx, ctx.plan, texturePlan);
  const prevRegion = ctx.currentRegion;
  ctx.currentRegion = "texture:" + texturePlan.channel;
  const node = bkNewNode(ctx, "ShaderNodeTexImage", "Texture " + texturePlan.channel);
  node.image = acquired.image;
  try { node.interpolation = texturePlan.interpolation; } catch (err) { /* default */ }
  try { node.extension = texturePlan.extension; } catch (err) { /* default */ }
  const vec = bkTextureVector(ctx, texturePlan, "Texture " + texturePlan.channel);
  bkConnect(ctx, vec, bkNodeInput(node, "Vector"), "Texture " + texturePlan.channel + " Vector");
  ctx.currentRegion = prevRegion;
  const entry = { node: node, image: acquired.image, image_created: acquired.created };
  ctx.imageNodesByKey.set(key, entry);
  return entry;
}

function bkTextureChannelSocket(ctx, texturePlan, textureNode, wantColor) {
  const node = textureNode.node;
  const selector = texturePlan.channel_selector;
  if (wantColor) return node.outputs.get("Color");
  const prevRegion = ctx.currentRegion;
  const region = "texture:" + texturePlan.channel;
  if (texturePlan.channel === "alpha" && selector === null) {
    ctx.currentRegion = region;
    const out = bkRgbToBwNode(ctx, node.outputs.get("Color"), "Texture alpha luminance");
    ctx.currentRegion = prevRegion;
    return out;
  }
  if (selector === null || selector === undefined) {
    ctx.currentRegion = region;
    const out = bkRgbToBwNode(ctx, node.outputs.get("Color"), "Texture " + texturePlan.channel + " luminance");
    ctx.currentRegion = prevRegion;
    return out;
  }
  if (selector === "a") return node.outputs.get("Alpha");
  let sep = ctx.separateByNode.get(node);
  if (!sep) {
    ctx.currentRegion = region;
    sep = bkSeparateColorNode(ctx, node.outputs.get("Color"), "Separate " + texturePlan.channel);
    ctx.currentRegion = prevRegion;
    ctx.separateByNode.set(node, sep);
  }
  if (selector === "r") return sep.outputs.get("Red");
  if (selector === "g") return sep.outputs.get("Green");
  return sep.outputs.get("Blue");
}

function bkAddBumpNode(ctx, state, heightSocket, strength, distanceM, name) {
  const bump = bkNewNode(ctx, "ShaderNodeBump", name);
  bkSetSocketInput(bkNodeInput(bump, "Strength"), bkClean(strength));
  bkSetSocketInput(bkNodeInput(bump, "Distance"), bkClean(distanceM));
  bkConnect(ctx, heightSocket, bkNodeInput(bump, "Height"), name + " Height");
  if (state.normal) {
    bkConnect(ctx, state.normal, bkNodeInput(bump, "Normal"), name + " Normal");
  }
  state.normal = bkNodeOutput(bump, "Normal");
}

function bkEffectiveTexture(ctx, channel) {
  const list = ctx.plan.textures && ctx.plan.textures.texturePlans ? ctx.plan.textures.texturePlans : [];
  for (let i = 0; i < list.length; i++) {
    if (list[i].channel === channel) return list[i];
  }
  return null;
}

function bkApplyEffectNodes(ctx, state, effect, index) {
  const prefix = "Effect " + (index + 1) + " " + effect.type;
  const maskFromNoise = () => {
    const vec = bkObjectCoordsNode(ctx, bkUniformScaleVec(effect.scale_m), [0, 0, 0], prefix);
    const noise = bkNewNode(ctx, "ShaderNodeTexNoise", prefix + " Noise");
    bkConnect(ctx, vec, bkNodeInput(noise, "Vector"), prefix + " Vector");
    bkSetSocketInput(bkNodeInput(noise, "Scale"), 1);
    bkSetSocketInput(bkNodeInput(noise, "Detail"), effect.detail === undefined ? 3 : effect.detail);
    bkSetSocketInput(bkNodeInput(noise, "Roughness"), 0.55);
    bkSetSocketInput(bkNodeInput(noise, "Distortion"), 0);
    return bkNodeOutput(noise, "Factor");
  };
  if (effect.type === "blend") {
    const noiseFactor = maskFromNoise();
    const shaped = bkMapRangeNode(ctx, noiseFactor, 0.25, 0.75, 0, 1, prefix + " Mask Range");
    const mask = bkMathNode(ctx, "MULTIPLY", shaped, effect.amount, prefix + " Mask");
    const overlay = bkRgbNode(ctx, effect.color, prefix + " Color");
    const mode = effect.mode === "mix" ? "MIX" : (effect.mode === "multiply" ? "MULTIPLY" : (effect.mode === "add" ? "ADD" : "SCREEN"));
    state.color = bkMixColorNode(ctx, mode, mask, state.color, overlay, prefix + " Blend");
    return;
  }
  if (effect.type === "scratches") {
    const s = effect.scale_m;
    const scaleVec = [1 / s, 1 / s, 1 / s];
    if (effect.direction === "X") scaleVec[0] = 1 / (s * 8);
    else if (effect.direction === "Y") scaleVec[1] = 1 / (s * 8);
    else scaleVec[2] = 1 / (s * 8);
    const vec = bkObjectCoordsNode(ctx, scaleVec, [0, 0, 0], prefix);
    const noise = bkNewNode(ctx, "ShaderNodeTexNoise", prefix + " Noise");
    bkConnect(ctx, vec, bkNodeInput(noise, "Vector"), prefix + " Vector");
    bkSetSocketInput(bkNodeInput(noise, "Scale"), 1);
    bkSetSocketInput(bkNodeInput(noise, "Detail"), 6);
    bkSetSocketInput(bkNodeInput(noise, "Roughness"), 0.7);
    bkSetSocketInput(bkNodeInput(noise, "Distortion"), 1.5);
    const noiseFactor = bkNodeOutput(noise, "Factor");
    const ramp = bkColorRampNode(ctx, noiseFactor, [0, 0, 0], [1, 1, 1], 0.68, 0.78, prefix + " Lines Ramp");
    const lines = bkRgbToBwNode(ctx, ramp, prefix + " Lines Value");
    const mask = bkMathNode(ctx, "MULTIPLY", lines, effect.amount, prefix + " Mask");
    const scratchColor = bkRgbNode(ctx, effect.color, prefix + " Color");
    state.color = bkMixColorNode(ctx, "MIX", mask, state.color, scratchColor, prefix + " Color Mix");
    if (state.roughness) {
      state.roughness = bkMixScalarNode(ctx, state.roughness, effect.roughness, mask, prefix + " Roughness");
    }
    if (effect.depth_m > 0) {
      bkAddBumpNode(ctx, state, mask, 1, effect.depth_m, prefix + " Bump");
    }
    return;
  }
  if (effect.type === "edge_wear") {
    const geo = bkNewNode(ctx, "ShaderNodeNewGeometry", prefix + " Geometry");
    const pointiness = bkNodeOutput(geo, "Pointiness");
    const edgeFactor = bkMapRangeNode(ctx, pointiness, 0.5, 0.65, 0, 1, prefix + " Edge Range");
    const noiseFactor = maskFromNoise();
    const noiseShaped = bkMapRangeNode(ctx, noiseFactor, 0.3, 0.7, 0, 1, prefix + " Noise Range");
    const combined = bkMathNode(ctx, "MULTIPLY", edgeFactor, noiseShaped, prefix + " Wear Combining");
    const mask = bkMathNode(ctx, "MULTIPLY", combined, effect.amount, prefix + " Mask");
    const wearColor = bkRgbNode(ctx, effect.color, prefix + " Color");
    state.color = bkMixColorNode(ctx, "MIX", mask, state.color, wearColor, prefix + " Color Mix");
    if (state.roughness) {
      state.roughness = bkMixScalarNode(ctx, state.roughness, effect.roughness, mask, prefix + " Roughness");
    }
    if (effect.depth_m > 0) {
      bkAddBumpNode(ctx, state, mask, 1, effect.depth_m, prefix + " Bump");
    }
    return;
  }
  if (effect.type === "rust") {
    const noiseFactor = maskFromNoise();
    const ramp = bkColorRampNode(ctx, noiseFactor, [0, 0, 0], [1, 1, 1], 0.45, 0.65, prefix + " Patch Ramp");
    const patch = bkRgbToBwNode(ctx, ramp, prefix + " Patch Value");
    const mask = bkMathNode(ctx, "MULTIPLY", patch, effect.amount, prefix + " Mask");
    const rustA = bkRgbNode(ctx, effect.color, prefix + " Color");
    const rustB = bkRgbNode(ctx, effect.dark_color, prefix + " Dark Color");
    const rustColor = bkMixColorNode(ctx, "MIX", noiseFactor, rustA, rustB, prefix + " Rust Color");
    state.color = bkMixColorNode(ctx, "MIX", mask, state.color, rustColor, prefix + " Color Mix");
    if (state.roughness) {
      state.roughness = bkMixScalarNode(ctx, state.roughness, effect.roughness, mask, prefix + " Roughness");
    }
    if (state.metallic) {
      state.metallic = bkMixScalarNode(ctx, state.metallic, effect.metallic, mask, prefix + " Metallic");
    }
    if (effect.depth_m > 0) {
      bkAddBumpNode(ctx, state, mask, 1, effect.depth_m, prefix + " Bump");
    }
    return;
  }
  const ao = bkNewNode(ctx, "ShaderNodeAmbientOcclusion", prefix + " AO");
  bkSetSocketInput(bkNodeInput(ao, "Distance"), bkClean(effect.ao_distance_m));
  try { ao.samples = 8; } catch (err) { /* default samples */ }
  try { ao.inside = false; } catch (err) { /* default outside */ }
  const aoValue = bkNodeOutput(ao, "AO");
  const crevice = bkMathNode(ctx, "SUBTRACT", 1, aoValue, prefix + " Crevice");
  const noiseFactor = maskFromNoise();
  const noiseShaped = bkMapRangeNode(ctx, noiseFactor, 0.3, 0.7, 0, 1, prefix + " Noise Range");
  const combined = bkMathNode(ctx, "MULTIPLY", crevice, noiseShaped, prefix + " Dirt Combining");
  const mask = bkMathNode(ctx, "MULTIPLY", combined, effect.amount, prefix + " Mask");
  const dirtColor = bkRgbNode(ctx, effect.color, prefix + " Color");
  state.color = bkMixColorNode(ctx, "MIX", mask, state.color, dirtColor, prefix + " Color Mix");
  if (state.roughness) {
    state.roughness = bkMixScalarNode(ctx, state.roughness, effect.roughness, mask, prefix + " Roughness");
  }
  if (effect.depth_m > 0) {
    bkAddBumpNode(ctx, state, mask, 1, effect.depth_m, prefix + " Bump");
  }
}

function bkSetPrincipledValue(bsdf, inputName, value) {
  const socket = bsdf.inputs.get(inputName);
  if (!socket) return;
  if (typeof value === "number" || typeof value === "boolean" || typeof value === "string") {
    bkSetSocketInput(socket, value);
  } else if (Array.isArray(value)) {
    if (value.length === 3) bkSetSocketInput(socket, [value[0], value[1], value[2]]);
    else bkSetSocketInput(socket, value);
  }
}

function bkApplyMaterialSpec(mat, plan) {
  const spec = plan.effectiveSpec;
  mat.use_nodes = true;
  const tree = mat.node_tree;
  while (tree.nodes.length > 0) tree.nodes.remove(tree.nodes[0]);
  const ctx = {
    mat: mat,
    tree: tree,
    nodes: tree.nodes,
    links: tree.links,
    plan: plan,
    imageCache: new Map(),
    imageNodesByKey: new Map(),
    uvNodes: new Map(),
    separateByNode: new Map(),
    nodeRegions: new Map(),
    currentRegion: "root",
    createdImages: []
  };
  const outNode = bkNewNode(ctx, "ShaderNodeOutputMaterial", "Material Output");
  const bsdf = bkNewNode(ctx, "ShaderNodeBsdfPrincipled", "Principled BSDF");
  bkConnect(ctx, bkNodeOutput(bsdf, "BSDF"), bkNodeInput(outNode, "Surface"), "Principled to Output");

  const baseLin = bkSrgbToLinear(spec.base_color);
  bkSetPrincipledValue(bsdf, "Base Color", [baseLin[0], baseLin[1], baseLin[2], 1]);
  bkSetPrincipledValue(bsdf, "Metallic", spec.metallic);
  bkSetPrincipledValue(bsdf, "Roughness", spec.roughness);
  bkSetPrincipledValue(bsdf, "IOR", spec.ior);
  bkSetPrincipledValue(bsdf, "Alpha", spec.alpha);
  bkSetPrincipledValue(bsdf, "Specular IOR Level", spec.specular);
  bkSetPrincipledValue(bsdf, "Transmission Weight", spec.transmission);
  bkSetPrincipledValue(bsdf, "Coat Weight", spec.coat);
  bkSetPrincipledValue(bsdf, "Coat Roughness", spec.coat_roughness);
  bkSetPrincipledValue(bsdf, "Sheen Weight", spec.sheen);
  bkSetPrincipledValue(bsdf, "Sheen Roughness", spec.sheen_roughness);
  bkSetPrincipledValue(bsdf, "Subsurface Weight", spec.subsurface);
  bkSetPrincipledValue(bsdf, "Subsurface Scale", spec.subsurface_scale_m);
  bkSetPrincipledValue(bsdf, "Subsurface Radius", spec.subsurface_radius);
  const emLin = bkSrgbToLinear(spec.emission_color);
  bkSetPrincipledValue(bsdf, "Emission Color", [emLin[0], emLin[1], emLin[2], 1]);
  bkSetPrincipledValue(bsdf, "Emission Strength", spec.emission_strength);
  bkSetPrincipledValue(bsdf, "Anisotropic", spec.anisotropic);

  const effects = spec.effects || [];
  const hasEffects = effects.length > 0;
  const baseTexPlan = bkEffectiveTexture(ctx, "base_color");
  const aoPlan = bkEffectiveTexture(ctx, "ao");
  const roughPlan = bkEffectiveTexture(ctx, "roughness");
  const metalPlan = bkEffectiveTexture(ctx, "metallic");
  const normalPlan = bkEffectiveTexture(ctx, "normal");
  const emissionPlan = bkEffectiveTexture(ctx, "emission");
  const alphaPlan = bkEffectiveTexture(ctx, "alpha");
  const heightPlan = bkEffectiveTexture(ctx, "height");

  const needsColorChain = baseTexPlan !== null || spec.pattern !== null || aoPlan !== null || hasEffects;
  const state = {
    color: null,
    roughness: null,
    metallic: null,
    normal: null
  };

  let baseAlphaLinked = false;
  let baseTexNode = null;
  if (needsColorChain) {
    let patternHeight = null;
    if (baseTexPlan) {
      baseTexNode = bkTextureImageNode(ctx, baseTexPlan);
      state.color = bkNodeOutput(baseTexNode.node, "Color");
      if (baseTexPlan.alpha) {
        bkConnect(ctx, bkNodeOutput(baseTexNode.node, "Alpha"), bsdf.inputs.get("Alpha"), "Base Color Alpha");
        baseAlphaLinked = true;
      }
    } else if (spec.pattern) {
      ctx.currentRegion = "pattern";
      const patternNodes = bkPatternBuild(ctx, spec.pattern, "Pattern " + spec.pattern.type);
      state.color = patternNodes.color;
      patternHeight = patternNodes.height;
      if (patternHeight && spec.pattern.bump_strength > 0 && spec.pattern.bump_distance_m > 0) {
        bkAddBumpNode(ctx, state, patternHeight, spec.pattern.bump_strength, spec.pattern.bump_distance_m, "Pattern Bump");
      }
      ctx.currentRegion = "root";
    } else {
      ctx.currentRegion = "base_color";
      state.color = bkRgbNode(ctx, spec.base_color, "Base Color");
      ctx.currentRegion = "root";
    }
    if (aoPlan) {
      ctx.currentRegion = "texture:ao";
      const aoNode = bkTextureImageNode(ctx, aoPlan);
      const aoColor = aoPlan.channel_selector === null || aoPlan.channel_selector === undefined
        ? bkNodeOutput(aoNode.node, "Color")
        : bkColorFromScalarNode(ctx, bkTextureChannelSocket(ctx, aoPlan, aoNode, false), "AO Scalar");
      state.color = bkMixColorNode(ctx, "MULTIPLY", 1, state.color, aoColor, "AO Multiply");
      ctx.currentRegion = "root";
    }
  }

  if (roughPlan) {
    const tn = bkTextureImageNode(ctx, roughPlan);
    state.roughness = bkTextureChannelSocket(ctx, roughPlan, tn, false);
  } else if (hasEffects) {
    ctx.currentRegion = "effects";
    state.roughness = bkValueNode(ctx, spec.roughness, "Roughness Value");
    ctx.currentRegion = "root";
  }
  if (metalPlan) {
    const tn = bkTextureImageNode(ctx, metalPlan);
    state.metallic = bkTextureChannelSocket(ctx, metalPlan, tn, false);
  } else if (hasEffects) {
    ctx.currentRegion = "effects";
    state.metallic = bkValueNode(ctx, spec.metallic, "Metallic Value");
    ctx.currentRegion = "root";
  }

  if (normalPlan) {
    ctx.currentRegion = "texture:normal";
    const tn = bkTextureImageNode(ctx, normalPlan);
    const nmap = bkNewNode(ctx, "ShaderNodeNormalMap", "Normal Map");
    try { nmap.space = "TANGENT"; } catch (err) { /* default TANGENT */ }
    try { nmap.uv_map = normalPlan.uv; } catch (err) { /* set UV explicitly below */ }
    bkSetSocketInput(bkNodeInput(nmap, "Strength"), bkClean(normalPlan.strength));
    bkConnect(ctx, bkNodeOutput(tn.node, "Color"), bkNodeInput(nmap, "Color"), "Normal Map Color");
    state.normal = bkNodeOutput(nmap, "Normal");
    ctx.currentRegion = "root";
  }

  if (heightPlan && heightPlan.distance_m > 0 && heightPlan.strength > 0) {
    ctx.currentRegion = "texture:height";
    const hn = bkTextureImageNode(ctx, heightPlan);
    const heightSocket = bkTextureChannelSocket(ctx, heightPlan, hn, false);
    bkAddBumpNode(ctx, state, heightSocket, heightPlan.strength, heightPlan.distance_m, "Height Bump");
    ctx.currentRegion = "root";
  }

  ctx.currentRegion = "effects";
  for (let i = 0; i < effects.length; i++) {
    bkApplyEffectNodes(ctx, state, effects[i], i);
  }
  ctx.currentRegion = "root";

  if (needsColorChain && state.color) {
    bkConnect(ctx, state.color, bsdf.inputs.get("Base Color"), "Base Color");
  }
  if (state.roughness) {
    bkConnect(ctx, state.roughness, bsdf.inputs.get("Roughness"), "Roughness");
  }
  if (state.metallic) {
    bkConnect(ctx, state.metallic, bsdf.inputs.get("Metallic"), "Metallic");
  }
  if (state.normal) {
    bkConnect(ctx, state.normal, bsdf.inputs.get("Normal"), "Normal");
  }
  if (emissionPlan) {
    const en = bkTextureImageNode(ctx, emissionPlan);
    bkConnect(ctx, bkNodeOutput(en.node, "Color"), bsdf.inputs.get("Emission Color"), "Emission Color");
  }
  if (alphaPlan) {
    const an = bkTextureImageNode(ctx, alphaPlan);
    const alphaSocket = bkTextureChannelSocket(ctx, alphaPlan, an, false);
    bkConnect(ctx, alphaSocket, bsdf.inputs.get("Alpha"), "Alpha Texture");
  }
  return {
    createdImages: ctx.createdImages,
    baseAlphaLinked: baseAlphaLinked,
    alphaTextureLinked: alphaPlan !== null,
    nodeRegions: ctx.nodeRegions
  };
}

function bkGraphValue(value) {
  if (value === null || value === undefined) return "null";
  if (typeof value === "number") {
    if (!bkIsFiniteNumber(value)) return String(value);
    const rounded = Math.round(value * 1e6) / 1e6;
    return String(rounded === 0 ? 0 : rounded);
  }
  if (typeof value === "boolean" || typeof value === "string") return JSON.stringify(value);
  if (Array.isArray(value)) {
    const out = [];
    for (let i = 0; i < value.length; i++) out.push(bkGraphValue(value[i]));
    return "[" + out.join(",") + "]";
  }
  if (typeof value === "object") {
    try {
      const arr = Array.from(value);
      const out = [];
      for (let i = 0; i < arr.length; i++) out.push(bkGraphValue(arr[i]));
      return "[" + out.join(",") + "]";
    } catch (err) {
      return String(value);
    }
  }
  return String(value);
}

function bkNodeGraphDescriptor(node, activeBsdf) {
  const parts = ["name=" + String(node.name), "type=" + String(node.type)];
  const properties = [
    "blend_type", "operation", "uv_map", "space", "interpolation", "extension",
    "vector_type", "wave_type", "bands_direction", "wave_profile", "feature",
    "distance", "noise_dimensions", "voronoi_dimensions", "normalize", "invert",
    "data_type", "clamp_factor", "clamp_result", "use_clamp", "is_active_output"
  ];
  for (let i = 0; i < properties.length; i++) {
    let value;
    try { value = node[properties[i]]; } catch (err) { continue; }
    if (typeof value === "string" || typeof value === "number" || typeof value === "boolean") {
      parts.push(properties[i] + "=" + bkGraphValue(value));
    }
  }
  let image = null;
  try { image = node.image || null; } catch (err) { image = null; }
  if (image) {
    let raw = null;
    try { raw = image.filepath_raw || image.filepath || ""; } catch (err) { raw = ""; }
    let base = "";
    if (typeof raw === "string" && raw.length > 0) {
      const normalized = raw.split(String.fromCharCode(92)).join("/");
      const split = normalized.split("/");
      base = split[split.length - 1] || "";
    }
    let colorspace = null;
    try { colorspace = image.colorspace_settings ? image.colorspace_settings.name : null; } catch (err) { colorspace = null; }
    let alphaMode = null;
    try { alphaMode = image.alpha_mode || null; } catch (err) { alphaMode = null; }
    parts.push("image=" + bkGraphValue(image.name) + "|" + bkGraphValue(base) + "|" +
      bkGraphValue(colorspace) + "|" + bkGraphValue(alphaMode));
  }
  let ramp = null;
  try { ramp = node.color_ramp || null; } catch (err) { ramp = null; }
  if (ramp) {
    const rampParts = ["ramp"];
    try {
      const elements = ramp.elements;
      const count = elements.length;
      for (let i = 0; i < count; i++) {
        let position = null;
        let color = null;
        try { position = elements[i].position; } catch (err) { position = null; }
        try { color = Array.from(elements[i].color); } catch (err) { color = null; }
        rampParts.push(bkGraphValue(position) + ":" + bkGraphValue(color));
      }
    } catch (err) { /* default ramp */ }
    try { rampParts.push("interpolation=" + bkGraphValue(ramp.interpolation)); } catch (err) { /* optional */ }
    parts.push(rampParts.join(","));
  }
  if (node.inputs) {
    let index = 0;
    for (const input of node.inputs) {
      let skipDefault = false;
      if (node === activeBsdf && BK_PRINCIPLED_SCALAR_SOCKET_NAMES.indexOf(input.name) !== -1) {
        skipDefault = true;
      }
      let defaultValue = null;
      if (!skipDefault) {
        try { defaultValue = bkInputDefault(input); } catch (err) { defaultValue = null; }
      }
      parts.push("in[" + index + "]=" + String(input.name || "") +
        (skipDefault ? "=<scalar>" : "=" + bkGraphValue(defaultValue)));
      index++;
    }
  }
  return parts.join(";");
}

function bkGraphSnapshot(tree, nodeRegions) {
  const activeBsdf = bkActivePrincipled(tree);
  const nodes = [];
  const nodeMap = {};
  if (tree) {
    for (const node of tree.nodes) {
      const descriptor = bkNodeGraphDescriptor(node, activeBsdf);
      let region = "root";
      if (nodeRegions && typeof nodeRegions.get === "function") {
        try {
          const found = nodeRegions.get(node.name);
          if (typeof found === "string" && found.length > 0) region = found;
        } catch (err) { /* default region */ }
      }
      nodes.push({
        name: String(node.name),
        type: String(node.type),
        region: region,
        descriptor: descriptor
      });
      nodeMap[String(node.name)] = { type: String(node.type), descriptor: descriptor };
    }
  }
  nodes.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  const links = [];
  if (tree) {
    for (const link of tree.links) {
      const fromNode = link.from_node ? String(link.from_node.name) : "";
      const fromSocket = link.from_socket ? String(link.from_socket.name) : "";
      const toNode = link.to_node ? String(link.to_node.name) : "";
      const toSocket = link.to_socket ? String(link.to_socket.name) : "";
      links.push({
        from_node: fromNode,
        from_socket: fromSocket,
        to_node: toNode,
        to_socket: toSocket,
        key: fromNode + "." + fromSocket + "->" + toNode + "." + toSocket
      });
    }
  }
  links.sort((a, b) => (a.key < b.key ? -1 : a.key > b.key ? 1 : 0));
  const storedLinks = [];
  for (let i = 0; i < links.length; i++) {
    storedLinks.push({
      from_node: links[i].from_node,
      from_socket: links[i].from_socket,
      to_node: links[i].to_node,
      to_socket: links[i].to_socket
    });
  }
  return {
    stored: JSON.stringify({ schema: 1, nodes: nodes, links: storedLinks }),
    nodes: nodeMap,
    links: links
  };
}

function bkCompareGraphSnapshots(storedRaw, liveSnapshot) {
  let stored = null;
  if (typeof storedRaw === "string" && storedRaw.length > 0) {
    try { stored = JSON.parse(storedRaw); } catch (err) { stored = null; }
  }
  if (!stored || stored.schema !== 1 || !Array.isArray(stored.nodes) || !Array.isArray(stored.links)) {
    return { available: false, matches: false };
  }
  const storedNodes = {};
  for (let i = 0; i < stored.nodes.length; i++) {
    const entry = stored.nodes[i];
    if (!entry || typeof entry.name !== "string" || typeof entry.descriptor !== "string") {
      return { available: false, matches: false };
    }
    storedNodes[entry.name] = {
      type: typeof entry.type === "string" ? entry.type : "",
      region: typeof entry.region === "string" ? entry.region : "root",
      descriptor: entry.descriptor
    };
  }
  const changed = [];
  const missing = [];
  const added = [];
  const storedNames = Object.keys(storedNodes).sort();
  const liveNames = Object.keys(liveSnapshot.nodes).sort();
  for (let i = 0; i < storedNames.length; i++) {
    const name = storedNames[i];
    const live = liveSnapshot.nodes[name];
    if (!live) missing.push(name);
    else if (live.descriptor !== storedNodes[name].descriptor) changed.push(name);
  }
  for (let i = 0; i < liveNames.length; i++) {
    if (!storedNodes[liveNames[i]]) added.push(liveNames[i]);
  }
  const storedLinkMap = {};
  for (let i = 0; i < stored.links.length; i++) {
    const l = stored.links[i];
    if (!l || typeof l.from_node !== "string" || typeof l.to_node !== "string") continue;
    const key = l.from_node + "." + String(l.from_socket || "") + "->" +
      l.to_node + "." + String(l.to_socket || "");
    storedLinkMap[key] = l;
  }
  const liveLinkMap = {};
  for (let i = 0; i < liveSnapshot.links.length; i++) liveLinkMap[liveSnapshot.links[i].key] = liveSnapshot.links[i];
  const linksAdded = [];
  const linksRemoved = [];
  const storedKeys = Object.keys(storedLinkMap).sort();
  const liveKeys = Object.keys(liveLinkMap).sort();
  for (let i = 0; i < storedKeys.length; i++) {
    if (!liveLinkMap[storedKeys[i]]) linksRemoved.push(storedLinkMap[storedKeys[i]]);
  }
  for (let i = 0; i < liveKeys.length; i++) {
    if (!storedLinkMap[liveKeys[i]]) linksAdded.push(liveLinkMap[liveKeys[i]]);
  }
  return {
    available: true,
    matches: changed.length === 0 && missing.length === 0 && added.length === 0 &&
      linksAdded.length === 0 && linksRemoved.length === 0,
    changed: changed,
    missing: missing,
    added: added,
    linksAdded: linksAdded,
    linksRemoved: linksRemoved,
    storedNodes: storedNodes
  };
}

function bkAllowedRebuildRegions(source) {
  if (source.preset !== undefined && source.preset !== null) return { all: true, map: {} };
  const map = {};
  if (source.pattern !== undefined) map["pattern"] = true;
  if (source.effects !== undefined) map["effects"] = true;
  if (source.textures !== undefined) {
    if (source.textures === null) {
      const channels = ["base_color", "metallic", "roughness", "normal", "ao", "emission", "alpha", "height"];
      for (let i = 0; i < channels.length; i++) map["texture:" + channels[i]] = true;
      map["base_color"] = true;
    } else if (bkIsObject(source.textures)) {
      const keys = Object.keys(source.textures);
      for (let i = 0; i < keys.length; i++) {
        map["texture:" + keys[i]] = true;
        if (keys[i] === "base_color") map["base_color"] = true;
      }
    }
  }
  return { all: false, map: map };
}

function bkRebuildSafetyConflicts(existingMaterial, stored, source, liveSnapshot, storedSnapshotRaw) {
  const conflicts = [];
  if (source.preset !== undefined && source.preset !== null) return conflicts;
  const allowed = bkAllowedRebuildRegions(source);
  const regionAllowed = (region) => allowed.all || (typeof region === "string" && allowed.map[region] === true);
  if (stored !== null) {
    if (typeof storedSnapshotRaw !== "string" || storedSnapshotRaw.length === 0) {
      conflicts.push({
        channel: "material", kind: "graph_snapshot_missing",
        message: "stored material metadata has no recorded graph snapshot; a rebuild cannot prove which live nodes are unrequested"
      });
      return conflicts;
    }
    const comparison = bkCompareGraphSnapshots(storedSnapshotRaw, liveSnapshot);
    if (!comparison.available) {
      conflicts.push({
        channel: "material", kind: "graph_snapshot_invalid",
        message: "stored graph snapshot is invalid and cannot prove rebuild safety"
      });
      return conflicts;
    }
    if (comparison.matches) return conflicts;
    for (let i = 0; i < comparison.changed.length; i++) {
      const name = comparison.changed[i];
      const region = comparison.storedNodes[name].region;
      if (!regionAllowed(region)) {
        conflicts.push({
          channel: "shader_graph", kind: "unpreserved_live_node_change",
          message: "live node '" + name + "' differs from recorded metadata and is outside the explicitly replaced regions",
          node: name, node_region: region
        });
      }
    }
    for (let i = 0; i < comparison.missing.length; i++) {
      const name = comparison.missing[i];
      const region = comparison.storedNodes[name].region;
      if (!regionAllowed(region)) {
        conflicts.push({
          channel: "shader_graph", kind: "unpreserved_live_node_missing",
          message: "recorded node '" + name + "' is missing from the live graph and is outside the explicitly replaced regions",
          node: name, node_region: region
        });
      }
    }
    for (let i = 0; i < comparison.added.length; i++) {
      conflicts.push({
        channel: "shader_graph", kind: "unrecorded_live_node_added",
        message: "live graph contains unrecorded node '" + comparison.added[i] + "' that a rebuild would discard",
        node: comparison.added[i]
      });
    }
    const linkConflicts = [];
    const checkLinks = (links, label) => {
      for (let i = 0; i < links.length; i++) {
        const l = links[i];
        const fromRegion = comparison.storedNodes[l.from_node] ? comparison.storedNodes[l.from_node].region : null;
        const toRegion = comparison.storedNodes[l.to_node] ? comparison.storedNodes[l.to_node].region : null;
        const ok = fromRegion !== null && toRegion !== null &&
          regionAllowed(fromRegion) && regionAllowed(toRegion);
        if (!ok) {
          linkConflicts.push({
            channel: "shader_graph", kind: "unpreserved_live_link_change",
            message: "live link " + label + " '" + l.from_node + "->" + l.to_node +
              "' involves nodes outside the explicitly replaced regions",
            from_node: l.from_node, to_node: l.to_node
          });
        }
      }
    };
    checkLinks(comparison.linksAdded, "added");
    checkLinks(comparison.linksRemoved, "removed");
    for (let i = 0; i < linkConflicts.length; i++) conflicts.push(linkConflicts[i]);
    return conflicts;
  }
  const captured = bkCaptureMaterial(existingMaterial);
  const unmanagedKinds = [
    "unmanaged_material_replaced", "unmanaged_input_chain_replaced",
    "unmanaged_normal_chain_replaced", "unmanaged_nodes_replaced",
    "unmanaged_texture_mapping_replaced"
  ];
  for (let i = 0; i < captured.notes.length; i++) {
    const note = captured.notes[i];
    if (unmanagedKinds.indexOf(note.kind) !== -1) {
      conflicts.push({
        channel: "shader_graph", kind: "unmanaged_graph_rebuild_unproven",
        message: "rebuild would replace unmanaged live nodes that cannot be reconstructed from metadata: " + note.kind,
        detail: note.detail || null
      });
    }
  }
  return conflicts;
}

function bkInPlaceScalarConflicts(existingMaterial, source) {
  const requested = [];
  for (let i = 0; i < BK_PBR_KEYS.length; i++) {
    const key = BK_PBR_KEYS[i];
    if (source[key] !== undefined && source[key] !== null) requested.push(key);
  }
  const conflicts = [];
  if (requested.length === 0) {
    return { requested: requested, conflicts: conflicts, bsdf: null, tree: null };
  }
  const tree = existingMaterial && existingMaterial.use_nodes ? existingMaterial.node_tree : null;
  const bsdf = tree ? bkActivePrincipled(tree) : null;
  if (bsdf === null) {
    conflicts.push({
      channel: "material", kind: "active_principled_not_direct",
      message: "update cannot write scalar inputs in place because the active Material Output Surface is not directly linked to a Principled BSDF"
    });
    return { requested: requested, conflicts: conflicts, bsdf: null, tree: tree };
  }
  for (let i = 0; i < requested.length; i++) {
    const key = requested[i];
    const socketName = BK_PRINCIPLED_SOCKETS[key];
    const socket = bsdf.inputs.get(socketName);
    if (!socket) {
      conflicts.push({
        channel: key, kind: "principled_socket_missing",
        message: "active Principled BSDF has no '" + socketName + "' input for " + key,
        socket: socketName
      });
      continue;
    }
    const link = bkInputLinkTo(tree, bsdf, socket);
    if (link && link.from_node) {
      conflicts.push({
        channel: key, kind: "requested_input_connected",
        message: "requested scalar input '" + socketName + "' is connected to '" +
          link.from_node.name + "' (" + link.from_node.type + "); in-place update only writes unconnected inputs",
        socket: socketName, source_node: link.from_node.name, source_type: link.from_node.type
      });
    }
  }
  return { requested: requested, conflicts: conflicts, bsdf: bsdf, tree: tree };
}

function bkGraphMetadataState(stored, storedSnapshotRaw, liveSnapshot) {
  if (stored === null) {
    return {
      status: "unverified",
      reason: "material has no recorded graph snapshot; unrequested metadata is not proven against the preserved live graph"
    };
  }
  if (typeof storedSnapshotRaw !== "string" || storedSnapshotRaw.length === 0) {
    return {
      status: "unverified",
      reason: "stored material metadata has no recorded graph snapshot; unrequested recorded fields are not proven against the preserved live graph"
    };
  }
  const comparison = bkCompareGraphSnapshots(storedSnapshotRaw, liveSnapshot);
  if (comparison.available && comparison.matches) {
    return { status: "synced", reason: "" };
  }
  return {
    status: "stale",
    reason: "live shader graph differs from the recorded graph snapshot; unrequested recorded metadata may be stale"
  };
}

function bkRaiseBindingConflicts(conflicts) {
  const labels = [];
  for (let i = 0; i < conflicts.length; i++) {
    const conflict = conflicts[i];
    labels.push(String(conflict.channel || "material") + " (" + String(conflict.kind || "conflict") + ")");
  }
  throw bkFail("BINDING_CONFLICT",
    "material: update cannot be applied safely: " + labels.join("; "),
    "Preserve the live graph by updating unconnected Principled inputs or explicitly request replacement of the affected channels/pattern; no scene writes were made",
    { conflicts: conflicts });
}

function bkMaterialMetadata(spec, plan) {
  const texturesMeta = {};
  const tkeys = Object.keys(spec.textures);
  for (let i = 0; i < tkeys.length; i++) {
    const channel = tkeys[i];
    const t = spec.textures[channel];
    texturesMeta[channel] = {
      path: t.path,
      uv: t.uv,
      channel: t.channel,
      colorspace: t.colorspace,
      alpha_mode: t.alpha_mode,
      alpha: t.alpha,
      interpolation: t.interpolation,
      extension: t.extension,
      strength: t.strength,
      distance_m: t.distance_m,
      convention: t.convention,
      mapping: t.mapping
    };
  }
  let alphaMeta;
  if (spec.textures.alpha) {
    alphaMeta = {
      source: "texture",
      alpha_mode: spec.textures.alpha.alpha_mode,
      path: spec.textures.alpha.path,
      channel: spec.textures.alpha.channel,
      value: spec.alpha
    };
  } else if (spec.textures.base_color && spec.textures.base_color.alpha) {
    alphaMeta = {
      source: "base_color_alpha",
      alpha_mode: spec.textures.base_color.alpha_mode,
      path: spec.textures.base_color.path,
      value: spec.alpha
    };
  } else {
    alphaMeta = { source: "value", alpha_mode: "STRAIGHT", value: spec.alpha };
  }
  const effectsMeta = spec.effects.map((e) => e.type);
  return {
    generator: BK_GENERATOR,
    schema: BK_SCHEMA,
    kind: "material",
    preset: spec.preset === null ? "custom" : spec.preset,
    spec: spec,
    textures: texturesMeta,
    packed: plan.textures.packed,
    alpha: alphaMeta,
    effects: effectsMeta,
    pattern: spec.pattern === null ? null : {
      type: spec.pattern.type,
      scale_m: spec.pattern.scale_m,
      bump_strength: spec.pattern.bump_strength,
      bump_distance_m: spec.pattern.bump_distance_m
    },
    normal_convention: "OpenGL +Y",
    color_space: "sRGB base_color/emission; Non-Color data textures",
    units: "meters",
    metadata_status: plan && plan.metadataStatus ? plan.metadataStatus : "synced",
    metadata_reason: plan && plan.metadataReason ? plan.metadataReason : "",
    graph_snapshot: plan && plan.graphSnapshotForWrite !== undefined ? plan.graphSnapshotForWrite : null
  };
}

function bkWriteMaterialProps(mat, bkId, meta) {
  mat["bk_id"] = bkId;
  mat["bk_generator"] = meta.generator;
  mat["bk_schema"] = meta.schema;
  mat["bk_kind"] = meta.kind;
  mat["bk_preset"] = meta.preset;
  mat["bk_spec"] = JSON.stringify(meta.spec);
  mat["bk_textures"] = JSON.stringify(meta.textures);
  mat["bk_packed"] = JSON.stringify(meta.packed);
  mat["bk_alpha"] = JSON.stringify(meta.alpha);
  mat["bk_effects"] = JSON.stringify(meta.effects);
  mat["bk_pattern"] = meta.pattern === null ? "" : JSON.stringify(meta.pattern);
  mat["bk_normal_convention"] = meta.normal_convention;
  mat["bk_color_space"] = meta.color_space;
  mat["bk_units"] = meta.units;
  mat["bk_up_axis"] = "Z";
  mat["bk_width_axis"] = "X";
  mat["bk_front_axis"] = "-Y";
  mat["bk_metadata_sync"] = meta.metadata_status || "synced";
  mat["bk_metadata_reason"] = meta.metadata_reason || "";
  if (meta.graph_snapshot !== undefined && meta.graph_snapshot !== null) {
    mat["bk_graph_snapshot"] = meta.graph_snapshot;
  } else if (bkCustomPropInfo(mat, "bk_graph_snapshot").present) {
    delete mat["bk_graph_snapshot"];
  }
}

// ---------------------------------------------------------------------------
// Inspection, planning, commit and result envelopes
// ---------------------------------------------------------------------------

function bkBuildInspectResult(targetOb, targetInfo, meshInfo, slotFilter) {
  const uvLayers = meshInfo.uv_layers.slice();
  const slotRows = [];
  const materialRows = [];
  const seenMaterials = new Set();
  const filterSlot = slotFilter === null || slotFilter === undefined ? null : slotFilter;
  if (filterSlot !== null && (filterSlot < 0 || filterSlot >= meshInfo.slots.length)) {
    throw bkFail("SLOT_OUT_OF_RANGE",
      "slot " + filterSlot + " is outside the target's " + meshInfo.slots.length + " material slots",
      "Use a zero-based slot index from 0 to " + Math.max(0, meshInfo.slots.length - 1),
      { slot: filterSlot, slot_count: meshInfo.slots.length });
  }
  for (let i = 0; i < meshInfo.slots.length; i++) {
    if (filterSlot !== null && i !== filterSlot) continue;
    const slot = meshInfo.slots[i];
    const mat = slot.material;
    const dataMat = slot.data_material;
    slotRows.push({
      index: i,
      link: slot.link,
      slot_name: slot.slot_name,
      face_count: meshInfo.slot_face_counts[i] || 0,
      material: mat ? mat.name : null,
      material_bk_id: mat ? (() => { const id = bkIdValue(mat["bk_id"]); return typeof id === "string" ? id : null; })() : null,
      data_material: dataMat ? dataMat.name : null,
      data_material_bk_id: dataMat ? (() => { const id = bkIdValue(dataMat["bk_id"]); return typeof id === "string" ? id : null; })() : null
    });
    if (mat) {
      const key = mat.name + "|" + (bkIdValue(mat["bk_id"]) || "");
      if (!seenMaterials.has(key)) {
        seenMaterials.add(key);
        const report = bkDescribeMaterial(mat, uvLayers);
        report.users = mat.users;
        materialRows.push(report);
      }
    }
  }
  const losses = [];
  const checks = [];
  checks.push({
    rule: "material.slot_inventory",
    status: "pass",
    severity: "required",
    part: targetInfo.id,
    material: null,
    slot: filterSlot,
    measured: slotRows.length,
    unit: "slots",
    threshold: 1,
    evidence: { slots: slotRows, uv_layers: uvLayers, face_count: meshInfo.face_count }
  });
  for (let i = 0; i < materialRows.length; i++) {
    const matReport = materialRows[i];
    const matLosses = bkBuildLosses(matReport, null);
    for (let j = 0; j < matLosses.length; j++) {
      const entry = Object.assign({ material: matReport.name }, matLosses[j]);
      losses.push(entry);
    }
    if (matReport.normal_map) {
      checks.push({
        rule: "material.normal_convention",
        status: matReport.normal_map.space === "TANGENT" ? "pass" : "fail",
        severity: "required",
        part: targetInfo.id,
        material: matReport.name,
        slot: filterSlot,
        measured: matReport.normal_map.space,
        unit: "normal space",
        threshold: "TANGENT +Y",
        evidence: matReport.normal_map
      });
    }
    for (let j = 0; j < matReport.images.length; j++) {
      const img = matReport.images[j];
      checks.push({
        rule: "material.texture_dependency",
        status: img.missing ? "fail" : "pass",
        severity: "required",
        part: targetInfo.id,
        material: matReport.name,
        slot: filterSlot,
        measured: img.missing ? "missing" : "readable",
        unit: "image file",
        threshold: "readable",
        evidence: img
      });
    }
    if (matLosses.length > 0) {
      checks.push({
        rule: "material.procedural_fidelity",
        status: "warn",
        severity: "optional",
        part: targetInfo.id,
        material: matReport.name,
        slot: filterSlot,
        measured: matReport.procedural_node_types.length,
        unit: "procedural node types",
        threshold: 0,
        evidence: { losses: matLosses }
      });
    }
  }
  const out = {
    ok: true,
    changed: false,
    read_only: true,
    generator: BK_GENERATOR,
    schema: BK_SCHEMA,
    operation: "inspect",
    params: { op: "inspect", part: targetInfo.id, slot: filterSlot === null ? undefined : filterSlot },
    units: "meters",
    axes: { up: "Z", width: "X", front: "-Y" },
    target: targetInfo,
    uv_layers: uvLayers,
    slots: slotRows,
    materials: materialRows,
    counts: {
      slots: slotRows.length,
      total_slots: meshInfo.slots.length,
      faces: meshInfo.face_count,
      materials: materialRows.length
    },
    checks: checks,
    losses: losses
  };
  if (filterSlot !== null) out.slot_filter = filterSlot;
  return out;
}

function bkValidateMaterialName(rawName, derivedName, field) {
  let name = rawName;
  if (name === undefined || name === null) {
    name = derivedName;
  } else {
    if (typeof name !== "string") {
      throw bkFail("INVALID_OPTION",
        (field || "name") + " must be a string (got " + bkFormatValue(rawName) + ")",
        "Pass a material name of 1 to " + BK_MAX_NAME + " characters", { option: "name" });
    }
    if (name.length < 1 || name.length > BK_MAX_NAME) {
      throw bkFail("INVALID_OPTION",
        (field || "name") + " must be 1 to " + BK_MAX_NAME + " characters (got " + name.length + ")",
        "Pass a short unique material name", { option: "name", length: name.length });
    }
    if (name.indexOf("\u0000") !== -1) {
      throw bkFail("INVALID_OPTION", (field || "name") + " must not contain NUL characters",
        "Pass a short unique material name", { option: "name" });
    }
  }
  if (name.length > BK_MAX_NAME) name = name.slice(0, BK_MAX_NAME);
  return name;
}

function bkDefaultMaterialName(partId, slot, preset) {
  const suffix = "_" + slot + (preset ? "_" + preset : "");
  const prefix = "BK_Mat_" + bkSlug(partId);
  return bkTruncateName(prefix + suffix, BK_MAX_NAME);
}

function bkPlanMaterial(rawParams) {
  const source = rawParams === null || rawParams === undefined ? {} : rawParams;
  if (!bkIsObject(source)) {
    throw bkFail("INVALID_PARAMS", "params must be a JSON object",
      "Pass op, part, slot, faces and material options in the params object");
  }
  const opRaw = source.op;
  if (opRaw === undefined || opRaw === null) {
    throw bkFail("INVALID_PARAMS", "op is required; supported: " + BK_OPERATIONS.join(", "),
      "Pass op as one of: " + BK_OPERATIONS.join(", "));
  }
  if (typeof opRaw !== "string") {
    throw bkFail("INVALID_OPTION", "op must be a string (got " + bkFormatValue(opRaw) + ")",
      "Pass op as one of: " + BK_OPERATIONS.join(", "));
  }
  if (BK_OPERATIONS.indexOf(opRaw) === -1) {
    throw bkFail("UNSUPPORTED_OPERATION",
      "unsupported op '" + opRaw + "'; supported: " + BK_OPERATIONS.join(", "),
      "Use one of: " + BK_OPERATIONS.join(", "), { op: opRaw });
  }
  const allowed = BK_COMMON_KEYS.concat(BK_OP_KEYS[opRaw]);
  const keys = Object.keys(source);
  for (let i = 0; i < keys.length; i++) {
    if (allowed.indexOf(keys[i]) === -1) {
      throw bkFail("INVALID_PARAMS",
        "unknown parameter '" + keys[i] + "'; accepted: " + allowed.join(", "),
        "Remove the unknown key or check docs/material.md for " + opRaw + " options");
    }
  }
  const part = source.part;
  if (typeof part !== "string" || part.length === 0) {
    throw bkFail("INVALID_TARGET", "part must be a nonempty string bk_id",
      "Pass the unique string bk_id of the target MESH part; list ids with scripts/inspect.js");
  }
  const targetOb = bkResolveMeshPart(part, "part");
  const targetInfo = bkPartInfo(targetOb, part);
  const meshInfo = bkMeshInfo(targetOb);
  const me = targetOb.data;

  if (opRaw === "inspect") {
    const slotParam = bkResolveSlotIndex(source.slot, "slot", false);
    const result = bkBuildInspectResult(targetOb, targetInfo, meshInfo, slotParam);
    return {
      kind: "material-plan",
      generator: BK_GENERATOR,
      schema: BK_SCHEMA,
      op: "inspect",
      params: { op: "inspect", part: part, slot: slotParam === null ? undefined : slotParam },
      targetOb: targetOb,
      meshInfo: meshInfo,
      target: targetInfo,
      slot: slotParam,
      result: result
    };
  }

  const slot = bkResolveSlotIndex(source.slot, "slot", true);
  if (source.faces === undefined || source.faces === null) {
    throw bkFail("INVALID_PARAMS", "faces is required for " + opRaw,
      "Pass an explicit face scope: 'all', [indices], {by:'indices',indices:[...]} or {by:'region',min,max}",
      { option: "faces" });
  }
  const faces = bkResolveFaceScope(source.faces, targetOb, me, meshInfo.face_count);
  const slotCount = meshInfo.slots.length;
  let slotLink = "DATA";
  let existingMaterial = null;
  let existingLink = null;

  if (opRaw === "create") {
    if (slot === 0 && slotCount === 0 && faces.count !== meshInfo.face_count) {
      throw bkFail("INVALID_OPTION",
        "the first material slot on a mesh with no slots applies to all " + meshInfo.face_count + " faces; face scope covers only " + faces.count,
        "Pass faces:'all' when creating slot 0 on a mesh that has no material slots",
        { slot: slot, face_count: meshInfo.face_count, scope_count: faces.count });
    }
    if (slot < slotCount) {
      throw bkFail("SLOT_OCCUPIED",
        "slot " + slot + " already exists on part '" + part + "'" +
          (meshInfo.slots[slot].material ? " with material '" + meshInfo.slots[slot].material.name + "'" : ""),
        "create appends a new slot at index " + slotCount + "; use update to modify an existing slot or assign to reassign faces",
        { slot: slot, slot_count: slotCount, next_slot: slotCount });
    }
    if (slot > slotCount) {
      throw bkFail("SLOT_OUT_OF_RANGE",
        "slot " + slot + " cannot be appended; current slot count is " + slotCount,
        "Pass slot " + slotCount + " to append the next material slot",
        { slot: slot, slot_count: slotCount, next_slot: slotCount });
    }
  } else {
    if (slot >= slotCount) {
      throw bkFail("SLOT_OUT_OF_RANGE",
        "slot " + slot + " is outside the target's " + slotCount + " material slots",
        "Use a zero-based slot index from 0 to " + Math.max(0, slotCount - 1),
        { slot: slot, slot_count: slotCount });
    }
    const slotRow = meshInfo.slots[slot];
    existingMaterial = slotRow.material;
    existingLink = slotRow.link;
    if (existingMaterial === null || existingMaterial === undefined) {
      throw bkFail("SLOT_EMPTY",
        "slot " + slot + " on part '" + part + "' has no material",
        opRaw === "assign" ? "Assign a material to this slot with create before assigning faces" :
          "Use create with slot " + slotCount + " to create a material, or update a populated slot",
        { slot: slot });
    }
    slotLink = existingLink;
  }

  let slotFaces = null;
  if (opRaw === "update") {
    const current = [];
    for (let fi = 0; fi < meshInfo.face_count; fi++) {
      if (meshInfo.face_indices[fi] === slot) current.push(fi);
    }
    slotFaces = {
      count: current.length,
      head: current.slice(0, BK_MAX_FACE_SAMPLES),
      truncated: current.length > BK_MAX_FACE_SAMPLES
    };
    let same = current.length === faces.indices.length;
    if (same) {
      for (let i = 0; i < current.length; i++) {
        if (current[i] !== faces.indices[i]) { same = false; break; }
      }
    }
    if (!same) {
      throw bkFail("FACE_SCOPE_MISMATCH",
        "update face scope does not match the " + current.length + " faces currently using slot " + slot,
        "Pass exactly the faces assigned to slot " + slot + " (faces:'all' works when every face uses the slot)",
        {
          slot: slot,
          expected_count: current.length,
          expected_indices: current.slice(0, BK_MAX_FACE_SAMPLES),
          provided_count: faces.indices.length,
          provided_indices: faces.indices.slice(0, BK_MAX_FACE_SAMPLES)
        });
    }
  }

  const planMeshInfo = {
    mesh_name: me.name,
    face_count: meshInfo.face_count,
    slot_count: meshInfo.slots.length,
    uv_layers: meshInfo.uv_layers.slice(),
    slot_face_counts: meshInfo.slot_face_counts.slice()
  };
  const plan = {
    kind: "material-plan",
    generator: BK_GENERATOR,
    schema: BK_SCHEMA,
    op: opRaw,
    params: { op: opRaw, part: part, slot: slot, faces: faces.requested },
    targetOb: targetOb,
    meshBeforeName: me.name,
    meshInfo: planMeshInfo,
    faceCountBefore: meshInfo.face_count,
    slotCountBefore: slotCount,
    target: targetInfo,
    slot: slot,
    slotLink: slotLink,
    faces: faces,
    slotFaces: slotFaces,
    changedFaces: 0,
    meshCopyNeeded: false,
    meshUsersBefore: me.users,
    materialAction: "none",
    materialName: null,
    materialId: null,
    materialNameBefore: null,
    materialUsersBefore: null,
    existingMaterial: null,
    keepExistingId: false,
    renameNeeded: false,
    nameWasDerived: false,
    requestedName: null,
    spec: null,
    effectiveSpec: null,
    textures: null,
    captureNotes: [],
    updateMode: null,
    requestedScalars: [],
    metadataStatus: "synced",
    metadataReason: "",
    graphSnapshotForWrite: null,
    graphSnapshotBefore: null,
    storedGraphSnapshotBefore: null
  };

  if (opRaw === "create") {
    const defaultName = bkDefaultMaterialName(part, slot, source.preset ? source.preset : null);
    const name = bkValidateMaterialName(source.name, defaultName, "name");
    plan.nameWasDerived = source.name === undefined || source.name === null;
    plan.materialName = name;
    plan.materialId = bkMaterialBkId(name);
    plan.materialAction = "new";
    const spec = bkResolveMaterialSpec(source, null, "create");
    const textures = bkPlanTextures(spec, meshInfo);
    plan.effectiveSpec = textures.effectiveSpec;
    plan.spec = textures.effectiveSpec;
    plan.textures = textures;
    plan.materialMetadata = bkMaterialMetadata(textures.effectiveSpec, plan);
    plan.meshCopyNeeded = me.users > 1;
    plan.changedFaces = faces.count;
    bkCheckMaterialCollisions(plan, null);
    return plan;
  }

  if (opRaw === "update") {
    let baseSpec = null;
    let notes = [];
    let stored = null;
    const storedRaw = existingMaterial["bk_spec"];
    if (typeof storedRaw === "string" && storedRaw.length > 0) {
      try {
        const parsed = JSON.parse(storedRaw);
        if (bkIsObject(parsed) && Array.isArray(parsed.base_color) && bkIsObject(parsed.textures) &&
            Array.isArray(parsed.effects) && (parsed.pattern === null || bkIsObject(parsed.pattern))) {
          stored = parsed;
        }
      } catch (err) {
        stored = null;
      }
    }
    if (stored !== null) {
      if (source.preset !== undefined && source.preset !== null) {
        baseSpec = stored;
      } else {
        const reconciled = bkReconcileUpdateBase(existingMaterial, stored, source);
        if (reconciled.conflicts.length > 0) bkRaiseBindingConflicts(reconciled.conflicts);
        baseSpec = reconciled.spec;
        notes = reconciled.notes;
      }
    } else {
      const captured = bkCaptureMaterial(existingMaterial);
      baseSpec = captured.spec;
      notes = captured.notes;
    }
    const spec = bkResolveMaterialSpec(source, baseSpec, "update");
    const structuralKeys = [];
    if (source.preset !== undefined && source.preset !== null) structuralKeys.push("preset");
    if (source.textures !== undefined) structuralKeys.push("textures");
    if (source.pattern !== undefined) structuralKeys.push("pattern");
    if (source.effects !== undefined) structuralKeys.push("effects");
    const updateMode = structuralKeys.length > 0 ? "rebuild" : "in_place";
    const updateTree = existingMaterial && existingMaterial.use_nodes ? existingMaterial.node_tree : null;
    let storedSnapshotRaw = null;
    try {
      const snapshotValue = existingMaterial["bk_graph_snapshot"];
      if (typeof snapshotValue === "string" && snapshotValue.length > 0) storedSnapshotRaw = snapshotValue;
    } catch (err) {
      storedSnapshotRaw = null;
    }
    const liveSnapshot = bkGraphSnapshot(updateTree, null);
    plan.graphSnapshotBefore = liveSnapshot.stored;
    plan.storedGraphSnapshotBefore = storedSnapshotRaw;
    if (updateMode === "in_place") {
      const inPlace = bkInPlaceScalarConflicts(existingMaterial, source);
      if (inPlace.conflicts.length > 0) bkRaiseBindingConflicts(inPlace.conflicts);
      plan.updateMode = "in_place";
      plan.requestedScalars = inPlace.requested.slice();
      const metadataState = bkGraphMetadataState(stored, storedSnapshotRaw, liveSnapshot);
      plan.metadataStatus = metadataState.status;
      plan.metadataReason = metadataState.reason;
      plan.graphSnapshotForWrite = storedSnapshotRaw;
      notes = [];
    } else {
      const rebuildConflicts = bkRebuildSafetyConflicts(
        existingMaterial, stored, source, liveSnapshot, storedSnapshotRaw);
      if (rebuildConflicts.length > 0) bkRaiseBindingConflicts(rebuildConflicts);
      plan.updateMode = "rebuild";
      plan.metadataStatus = "synced";
      plan.metadataReason = "";
      plan.graphSnapshotForWrite = null;
    }
    const textures = bkPlanTextures(spec, meshInfo);
    const effectiveSpec = textures.effectiveSpec;

    const meshCopyNeeded = slotLink === "DATA" && me.users > 1;
    const projectedUsers = existingMaterial.users + (meshCopyNeeded && slotLink === "DATA" ? 1 : 0);
    const materialNeedsCopy = projectedUsers > 1 || existingMaterial.use_fake_user;
    let materialName = existingMaterial.name;
    let materialId = null;
    let keepExistingId = false;
    let renameNeeded = false;
    let materialAction;
    plan.materialNameBefore = existingMaterial.name;
    plan.materialUsersBefore = existingMaterial.users;
    plan.existingMaterial = existingMaterial;
    if (materialNeedsCopy) {
      materialAction = "copy";
      let newName;
      if (source.name !== undefined && source.name !== null) {
        newName = bkValidateMaterialName(source.name, null, "name");
      } else {
        newName = bkDerivedMaterialName(existingMaterial.name, part, slot);
        plan.nameWasDerived = true;
      }
      materialName = newName;
      materialId = bkMaterialBkId(newName);
    } else {
      materialAction = "in-place";
      if (source.name !== undefined && source.name !== null) {
        const requested = bkValidateMaterialName(source.name, null, "name");
        if (requested !== existingMaterial.name) {
          materialName = requested;
          renameNeeded = true;
          materialId = bkMaterialBkId(requested);
        }
      }
      if (!renameNeeded) {
        const existingId = bkIdValue(existingMaterial["bk_id"]);
        if (typeof existingId === "string" && existingId.length > 0) {
          materialId = existingId;
          keepExistingId = true;
        } else {
          materialId = bkMaterialBkId(materialName);
        }
      }
    }
    plan.materialAction = materialAction;
    plan.materialName = materialName;
    plan.materialId = materialId;
    plan.keepExistingId = keepExistingId;
    plan.renameNeeded = renameNeeded;
    plan.effectiveSpec = effectiveSpec;
    plan.spec = effectiveSpec;
    plan.textures = textures;
    plan.materialMetadata = bkMaterialMetadata(effectiveSpec, plan);
    plan.meshCopyNeeded = meshCopyNeeded;
    plan.captureNotes = notes;
    plan.changedFaces = 0;
    const exclude = materialAction === "in-place" ? existingMaterial : null;
    bkCheckMaterialCollisions(plan, exclude);
    return plan;
  }

  // assign
  const material = existingMaterial;
  const changedIndices = [];
  for (let i = 0; i < faces.indices.length; i++) {
    const fi = faces.indices[i];
    if (meshInfo.face_indices[fi] !== slot) changedIndices.push(fi);
  }
  plan.materialAction = "assign";
  plan.materialName = material.name;
  plan.materialNameBefore = material.name;
  plan.materialUsersBefore = material.users;
  plan.materialId = (() => {
    const id = bkIdValue(material["bk_id"]);
    return typeof id === "string" ? id : null;
  })();
  plan.existingMaterial = material;
  plan.meshCopyNeeded = changedIndices.length > 0 && me.users > 1;
  plan.changedFaces = changedIndices.length;
  plan.changedFaceIndices = changedIndices;
  return plan;
}

function bkSetFaceMaterialIndices(mesh, indices, slot) {
  const nf = mesh.polygons.length;
  if (nf === 0) return 0;
  const values = new Int32Array(nf);
  mesh.polygons.foreach_get("material_index", values);
  let changed = 0;
  for (let i = 0; i < indices.length; i++) {
    const fi = indices[i];
    if (fi < 0 || fi >= nf) {
      throw bkFail("FACES_OUT_OF_RANGE",
        "face index " + fi + " is outside the target's " + nf + " faces during commit",
        "Rerun material assignment after topology edits",
        { face: fi, face_count: nf });
    }
    if (values[fi] !== slot) {
      values[fi] = slot;
      changed++;
    }
  }
  mesh.polygons.foreach_set("material_index", values);
  try { mesh.update(); } catch (err) { /* optional */ }
  return changed;
}

function bkCustomPropInfo(datablock, key) {
  if (datablock === null || datablock === undefined || typeof datablock.keys !== "function") {
    return { present: false, value: null };
  }
  let keys;
  try { keys = datablock.keys(); } catch (err) { return { present: false, value: null }; }
  if (!keys) return { present: false, value: null };
  for (let i = 0; i < keys.length; i++) {
    if (keys[i] === key) return { present: true, value: datablock[key] };
  }
  return { present: false, value: null };
}

function bkCustomStringValue(value) {
  if (typeof value === "string" && value.length > 0) return value;
  if (typeof value === "number" && Number.isFinite(value)) return String(value);
  if (typeof value === "boolean") return String(value);
  return null;
}

function bkMeshIdentityInfo(mesh) {
  const idInfo = bkCustomPropInfo(mesh, "bk_id");
  const objectInfo = bkCustomPropInfo(mesh, "bk_object_id");
  return {
    hasId: idInfo.present,
    id: bkCustomStringValue(idInfo.value),
    hasObjectId: objectInfo.present,
    objectId: bkCustomStringValue(objectInfo.value)
  };
}

function bkMeshUsersAfterExclusions(mesh, excludedNames) {
  const users = [];
  for (const ob of D.objects) {
    if (ob === null || ob === undefined || ob.type !== "MESH") continue;
    if (excludedNames && excludedNames.has(ob.name)) continue;
    if (ob.data === mesh) users.push(ob);
  }
  users.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  return users;
}

function bkPickMeshOwner(users) {
  if (users.length === 0) return null;
  for (let i = 0; i < users.length; i++) {
    if (bkCustomStringValue(bkCustomPropInfo(users[i], "bk_id").value) !== null) return users[i];
  }
  return users[0];
}

function bkExcludedOwnerIds(excludedNames) {
  const ids = new Set();
  for (const ob of D.objects) {
    if (ob === null || ob === undefined || !excludedNames.has(ob.name)) continue;
    const id = bkCustomStringValue(bkCustomPropInfo(ob, "bk_id").value);
    if (id !== null) ids.add(id);
  }
  return ids;
}

function bkUniqueId(base, used) {
  let candidate = String(base);
  if (!used.has(candidate)) {
    used.add(candidate);
    return candidate;
  }
  let n = 2;
  while (used.has(candidate + "-" + n)) n++;
  candidate = candidate + "-" + n;
  used.add(candidate);
  return candidate;
}

function bkPlanMeshOwnerReassignment(identity, remainingUsers, removedIds, usedIds, force) {
  if (!identity.hasId && !identity.hasObjectId) return null;
  let needsReassign = force;
  if (!needsReassign) {
    if (identity.hasObjectId) {
      if (identity.objectId === null) {
        needsReassign = true;
      } else {
        let ownerRemains = false;
        for (let i = 0; i < remainingUsers.length; i++) {
          if (bkCustomStringValue(bkCustomPropInfo(remainingUsers[i], "bk_id").value) === identity.objectId) {
            ownerRemains = true;
            break;
          }
        }
        needsReassign = !ownerRemains;
      }
    } else if (identity.hasId && identity.id !== null) {
      for (const removedId of removedIds) {
        if (identity.id === removedId + "/mesh" || identity.id.indexOf(removedId + "/") === 0) {
          needsReassign = true;
          break;
        }
      }
    }
  }
  if (!needsReassign) return null;
  const chosen = bkPickMeshOwner(remainingUsers);
  const chosenId = chosen !== null ? bkCustomStringValue(bkCustomPropInfo(chosen, "bk_id").value) : null;
  const change = { hasId: identity.hasId, hasObjectId: identity.hasObjectId, deleteObjectId: false };
  if (identity.hasId) {
    const base = chosenId !== null ? chosenId + "/mesh" : (identity.id !== null ? identity.id + "__detached" : "bk-mesh");
    change.id = bkUniqueId(base, usedIds);
  }
  if (identity.hasObjectId) {
    if (chosenId !== null) change.objectId = chosenId;
    else change.deleteObjectId = true;
  }
  return change;
}

function bkPlanDetachedMeshIdentity(target, oldMesh, usedIds, excludedNames) {
  const targetId = bkCustomStringValue(bkCustomPropInfo(target, "bk_id").value);
  const identity = bkMeshIdentityInfo(oldMesh);
  const remaining = bkMeshUsersAfterExclusions(oldMesh, excludedNames);
  let oldRemains = remaining.length > 0;
  try { if (oldMesh.use_fake_user) oldRemains = true; } catch (err) { /* optional */ }
  const targetOwnsOld = targetId !== null &&
    (identity.objectId === targetId || (identity.objectId === null && identity.id === targetId + "/mesh"));
  const plan = {
    was_shared: remaining.length > 0,
    meshIdOverride: undefined,
    meshObjectIdOverride: undefined,
    deleteMeshObjectId: false,
    oldIdentityChange: null
  };
  if (!identity.hasId && !identity.hasObjectId) return plan;
  const removedIds = bkExcludedOwnerIds(excludedNames);
  if (oldRemains) {
    if (targetOwnsOld) {
      plan.oldIdentityChange = bkPlanMeshOwnerReassignment(identity, remaining, removedIds, usedIds, true);
    } else {
      if (identity.hasId) {
        const base = targetId !== null ? targetId + "/mesh" :
          (identity.id !== null ? identity.id + "__detached" : "bk-mesh");
        plan.meshIdOverride = bkUniqueId(base, usedIds);
      }
      if (identity.hasObjectId) {
        if (targetId !== null) plan.meshObjectIdOverride = targetId;
        else plan.deleteMeshObjectId = true;
      }
      plan.oldIdentityChange = bkPlanMeshOwnerReassignment(identity, remaining, removedIds, usedIds, false);
    }
  } else if (identity.hasObjectId && identity.objectId !== targetId) {
    if (identity.hasId) {
      const base = targetId !== null ? targetId + "/mesh" :
        (identity.id !== null ? identity.id + "__detached" : "bk-mesh");
      plan.meshIdOverride = bkUniqueId(base, usedIds);
    }
    if (targetId !== null) plan.meshObjectIdOverride = targetId;
    else plan.deleteMeshObjectId = true;
  }
  return plan;
}

function bkApplyMeshIdentityChange(mesh, change) {
  if (!change) return;
  if (change.hasId && change.id !== undefined) mesh["bk_id"] = change.id;
  if (change.hasObjectId) {
    if (change.deleteObjectId) delete mesh["bk_object_id"];
    else if (change.objectId !== undefined) mesh["bk_object_id"] = change.objectId;
  }
}

function bkVerifyMeshIdentityChange(mesh, change, label) {
  if (!change) return;
  if (change.hasId && change.id !== undefined && bkExistingBkId(mesh) !== change.id) {
    throw bkFail("INTERNAL_ERROR", "material: post-write " + label + " bk_id mismatch",
      "Report this as a scripts/material.js bug");
  }
  if (change.hasObjectId) {
    const objectInfo = bkCustomPropInfo(mesh, "bk_object_id");
    if (change.deleteObjectId) {
      if (objectInfo.present) {
        throw bkFail("INTERNAL_ERROR", "material: post-write " + label + " kept stale bk_object_id",
          "Report this as a scripts/material.js bug");
      }
    } else if (change.objectId !== undefined &&
               bkCustomStringValue(objectInfo.value) !== change.objectId) {
      throw bkFail("INTERNAL_ERROR", "material: post-write " + label + " bk_object_id mismatch",
        "Report this as a scripts/material.js bug");
    }
  }
}

function bkApplyDetachedMeshOverrides(mesh, meshPlan) {
  if (meshPlan.meshIdOverride !== undefined) mesh["bk_id"] = meshPlan.meshIdOverride;
  if (meshPlan.deleteMeshObjectId) delete mesh["bk_object_id"];
  else if (meshPlan.meshObjectIdOverride !== undefined) mesh["bk_object_id"] = meshPlan.meshObjectIdOverride;
}

function bkVerifyDetachedMeshOverrides(mesh, meshPlan, label) {
  if (meshPlan.meshIdOverride !== undefined && bkExistingBkId(mesh) !== meshPlan.meshIdOverride) {
    throw bkFail("INTERNAL_ERROR", "material: post-write " + label + " bk_id mismatch",
      "Report this as a scripts/material.js bug");
  }
  const objectInfo = bkCustomPropInfo(mesh, "bk_object_id");
  if (meshPlan.deleteMeshObjectId && objectInfo.present) {
    throw bkFail("INTERNAL_ERROR", "material: post-write " + label + " kept stale bk_object_id",
      "Report this as a scripts/material.js bug");
  }
  if (meshPlan.meshObjectIdOverride !== undefined &&
      bkCustomStringValue(objectInfo.value) !== meshPlan.meshObjectIdOverride) {
    throw bkFail("INTERNAL_ERROR", "material: post-write " + label + " bk_object_id mismatch",
      "Report this as a scripts/material.js bug");
  }
}

function bkCollectAllBkIds() {
  const used = new Set();
  const stores = [D.objects, D.meshes, D.materials, D.collections];
  for (let i = 0; i < stores.length; i++) {
    for (const item of stores[i]) {
      const id = bkExistingBkId(item);
      if (id !== null) used.add(id);
    }
  }
  return used;
}

function bkPrepareBuiltMaterialMetadata(mat, plan, applied) {
  const snapshot = bkGraphSnapshot(mat.node_tree,
    applied && applied.nodeRegions ? applied.nodeRegions : null);
  plan.materialMetadata.graph_snapshot = snapshot.stored;
  plan.materialMetadata.metadata_status = "synced";
  plan.materialMetadata.metadata_reason = "";
  plan.metadataStatus = "synced";
  plan.metadataReason = "";
  plan.graphSnapshotForWrite = snapshot.stored;
}

function bkApplyInPlaceScalarUpdates(mat, plan) {
  const requested = plan.requestedScalars || [];
  if (requested.length === 0) return;
  const tree = mat && mat.use_nodes ? mat.node_tree : null;
  const bsdf = tree ? bkActivePrincipled(tree) : null;
  if (!bsdf) {
    throw bkFail("STALE_PLAN",
      "active Material Output Surface is no longer directly linked to a Principled BSDF",
      "Rerun the material update after repairing the shader graph");
  }
  for (let i = 0; i < requested.length; i++) {
    const key = requested[i];
    const socketName = BK_PRINCIPLED_SOCKETS[key];
    const socket = bsdf.inputs.get(socketName);
    if (!socket) {
      throw bkFail("STALE_PLAN",
        "active Principled BSDF lost input '" + socketName + "' before in-place update",
        "Rerun the material update after repairing the shader graph", { channel: key, socket: socketName });
    }
    const link = bkInputLinkTo(tree, bsdf, socket);
    if (link && link.from_node) {
      throw bkFail("STALE_PLAN",
        "requested input '" + socketName + "' became connected before in-place update",
        "Rerun the material update; in-place scalar writes require an unconnected input",
        { channel: key, socket: socketName, source_node: link.from_node.name });
    }
    const value = plan.effectiveSpec[key];
    if (key === "base_color" || key === "emission_color") {
      const linear = bkSrgbToLinear(value);
      bkSetPrincipledValue(bsdf, socketName, [linear[0], linear[1], linear[2], 1]);
    } else if (key === "subsurface_radius" && Array.isArray(value)) {
      bkSetPrincipledValue(bsdf, socketName, value.slice());
    } else {
      bkSetPrincipledValue(bsdf, socketName, value);
    }
  }
}

function bkCommitMaterialPlan(plan) {
  if (!plan || plan.kind !== "material-plan" || plan.generator !== BK_GENERATOR) {
    throw bkFail("INTERNAL_ERROR",
      "bkCommitMaterialPlan requires a plan from bkPlanMaterial or bkPreflightMaterial",
      "Report this as a scripts/material.js bug");
  }
  if (plan.op === "inspect") return plan.result;
  const targetOb = plan.targetOb;
  if (!targetOb || targetOb.type !== "MESH") {
    throw bkFail("INVALID_TARGET", "target part is no longer a MESH",
      "Rerun the material operation with a valid target");
  }
  if (D.objects.get(targetOb.name) === null || D.objects.get(targetOb.name) === undefined ||
      targetOb.data.name !== plan.meshBeforeName || targetOb.data.polygons.length !== plan.faceCountBefore) {
    throw bkFail("STALE_PLAN",
      "target object or mesh changed after material preflight (expected mesh '" + plan.meshBeforeName + "' with " + plan.faceCountBefore + " faces)",
      "Rerun the material operation after changing the scene",
      { target: plan.params.part });
  }
  if (targetOb.data.users !== plan.meshUsersBefore) {
    throw bkFail("STALE_PLAN",
      "mesh sharing changed after material preflight (expected " + plan.meshUsersBefore + " users, found " + targetOb.data.users + ")",
      "Rerun the material operation so copy-on-write sees the current sharing state",
      { mesh: targetOb.data.name, expected_users: plan.meshUsersBefore, actual_users: targetOb.data.users });
  }
  const currentSlots = targetOb.material_slots.length;
  if (plan.op === "create") {
    if (currentSlots !== plan.slotCountBefore || plan.slot !== plan.slotCountBefore) {
      throw bkFail("STALE_PLAN",
        "target slot count changed after preflight (expected " + plan.slotCountBefore + " slots)",
        "Rerun create after changing material slots; create appends the next slot index",
        { slot_count: currentSlots, expected: plan.slotCountBefore });
    }
    bkCheckMaterialCollisions(plan, null);
  } else {
    if (plan.slot >= currentSlots) {
      throw bkFail("STALE_PLAN", "slot " + plan.slot + " disappeared after material preflight",
        "Rerun the material operation", { slot: plan.slot });
    }
    const currentMat = targetOb.material_slots[plan.slot].material;
    if (!currentMat || currentMat.name !== plan.materialNameBefore) {
      throw bkFail("STALE_PLAN",
        "slot " + plan.slot + " material changed after preflight (expected '" + plan.materialNameBefore + "')",
        "Rerun the material operation after changing slots",
        { slot: plan.slot, expected: plan.materialNameBefore, actual: currentMat ? currentMat.name : null });
    }
    if (plan.op === "update") {
      const currentLink = targetOb.material_slots[plan.slot].link;
      if (currentLink !== plan.slotLink) {
        throw bkFail("STALE_PLAN",
          "slot " + plan.slot + " link changed from " + plan.slotLink + " to " + currentLink + " after preflight",
          "Rerun the material operation", { slot: plan.slot });
      }
      if (plan.materialUsersBefore !== null && plan.existingMaterial.users !== plan.materialUsersBefore) {
        throw bkFail("STALE_PLAN",
          "material sharing changed after material preflight (expected " + plan.materialUsersBefore + " users, found " + plan.existingMaterial.users + ")",
          "Rerun the material operation so copy-on-write sees the current sharing state",
          { material: plan.existingMaterial.name, expected_users: plan.materialUsersBefore, actual_users: plan.existingMaterial.users });
      }
      bkCheckMaterialCollisions(plan, plan.materialAction === "in-place" ? plan.existingMaterial : null);
    }
  }

  let mesh = targetOb.data;
  let meshCopied = false;
  let meshCopyName = null;
  if (plan.meshCopyNeeded) {
    const oldMesh = mesh;
    const usedIds = bkCollectAllBkIds();
    const meshIdentityPlan = bkPlanDetachedMeshIdentity(
      targetOb, oldMesh, usedIds, new Set([targetOb.name]));
    const copy = mesh.copy();
    meshCopyName = copy.name;
    targetOb.data = copy;
    mesh = copy;
    meshCopied = true;
    bkApplyDetachedMeshOverrides(mesh, meshIdentityPlan);
    bkApplyMeshIdentityChange(oldMesh, meshIdentityPlan.oldIdentityChange);
    bkVerifyDetachedMeshOverrides(mesh, meshIdentityPlan, "detached mesh copy");
    bkVerifyMeshIdentityChange(oldMesh, meshIdentityPlan.oldIdentityChange, "remaining shared mesh");
  }

  let applied = null;
  let committedMaterial = null;
  let actualChangedFaces = 0;

  if (plan.op === "create") {
    const mat = D.materials.new(plan.materialName);
    if (mat.name !== plan.materialName) {
      throw bkFail("COLLISION",
        "material name '" + plan.materialName + "' was reassigned to '" + mat.name + "' during commit",
        "Remove colliding materials and retry", { material: plan.materialName });
    }
    mat.use_nodes = true;
    applied = bkApplyMaterialSpec(mat, plan);
    bkPrepareBuiltMaterialMetadata(mat, plan, applied);
    bkWriteMaterialProps(mat, plan.materialId, plan.materialMetadata);
    mesh.materials.append(mat);
    if (mesh.materials.length !== plan.slot + 1 || mesh.materials[plan.slot] !== mat) {
      throw bkFail("STALE_PLAN",
        "could not append material to slot " + plan.slot + " during commit",
        "Rerun create with an explicit next slot index", { slot: plan.slot });
    }
    bkSetFaceMaterialIndices(mesh, plan.faces.indices, plan.slot);
    actualChangedFaces = plan.faces.count;
    committedMaterial = mat;
  } else if (plan.op === "update") {
    let mat;
    const inPlaceUpdate = plan.updateMode === "in_place";
    if (plan.materialAction === "copy") {
      mat = plan.existingMaterial.copy();
      mat.name = plan.materialName;
      if (mat.name !== plan.materialName) {
        throw bkFail("COLLISION",
          "material copy name '" + plan.materialName + "' was reassigned to '" + mat.name + "' during commit",
          "Provide an unused material name or omit name to derive one", { material: plan.materialName });
      }
      if (inPlaceUpdate) {
        bkApplyInPlaceScalarUpdates(mat, plan);
      } else {
        mat.use_nodes = true;
        applied = bkApplyMaterialSpec(mat, plan);
        bkPrepareBuiltMaterialMetadata(mat, plan, applied);
      }
      bkWriteMaterialProps(mat, plan.materialId, plan.materialMetadata);
      if (plan.slotLink === "DATA") {
        mesh.materials[plan.slot] = mat;
      } else {
        targetOb.material_slots[plan.slot].material = mat;
      }
    } else {
      mat = plan.existingMaterial;
      if (plan.renameNeeded) {
        mat.name = plan.materialName;
        if (mat.name !== plan.materialName) {
          throw bkFail("COLLISION",
            "material name '" + plan.materialName + "' was reassigned to '" + mat.name + "' during commit",
            "Provide an unused material name or omit name", { material: plan.materialName });
        }
      }
      if (inPlaceUpdate) {
        bkApplyInPlaceScalarUpdates(mat, plan);
      } else {
        mat.use_nodes = true;
        applied = bkApplyMaterialSpec(mat, plan);
        bkPrepareBuiltMaterialMetadata(mat, plan, applied);
      }
      bkWriteMaterialProps(mat, plan.keepExistingId ? plan.materialId : bkMaterialBkId(mat.name), plan.materialMetadata);
    }
    committedMaterial = mat;
    actualChangedFaces = 0;
  } else {
    if (plan.changedFaces > 0) {
      actualChangedFaces = bkSetFaceMaterialIndices(mesh, plan.faces.indices, plan.slot);
    }
    committedMaterial = targetOb.material_slots[plan.slot].material;
  }

  try { C.view_layer.update(); } catch (err) { /* optional */ }
  plan.committed = {
    meshCopied: meshCopied,
    meshCopyName: meshCopyName,
    changedFaces: actualChangedFaces,
    material: committedMaterial,
    images: applied && applied.createdImages ? applied.createdImages : []
  };
  return bkBuildMaterialResult(plan);
}

function bkBuildMaterialResult(plan) {
  const committed = plan.committed;
  const targetOb = plan.targetOb;
  const targetInfo = bkPartInfo(targetOb, plan.params.part);
  const meshInfo = bkMeshInfo(targetOb);
  const slotRow = plan.slot >= 0 && plan.slot < meshInfo.slots.length ? meshInfo.slots[plan.slot] : null;
  const material = slotRow ? slotRow.material : null;
  const materialReport = material ? bkDescribeMaterial(material, meshInfo.uv_layers) : null;
  const actualName = materialReport ? materialReport.name : null;
  const actualId = materialReport ? materialReport.bk_id : null;

  const cowInfo = {
    link: slotRow ? slotRow.link : plan.slotLink,
    mesh_users_before: plan.meshUsersBefore,
    mesh_copied: !!committed.meshCopied,
    mesh_name_before: plan.meshBeforeName,
    mesh_name_after: committed.meshCopied ? committed.meshCopyName : plan.meshBeforeName,
    material_users_before: plan.materialUsersBefore,
    material_copied: plan.op === "update" && plan.materialAction === "copy",
    material_name_before: plan.materialNameBefore,
    material_name_after: actualName,
    material_copied_from: plan.op === "update" && plan.materialAction === "copy" ? plan.materialNameBefore : null
  };
  const changed = plan.op === "assign" ? committed.changedFaces > 0 : true;
  const checks = bkBuildChecks(plan, materialReport, cowInfo);
  if (plan.op === "update" && plan.metadataStatus && plan.metadataStatus !== "synced") {
    checks.push({
      rule: "material.metadata_sync",
      status: "warn",
      severity: "optional",
      part: plan.params.part,
      material: actualName,
      slot: plan.slot,
      measured: plan.metadataStatus,
      unit: "metadata sync",
      threshold: "synced",
      evidence: { reason: plan.metadataReason || null, update_mode: plan.updateMode }
    });
  }
  const losses = bkBuildLosses(materialReport, plan.captureNotes);
  const effectiveSpec = plan.effectiveSpec;
  const metadataStatus = plan.metadataStatus || "synced";
  const metadataInfo = {
    status: metadataStatus,
    synced: metadataStatus === "synced",
    recorded_spec_complete: metadataStatus === "synced",
    reason: plan.metadataReason ? plan.metadataReason : null,
    update_mode: plan.op === "create" ? "create" : (plan.updateMode || null),
    live_graph_preserved: plan.updateMode === "in_place",
    requested_scalars: plan.requestedScalars ? plan.requestedScalars.slice() : []
  };
  const paramsSummary = {
    op: plan.params.op,
    part: plan.params.part,
    slot: plan.slot,
    faces: plan.faces ? plan.faces.requested : undefined,
    name: actualName,
    preset: effectiveSpec ? effectiveSpec.preset : null,
    textures: effectiveSpec ? Object.keys(effectiveSpec.textures) : [],
    pattern: effectiveSpec && effectiveSpec.pattern ? effectiveSpec.pattern.type : null,
    effects: effectiveSpec ? effectiveSpec.effects.map((e) => e.type) : []
  };
  const affectedIds = [];
  if (changed) {
    affectedIds.push(plan.params.part);
    if (actualId && affectedIds.indexOf(actualId) === -1) affectedIds.push(actualId);
  }
  const writesObjects = [];
  const writesMeshes = [];
  const writesMaterials = [];
  const writesImages = [];
  if (changed) {
    if (committed.meshCopied ||
        (plan.op === "update" && slotRow && slotRow.link === "OBJECT" && plan.materialAction === "copy")) {
      writesObjects.push(targetOb.name);
    }
    if (plan.op === "create" ||
        (plan.op === "update" && slotRow && slotRow.link === "DATA" && plan.materialAction === "copy") ||
        (plan.op === "assign" && committed.changedFaces > 0)) {
      writesMeshes.push(meshInfo.mesh.name);
    }
    if (plan.op === "create" || plan.op === "update") {
      if (actualName) writesMaterials.push(actualName);
    }
    for (let i = 0; i < committed.images.length; i++) {
      const entry = committed.images[i];
      if (entry.created && entry.image) writesImages.push(entry.image.name);
    }
  }
  const readsImages = [];
  if (plan.textures && plan.textures.probes) {
    const pk = Object.keys(plan.textures.probes);
    for (let i = 0; i < pk.length; i++) readsImages.push(plan.textures.probes[pk[i]].name);
  }
  const out = {
    ok: true,
    changed: changed,
    read_only: false,
    generator: BK_GENERATOR,
    schema: BK_SCHEMA,
    operation: plan.op,
    params: paramsSummary,
    spec: effectiveSpec || null,
    units: "meters",
    axes: { up: "Z", width: "X", front: "-Y" },
    target: targetInfo,
    slot: {
      index: plan.slot,
      link: slotRow ? slotRow.link : null,
      slot_name: slotRow ? slotRow.slot_name : null,
      material: actualName,
      material_bk_id: actualId,
      data_material: slotRow && slotRow.data_material ? slotRow.data_material.name : null
    },
    face_scope: bkFaceScopeResult(plan, committed.changedFaces),
    cow: cowInfo,
    affected: {
      ids: affectedIds,
      objects: writesObjects.slice(),
      meshes: writesMeshes.slice(),
      materials: writesMaterials.slice(),
      slots: changed ? [{ part: plan.params.part, slot: plan.slot, link: slotRow ? slotRow.link : null }] : [],
      faces: committed.changedFaces
    },
    reads: {
      objects: [targetOb.name],
      meshes: [plan.meshBeforeName],
      materials: plan.materialNameBefore ? [plan.materialNameBefore] : [],
      images: readsImages,
      uv_layers: plan.meshInfo ? plan.meshInfo.uv_layers.slice() : []
    },
    writes: {
      objects: writesObjects,
      meshes: writesMeshes,
      materials: writesMaterials,
      images: writesImages,
      slots: changed ? [{ part: plan.params.part, slot: plan.slot, link: slotRow ? slotRow.link : null }] : []
    },
    derived: {
      material_name: actualName,
      material_bk_id: actualId,
      material_action: plan.materialAction,
      material_copied_from: cowInfo.material_copied_from,
      mesh_copy_of: committed.meshCopied ? plan.meshBeforeName : null,
      mesh_name: cowInfo.mesh_name_after,
      slot: plan.slot,
      slot_link: slotRow ? slotRow.link : null,
      name_derived: plan.nameWasDerived,
      face_count: plan.faces ? plan.faces.count : 0,
      changed_faces: committed.changedFaces,
      update_mode: plan.updateMode || null,
      requested_scalars: plan.requestedScalars ? plan.requestedScalars.slice() : []
    },
    material: materialReport,
    checks: checks,
    losses: losses
  };
  if (plan.op === "create" || plan.op === "update") out.metadata = metadataInfo;
  return out;
}

function bkFailure(err) {
  const out = {
    ok: false,
    changed: false,
    error: {
      code: err.bkCode || "INTERNAL_ERROR",
      message: err.bkMessage || String(err.message || err),
      hint: err.bkHint || "Check docs/material.md for material operations, slots, faces and texture conventions"
    }
  };
  if (err.bkDetails !== undefined) out.error.details = err.bkDetails;
  return out;
}

function bkPreflightMaterial(rawParams) {
  try {
    const plan = bkPlanMaterial(rawParams);
    if (plan.op === "inspect") return plan.result;
    const out = {
      ok: true,
      changed: false,
      read_only: false,
      generator: BK_GENERATOR,
      schema: BK_SCHEMA,
      operation: plan.op,
      target: plan.target,
      slot: { index: plan.slot, link: plan.slotLink, material: plan.materialName, material_bk_id: plan.materialId },
      face_scope: bkFaceScopeResult(plan, plan.changedFaces),
      cow: {
        mesh_users_before: plan.meshUsersBefore,
        mesh_copied: plan.meshCopyNeeded,
        material_users_before: plan.materialUsersBefore,
        material_copied: plan.materialAction === "copy",
        material_name_before: plan.materialNameBefore,
        material_name_after: plan.materialName
      },
      derived: {
        material_name: plan.materialName,
        material_bk_id: plan.materialId,
        material_action: plan.materialAction,
        slot: plan.slot,
        update_mode: plan.updateMode || null,
        requested_scalars: plan.requestedScalars ? plan.requestedScalars.slice() : []
      },
      params: plan.params,
      plan: plan
    };
    if (plan.op === "update") {
      out.metadata = {
        status: plan.metadataStatus || "synced",
        synced: (plan.metadataStatus || "synced") === "synced",
        reason: plan.metadataReason ? plan.metadataReason : null,
        update_mode: plan.updateMode || null,
        live_graph_preserved: plan.updateMode === "in_place",
        requested_scalars: plan.requestedScalars ? plan.requestedScalars.slice() : []
      };
    }
    return out;
  } catch (err) {
    if (err && err.bkMaterial) return bkFailure(err);
    throw err;
  }
}

function bkRunMaterial(rawParams) {
  const preflight = bkPreflightMaterial(rawParams);
  if (!preflight.ok) return preflight;
  if (preflight.operation === "inspect") return preflight;
  return bkCommitMaterialPlan(preflight.plan);
}

return bkRunMaterial(params);
