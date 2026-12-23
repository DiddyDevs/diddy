"""The bpy helpers of the scenes: materials, studio light and the parts everything is built from."""

import bpy, math, sys, os, numpy as np
from mathutils import Vector, Matrix, Euler

HERE = os.path.dirname(os.path.abspath(__file__))
C = bpy.context
D = bpy.data


def lin(h):
    h = h.lstrip("#")
    v = [int(h[i : i + 2], 16) / 255 for i in (0, 2, 4)]
    return tuple(c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4 for c in v) + (1,)


def reset(res=(1000, 1000), samples=96):
    bpy.ops.wm.read_factory_settings(use_empty=True)
    s = bpy.context.scene
    s.render.engine = "CYCLES"
    p = bpy.context.preferences.addons["cycles"].preferences
    p.compute_device_type = "CUDA"
    p.get_devices()
    for d in p.devices:
        d.use = d.type == "CUDA"
    s.cycles.device = "GPU"
    s.cycles.samples = samples
    s.cycles.use_denoising = True
    s.cycles.use_adaptive_sampling = True
    s.cycles.adaptive_threshold = 0.02
    s.cycles.max_bounces = 8
    s.render.film_transparent = True
    s.render.resolution_x, s.render.resolution_y = res
    s.render.image_settings.color_mode = "RGBA"
    s.view_settings.view_transform = "Khronos PBR Neutral"
    w = D.worlds.new("w")
    s.world = w
    w.use_nodes = True
    w.node_tree.nodes["Background"].inputs[0].default_value = (1, 0.97, 0.98, 1)
    w.node_tree.nodes["Background"].inputs[1].default_value = 0.55


def light(loc, to, size, power, col="#ffffff", sy=None):
    l = D.lights.new("l", "AREA")
    l.energy = power
    l.color = lin(col)[:3]
    l.size = size
    if sy:
        l.shape = "RECTANGLE"
        l.size_y = sy
    o = D.objects.new("l", l)
    C.collection.objects.link(o)
    o.location = loc
    o.rotation_euler = (Vector(to) - Vector(loc)).to_track_quat("-Z", "Y").to_euler()
    return o


def studio(rim="#ffd0e4"):
    light((-3.2, -4, 4.2), (0, 0, 0), 2.2, 330)
    light((4, -2.5, 1.2), (0, 0, 0), 0.9, 120, sy=3.5)
    light((1.5, 3.5, 3.5), (0, 0, 0.3), 2.5, 260, rim)
    light((-4, 1.5, 0.5), (0, 0, 0), 1, 90, rim, 3)


def camera(loc, to, lens=85, ortho=None):
    c = D.cameras.new("c")
    c.lens = lens
    if ortho:
        c.type = "ORTHO"
        c.ortho_scale = ortho
    o = D.objects.new("c", c)
    C.collection.objects.link(o)
    o.location = loc
    o.rotation_euler = (Vector(to) - Vector(loc)).to_track_quat("-Z", "Y").to_euler()
    C.scene.camera = o


MATS = {}


def mat(h, rough=0.22, coat=1.0, metal=0, sss=0.0):
    m = D.materials.new(h)
    m.use_nodes = True
    b = m.node_tree.nodes["Principled BSDF"].inputs
    b["Base Color"].default_value = lin(h)
    b["Roughness"].default_value = rough
    b["Coat Weight"].default_value = coat
    b["Coat Roughness"].default_value = 0.04
    b["Metallic"].default_value = metal
    if sss:
        b["Subsurface Weight"].default_value = sss
        b["Subsurface Radius"].default_value = (0.3, 0.12, 0.12)
        b["Subsurface Scale"].default_value = 0.25
    return m


def put(o, m, parent=None, loc=None, rot=None, scale=None, smooth=True):
    if m:
        o.data.materials.clear()
        o.data.materials.append(m)
    if smooth and o.type == "MESH":
        for p in o.data.polygons:
            p.use_smooth = True
    if loc is not None:
        o.location = loc
    if rot is not None:
        o.rotation_euler = [math.radians(a) for a in rot]
    if scale is not None:
        o.scale = scale if hasattr(scale, "__len__") else (scale,) * 3
    if parent:
        o.parent = parent
    return o


def empty(loc=(0, 0, 0), rot=(0, 0, 0), scale=1, parent=None):
    o = D.objects.new("e", None)
    C.collection.objects.link(o)
    o.location = loc
    o.rotation_euler = [math.radians(a) for a in rot]
    o.scale = (scale,) * 3
    o.parent = parent
    return o


def ball(m, p=None, loc=(0, 0, 0), s=1, rot=(0, 0, 0)):
    bpy.ops.mesh.primitive_uv_sphere_add(segments=64, ring_count=32)
    return put(C.object, m, p, loc, rot, s)


def rbox(m, p=None, loc=(0, 0, 0), dim=(1, 1, 1), r=0.2, rot=(0, 0, 0), seg=10):
    bpy.ops.mesh.primitive_cube_add(size=1)
    o = C.object
    o.scale = dim
    bpy.ops.object.transform_apply(location=False, rotation=False)
    b = o.modifiers.new("b", "BEVEL")
    b.width = r
    b.segments = seg
    b.limit_method = "NONE"
    return put(o, m, p, loc, rot)


