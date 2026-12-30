import {
  Box3,
  type BufferGeometry,
  type Material,
  type Mesh,
  type Object3D,
  type Texture,
  Vector3,
} from 'three';
import { toBlenderDimensions, type Dimensions } from './format';

export interface PartInfo {
  id: string;
  name: string;
  bkId: string | null;
  object: Object3D;
  parentId: string | null;
  childIds: string[];
  depth: number;
  directMeshes: number;
  directTriangles: number;
  totalTriangles: number;
  materials: string[];
  dimensions: Dimensions;
  box: Box3;
  empty: boolean;
}

export interface ModelInfo {
  revision: string | null;
  parts: PartInfo[];
  rootIds: string[];
  partCount: number;
  triangleCount: number;
  dimensions: Dimensions;
  box: Box3;
  meshCount: number;
}

export interface GltfAssociation {
  meshes?: number;
  primitives?: number;
  nodes?: number;
}

export type GltfAssociations = ReadonlyMap<object, GltfAssociation>;

function readExtraString(raw: unknown): string | null {
  if (typeof raw === 'string') {
    const trimmed = raw.trim();
    return trimmed.length > 0 ? trimmed : null;
  }
  if (typeof raw === 'number' && Number.isFinite(raw)) {
    return String(raw);
  }
  return null;
}

export function readBkId(object: Object3D): string | null {
  const raw = object.userData?.bk_id;
  return typeof raw === 'string' && raw.length > 0 ? raw : null;
}

export function readBkLabel(object: Object3D): string | null {
  return readExtraString(object.userData?.bk_label);
}

/** Prefer the authored bk_label extra, then a readable Blender/GLTF node name, then bk_id. */
function displayPartName(object: Object3D, bkId: string | null): string {
  const label = readBkLabel(object);
  if (label !== null) {
    return label;
  }
  const raw = object.name.trim();
  if (raw.length === 0) {
    return bkId ?? (object.type === 'Mesh' ? 'Mesh' : 'Group');
  }
  if (!raw.includes(' ') && raw.includes('_')) {
    return raw.replace(/_+/g, ' ').replace(/\s+/g, ' ').trim();
  }
  return raw;
}

/**
 * GLTFLoader primitives created for a multi-primitive mesh have a parser
 * association with mesh + primitive indices but no node index. Their owning
 * glTF node (a Group or single Mesh) has the node association.
 */
export function isGltfPrimitiveHelper(object: Object3D, associations: GltfAssociations): boolean {
  const association = associations.get(object);
  return (
    association !== undefined &&
    association.meshes !== undefined &&
    association.primitives !== undefined &&
    association.nodes === undefined
  );
}

/**
 * Fallback when parsing objects without GLTFParser associations. GLTFLoader
 * names the first primitive `<meshName>` and later ones `<meshName>_1`, ...,
 * so accept an unsuffixed first primitive as index 0 when the indices are
 * contiguous and every child is an unlabelled leaf mesh.
 */
function isPrimitiveHelperGroupFallback(object: Object3D): boolean {
  if (!(object as { isGroup?: boolean }).isGroup || object.children.length < 2) {
    return false;
  }
  let prefix: string | null = null;
  const indices: number[] = [];
  for (const child of object.children) {
    if (
      !(child as Mesh).isMesh ||
      child.children.length > 0 ||
      readBkId(child) !== null ||
      readBkLabel(child) !== null
    ) {
      return false;
    }
    const match = /^(.*?)(?:_(\d+))?$/.exec(child.name);
    if (!match) {
      return false;
    }
    const childPrefix = match[1] ?? '';
    if (childPrefix.length === 0) {
      return false;
    }
    if (prefix === null) {
      prefix = childPrefix;
    } else if (prefix !== childPrefix) {
      return false;
    }
    indices.push(match[2] === undefined ? 0 : Number(match[2]));
  }
  const sorted = indices.sort((left, right) => left - right);
  return sorted.every((value, index) => value === index);
}

function collectPrimitiveHelpers(root: Object3D, associations: GltfAssociations | null): Set<Object3D> {
  const helpers = new Set<Object3D>();
  if (associations) {
    root.traverse((object) => {
      if (isGltfPrimitiveHelper(object, associations)) {
        helpers.add(object);
      }
    });
    return helpers;
  }
  root.traverse((object) => {
    if (isPrimitiveHelperGroupFallback(object)) {
      for (const child of object.children) {
        helpers.add(child);
      }
    }
  });
  return helpers;
}

