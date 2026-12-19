import { describe, expect, it } from 'vitest';
import {
  BoxGeometry,
  BufferGeometry,
  Float32BufferAttribute,
  Group,
  Mesh,
  MeshStandardMaterial,
} from 'three';
import { buildModelIndex, getPartByBkId, readBkId, triangleCountForGeometry } from '../src/model-index';

function mesh(
  name: string,
  geometry: BufferGeometry,
  options: { bkId?: string | number; material?: string; position?: [number, number, number] } = {},
): Mesh {
  const material = new MeshStandardMaterial();
  material.name = options.material ?? 'Default';
  const object = new Mesh(geometry, material);
  object.name = name;
  if (options.bkId !== undefined) {
    object.userData.bk_id = options.bkId;
  }
  if (options.position) {
    object.position.set(...options.position);
  }
  return object;
}

describe('bk_id extras and Blender dimensions', () => {
  it('reads string and numeric bk_id extras and ignores empty values', () => {
    const object = new Group();
    expect(readBkId(object)).toBeNull();
    object.userData.bk_id = '  seat_cushion  ';
    expect(readBkId(object)).toBe('seat_cushion');
    object.userData.bk_id = 42;
    expect(readBkId(object)).toBe('42');
    object.userData.bk_id = '   ';
    expect(readBkId(object)).toBeNull();
  });

  it('maps GLB Y-up geometry into Blender meter width, depth, and height', () => {
    const scene = new Group();
    scene.name = 'Scene';
    const root = new Group();
    root.name = 'Chair';
    const seat = mesh('Seat', new BoxGeometry(0.58, 0.93, 0.64), {
      bkId: 'seat_cushion',
      position: [0.1, 0.5, -0.2],
    });
    root.add(seat);
    scene.add(root);

    const info = buildModelIndex(scene, 'rev-a');
    expect(info.dimensions.width).toBeCloseTo(0.58, 5);
    expect(info.dimensions.depth).toBeCloseTo(0.64, 5);
    expect(info.dimensions.height).toBeCloseTo(0.93, 5);
    expect(info.partCount).toBe(1);
    expect(info.parts).toHaveLength(2);
    const part = getPartByBkId(info, 'seat_cushion');
    expect(part?.name).toBe('Seat');
    expect(part?.dimensions.width).toBeCloseTo(0.58, 5);
    expect(part?.dimensions.depth).toBeCloseTo(0.64, 5);
    expect(part?.dimensions.height).toBeCloseTo(0.93, 5);
    expect(part?.totalTriangles).toBe(12);
    expect(part?.parentId).toBe(info.parts[0]?.id);
    expect(info.parts[0]?.directMeshes).toBe(0);
    expect(info.parts[0]?.childIds).toEqual([part?.id]);
    expect(info.triangleCount).toBe(12);
  });

  it('computes dimensions from transformed child geometry', () => {
    const root = new Group();
    const frame = new Group();
    frame.name = 'Frame';
    const rail = mesh('Rail', new BoxGeometry(0.4, 0.04, 0.3), { bkId: 'rail' });
    rail.rotation.x = Math.PI / 2; // 0.3 in Y becomes 0.3 in Z (Blender depth)
    rail.position.y = 0.2;
    frame.add(rail);
    root.add(frame);

    const info = buildModelIndex(root);
    const part = getPartByBkId(info, 'rail');
    expect(part?.dimensions.width).toBeCloseTo(0.4, 6);
    expect(part?.dimensions.depth).toBeCloseTo(0.04, 6);
    expect(part?.dimensions.height).toBeCloseTo(0.3, 6);
  });

  it('shows sanitized underscore names as readable labels while keeping bk_id exact', () => {
    const scene = new Group();
    const seat = mesh('Seat_cushion', new BoxGeometry(0.5, 0.08, 0.46), { bkId: 'seat_cushion' });
    scene.add(seat);
    const info = buildModelIndex(scene);
    const part = getPartByBkId(info, 'seat_cushion');
    expect(part?.name).toBe('Seat cushion');
    expect(part?.bkId).toBe('seat_cushion');
    expect(info.parts.every((candidate) => !candidate.name.includes('_'))).toBe(true);
  });

  it('folds GLTFLoader primitive helper meshes into their owning node', () => {
    const root = new Group();
    root.name = 'Scene';
    const chair = new Group();
    chair.name = 'Chair';
    const back = new Group();
    back.name = 'Backrest';
    back.userData.bk_id = 'backrest_panel';
    const primitiveA = mesh('BackrestData_0', new BoxGeometry(0.46, 0.36, 0.07), { material: 'Leather' });
    const primitiveB = mesh('BackrestData_1', new BoxGeometry(0.46, 0.36, 0.07), { material: 'Trim' });
    primitiveA.position.y = 0.7;
    primitiveB.position.y = 0.7;
    back.add(primitiveA, primitiveB);
    chair.add(back);
    root.add(chair);

    const info = buildModelIndex(root);
    expect(info.parts.map((part) => part.name)).toEqual(['Chair', 'Backrest']);
    const panel = getPartByBkId(info, 'backrest_panel');
    expect(panel?.directMeshes).toBe(2);
    expect(panel?.directTriangles).toBe(24);
    expect(panel?.totalTriangles).toBe(24);
    expect(panel?.materials).toEqual(['Leather', 'Trim']);
    expect(info.partCount).toBe(1);
    expect(info.meshCount).toBe(2);
    expect(info.triangleCount).toBe(24);
  });

  it('keeps real child objects as separate parts and keeps empty groups out of the part count', () => {
    const scene = new Group();
    scene.name = 'Scene';
    const root = new Group();
    root.name = 'Assemblies';
    const legs = new Group();
    legs.name = 'Legs';
    const legA = mesh('Leg front left', new BoxGeometry(0.04, 0.4, 0.04), { bkId: 'leg_fl', position: [0.25, 0.2, 0.2] });
    const legB = mesh('Leg front right', new BoxGeometry(0.04, 0.4, 0.04), { bkId: 'leg_fr', position: [-0.25, 0.2, 0.2] });
    legs.add(legA, legB);
    const empty = new Group();
    empty.name = 'Notes';
    empty.userData.bk_id = 'notes';
    root.add(legs, empty);
    scene.add(root);

    const info = buildModelIndex(scene);
    expect(info.partCount).toBe(2);
    expect(info.parts.map((part) => part.name)).toEqual(['Assemblies', 'Legs', 'Leg front left', 'Leg front right', 'Notes']);
    const legsPart = info.parts.find((part) => part.name === 'Legs');
    expect(legsPart?.totalTriangles).toBe(24);
    expect(legsPart?.dimensions.width).toBeCloseTo(0.54, 6);
    expect(info.dimensions.height).toBeCloseTo(0.4, 6);
  });

  it('counts indexed and non-indexed triangles', () => {
    const indexed = new BoxGeometry(1, 1, 1);
    expect(triangleCountForGeometry(indexed)).toBe(12);
    const soup = new BufferGeometry();
    soup.setAttribute('position', new Float32BufferAttribute([0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 1, 0, 1, 0], 3));
    expect(triangleCountForGeometry(soup)).toBe(2);
  });
});
