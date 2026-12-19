"""Phase 3 same-source surfaces and delivery acceptance test for Baku 0.7.5.

Requires the shared CLI wiring for `bk deliver` (see docs/delivery.md).
Run with bk and Baku 0.7.5 on PATH, or set BK and BK_BA. Set SURFACES_KEEP to
a new directory on a short path to retain evidence, packages and comparison
images; an existing path is refused without modification. Baku session socket
paths under the retained bk-home must fit within the 100-byte Unix socket limit,
so a 105-byte socket path fails. The test uses
public bk commands, CPU Cycles, locally generated PNG textures and the Python
standard library only; it needs no Node.js, GPU or downloaded assets.

Covers: an asymmetric printable L-bracket built from scratch with UVs and an
external texture; two material branches compared under one locked camera and
studio lighting rig; default dual, explicit web and explicit print delivery
from one committed revision; independent GLB, STL and PNG parsing plus fresh
readback verification of dimensions, triangles, dependencies, preservation,
losses, source and history; missing-texture and texture-budget failure
controls that leave existing packages and files unchanged.
"""

import hashlib
import json
import os
from pathlib import Path
import struct
import subprocess
from tempfile import TemporaryDirectory
import zlib

MAIN = 'main'
STEEL = 'steel'
CONTROL = 'control'
READBACK = 'readback'
FROZEN = 'frozen'
SESSIONS = (MAIN, CONTROL, READBACK, FROZEN)

GEOMETRY = 'baku-kit/geometry/v1/object/'
ROOT = 'baku-kit/geometry/v1/root/'
PART = GEOMETRY + 'bracket'
ROOT_PART = ROOT + 'bracket'
PROFILE = [
    [0, 0], [0.09, 0], [0.09, 0.024],
    [0.042, 0.024], [0.042, 0.060], [0, 0.060],
]
HEIGHT = 0.022
DIMENSIONS = [0.09, 0.06, 0.022]
TRIANGLES = 20
MATERIAL = 'TerraGlaze'
ALT_MATERIAL = 'BrushedSteel'
VOLUME_MM3 = 80784.0
WALL_MM = 22.0
COMPARE_RESOLUTION = 160
COMPARE_SAMPLES = 4
TEXTURE_SIZE = [32, 32]
BIG_TEXTURE_SIZE = [4096, 64]


def run(*args, error=None):
    process = subprocess.run(
        [os.getenv('BK', 'bk'), '--json', *args],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
    )
    try:
        result = json.loads(process.stdout)
    except Exception as exc:
        raise AssertionError((
            'bk did not emit JSON', args, process.returncode,
            process.stdout[:2000], process.stderr[:2000],
        )) from exc
    assert result['ok'] == (error is None) == (process.returncode == 0), (
        args, result.get('error') or result,
    )
    if error:
        assert result['error']['code'] == error, result['error']
    return result


def bk(session, *args, error=None):
    return run('--session', session, *args, error=error)


def near(actual, expected, tol=1e-5, label='value'):
    assert len(actual) == len(expected), (label, actual, expected)
    assert all(abs(a - b) <= tol for a, b in zip(actual, expected)), (label, actual, expected)


def approx(actual, expected, tol=1e-5, label='value'):
    assert abs(actual - expected) <= tol, (label, actual, expected)


def sha256_bytes(data):
    return hashlib.sha256(data).hexdigest()


def sha256(path):
    return sha256_bytes(Path(path).read_bytes())


def tree_hash(root):
    digest = hashlib.sha256()
    root = Path(root)
    for path in sorted(item for item in root.rglob('*') if item.is_file()):
        digest.update(str(path.relative_to(root)).encode())
        digest.update(b'\0')
        digest.update(path.read_bytes())
    return digest.hexdigest()


def close_sessions():
    for session in SESSIONS:
        subprocess.run(
            [os.getenv('BK', 'bk'), '--json', '--session', session, 'session', 'close'],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )


def write_png_rgb(path, width, height, row_for_y):
    raw = b''.join(b'\x00' + bytes(row_for_y(y)) for y in range(height))

    def chunk(tag, data):
        return struct.pack('>I', len(data)) + tag + data + struct.pack(
            '>I', zlib.crc32(tag + data) & 0xffffffff)

    png = b'\x89PNG\r\n\x1a\n'
    png += chunk(b'IHDR', struct.pack('>IIBBBBB', width, height, 8, 2, 0, 0, 0))
    png += chunk(b'IDAT', zlib.compress(raw, 9))
    png += chunk(b'IEND', b'')
    Path(path).write_bytes(png)


def write_small_texture(path):
    width, height = TEXTURE_SIZE

    def row(y):
        values = bytearray()
        for x in range(width):
            values.extend((
                int(210 - 80 * x / (width - 1)),
                int(90 + 80 * y / (height - 1)),
                int(30 + 60 * x / (width - 1)),
            ))
        return values

    write_png_rgb(path, width, height, row)


def write_big_texture(path):
    width, height = BIG_TEXTURE_SIZE
    stripe = bytearray()
    for x in range(width):
        stripe.extend((int(40 + 180 * x / (width - 1)), 70, 200, ))
    row = bytes(stripe)
    write_png_rgb(path, width, height, lambda y: row)


def png_dimensions_bytes(data):
    assert data[:8] == b'\x89PNG\r\n\x1a\n', 'not a PNG'
    assert data[12:16] == b'IHDR', 'missing PNG IHDR'
    return list(struct.unpack('>II', data[16:24]))