/** Collect meshes owned by this node, excluding nested logical children. */
function collectOwnedMeshes(object: Object3D, helpers: Set<Object3D>): Mesh[] {
  const meshes: Mesh[] = [];
  if ((object as Mesh).isMesh) {
    meshes.push(object as Mesh);
  }
  for (const child of object.children) {
    if (helpers.has(child) && (child as Mesh).isMesh) {
      meshes.push(child as Mesh);
    }
  }
  return meshes;
}

export function triangleCountForGeometry(geometry: BufferGeometry | undefined): number {
  if (!geometry) {
    return 0;
  }
  const index = geometry.getIndex();
  if (index) {
    return Math.floor(index.count / 3);
  }
  const position = geometry.getAttribute('position');
  return position ? Math.floor(position.count / 3) : 0;
}

function emptyDimensions(): Dimensions {
  return { width: 0, depth: 0, height: 0 };
}

function dimensionsFromBox(box: Box3): { dimensions: Dimensions; empty: boolean } {
  if (box.isEmpty()) {
    return { dimensions: emptyDimensions(), empty: true };
  }
  const size = box.getSize(new Vector3());
  return { dimensions: toBlenderDimensions(size), empty: false };
}

function materialNamesForMeshes(meshes: Mesh[]): string[] {
  const names: string[] = [];
  const seen = new Set<string>();
  for (const mesh of meshes) {
    const materials = Array.isArray(mesh.material) ? mesh.material : [mesh.material];
    for (const material of materials) {
      const name = material?.name?.trim();
      if (name && !seen.has(name)) {
        seen.add(name);
        names.push(name);
      }
    }
  }
  return names;
}

/**
 * Builds the logical scene hierarchy from GLTFLoader output. Node extras
 * (userData.bk_id for identity, userData.bk_label for display) describe each
 * glTF node. Synthetic primitive meshes are folded into their owning node via
 * GLTFParser associations, or a structural fallback for plain Object3D trees.
 */
export function buildModelIndex(
  root: Object3D,
  revision: string | null = null,
  associations: GltfAssociations | null = null,
): ModelInfo {
  root.updateMatrixWorld(true);

  const helpers = collectPrimitiveHelpers(root, associations);

  const logicalRoots: Object3D[] =
    root.children.length > 0 ? root.children.filter((child) => !helpers.has(child)) : (root as Mesh).isMesh ? [root] : [];

  const parts: PartInfo[] = [];
  const rootIds: string[] = [];
  let nextId = 0;

  const visit = (object: Object3D, parentId: string | null, depth: number): PartInfo => {
    const id = `part-${nextId}`;
    nextId += 1;
    const bkId = readBkId(object);
    const name = displayPartName(object, bkId);

    const ownedMeshes = collectOwnedMeshes(object, helpers);
    const directTriangles = ownedMeshes.reduce((sum, mesh) => sum + triangleCountForGeometry(mesh.geometry), 0);

    const box = new Box3().setFromObject(object, true);
    const { dimensions, empty } = dimensionsFromBox(box);

    const part: PartInfo = {
      id,
      name,
      bkId,
      object,
      parentId,
      childIds: [],
      depth,
      directMeshes: ownedMeshes.length,
      directTriangles,
      totalTriangles: directTriangles,
      materials: materialNamesForMeshes(ownedMeshes),
      dimensions,
      box,
      empty,
    };
    parts.push(part);

    const childObjects = object.children.filter((child) => !helpers.has(child));
    for (const child of childObjects) {
      const childPart = visit(child, id, depth + 1);
      part.childIds.push(childPart.id);
    }

    if (part.materials.length === 0) {
      part.materials = [...new Set(part.childIds.flatMap((childId) => parts.find((candidate) => candidate.id === childId)?.materials ?? []))];
    }
    return part;
  };

  for (const logicalRoot of logicalRoots) {
    const part = visit(logicalRoot, null, 0);
    rootIds.push(part.id);
  }

  // Compute parent-level totals bottom-up without relying on array order.
  const totalById = new Map<string, number>();
  const totalFor = (part: PartInfo): number => {
    const cached = totalById.get(part.id);
    if (cached !== undefined) {
      return cached;
    }
    let total = part.directTriangles;
    for (const childId of part.childIds) {
      const child = parts.find((candidate) => candidate.id === childId);
      if (child) {
        total += totalFor(child);
      }
    }
    totalById.set(part.id, total);
    part.totalTriangles = total;
    return total;
  };
  for (const part of parts) {
    totalFor(part);
  }

  const box = new Box3().setFromObject(root, true);
  const { dimensions } = dimensionsFromBox(box);
  const triangleCount = root.children.length > 0
    ? parts.filter((part) => part.parentId === null).reduce((sum, part) => sum + part.totalTriangles, 0)
    : parts.reduce((sum, part) => sum + part.totalTriangles, 0);

  let meshCount = 0;
  root.traverse((object) => {
    if ((object as Mesh).isMesh) {
      meshCount += 1;
    }
  });

  return {
    revision,
    parts,
    rootIds,
    partCount: parts.filter((part) => part.directMeshes > 0).length,
    triangleCount: triangleCount > 0 ? triangleCount : parts.reduce((sum, part) => sum + part.directTriangles, 0),
    dimensions,
    box,
    meshCount,
  };
}

