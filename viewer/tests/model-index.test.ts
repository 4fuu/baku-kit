import { describe, expect, it } from 'vitest';
import {
  BoxGeometry,
  BufferGeometry,
  Float32BufferAttribute,
  Group,
  Mesh,
  MeshStandardMaterial,
} from 'three';
import { buildModelIndex, getPartByBkId, readBkId, restoreSelectedPartId, triangleCountForGeometry } from '../src/model-index';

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
  it('accepts exact nonempty string bk_id extras and rejects numeric values', () => {
    const object = new Group();
    expect(readBkId(object)).toBeNull();
    object.userData.bk_id = '  seat_cushion  ';
    expect(readBkId(object)).toBe('  seat_cushion  ');
    object.userData.bk_id = '';
    expect(readBkId(object)).toBeNull();
    object.userData.bk_id = 42;
    expect(readBkId(object)).toBeNull();
    object.userData.bk_id = '42';
    expect(readBkId(object)).toBe('42');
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

  it('prefers bk_label extras over Blender names and keeps bk_id exact', () => {
    const scene = new Group();
    const seat = mesh('Blender_Cube_Seat_001', new BoxGeometry(0.5, 0.08, 0.46), { bkId: 'seat_cushion' });
    seat.userData.bk_label = '  Seat Cushion  ';
    scene.add(seat);
    const info = buildModelIndex(scene);
    const part = getPartByBkId(info, 'seat_cushion');
    expect(part?.name).toBe('Seat Cushion');
    expect(part?.bkId).toBe('seat_cushion');

    const fallback = mesh('Seat_cushion', new BoxGeometry(0.5, 0.08, 0.46), { bkId: 'seat_cushion_fallback' });
    const fallbackScene = new Group();
    fallbackScene.add(fallback);
    expect(getPartByBkId(buildModelIndex(fallbackScene), 'seat_cushion_fallback')?.name).toBe('Seat cushion');
  });

  it('uses precise per-vertex bounds for a rotated asymmetric mesh', () => {
    const scene = new Group();
    const geometry = new BufferGeometry();
    geometry.setAttribute('position', new Float32BufferAttribute([0, 0, 0, 1, 0, 0, 0, 1, 0], 3));
    const wedge = mesh('Wedge', geometry, { bkId: 'wedge' });
    wedge.rotation.z = Math.PI / 4;
    scene.add(wedge);

    const info = buildModelIndex(scene);
    const part = getPartByBkId(info, 'wedge');
    // Fast AABB-of-AABB bounds would report width 3/sqrt(2)=2.121 and height sqrt(2)=1.414.
    expect(info.dimensions.width).toBeCloseTo(Math.SQRT2, 6);
    expect(info.dimensions.height).toBeCloseTo(Math.SQRT1_2, 6);
    expect(info.dimensions.depth).toBeCloseTo(0, 6);
    expect(part?.dimensions.width).toBeCloseTo(Math.SQRT2, 6);
    expect(part?.dimensions.height).toBeCloseTo(Math.SQRT1_2, 6);
    expect(part?.dimensions.width).toBeLessThan(1.5);
    expect(part?.dimensions.height).toBeLessThan(0.8);
  });

  it('folds GLTFLoader primitive helper meshes into their owning node', () => {
    const root = new Group();
    root.name = 'Scene';
    const chair = new Group();
    chair.name = 'Chair';
    const back = new Group();
    back.name = 'Backrest';
    back.userData.bk_id = 'backrest_panel';
    const primitiveA = mesh('BackrestData', new BoxGeometry(0.46, 0.36, 0.07), { material: 'Leather' });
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

  it('folds multi-primitive children via GLTFParser associations even with arbitrary primitive names', () => {
    const scene = new Group();
    scene.name = 'Scene';
    const root = new Group();
    root.name = 'BK_Chair_Root';
    root.userData.bk_id = 'baku-kit/chair/v1/object/root';
    root.userData.bk_label = 'Baku Chair';
    const pivot = new Group();
    pivot.name = 'BK_Chair_Backrest_Pivot';
    pivot.userData.bk_id = 'baku-kit/chair/v1/object/backrest.pivot';
    pivot.userData.bk_label = 'Backrest Hinge';
    const frameNode = new Group();
    frameNode.name = 'BK_Chair_Backrest_Frame';
    frameNode.userData.bk_id = 'baku-kit/chair/v1/object/backrest.frame';
    frameNode.userData.bk_label = 'Backrest Support';
    const primitiveA = mesh('Frame_Primitive_A', new BoxGeometry(0.4, 0.3, 0.03), { material: 'Walnut' });
    const primitiveB = mesh('Frame_Primitive_B', new BoxGeometry(0.4, 0.3, 0.03), { material: 'Steel' });
    frameNode.add(primitiveA, primitiveB);
    pivot.add(frameNode);
    root.add(pivot);
    scene.add(root);

    const associations = new Map<object, { meshes?: number; primitives?: number; nodes?: number }>([
      [root, { nodes: 0 }],
      [pivot, { nodes: 1 }],
      [frameNode, { meshes: 0, nodes: 2 }],
      [primitiveA, { meshes: 0, primitives: 0 }],
      [primitiveB, { meshes: 0, primitives: 1 }],
    ]);
    const info = buildModelIndex(scene, 'rev-a', associations);
    expect(info.parts.map((part) => part.name)).toEqual(['Baku Chair', 'Backrest Hinge', 'Backrest Support']);
    expect(info.parts.map((part) => part.bkId)).toEqual([
      'baku-kit/chair/v1/object/root',
      'baku-kit/chair/v1/object/backrest.pivot',
      'baku-kit/chair/v1/object/backrest.frame',
    ]);
    const frame = info.parts.find((part) => part.name === 'Backrest Support');
    expect(frame?.directMeshes).toBe(2);
    expect(frame?.directTriangles).toBe(24);
    expect(frame?.materials).toEqual(['Walnut', 'Steel']);
    expect(info.partCount).toBe(1);
    expect(info.parts).toHaveLength(3);
    expect(info.triangleCount).toBe(24);

    // Real GLTFLoader naming (unsuffixed first primitive, _1 second) also folds without associations.
    primitiveA.name = 'BK_Chair_Backrest_Frame_Mesh';
    primitiveB.name = 'BK_Chair_Backrest_Frame_Mesh_1';
    const fallbackInfo = buildModelIndex(scene, 'rev-a');
    expect(fallbackInfo.parts.map((part) => part.name)).toEqual(['Baku Chair', 'Backrest Hinge', 'Backrest Support']);
    expect(fallbackInfo.partCount).toBe(1);
    expect(fallbackInfo.triangleCount).toBe(24);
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

  it('restores selection by bk_id when a refreshed model reorders parts or changes labels', () => {
    const build = (reordered: boolean, label: string) => {
      const scene = new Group();
      scene.name = 'Scene';
      const root = new Group();
      root.name = 'Chair';
      root.userData.bk_id = 'chair-root';
      const seat = mesh('Seat', new BoxGeometry(0.44, 0.07, 0.42), { bkId: 'seat_cushion' });
      seat.userData.bk_label = label;
      const leg = mesh('Leg', new BoxGeometry(0.04, 0.4, 0.04), { bkId: 'leg_fl' });
      if (reordered) {
        root.add(leg, seat);
      } else {
        root.add(seat, leg);
      }
      scene.add(root);
      return buildModelIndex(scene);
    };
    const before = build(false, 'Seat Cushion');
    const selected = getPartByBkId(before, 'seat_cushion');
    expect(selected?.id).toBe('part-1');
    const previous = { id: selected!.id, name: selected!.name, bkId: selected!.bkId };
    const after = build(true, 'Seat Cushion - Long Refreshed Upholstery Label');
    const refreshed = getPartByBkId(after, 'seat_cushion');
    expect(refreshed?.id).toBe('part-2');
    expect(restoreSelectedPartId(after.parts, previous)).toBe(refreshed?.id);
    expect(getPartByBkId(after, 'seat_cushion')?.name).toBe('Seat Cushion - Long Refreshed Upholstery Label');
  });

  it('clears selection when bk_id identity disappears or is replaced', () => {
    const scene = new Group();
    const seat = mesh('Seat', new BoxGeometry(0.44, 0.07, 0.42), { bkId: 'seat_cushion' });
    scene.add(seat);
    const info = buildModelIndex(scene);
    const selected = getPartByBkId(info, 'seat_cushion')!;
    expect(restoreSelectedPartId(info.parts, null)).toBeNull();
    expect(restoreSelectedPartId(info.parts, { id: selected.id, name: selected.name, bkId: 'other_part' })).toBeNull();
  });

  it('restores parts without bk_id only when id and name still match', () => {
    const build = (name: string, bkId?: string) => {
      const scene = new Group();
      scene.add(mesh(name, new BoxGeometry(0.1, 0.1, 0.1), bkId ? { bkId } : {}));
      return buildModelIndex(scene);
    };
    const before = build('Notes');
    const selected = before.parts[0]!;
    expect(selected.bkId).toBeNull();
    const previous = { id: selected.id, name: selected.name, bkId: selected.bkId };
    expect(restoreSelectedPartId(build('Notes').parts, previous)).toBe(selected.id);
    expect(restoreSelectedPartId(build('Renamed Notes').parts, previous)).toBeNull();
    expect(restoreSelectedPartId(build('Notes', 'notes').parts, previous)).toBeNull();
  });

  it('counts indexed and non-indexed triangles', () => {
    const indexed = new BoxGeometry(1, 1, 1);
    expect(triangleCountForGeometry(indexed)).toBe(12);
    const soup = new BufferGeometry();
    soup.setAttribute('position', new Float32BufferAttribute([0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 1, 0, 1, 0], 3));
    expect(triangleCountForGeometry(soup)).toBe(2);
  });
});