def decode_png(path):
    data = Path(path).read_bytes()
    assert data[:8] == b'\x89PNG\r\n\x1a\n', path
    position = 8
    idat = bytearray()
    width = height = color_type = None
    while position + 8 <= len(data):
        length = struct.unpack_from('>I', data, position)[0]
        tag = data[position + 4:position + 8]
        payload = data[position + 8:position + 8 + length]
        position += 12 + length
        if tag == b'IHDR':
            width, height, bit_depth, color_type, _, _, interlace = struct.unpack(
                '>IIBBBBB', payload)
            assert bit_depth == 8, bit_depth
            assert color_type in (2, 6), color_type
            assert interlace == 0, interlace
        elif tag == b'IDAT':
            idat.extend(payload)
        elif tag == b'IEND':
            break
    assert width and height, path
    channels = {2: 3, 6: 4}[color_type]
    raw = zlib.decompress(bytes(idat))
    stride = width * channels
    assert len(raw) == height * (stride + 1), (path, len(raw), height, stride)
    bpp = channels
    rows = []
    previous = bytearray(stride)
    offset = 0

    def paeth(a, b, c):
        p = a + b - c
        pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
        if pa <= pb and pa <= pc:
            return a
        return b if pb <= pc else c

    for _ in range(height):
        filter_type = raw[offset]
        offset += 1
        current = bytearray(raw[offset:offset + stride])
        offset += stride
        if filter_type == 1:
            for index in range(stride):
                left = current[index - bpp] if index >= bpp else 0
                current[index] = (current[index] + left) & 255
        elif filter_type == 2:
            for index in range(stride):
                current[index] = (current[index] + previous[index]) & 255
        elif filter_type == 3:
            for index in range(stride):
                left = current[index - bpp] if index >= bpp else 0
                current[index] = (current[index] + ((left + previous[index]) // 2)) & 255
        elif filter_type == 4:
            for index in range(stride):
                left = current[index - bpp] if index >= bpp else 0
                upper_left = previous[index - bpp] if index >= bpp else 0
                current[index] = (
                    current[index] + paeth(left, previous[index], upper_left)) & 255
        else:
            assert filter_type == 0, filter_type
        rows.append(bytes(current))
        previous = current
    return width, height, channels, b''.join(rows)


def pixel_difference(left, right):
    left_width, left_height, left_channels, left_pixels = decode_png(left)
    right_width, right_height, right_channels, right_pixels = decode_png(right)
    assert (left_width, left_height) == (right_width, right_height), (left, right)
    total_pixels = left_width * left_height
    changed_pixels = 0
    max_channel_delta = 0
    channel_sum = 0
    for index in range(total_pixels):
        lo = index * left_channels
        ro = index * right_channels
        deltas = [
            abs(left_pixels[lo + channel] - right_pixels[ro + channel])
            for channel in range(3)
        ]
        if any(deltas):
            changed_pixels += 1
        max_channel_delta = max(max_channel_delta, max(deltas))
        channel_sum += sum(deltas)
    return {
        'changed_pixels': changed_pixels,
        'total_pixels': total_pixels,
        'max_channel_delta': max_channel_delta,
        'mean_channel_delta': channel_sum / (total_pixels * 3.0),
    }


def count_nonzero_pixels(path):
    width, height, channels, pixels = decode_png(path)
    changed = 0
    for index in range(width * height):
        offset = index * channels
        if any(pixels[offset + channel] for channel in range(3)):
            changed += 1
    return changed


IDENTITY = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
]


def multiply_matrix(left, right):
    return [
        [
            sum(left[row][index] * right[index][column] for index in range(4))
            for column in range(4)
        ]
        for row in range(4)
    ]


def node_matrix(node):
    if 'matrix' in node:
        values = node['matrix']
        return [[values[column * 4 + row] for column in range(4)] for row in range(4)]
    tx, ty, tz = node.get('translation', [0, 0, 0])
    rx, ry, rz, rw = node.get('rotation', [0, 0, 0, 1])
    sx, sy, sz = node.get('scale', [1, 1, 1])
    rotation = [
        [1 - 2 * (ry * ry + rz * rz), 2 * (rx * ry - rz * rw), 2 * (rx * rz + ry * rw), 0],
        [2 * (rx * ry + rz * rw), 1 - 2 * (rx * rx + rz * rz), 2 * (ry * rz - rx * rw), 0],
        [2 * (rx * rz - ry * rw), 2 * (ry * rz + rx * rw), 1 - 2 * (rx * rx + ry * ry), 0],
        [0, 0, 0, 1],
    ]
    scale = [
        [sx, 0, 0, 0], [0, sy, 0, 0], [0, 0, sz, 0], [0, 0, 0, 1],
    ]
    translation = [
        [1, 0, 0, tx], [0, 1, 0, ty], [0, 0, 1, tz], [0, 0, 0, 1],
    ]
    return multiply_matrix(translation, multiply_matrix(rotation, scale))


def transform_point(matrix, point):
    x, y, z = point
    return [
        matrix[row][0] * x + matrix[row][1] * y + matrix[row][2] * z + matrix[row][3]
        for row in range(3)
    ]


COMPONENT_FORMATS = {
    5120: ('b', 1), 5121: ('B', 1), 5122: ('h', 2),
    5123: ('H', 2), 5125: ('I', 4), 5126: ('f', 4),
}
TYPE_COUNTS = {'SCALAR': 1, 'VEC2': 2, 'VEC3': 3, 'VEC4': 4, 'MAT4': 16}


def read_accessor(document, blob, index):
    accessor = document['accessors'][index]
    view = document['bufferViews'][accessor['bufferView']]
    assert view.get('buffer', 0) == 0, 'external bufferView buffer'
    fmt, size = COMPONENT_FORMATS[accessor['componentType']]
    components = TYPE_COUNTS[accessor['type']]
    offset = view.get('byteOffset', 0) + accessor.get('byteOffset', 0)
    stride = view.get('byteStride', size * components)
    pattern = '<' + fmt * components
    values = []
    for item in range(accessor['count']):
        unpacked = struct.unpack_from(pattern, blob, offset + item * stride)
        values.append(unpacked[0] if components == 1 else unpacked)
    return values


def read_glb(path):
    data = Path(path).read_bytes()
    assert len(data) >= 12, path
    magic, version, total = struct.unpack_from('<4sII', data, 0)
    assert magic == b'glTF' and version == 2 and total == len(data), (magic, version, total, len(data))
    chunks = []
    position = 12
    while position < len(data):
        length, chunk_type = struct.unpack_from('<I4s', data, position)
        position += 8
        assert position + length <= len(data), 'truncated GLB chunk'
        chunks.append((chunk_type, data[position:position + length]))
        position += length
    assert position == len(data) and len(chunks) >= 2, 'malformed GLB chunks'
    assert chunks[0][0] == b'JSON' and chunks[1][0] == b'BIN\x00', [c[0] for c in chunks]
    document = json.loads(chunks[0][1].decode('utf-8'))
    blob = chunks[1][1]
    assert document['asset']['version'] == '2.0', document['asset']
    external_uris = []
    for buffer in document.get('buffers', []):
        if 'uri' in buffer:
            external_uris.append(buffer['uri'])
    for image in document.get('images', []):
        if 'uri' in image:
            external_uris.append(image['uri'])
    nodes = document.get('nodes', [])
    scene = document['scenes'][document.get('scene', 0)]
    minimum = [float('inf')] * 3
    maximum = [float('-inf')] * 3
    triangles = 0
    meshes = 0
    node_ids = []
    parents = {}

    def visit(node_index, parent_matrix, parent_id):
        nonlocal triangles, meshes
        node = nodes[node_index]
        world = multiply_matrix(parent_matrix, node_matrix(node))
        extras = node.get('extras') or {}
        node_id = extras.get('bk_id')
        if node_id is not None:
            node_ids.append(node_id)
            parents[node_id] = parent_id
        if 'mesh' in node:
            mesh = document['meshes'][node['mesh']]
            meshes += 1
            for primitive in mesh.get('primitives', []):
                assert primitive.get('mode', 4) == 4, primitive.get('mode')
                positions = read_accessor(
                    document, blob, primitive['attributes']['POSITION'])
                for point in positions:
                    world_point = transform_point(world, point)
                    zup = [world_point[0], -world_point[2], world_point[1]]
                    for axis in range(3):
                        minimum[axis] = min(minimum[axis], zup[axis])
                        maximum[axis] = max(maximum[axis], zup[axis])
                if 'indices' in primitive:
                    indices = read_accessor(document, blob, primitive['indices'])
                    assert len(indices) % 3 == 0
                    triangles += len(indices) // 3
                else:
                    assert len(positions) % 3 == 0
                    triangles += len(positions) // 3
        for child in node.get('children', []):
            visit(child, world, node_id if node_id is not None else parent_id)

    for root in scene.get('nodes', []):
        visit(root, IDENTITY, None)

    images = document.get('images', [])
    textures = document.get('textures', [])
    embedded_images = []
    for image in images:
        assert 'bufferView' in image and 'uri' not in image, image
        view = document['bufferViews'][image['bufferView']]
        assert view.get('buffer', 0) == 0, 'external image buffer'
        start = view.get('byteOffset', 0)
        payload = blob[start:start + view['byteLength']]
        assert len(payload) == view['byteLength'], 'truncated image bufferView'
        embedded_images.append({
            'name': image.get('name'),
            'mime_type': image.get('mimeType'),
            'bytes': len(payload),
            'size': png_dimensions_bytes(payload),
            'sha256': sha256_bytes(payload),
        })

    materials = []
    for material in document.get('materials', []):
        pbr = material.get('pbrMetallicRoughness', {})
        base_texture = pbr.get('baseColorTexture')
        base_source = None
        base_image = None
        if base_texture is not None:
            texture = textures[base_texture['index']]
            base_source = texture.get('source')
            if base_source is not None:
                base_image = images[base_source].get('name')
        materials.append({
            'name': material.get('name'),
            'metallic': pbr.get('metallicFactor', 1.0),
            'roughness': pbr.get('roughnessFactor', 1.0),
            'base_color_texture_source': base_source,
            'base_color_texture_image': base_image,
        })
    return {
        'bounds': {'min': minimum, 'max': maximum},
        'dimensions': [maximum[axis] - minimum[axis] for axis in range(3)],
        'triangles': triangles,
        'meshes': meshes,
        'materials': materials,
        'images': embedded_images,
        'textures': len(textures),
        'node_ids': sorted(node_ids),
        'parents': parents,
        'external_uris': external_uris,
    }


def read_stl(path):
    data = Path(path).read_bytes()
    assert len(data) >= 84, path
    count = struct.unpack_from('<I', data, 80)[0]
    assert len(data) == 84 + 50 * count, (len(data), count)
    triangles = []
    minimum = [float('inf')] * 3
    maximum = [float('-inf')] * 3
    degenerate = 0
    for index in range(count):
        values = struct.unpack_from('<12fH', data, 84 + 50 * index)
        triangle = (
            tuple(float(value) for value in values[3:6]),
            tuple(float(value) for value in values[6:9]),
            tuple(float(value) for value in values[9:12]),
        )
        triangles.append(triangle)
        for point in triangle:
            for axis in range(3):
                minimum[axis] = min(minimum[axis], point[axis])
                maximum[axis] = max(maximum[axis], point[axis])
        v0, v1, v2 = triangle
        ax, ay, az = v1[0] - v0[0], v1[1] - v0[1], v1[2] - v0[2]
        bx, by, bz = v2[0] - v0[0], v2[1] - v0[1], v2[2] - v0[2]
        cx, cy, cz = ay * bz - az * by, az * bx - ax * bz, ax * by - ay * bx
        if cx * cx + cy * cy + cz * cz <= 1e-18:
            degenerate += 1

    def edge_key(a, b):
        return (a, b) if a <= b else (b, a)

    edges = {}
    directed = {}
    parent_map = {}
    vertices = set()

    def find(vertex):
        parent_map.setdefault(vertex, vertex)
        while parent_map[vertex] != vertex:
            parent_map[vertex] = parent_map[parent_map[vertex]]
            vertex = parent_map[vertex]
        return vertex

    def union(a, b):
        root_a, root_b = find(a), find(b)
        if root_a != root_b:
            parent_map[root_b] = root_a

    volume = 0.0
    for triangle in triangles:
        v0, v1, v2 = triangle
        cross = (
            v1[1] * v2[2] - v1[2] * v2[1],
            v1[2] * v2[0] - v1[0] * v2[2],
            v1[0] * v2[1] - v1[1] * v2[0],
        )
        volume += (v0[0] * cross[0] + v0[1] * cross[1] + v0[2] * cross[2]) / 6.0
        for point in triangle:
            vertices.add(point)
            find(point)
        union(v0, v1)
        union(v1, v2)
        for a, b in ((v0, v1), (v1, v2), (v2, v0)):
            key = edge_key(a, b)
            edges[key] = edges.get(key, 0) + 1
            directed[(a, b)] = directed.get((a, b), 0) + 1

    open_edges = sum(1 for uses in edges.values() if uses == 1)
    non_manifold_edges = sum(1 for uses in edges.values() if uses > 2)
    orientation_consistent = (
        open_edges == 0
        and non_manifold_edges == 0
        and all(uses == 2 for uses in edges.values())
        and all(uses == 1 for uses in directed.values())
    )
    shells = len({find(vertex) for vertex in vertices})
    return {
        'bounds_mm': {'min': minimum, 'max': maximum},
        'dimensions_mm': [maximum[axis] - minimum[axis] for axis in range(3)],
        'triangles': count,
        'unique_vertices': len(vertices),
        'shells': shells,
        'open_edges': open_edges,
        'non_manifold_edges': non_manifold_edges,
        'degenerate_triangles': degenerate,
        'orientation_consistent': orientation_consistent,
        'signed_volume_mm3': volume,
    }


def build_textured_bracket(session, texture, material_name):
    bk(session, 'session', 'reset', '--width', '64', '--height', '64')
    geometry = bk(session, 'geometry', 'extrude', 'bracket', json.dumps({
        'label': 'Asymmetric Bracket', 'profile': PROFILE, 'height': HEIGHT,
    }))['data']['result']
    assert geometry['ok'] is True and geometry['operation'] == 'extrude'
    near(geometry['derived']['dimensions'], DIMENSIONS, 1e-5, 'geometry dimensions')
    assert geometry['derived']['triangles'] == TRIANGLES
    unwrap = bk(session, 'uv', 'unwrap', PART, json.dumps({
        'method': 'smart_project', 'resolution': 256, 'margin_px': 8,
    }))['data']['result']
    assert unwrap['report']['uv_layer'] == 'UVMap'
    assert unwrap['report']['checks']['all_ok'] is True
    pack = bk(session, 'uv', 'pack', PART, json.dumps({
        'resolution': 256, 'margin_px': 8,
    }))['data']['result']
    assert pack['report']['checks']['all_ok'] is True
    assert pack['report']['overlap']['pair_count'] == 0
    assert pack['report']['out_of_bounds']['face_count'] == 0
    material = bk(session, 'material', 'create', PART, json.dumps({
        'slot': 0, 'faces': 'all', 'name': material_name, 'preset': 'plastic',
        'base_color': '#C86428', 'roughness': 0.55,
        'textures': {'base_color': {'path': str(texture)}},
    }))['data']['result']
    assert material['ok'] is True and material['changed'] is True
    assert material['slot']['material'] == material_name
    assert material['metadata']['status'] == 'synced'
    assert material['metadata']['synced'] is True
    assert all(check['status'] == 'pass' for check in material['checks'])
    assert material['losses'] == []
    return {'geometry': geometry, 'unwrap': unwrap, 'pack': pack, 'material': material}


def material_state(session):
    data = bk(session, 'material', 'inspect', PART)['data']
    return {key: data[key] for key in ('slots', 'materials', 'counts', 'checks', 'losses')}


def assert_delivery_result(result, profile_name, total):
    assert result['status'] == 'published' and result['published'] is True
    assert result['command_ok'] is True and result['checks_passed'] is True
    assert result['allowed_to_publish'] is True
    assert result['checks'] == {
        'total': total, 'pass': total, 'fail': 0, 'skipped': 0, 'blocking': 0,
    }
    assert result['profile']['name'] == profile_name


def assert_package(package, profile_name, expected_outputs, texture, texture_sha, texture_bytes):
    package = Path(package)
    manifest = json.loads((package / 'manifest.json').read_text())
    freeze_path = package / 'freeze' / 'manifest.json'
    freeze = json.loads(freeze_path.read_text())
    assert manifest['schema'] == 'bk.delivery/1'
    assert manifest['policy_version'] == 'bk.delivery.policy/1'
    assert manifest['profile']['schema'] == 'bk.delivery.profile/1'
    assert manifest['profile']['name'] == profile_name
    assert manifest['profile']['configured'] == (profile_name != 'default')
    assert manifest['profile']['outputs'] == expected_outputs
    assert set(manifest['outputs']) == set(expected_outputs)
    assert set(manifest['binding']['outputs']) == set(expected_outputs)
    assert manifest['plan']['profile'] == profile_name
    assert set(manifest['plan']['outputs']) == set(expected_outputs)
    assert set(manifest['binding']['part_ids']) == {PART, ROOT_PART}
    assert set(manifest['plan']['target_parts']) == {PART, ROOT_PART}
    assert manifest['result'] == {
        'allowed_to_publish': True, 'checks_passed': True,
        'command_ok': True, 'published': True,
    }
    gate = manifest['checks']['gate']
    records = manifest['checks']['records']
    assert gate['passed'] is True
    assert gate['counts'] == {
        'advisory': 0, 'blocking': 0, 'fail': 0, 'pass': len(records),
        'required': len(records), 'skipped': 0, 'total': len(records),
    }, gate['counts']
    rules = [record['rule'] for record in records]
    assert len(rules) == len(manifest['profile']['required_rules'])
    assert set(rules) == set(manifest['profile']['required_rules'])
    assert set(rules) == {check['rule'] for check in manifest['plan']['checks']}
    for record in records:
        assert record['status'] == 'pass' and record['severity'] == 'required', record['rule']
        assert record['evidence']['binding'] == manifest['binding'], record['rule']
    assert sha256(freeze_path) == manifest['binding']['freeze']['manifest_sha256']
    assert freeze_path.stat().st_size == manifest['binding']['freeze']['manifest_bytes']
    source_path = package / 'freeze' / 'source.blend'
    assert sha256(source_path) == manifest['binding']['freeze']['source_blend_sha256']
    assert manifest['binding']['freeze']['source_blend_sha256'] == (
        manifest['freeze']['source_blend']['sha256'])
    assert manifest['binding']['freeze']['source_blend_sha256'] == freeze['source_blend']['sha256']
    assert source_path.stat().st_size == manifest['binding']['freeze']['source_blend_bytes']
    assert source_path.stat().st_size == manifest['freeze']['source_blend']['bytes']
    assert manifest['binding']['freeze']['source_path'] == 'freeze/source.blend'
    assert manifest['binding']['freeze']['input_sha256'] == (
        manifest['freeze']['source_blend']['input_sha256'])
    identity = freeze['runtime_identity']
    assert identity == manifest['freeze']['runtime_identity']
    assert identity == manifest['binding']['freeze']['runtime_identity']
    assert identity['baku_version'] == '0.7.5'
    assert identity['baku_commit'] == '9664773'
    assert identity['blender_version'] == '5.3.0'
    assert manifest['runtime_version'] == freeze['runtime_version']
    assert manifest['runtime_version'] == manifest['binding']['freeze']['runtime_version']
    assert '0.7.5' in manifest['runtime_version']
    assert manifest['freeze']['source']['kind'] == 'revision'
    assert manifest['freeze']['source']['explicit_selection'] is True
    assert manifest['freeze']['source']['tip_consistency']['status'] == 'selected_snapshot'
    images = freeze['dependencies']['images']
    files = freeze['dependencies']['files']
    assert manifest['freeze']['dependencies']['images'] == images
    assert len(images) == 1 and len(files) == 1
    dependency = images[0]
    assert dependency['storage'] == 'file' and dependency['source'] == 'FILE'
    assert dependency['dirty'] is False and dependency['missing'] is False
    assert dependency['packed'] is False and dependency['colorspace'] == 'sRGB'
    assert dependency['size'] == TEXTURE_SIZE
    assert dependency['bytes'] == texture_bytes and dependency['sha256'] == texture_sha
    assert Path(dependency['original']['resolved']) == texture.resolve()
    dependency_path = package / 'freeze' / dependency['package_path']
    assert dependency_path.is_file()
    assert sha256(dependency_path) == texture_sha
    assert dependency_path.stat().st_size == texture_bytes
    assert dependency['blend_path'] == '//' + dependency['package_path']
    assert len(dependency['usages']) == 1
    usage = dependency['usages'][0]
    assert usage['scope'] == 'material' and usage['material'] == MATERIAL
    assert usage['part'] == PART and usage['slot'] == 0 and usage['channel'] == 'Base Color'
    binding_dependencies = manifest['binding']['freeze']['dependencies']
    assert len(binding_dependencies) == 1
    bound_dependency = binding_dependencies[0]
    assert bound_dependency['path'] == 'freeze/' + dependency['package_path']
    assert bound_dependency['package_path'] == dependency['package_path']
    assert bound_dependency['sha256'] == texture_sha and bound_dependency['bytes'] == texture_bytes
    assert (package / bound_dependency['path']).is_file()
    file_dependency = files[0]
    assert file_dependency['package_path'] == dependency['package_path']
    assert file_dependency['sha256'] == texture_sha and file_dependency['bytes'] == texture_bytes
    for role in expected_outputs:
        relative = 'web/asset.glb' if role == 'glb' else 'print/asset.stl'
        entry = manifest['outputs'][role]
        bound = manifest['binding']['outputs'][role]
        assert entry['path'] == relative and bound['path'] == relative
        output_path = package / relative
        assert output_path.is_file()
        assert sha256(output_path) == entry['sha256'] == bound['sha256']
        assert output_path.stat().st_size == entry['bytes'] == bound['bytes']
        assert bound['format'] == role and bound['lod'] == 0
        assert bound['parent_role'] == 'freeze'
        assert bound['units'] == ('meters' if role == 'glb' else 'millimeters')
        assert bound['parent_sha256'] == manifest['binding']['freeze']['source_blend_sha256']
    assert (package / 'web').is_dir() == ('glb' in expected_outputs)
    assert (package / 'print').is_dir() == ('stl' in expected_outputs)
    assert manifest['checks']['path'] == 'reports/checks.json'
    for key, relative in manifest['reports'].items():
        assert (package / relative).is_file(), (key, relative)
    checks_report = json.loads((package / 'reports/checks.json').read_text())
    assert checks_report['binding'] == manifest['binding']
    assert checks_report['records'] == records
    assert checks_report['gate'] == gate
    return manifest, freeze


def verify_glb_file(path, texture_sha, label):
    report = read_glb(path)
    assert report['external_uris'] == [], label
    assert report['meshes'] == 1
    near(report['bounds']['min'], [0.0, 0.0, 0.0], 1e-5, label + ' min')
    near(report['bounds']['max'], DIMENSIONS, 1e-5, label + ' max')
    near(report['dimensions'], DIMENSIONS, 1e-5, label + ' dimensions')
    assert report['triangles'] == TRIANGLES
    assert report['parents'].get(PART) == ROOT_PART
    assert set(report['node_ids']) == {PART, ROOT_PART}
    assert len(report['materials']) == 1
    material = report['materials'][0]
    assert material['name'] == MATERIAL
    approx(material['metallic'], 0.0, 1e-6, label + ' metallic')
    approx(material['roughness'], 0.55, 1e-6, label + ' roughness')
    assert material['base_color_texture_source'] is not None
    assert len(report['images']) == 1
    image = report['images'][0]
    assert image['mime_type'] == 'image/png' and image['size'] == TEXTURE_SIZE
    assert image['sha256'] == texture_sha
    assert material['base_color_texture_image'] == image['name']
    return report


def verify_stl_file(path, label):
    report = read_stl(path)
    near(report['bounds_mm']['min'], [0.0, 0.0, 0.0], 1e-4, label + ' min')
    near(report['bounds_mm']['max'], [90.0, 60.0, 22.0], 1e-4, label + ' max')
    near(report['dimensions_mm'], [90.0, 60.0, 22.0], 1e-4, label + ' dimensions')
    assert report['triangles'] == TRIANGLES
    assert report['unique_vertices'] == 12
    assert report['shells'] == 1
    assert report['open_edges'] == 0 and report['non_manifold_edges'] == 0
    assert report['degenerate_triangles'] == 0
    assert report['orientation_consistent'] is True
    approx(report['signed_volume_mm3'], VOLUME_MM3, 0.01, label + ' signed volume')
    return report


def assert_manifest_geometry(manifest, label, glb=None, stl=None):
    if glb is not None:
        raw = manifest['outputs']['glb']['raw']
        near(raw['dimensions_meters'], glb['dimensions'], 1e-6, label + ' manifest GLB dimensions')
        near(raw['bounds_zup_meters']['min'], glb['bounds']['min'], 1e-6, label + ' manifest GLB min')
        near(raw['bounds_zup_meters']['max'], glb['bounds']['max'], 1e-6, label + ' manifest GLB max')
        assert raw['triangles'] == glb['triangles'] == TRIANGLES
        assert raw['external_uris'] == glb['external_uris'] == []
        assert len(raw['images']) == 1
        image = raw['images'][0]
        assert image['stored'] == 'embedded' and image['uri'] is None
        assert image['sha256'] == glb['images'][0]['sha256']
        assert [image['width'], image['height']] == TEXTURE_SIZE
        assert len(raw['materials']) == 1 and raw['materials'][0]['name'] == MATERIAL
        assert raw['materials'][0]['textures'][0]['channel'] == 'baseColorTexture'
        assert raw['materials'][0]['textures'][0]['image_sha256'] == glb['images'][0]['sha256']
        bound = manifest['binding']['outputs']['glb']
        assert bound['raw_triangles'] == TRIANGLES
        assert bound['raw_texture_count'] == 1
        assert bound['raw_max_texture_px'] == TEXTURE_SIZE[0]
        diagonal = sum(axis * axis for axis in DIMENSIONS) ** 0.5
        approx(bound['raw_diagonal_m'], diagonal, 1e-5, label + ' raw diagonal')
        readback = manifest['outputs']['glb']['readback']
        near(readback['geometry']['dimensions'], DIMENSIONS, 1e-5, label + ' readback dimensions')
        assert readback['geometry']['triangles'] == TRIANGLES
    if stl is not None:
        raw = manifest['outputs']['stl']['raw']
        near(raw['bounds_mm']['min'], stl['bounds_mm']['min'], 1e-4, label + ' manifest STL min')
        near(raw['bounds_mm']['max'], stl['bounds_mm']['max'], 1e-4, label + ' manifest STL max')
        near(raw['dimensions_mm'], stl['dimensions_mm'], 1e-4, label + ' manifest STL dimensions')
        assert raw['triangles'] == stl['triangles'] == TRIANGLES
        assert raw['unique_vertices'] == stl['unique_vertices'] == 12
        assert raw['shells'] == stl['shells'] == 1
        assert raw['open_edges'] == stl['open_edges'] == 0
        assert raw['non_manifold_edges'] == stl['non_manifold_edges'] == 0
        assert raw['degenerate_triangles'] == stl['degenerate_triangles'] == 0
        assert raw['orientation_consistent'] is True
        assert stl['orientation_consistent'] is True
        approx(raw['signed_volume_mm3'], stl['signed_volume_mm3'], 1e-3, label + ' STL volume')
        approx(raw['signed_volume_mm3'], VOLUME_MM3, 0.01, label + ' expected volume')


def loss_for(losses, fmt, kind):
    matches = [loss for loss in losses if loss['format'] == fmt and loss['kind'] == kind]
    assert len(matches) == 1, (fmt, kind, losses)
    return matches[0]


def surfaces(root):
    root = Path(root)
    doctor = run('doctor')['data']
    assert doctor['version']['found'] == '0.7.5'
    assert doctor['version']['matches'] is True
    assert doctor['release_gate']['satisfied'] is True

    texture = root / 'texture.png'
    big_texture = root / 'oversize.png'
    write_small_texture(texture)
    write_big_texture(big_texture)
    texture_sha = sha256(texture)
    texture_bytes = texture.stat().st_size
    big_sha = sha256(big_texture)
    assert png_dimensions_bytes(texture.read_bytes()) == TEXTURE_SIZE
    assert png_dimensions_bytes(big_texture.read_bytes()) == BIG_TEXTURE_SIZE

    build_textured_bracket(MAIN, texture, MATERIAL)
    source_scene = bk(MAIN, 'inspect')['data']
    assert source_scene['complete'] is True and source_scene['duplicate_ids'] == []
    assert source_scene['scale'] == 1
    near(source_scene['dimensions'], DIMENSIONS, 1e-5, 'source dimensions')
    assert source_scene['triangles'] == TRIANGLES
    source_parts = {part['id']: part for part in source_scene['parts']}
    assert set(source_parts) == {PART, ROOT_PART}
    assert source_parts[PART]['type'] == 'MESH'
    assert source_parts[PART]['parent'] == ROOT_PART
    assert source_parts[PART]['triangles'] == TRIANGLES
    near(source_parts[PART]['dimensions'], DIMENSIONS, 1e-5, 'part dimensions')
    assert all(issue['count'] == 0 for issue in source_parts[PART]['issues'].values())
    assert source_parts[ROOT_PART]['type'] == 'EMPTY'
    assert source_parts[ROOT_PART]['parent'] is None

    asymmetry = {}
    for axis in ('x', 'y'):
        symmetry = bk(MAIN, 'validate', 'symmetry', json.dumps({
            'axis': axis, 'tolerance_m': 0.001,
        }))['data']
        assert symmetry['read_only'] is True and symmetry['changed'] is False
        check = symmetry['checks'][0]
        assert check['rule'] == 'validation.symmetry'
        assert check['status'] == 'fail' and check['measured'] > 0
        asymmetry[axis] = check['measured']

    source_material = bk(MAIN, 'material', 'inspect', PART)['data']
    assert source_material['read_only'] is True and source_material['changed'] is False
    assert len(source_material['slots']) == 1
    assert source_material['slots'][0]['material'] == MATERIAL
    assert source_material['counts']['materials'] == 1
    source_material_info = source_material['materials'][0]
    assert source_material_info['name'] == MATERIAL
    approx(source_material_info['pbr']['metallic']['value'], 0.0, 1e-6, 'source metallic')
    approx(source_material_info['pbr']['roughness']['value'], 0.55, 1e-5, 'source roughness')
    assert source_material_info['pbr']['base_color']['linked'] is True
    assert len(source_material_info['images']) == 1
    image_info = source_material_info['images'][0]
    assert image_info['size'] == TEXTURE_SIZE and image_info['colorspace'] == 'sRGB'
    assert image_info['missing'] is False and image_info['packed'] is False
    assert Path(image_info['resolved_path']) == texture.resolve()
    assert all(check['status'] == 'pass' for check in source_material['checks'])
    assert source_material['losses'] == []

    main_history = bk(MAIN, 'history')['data']
    assert main_history['branch'] == 'main' and main_history['pending'] == []
    assert main_history['sequence'] == 5
    ancestry = main_history['ancestry']
    assert [entry['operation']['kind'] for entry in ancestry] == [
        'baseline', 'geometry', 'uv', 'uv', 'material',
    ]
    assert all(entry['recorded'] is True and entry['gaps'] == [] for entry in ancestry)
    assert ancestry[-1]['operation']['params']['op'] == 'create'
    assert ancestry[-1]['operation']['params']['name'] == MATERIAL
    main_rev = main_history['head']
    main_sequence = main_history['sequence']
    source_blend = root / 'source.blend'

    bk(MAIN, 'branch', STEEL)
    update = bk(MAIN, 'material', 'update', PART, json.dumps({
        'slot': 0, 'faces': 'all', 'name': ALT_MATERIAL,
        'metallic': 1.0, 'roughness': 0.18,
    }))['data']['result']
    assert update['ok'] is True and update['changed'] is True
    assert update['slot']['material'] == ALT_MATERIAL
    assert update['metadata']['status'] == 'synced'
    assert update['metadata']['synced'] is True
    assert update['metadata']['live_graph_preserved'] is True
    assert update['metadata']['update_mode'] == 'in_place'
    assert update['metadata']['requested_scalars'] == ['metallic', 'roughness']
    approx(update['material']['pbr']['metallic']['value'], 1.0, 1e-6, 'steel metallic')
    approx(update['material']['pbr']['roughness']['value'], 0.18, 1e-5, 'steel roughness')
    assert update['material']['images'][0]['name'] == image_info['name']
    assert all(check['status'] == 'pass' for check in update['checks'])
    assert update['losses'] == []
    steel_history = bk(MAIN, 'history')['data']
    steel_head = steel_history['head']
    assert steel_history['branch'] == STEEL
    assert steel_history['branches']['main'] == main_rev
    assert steel_history['branches'][STEEL] == steel_head != main_rev
    assert steel_history['ancestry'][:len(ancestry)] == ancestry
    steel_update = steel_history['ancestry'][-1]
    assert steel_update['operation']['kind'] == 'material'
    assert steel_update['operation']['params']['op'] == 'update'
    assert steel_update['operation']['params']['name'] == ALT_MATERIAL
    steel_material_state = material_state(MAIN)
    steel_info = steel_material_state['materials'][0]
    assert steel_info['name'] == ALT_MATERIAL
    approx(steel_info['pbr']['metallic']['value'], 1.0, 1e-6, 'steel inspect metallic')
    approx(steel_info['pbr']['roughness']['value'], 0.18, 1e-5, 'steel inspect roughness')
    assert steel_info['pbr']['base_color']['linked'] is True
    assert steel_info['images'][0]['size'] == TEXTURE_SIZE
    assert all(check['status'] == 'pass' for check in steel_material_state['checks'])
    assert steel_material_state['losses'] == []

    switched = bk(MAIN, 'switch', 'main')['data']
    assert switched['branch'] == 'main' and switched['head'] == main_rev
    bk(MAIN, 'session', 'save', str(source_blend))
    saved_hash = sha256(source_blend)
    assert bk(MAIN, 'inspect')['data'] == source_scene
    baseline_history = bk(MAIN, 'history')['data']
    baseline_scene = bk(MAIN, 'inspect')['data']
    baseline_material_state = material_state(MAIN)
    assert baseline_material_state['slots'][0]['material'] == MATERIAL
    assert sha256(source_blend) == saved_hash

    comparison = bk(
        MAIN, 'compare', 'main', STEEL, '--no-preset', '--view', 'isometric',
        '--focus', PART, '--resolution', str(COMPARE_RESOLUTION),
        '--samples', str(COMPARE_SAMPLES), '--opacity', '0.5',
    )['data']
    assert comparison['kind'] == 'variant'
    assert comparison['inputs'] == {'left': {'name': 'main'}, 'right': {'name': STEEL}}
    settings = comparison['settings']
    assert settings['views'] == ['isometric'] and settings['primary_view'] == 'isometric'
    assert settings['resolution'] == COMPARE_RESOLUTION and settings['samples'] == COMPARE_SAMPLES
    assert settings['focus'] == PART and settings['opacity'] == 0.5
    assert settings['mode'] == 'orthographic'
    assert settings['ortho_scale'] > 0 and len(settings['target']) == 3
    view = comparison['views']['isometric']
    left_settings = view['settings']['left']
    right_settings = view['settings']['right']
    for field in (
        'view', 'target', 'mode', 'camera_type', 'location', 'rotation_euler',
        'ortho_scale', 'lens_mm', 'distance', 'sensor_width_mm', 'clip_start',
        'clip_end', 'resolution', 'resolution_x', 'resolution_y', 'frame_m',
        'pixels_per_meter', 'samples', 'engine', 'cycles_device', 'wireframe',
        'focus', 'world', 'studio_lights',
    ):
        assert left_settings[field] == right_settings[field], field
    assert left_settings['view'] == 'isometric'
    assert left_settings['resolution'] == COMPARE_RESOLUTION
    assert left_settings['engine'] == 'CYCLES'
    assert left_settings['cycles_device'] == 'CPU'
    assert left_settings['wireframe'] is False
    render_meta = view['render']
    for side in ('left', 'right'):
        assert render_meta[side]['engine'] == 'CYCLES'
        assert render_meta[side]['device'] == 'CPU'
        assert render_meta[side]['samples'] == COMPARE_SAMPLES
        assert render_meta[side]['width'] == COMPARE_RESOLUTION
        assert render_meta[side]['height'] == COMPARE_RESOLUTION
        assert render_meta[side]['stats']['is_blank'] is False
    lights = left_settings['studio_lights']
    assert [light['name'] for light in lights] == [
        'BK_Preview_Key', 'BK_Preview_Fill', 'BK_Preview_Rim',
    ]
    assert all(light['type'] == 'SUN' for light in lights)
    assert [light['energy'] for light in lights] == [1.5, 0.55, 0.9]
    near(left_settings['world']['color'], [0.13, 0.145, 0.17], 1e-9, 'studio world color')
    approx(left_settings['world']['strength'], 1.0, 1e-9, 'studio world strength')
    left_scene = comparison['measurements']['left']
    right_scene = comparison['measurements']['right']
    near(left_scene['dimensions'], DIMENSIONS, 1e-5, 'comparison left dimensions')
    near(right_scene['dimensions'], DIMENSIONS, 1e-5, 'comparison right dimensions')
    assert left_scene['triangles'] == right_scene['triangles'] == TRIANGLES
    assert comparison['changes']['counts'] == {
        'added': 0, 'removed': 0, 'changed': 0, 'unchanged': 2,
        'left_parts': 2, 'right_parts': 2,
    }
    assert comparison['changes']['added'] == [] and comparison['changes']['removed'] == []
    assert comparison['changes']['changed'] == []
    diff = comparison['diff']
    assert diff['total_pixels'] == COMPARE_RESOLUTION ** 2
    assert diff['opacity'] == 0.5
    assert diff['changed_pixels'] > 0 and diff['max_channel_delta'] > 0
    assert diff['mean_channel_delta'] > 0
    assert view['diff'] == diff
    paths = comparison['paths']
    for key in ('left', 'right', 'overlay', 'difference', 'side_by_side', 'contact_sheet', 'manifest'):
        assert Path(paths[key]).is_file(), key
    assert Path(paths['directory']).is_dir()
    independent_diff = pixel_difference(paths['left'], paths['right'])
    assert independent_diff['total_pixels'] == diff['total_pixels']
    assert independent_diff['changed_pixels'] == diff['changed_pixels'], independent_diff
    assert independent_diff['max_channel_delta'] == diff['max_channel_delta'], independent_diff
    approx(independent_diff['mean_channel_delta'], diff['mean_channel_delta'], 1e-9,
           'independent comparison mean delta')
    assert count_nonzero_pixels(paths['difference']) == diff['changed_pixels']
    assert decode_png(paths['left'])[:2] == (COMPARE_RESOLUTION, COMPARE_RESOLUTION)
    assert decode_png(paths['right'])[:2] == (COMPARE_RESOLUTION, COMPARE_RESOLUTION)
    assert decode_png(paths['overlay'])[:2] == (COMPARE_RESOLUTION, COMPARE_RESOLUTION)
    assert decode_png(paths['difference'])[:2] == (COMPARE_RESOLUTION, COMPARE_RESOLUTION)
    assert decode_png(paths['side_by_side'])[:2] == (COMPARE_RESOLUTION * 2, COMPARE_RESOLUTION)
    compare_manifest = json.loads(Path(paths['manifest']).read_text())
    assert compare_manifest['kind'] == 'variant' and compare_manifest['diff'] == diff

    assert sha256(source_blend) == saved_hash
    assert sha256(texture) == texture_sha
    assert bk(MAIN, 'history')['data'] == baseline_history
    assert bk(MAIN, 'inspect')['data'] == baseline_scene
    assert material_state(MAIN) == baseline_material_state

    deliveries = root / 'deliveries'
    dual = deliveries / 'default'
    web = deliveries / 'web'
    print_package = deliveries / 'print'
    dual_result = bk(MAIN, 'deliver', str(dual), '--revision', main_rev)['data']
    assert_delivery_result(dual_result, 'default', 20)
    web_result = bk(
        MAIN, 'deliver', str(web), '--revision', main_rev, '--profile', 'web')['data']
    assert_delivery_result(web_result, 'web', 16)
    print_result = bk(
        MAIN, 'deliver', str(print_package), '--revision', main_rev, '--profile', 'print')['data']
    assert_delivery_result(print_result, 'print', 13)

    dual_manifest, _ = assert_package(
        dual, 'default', ['glb', 'stl'], texture, texture_sha, texture_bytes)
    web_manifest, _ = assert_package(
        web, 'web', ['glb'], texture, texture_sha, texture_bytes)
    print_manifest, _ = assert_package(
        print_package, 'print', ['stl'], texture, texture_sha, texture_bytes)

    for manifest in (dual_manifest, web_manifest, print_manifest):
        source = manifest['freeze']['source']
        assert source['kind'] == 'revision' and source['explicit_selection'] is True
        assert source['selected_name'] == main_rev
        assert source['selected_revision']['revision'] == main_rev
        assert source['selected_revision']['branch'] == 'main'
        assert source['selected_revision']['sequence'] == main_sequence
    source_hashes = {
        manifest['binding']['freeze']['source_blend_sha256']
        for manifest in (dual_manifest, web_manifest, print_manifest)
    }
    input_hashes = {
        manifest['binding']['freeze']['input_sha256']
        for manifest in (dual_manifest, web_manifest, print_manifest)
    }
    assert len(source_hashes) == 1 and len(input_hashes) == 1
    assert dual_manifest['outputs']['glb']['sha256'] == web_manifest['outputs']['glb']['sha256']
    assert dual_manifest['outputs']['glb']['bytes'] == web_manifest['outputs']['glb']['bytes']
    assert dual_manifest['outputs']['stl']['sha256'] == print_manifest['outputs']['stl']['sha256']
    assert dual_manifest['outputs']['stl']['bytes'] == print_manifest['outputs']['stl']['bytes']
    assert dual_manifest['profile']['config'] == {'dual_output': True, 'existing_rules': 20}
    assert web_manifest['profile']['config'] == {
        'max_triangles': 100000, 'max_texture_px': 2048, 'max_glb_bytes': 20971520,
    }
    print_config = print_manifest['profile']['config']
    assert print_config['min_wall_mm'] == 1.0
    assert print_config['wall_numeric_tolerance_mm'] == 0.0001
    assert print_config['effective_min_wall_mm'] == 0.9999
    assert print_config['min_samples_per_non_degenerate_triangle'] == 1
    assert print_config['min_coverage_ratio'] == 1.0
    assert print_config['degenerate_triangles_allowed'] == 0
    dual_rules = [record['rule'] for record in dual_manifest['checks']['records']]
    web_rules = [record['rule'] for record in web_manifest['checks']['records']]
    print_rules = [record['rule'] for record in print_manifest['checks']['records']]
    assert len(dual_rules) == 20 and len(web_rules) == 16 and len(print_rules) == 13
    assert {'web.max_triangles', 'web.texture_max_px', 'web.glb_bytes'} <= set(web_rules)
    assert {'print.wall_thickness_min', 'print.wall_thickness_coverage'} <= set(print_rules)
    assert not any(rule.startswith('print.') for rule in web_rules)
    assert not any(rule.startswith('web.') for rule in print_rules)
    assert 'web.max_triangles' not in dual_rules and 'print.wall_thickness_min' not in dual_rules
    assert dual_manifest['unmeasured']['wall_thickness']['status'] == 'not_measured'
    assert web_manifest['unmeasured']['wall_thickness']['status'] == 'not_applicable'
    print_unmeasured = print_manifest['unmeasured']['wall_thickness']
    assert print_unmeasured['status'] == 'measured'
    assert print_unmeasured['nominal_min_wall_mm'] == 1.0
    assert print_unmeasured['numeric_tolerance_mm'] == 0.0001
    assert print_unmeasured['effective_min_wall_mm'] == 0.9999
    web_records = {record['rule']: record for record in web_manifest['checks']['records']}
    assert web_records['web.max_triangles']['measured'] == TRIANGLES
    assert web_records['web.max_triangles']['threshold'] == 100000
    assert web_records['web.max_triangles']['unit'] == 'triangles'
    assert web_records['web.texture_max_px']['measured'] == TEXTURE_SIZE[0]
    assert web_records['web.texture_max_px']['threshold'] == 2048
    assert web_records['web.texture_max_px']['unit'] == 'px'
    assert web_records['web.glb_bytes']['measured'] == web_manifest['outputs']['glb']['bytes']
    assert web_records['web.glb_bytes']['threshold'] == 20971520
    assert web_records['web.glb_bytes']['unit'] == 'bytes'
    print_records = {record['rule']: record for record in print_manifest['checks']['records']}
    wall_min = print_records['print.wall_thickness_min']
    approx(wall_min['measured'], WALL_MM, 1e-6, 'print measured wall thickness')
    approx(wall_min['threshold'], 0.9999, 1e-9, 'print wall threshold')
    assert wall_min['unit'] == 'mm'
    wall_coverage = print_records['print.wall_thickness_coverage']
    approx(wall_coverage['measured'], 1.0, 1e-9, 'print wall coverage')
    approx(wall_coverage['threshold'], 1.0, 1e-9, 'print coverage threshold')
    assert wall_coverage['unit'] == 'coverage ratio'

    expected_glb_preservation = {
        'materials': 'partial', 'hierarchy': 'preserved', 'ids': 'preserved',
        'skeleton': 'not_present', 'actions': 'not_present', 'textures': 'preserved',
    }
    expected_stl_preservation = {
        'materials': 'lost', 'hierarchy': 'lost', 'ids': 'lost',
        'skeleton': 'not_present', 'actions': 'not_present', 'textures': 'lost',
    }
    assert dual_manifest['preservation']['glb'] == expected_glb_preservation
    assert dual_manifest['preservation']['stl'] == expected_stl_preservation
    assert web_manifest['preservation']['glb'] == expected_glb_preservation
    assert 'stl' not in web_manifest['preservation']
    assert print_manifest['preservation']['stl'] == expected_stl_preservation
    assert 'glb' not in print_manifest['preservation']
    assert all(note['matched'] is True and note['sha256'] == texture_sha
               for note in dual_manifest['preservation']['notes']['glb_textures'])
    assert len(dual_manifest['preservation']['notes']['glb_textures']) == 1
    for manifest in (dual_manifest, web_manifest):
        node_loss = loss_for(manifest['losses'], 'glb', 'material_nodes')
        assert node_loss['items'] == [MATERIAL]
        assert [loss['kind'] for loss in manifest['losses'] if loss['format'] == 'glb'] == [
            'material_nodes',
        ]
    for manifest in (dual_manifest, print_manifest):
        stl_losses = [loss for loss in manifest['losses'] if loss['format'] == 'stl']
        assert {loss['kind'] for loss in stl_losses} == {
            'materials', 'textures', 'ids', 'hierarchy',
        }
        assert len(stl_losses) == 4
        assert loss_for(manifest['losses'], 'stl', 'materials')['items'] == [MATERIAL]
        texture_loss = loss_for(manifest['losses'], 'stl', 'textures')['items']
        assert len(texture_loss) == 1
        assert texture_loss[0]['name'] == texture.name
        assert texture_loss[0]['sha256'] == texture_sha and texture_loss[0]['storage'] == 'file'
        id_loss = loss_for(manifest['losses'], 'stl', 'ids')['items']
        assert {item['id'] for item in id_loss} == {PART, ROOT_PART}
        hierarchy_loss = loss_for(manifest['losses'], 'stl', 'hierarchy')['items']
        assert len(hierarchy_loss) == 2
        assert {item['name'] for item in hierarchy_loss} == {
            'BK_Geometry_bracket', 'BK_Geometry_bracket_Root',
        }

    dual_glb = verify_glb_file(dual / 'web' / 'asset.glb', texture_sha, 'default GLB')
    web_glb = verify_glb_file(web / 'web' / 'asset.glb', texture_sha, 'web GLB')
    dual_stl = verify_stl_file(dual / 'print' / 'asset.stl', 'default STL')
    print_stl = verify_stl_file(print_package / 'print' / 'asset.stl', 'print STL')
    assert dual_glb == web_glb
    assert dual_stl == print_stl
    assert_manifest_geometry(dual_manifest, 'default', glb=dual_glb, stl=dual_stl)
    assert_manifest_geometry(web_manifest, 'web', glb=web_glb)
    assert_manifest_geometry(print_manifest, 'print', stl=print_stl)

    package_hashes = {
        'default': tree_hash(dual), 'web': tree_hash(web), 'print': tree_hash(print_package),
    }
    hidden_texture = texture.with_name(texture.name + '.hidden')
    texture.rename(hidden_texture)
    try:
        bk(READBACK, 'session', 'reset', '--width', '64', '--height', '64')
        imported = bk(READBACK, 'import', str(dual / 'web' / 'asset.glb'))['data']['result']
        assert imported['action'] == 'import'
        readback_scene = bk(READBACK, 'inspect')['data']
        assert readback_scene['complete'] is True
        assert readback_scene['triangles'] == TRIANGLES
        near(readback_scene['dimensions'], DIMENSIONS, 1e-5, 'GLB readback dimensions')
        readback_parts = {part['id']: part for part in readback_scene['parts']}
        assert set(readback_parts) == {PART, ROOT_PART}
        assert readback_parts[PART]['type'] == 'MESH'
        assert readback_parts[PART]['parent'] == ROOT_PART
        assert readback_parts[PART]['triangles'] == TRIANGLES
        readback_material = bk(READBACK, 'material', 'inspect', PART)['data']
        assert readback_material['slots'][0]['material'] == MATERIAL
        assert readback_material['materials'][0]['name'] == MATERIAL
        readback_images = readback_material['materials'][0]['images']
        assert len(readback_images) == 1
        assert readback_images[0]['packed'] is True
        assert readback_images[0]['missing'] is False
        assert readback_images[0]['size'] == TEXTURE_SIZE
        assert readback_images[0]['colorspace'] == 'sRGB'
        assert all(check['status'] == 'pass' for check in readback_material['checks'])

        bk(FROZEN, 'session', 'open', str(dual / 'freeze' / 'source.blend'))
        frozen_scene = bk(FROZEN, 'inspect')['data']
        assert frozen_scene['complete'] is True
        assert frozen_scene['triangles'] == TRIANGLES
        near(frozen_scene['dimensions'], DIMENSIONS, 1e-5, 'frozen source dimensions')
        frozen_material = bk(FROZEN, 'material', 'inspect', PART)['data']
        assert frozen_material['slots'][0]['material'] == MATERIAL
        assert frozen_material['materials'][0]['name'] == MATERIAL
        frozen_images = frozen_material['materials'][0]['images']
        assert len(frozen_images) == 1
        assert frozen_images[0]['missing'] is False and frozen_images[0]['packed'] is False
        assert frozen_images[0]['size'] == TEXTURE_SIZE
        assert frozen_images[0]['colorspace'] == 'sRGB'
        assert frozen_images[0]['filepath_raw'].startswith('//dependencies/')
        frozen_dependency = Path(frozen_images[0]['resolved_path'])
        assert frozen_dependency.resolve().parent == (
            dual / 'freeze' / 'dependencies').resolve()
        assert frozen_dependency.is_file() and sha256(frozen_dependency) == texture_sha
        assert all(check['status'] == 'pass' for check in frozen_material['checks'])
    finally:
        hidden_texture.rename(texture)
    assert sha256(texture) == texture_sha and texture.stat().st_size == texture_bytes
    for name, package_path in (('default', dual), ('web', web), ('print', print_package)):
        assert tree_hash(package_path) == package_hashes[name], name
    assert sha256(source_blend) == saved_hash
    assert bk(MAIN, 'history')['data'] == baseline_history
    assert bk(MAIN, 'inspect')['data'] == baseline_scene
    assert material_state(MAIN) == baseline_material_state

    build_textured_bracket(CONTROL, big_texture, 'OversizePaint')
    control_scene = bk(CONTROL, 'inspect')['data']
    near(control_scene['dimensions'], DIMENSIONS, 1e-5, 'control dimensions')
    assert control_scene['triangles'] == TRIANGLES
    control_history = bk(CONTROL, 'history')['data']
    control_rev = control_history['head']
    assert control_history['sequence'] == 5
    control_source = root / 'control-source.blend'
    bk(CONTROL, 'session', 'save', str(control_source))
    control_source_hash = sha256(control_source)
    assert sha256(big_texture) == big_sha
    existing_packages = {
        name: tree_hash(path) for name, path in (
            ('default', dual), ('web', web), ('print', print_package),
        )
    }

    overbudget = deliveries / 'blocked-overbudget'
    over_result = bk(
        CONTROL, 'deliver', str(overbudget), '--revision', control_rev,
        '--profile', 'mobile', error='CHECKS_BLOCKED',
    )
    assert over_result['exit_code'] == 5
    assert over_result['error']['code'] == 'CHECKS_BLOCKED'
    over_data = over_result['data']
    assert over_data['status'] == 'blocked'
    assert over_data['published'] is False
    assert over_data['checks_passed'] is False
    assert over_data['allowed_to_publish'] is False
    assert over_data['command_ok'] is False
    assert over_data['error_code'] == 'CHECKS_BLOCKED'
    assert [item['rule'] for item in over_data['blocking']] == ['mobile.texture_max_px']
    assert not overbudget.exists()
    over_diagnostics = Path(over_data['diagnostics'])
    over_manifest_path = Path(over_data['manifest'])
    assert over_diagnostics.is_dir()
    assert over_manifest_path.is_file()
    assert over_manifest_path == over_diagnostics / 'manifest.json'
    over_manifest = json.loads(over_manifest_path.read_text())
    assert over_manifest['schema'] == 'bk.delivery/1'
    assert over_manifest['profile']['name'] == 'mobile'
    assert over_manifest['result']['published'] is False
    assert over_manifest['checks']['gate']['passed'] is False
    over_records = {record['rule']: record for record in over_manifest['checks']['records']}
    budget_record = over_records['mobile.texture_max_px']
    assert budget_record['status'] == 'fail' and budget_record['severity'] == 'required'
    assert budget_record['measured'] == BIG_TEXTURE_SIZE[0]
    assert budget_record['threshold'] == 2048 and budget_record['unit'] == 'px'
    assert over_manifest['checks']['gate']['counts']['fail'] == 1
    assert sha256(big_texture) == big_sha
    assert bk(CONTROL, 'history')['data'] == control_history
    assert bk(CONTROL, 'inspect')['data'] == control_scene

    missing = deliveries / 'blocked-missing'
    missing_texture = big_texture.with_name(big_texture.name + '.away')
    big_texture.rename(missing_texture)
    try:
        missing_result = bk(
            CONTROL, 'deliver', str(missing), '--revision', control_rev,
            error='DEPENDENCY_MISSING',
        )
    finally:
        missing_texture.rename(big_texture)
    assert missing_result['exit_code'] == 5
    missing_error = missing_result['error']
    assert missing_error['code'] == 'DEPENDENCY_MISSING'
    assert missing_error['exit_code'] == 5
    assert missing_error['details']['image'] == big_texture.name
    assert Path(missing_error['details']['raw']).resolve() == big_texture.resolve()
    assert Path(missing_error['details']['resolved']).resolve() == big_texture.resolve()
    missing_data = missing_result['data']
    assert missing_data['status'] == 'failed'
    assert missing_data['published'] is False
    assert missing_data['checks_passed'] is False
    assert missing_data['allowed_to_publish'] is False
    assert missing_data['command_ok'] is False
    assert missing_data['error_code'] == 'DEPENDENCY_MISSING'
    assert missing_data['blocking'] is None
    assert not missing.exists()
    missing_diagnostics = Path(missing_data['diagnostics'])
    missing_manifest_path = Path(missing_data['manifest'])
    assert missing_diagnostics.is_dir() and missing_manifest_path.is_file()
    assert missing_manifest_path == missing_diagnostics / 'manifest.json'
    missing_manifest = json.loads(missing_manifest_path.read_text())
    assert missing_manifest['schema'] == 'bk.delivery/1'
    assert missing_manifest['error']['code'] == 'DEPENDENCY_MISSING'
    assert missing_manifest['result']['published'] is False
    assert sha256(big_texture) == big_sha
    assert sha256(texture) == texture_sha
    for name, package_path in (('default', dual), ('web', web), ('print', print_package)):
        assert tree_hash(package_path) == existing_packages[name], name
    assert sha256(source_blend) == saved_hash
    assert sha256(control_source) == control_source_hash
    assert bk(MAIN, 'history')['data'] == baseline_history
    assert bk(MAIN, 'inspect')['data'] == baseline_scene
    assert material_state(MAIN) == baseline_material_state
    assert bk(CONTROL, 'history')['data'] == control_history
    assert bk(CONTROL, 'inspect')['data'] == control_scene

    def delivery_evidence(manifest, package_path):
        return {
            'package': str(package_path),
            'manifest': str(package_path / 'manifest.json'),
            'profile': manifest['profile']['name'],
            'outputs': {
                role: {
                    'path': entry['path'],
                    'sha256': entry['sha256'],
                    'bytes': entry['bytes'],
                    'units': entry['units'],
                }
                for role, entry in manifest['outputs'].items()
            },
            'source_blend_sha256': manifest['binding']['freeze']['source_blend_sha256'],
            'input_sha256': manifest['binding']['freeze']['input_sha256'],
            'source_revision': manifest['freeze']['source']['selected_revision']['revision'],
            'source_sequence': manifest['freeze']['source']['selected_revision']['sequence'],
            'checks': manifest['checks']['gate']['counts'],
            'runtime_version': manifest['runtime_version'],
            'preservation': manifest['preservation'],
            'losses': manifest['losses'],
            'unmeasured': manifest['unmeasured'],
        }

    evidence = {
        'baku': doctor['version'],
        'object': {
            'part_id': PART,
            'root_id': ROOT_PART,
            'dimensions_m': source_scene['dimensions'],
            'triangles': source_scene['triangles'],
            'asymmetric_vertices': asymmetry,
            'material': MATERIAL,
            'texture': {
                'name': texture.name, 'sha256': texture_sha,
                'bytes': texture_bytes, 'size': TEXTURE_SIZE,
            },
            'history': {
                'main_revision': main_rev, 'main_sequence': main_sequence,
                'steel_head': steel_head,
                'kinds': [entry['operation']['kind'] for entry in ancestry],
            },
            'preview_paths': {
                key: str(root / 'deliveries' / 'default' / rel)
                for key, rel in (
                    ('glb', 'web/asset.glb'), ('stl', 'print/asset.stl'),
                )
            },
        },
        'material_comparison': {
            'left': MATERIAL,
            'right': ALT_MATERIAL,
            'left_pbr': {
                'metallic': source_material_info['pbr']['metallic']['value'],
                'roughness': source_material_info['pbr']['roughness']['value'],
            },
            'right_pbr': {
                'metallic': steel_info['pbr']['metallic']['value'],
                'roughness': steel_info['pbr']['roughness']['value'],
            },
            'settings': {
                'views': settings['views'], 'target': settings['target'],
                'mode': settings['mode'], 'ortho_scale': settings['ortho_scale'],
                'resolution': settings['resolution'], 'samples': settings['samples'],
                'engine': left_settings['engine'], 'cycles_device': left_settings['cycles_device'],
                'world': left_settings['world'], 'studio_lights': lights,
            },
            'diff': diff,
            'changes': comparison['changes']['counts'],
            'paths': {
                key: paths[key] for key in (
                    'left', 'right', 'overlay', 'difference', 'side_by_side',
                    'contact_sheet', 'manifest',
                )
            },
        },
        'delivery': {
            'default': delivery_evidence(dual_manifest, dual),
            'web': delivery_evidence(web_manifest, web),
            'print': delivery_evidence(print_manifest, print_package),
        },
        'independent_readback': {
            'glb': {
                'dimensions_m': dual_glb['dimensions'],
                'bounds_m': dual_glb['bounds'],
                'triangles': dual_glb['triangles'],
                'materials': dual_glb['materials'],
                'images': dual_glb['images'],
                'external_uris': dual_glb['external_uris'],
                'node_ids': dual_glb['node_ids'],
            },
            'stl': dual_stl,
            'fresh_import': {
                'dimensions_m': readback_scene['dimensions'],
                'triangles': readback_scene['triangles'],
                'material': readback_material['materials'][0]['name'],
                'image_packed': readback_images[0]['packed'],
                'image_size': readback_images[0]['size'],
            },
            'frozen_source': {
                'dimensions_m': frozen_scene['dimensions'],
                'triangles': frozen_scene['triangles'],
                'material': frozen_material['materials'][0]['name'],
                'image_path': frozen_images[0]['filepath_raw'],
                'image_resolved': frozen_images[0]['resolved_path'],
                'image_sha256': sha256(frozen_dependency),
            },
        },
        'failure_controls': {
            'overbudget': {
                'error_code': over_data['error_code'],
                'rule': budget_record['rule'],
                'measured': budget_record['measured'],
                'threshold': budget_record['threshold'],
                'target_created': overbudget.exists(),
                'diagnostics': over_data['diagnostics'],
                'manifest': over_data['manifest'],
            },
            'missing_image': {
                'error_code': missing_data['error_code'],
                'image': missing_error['details']['image'],
                'resolved': missing_error['details']['resolved'],
                'target_created': missing.exists(),
                'diagnostics': missing_data['diagnostics'],
                'manifest': missing_data['manifest'],
            },
            'existing_packages_unchanged': True,
            'source_and_history_unchanged': True,
        },
        'source_unchanged': True,
        'history_unchanged': True,
        'existing_files_unchanged': True,
    }
    (root / 'surfaces-evidence.json').write_text(json.dumps(evidence, indent=2) + '\n')
    return evidence


if __name__ == '__main__':
    keep = os.getenv('SURFACES_KEEP')
    if keep:
        candidate = Path(keep)
        if candidate.exists() or candidate.is_symlink():
            raise SystemExit(
                f'SURFACES_KEEP must be a new directory; refusing existing path: {candidate}')
        root = candidate.resolve()
        try:
            root.mkdir(parents=True, exist_ok=False)
        except FileExistsError:
            raise SystemExit(
                f'SURFACES_KEEP must be a new directory; refusing existing path: {root}')
        bk_home = root / 'bk-home'
        bk_home.mkdir()
        os.environ.update(BK_HOME=str(bk_home), BAKU_GPU='0')
        try:
            surfaces(root)
        finally:
            close_sessions()
        print(f'evidence: {root / "surfaces-evidence.json"}')
    else:
        with TemporaryDirectory(prefix='bk-') as home:
            root = Path(home)
            bk_home = root / 'bk-home'
            bk_home.mkdir()
            os.environ.update(BK_HOME=str(bk_home), BAKU_GPU='0')
            try:
                surfaces(root)
            finally:
                close_sessions()