export function updatePoseBounds(root: Object3D, info: ModelInfo, parts: ReadonlyMap<Object3D, PartInfo>): void {
  root.updateMatrixWorld(true);
  info.box.makeEmpty();
  for (let i = info.parts.length - 1; i >= 0; i--) {
    const part = info.parts[i]!;
    if ((part.object as Mesh).isMesh) {
      part.box.setFromObject(part.object, true);
    } else {
      part.box.makeEmpty();
      for (const child of part.object.children) {
        const indexed = parts.get(child);
        if (indexed) part.box.union(indexed.box);
        else part.box.expandByObject(child, true);
      }
    }
    part.dimensions = dimensionsFromBox(part.box).dimensions;
    if (!part.parentId) info.box.union(part.box);
  }
  info.dimensions = dimensionsFromBox(info.box).dimensions;
}

export function getPartByBkId(info: ModelInfo, bkId: string): PartInfo | null {
  return info.parts.find((part) => part.bkId === bkId) ?? null;
}

export interface SelectedPartIdentity {
  id: string;
  name: string;
  bkId: string | null;
}

/**
 * Maps a previous selection into a replacement model. Parts with a string
 * bk_id follow that identity across reloads even when their label changes;
 * parts without one keep the selection only when id and name still match.
 */
export function restoreSelectedPartId(
  parts: readonly PartInfo[],
  previous: SelectedPartIdentity | null,
): string | null {
  if (!previous) {
    return null;
  }
  if (previous.bkId !== null) {
    const matches = parts.filter((part) => part.bkId === previous.bkId);
    return (
      matches.find((part) => part.id === previous.id)?.id ??
      matches.find((part) => part.name === previous.name)?.id ??
      matches[0]?.id ??
      null
    );
  }
  const fallback = parts.find(
    (part) => part.id === previous.id && part.name === previous.name && part.bkId === null,
  );
  return fallback?.id ?? null;
}

function disposeMaterial(material: Material): void {
  const values = Object.values(material as unknown as Record<string, unknown>);
  for (const value of values) {
    if (value && typeof value === 'object' && (value as Texture).isTexture) {
      (value as Texture).dispose();
    }
  }
  const uniforms = (material as unknown as { uniforms?: Record<string, { value?: unknown }> }).uniforms;
  if (uniforms) {
    for (const uniform of Object.values(uniforms)) {
      const value = uniform?.value;
      if (value && typeof value === 'object' && (value as Texture).isTexture) {
        (value as Texture).dispose();
      }
    }
  }
  material.dispose();
}

export function disposeObject3D(root: Object3D): void {
  const geometries = new Set<BufferGeometry>();
  const materials = new Set<Material>();
  root.traverse((object) => {
    const mesh = object as Mesh;
    if (!mesh.isMesh) {
      return;
    }
    if (mesh.geometry) {
      geometries.add(mesh.geometry);
    }
    const list = Array.isArray(mesh.material) ? mesh.material : [mesh.material];
    for (const material of list) {
      if (material) {
        materials.add(material);
      }
    }
  });
  for (const geometry of geometries) {
    geometry.dispose();
  }
  for (const material of materials) {
    disposeMaterial(material);
  }
}
