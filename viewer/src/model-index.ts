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

function hasOwnBkId(object: Object3D): boolean {
  return readBkId(object) !== null;
}

/** Three sanitizes whitespace in glTF node names to underscores; show readable labels. */
function displayPartName(object: Object3D, bkId: string | null): string {
  const raw = object.name.trim();
  if (raw.length === 0) {
    return bkId ?? (object.type === 'Mesh' ? 'Mesh' : 'Group');
  }
  if (!raw.includes(' ') && raw.includes('_')) {
    return raw.replace(/_+/g, ' ').replace(/\s+/g, ' ').trim();
  }
  return raw;
}

export function readBkId(object: Object3D): string | null {
  const raw = object.userData?.bk_id;
  if (typeof raw === 'string') {
    const trimmed = raw.trim();
    return trimmed.length > 0 ? trimmed : null;
  }
  if (typeof raw === 'number' && Number.isFinite(raw)) {
    return String(raw);
  }
  return null;
}

function isPrimitiveHelperGroup(object: Object3D): boolean {
  if (!(object as { isGroup?: boolean }).isGroup || object.children.length === 0) {
    return false;
  }
  let prefix: string | null = null;
  for (const child of object.children) {
    if (!(child as Mesh).isMesh || child.children.length > 0 || hasOwnBkId(child)) {
      return false;
    }
    const match = /^(.*)_(\d+)$/.exec(child.name);
    if (!match) {
      return false;
    }
    const childPrefix = match[1] ?? '';
    if (prefix === null) {
      prefix = childPrefix;
    } else if (prefix !== childPrefix) {
      return false;
    }
  }
  return true;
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
 * (userData.bk_id) are the part identity; GLTFLoader's synthetic primitive
 * children for multi-material meshes are folded into their owning node.
 */
export function buildModelIndex(root: Object3D, revision: string | null = null): ModelInfo {
  root.updateMatrixWorld(true);

  const helpers = new Set<Object3D>();
  root.traverse((object) => {
    if (isPrimitiveHelperGroup(object)) {
      for (const child of object.children) {
        helpers.add(child);
      }
    }
  });

  const logicalRoots: Object3D[] =
    root.children.length > 0 ? root.children.filter((child) => !helpers.has(child)) : (root as Mesh).isMesh ? [root] : [];

  const parts: PartInfo[] = [];
  const rootIds: string[] = [];
  const partByObject = new Map<Object3D, PartInfo>();
  let nextId = 0;

  const visit = (object: Object3D, parentId: string | null, depth: number): PartInfo => {
    const id = `part-${nextId}`;
    nextId += 1;
    const bkId = readBkId(object);
    const name = displayPartName(object, bkId);

    const ownedMeshes = collectOwnedMeshes(object, helpers);
    const directTriangles = ownedMeshes.reduce((sum, mesh) => sum + triangleCountForGeometry(mesh.geometry), 0);

    const box = new Box3().setFromObject(object, false);
    if (box.isEmpty()) {
      box.makeEmpty();
    }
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
    partByObject.set(object, part);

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

  const box = new Box3().setFromObject(root, false);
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

export function getPartByBkId(info: ModelInfo, bkId: string): PartInfo | null {
  return info.parts.find((part) => part.bkId === bkId) ?? null;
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