def cyl(m, p=None, loc=(0, 0, 0), r=1, h=1, bev=0.05, rot=(0, 0, 0)):
    bpy.ops.mesh.primitive_cylinder_add(vertices=96, radius=r, depth=h)
    o = C.object
    b = o.modifiers.new("b", "BEVEL")
    b.width = bev
    b.segments = 6
    b.limit_method = "ANGLE"
    b.angle_limit = 0.6
    return put(o, m, p, loc, rot)


def torus(m, p=None, loc=(0, 0, 0), R=1, r=0.2, rot=(0, 0, 0), s=1):
    bpy.ops.mesh.primitive_torus_add(major_radius=R, minor_radius=r, major_segments=96, minor_segments=32)
    return put(C.object, m, p, loc, rot, s)


def tube(pts, r, m, p=None, cyc=False, radii=None, loc=(0, 0, 0), rot=(0, 0, 0)):
    c = D.curves.new("t", "CURVE")
    c.dimensions = "3D"
    c.bevel_depth = r
    c.bevel_resolution = 10
    c.resolution_u = 24
    c.use_fill_caps = True
    s = c.splines.new("BEZIER")
    s.bezier_points.add(len(pts) - 1)
    s.use_cyclic_u = cyc
    for i, (b, q) in enumerate(zip(s.bezier_points, pts)):
        b.co = q
        b.handle_left_type = b.handle_right_type = "AUTO"
        b.radius = radii[i] if radii else 1
    o = D.objects.new("t", c)
    C.collection.objects.link(o)
    c.materials.append(m)
    o.location = loc
    o.rotation_euler = [math.radians(a) for a in rot]
    o.parent = p
    for q in (pts[0], pts[-1]):
        if not cyc:
            ball(m, o, q, r * (radii[0 if q == pts[0] else -1] if radii else 1))
    return o


def letter(m, p=None, **k):
    z = np.load(HERE + "/letter.npz")
    me = D.meshes.new("d")
    me.from_pydata(z["v"].tolist(), [], z["f"].tolist())
    me.update()
    o = D.objects.new("d", me)
    C.collection.objects.link(o)
    s = o.modifiers.new("s", "SMOOTH")
    s.factor = 0.5
    s.iterations = 12
    return put(o, m, p, **k)


def flat(points, m, p=None, depth=0.12, bev=0.08, loc=(0, 0, 0), rot=(90, 0, 0), scale=1, cyc=True, holes=()):
    c = D.curves.new("f", "CURVE")
    c.dimensions = "2D"
    c.fill_mode = "BOTH"
    c.extrude = depth
    c.bevel_depth = bev
    c.bevel_resolution = 8
    c.resolution_u = 24
    s = c.splines.new("BEZIER")
    s.bezier_points.add(len(points) - 1)
    s.use_cyclic_u = True
    for b, (co, l, r) in zip(s.bezier_points, points):
        b.co = (*co, 0)
        b.handle_left = (*l, 0)
        b.handle_right = (*r, 0)
    o = D.objects.new("f", c)
    C.collection.objects.link(o)
    c.materials.append(m)
    o.parent = p
    o.location = loc
    o.rotation_euler = [math.radians(a) for a in rot]
    o.scale = (scale,) * 3
    return o


def heart(m, p=None, **k):
    P = [
        ((0, -0.9), (0.25, -0.62), (-0.25, -0.62)),
        ((-0.95, 0.25), (-0.95, -0.2), (-0.95, 0.72)),
        ((0, 0.5), (-0.2, 0.86), (0.2, 0.86)),
        ((0.95, 0.25), (0.95, 0.72), (0.95, -0.2)),
    ]
    return flat(P, m, p, depth=0.12, bev=0.17, **k)


def headphones(shell, pad, p=None, R=0.85, top=1.28, cz=0.05, cup=0.3):
    e = empty(parent=p)
    n = 14
    pts = (
        [(-R, 0, cz)]
        + [
            (-R * math.cos(math.pi * i / n), 0, top - R * 0.92 + R * 0.92 * math.sin(math.pi * i / n))
            for i in range(0, n + 1)
        ]
        + [(R, 0, cz)]
    )
    tube(pts, 0.052, shell, e)
    q = [(x * 0.985, 0, z - 0.075) for x, y, z in pts[4:-4]]
    tube(q, 0.062, pad, e)
    for s in (-1, 1):
        g = empty((s * R, 0, cz), (0, 0, 0), 1, e)
        cyl(shell, g, (s * 0.09, 0, 0), cup, 0.17, 0.07, (0, 90, 0))
        cyl(pad, g, (s * 0.185, 0, 0), cup * 0.62, 0.03, 0.012, (0, 90, 0))
        torus(pad, g, (s * -0.045, 0, 0), cup * 0.74, 0.095, (0, 90, 0))
    return e


def render(path):
    C.scene.render.filepath = path
    bpy.ops.render.render(write_still=True)
