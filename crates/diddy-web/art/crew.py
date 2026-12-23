"""The nine characters. `build(name, parent)` adds one, about one unit in radius."""

import sys, os

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from lib import *

BG = dict(
    juno="#ffd84d",
    mochi="#ff8fbd",
    luna="#bfa8ff",
    pixel="#7fe8c3",
    otis="#8cc4ff",
    biscuit="#ffb27d",
    ferris="#2a3558",
    wren="#d5f08a",
    kiki="#ff9d8f",
)


def eyes(p, y=-0.93, x=0.3, z=0.1, s=0.13, m=None, look=(0.0, 0.0)):
    ink = mat("#1d1424", 0.12)
    w = mat("#ffffff", 0.3)
    for i in (-1, 1):
        ball(ink, p, (i * x, y, z), (s, s * 0.55, s * 1.3))
        ball(w, p, (i * x - 0.035, y - s * 0.5, z + s * 0.55), s * 0.27)


def smile(p, y=-0.985, z=-0.16, w=0.12, m=None):
    tube([(-w, y + 0.03, z), (0, y, z - w * 0.62), (w, y + 0.03, z)], 0.026, m or mat("#1d1424", 0.3), p)


def cheeks(p, c, x=0.5, z=-0.1, y=-0.84):
    for i in (-1, 1):
        ball(mat(c, 0.5, 0.2), p, (i * x, y, z), (0.12, 0.04, 0.075), (0, 0, i * 30))


def build(n, g):
    if n == "juno":
        b = mat("#f0147e")
        ball(b, g, s=(1, 0.95, 0.94))
        eyes(g)
        smile(g)
        headphones(mat("#fff6ea", 0.3), mat("#241a2b", 0.45, 0.3), g, R=1.0, top=1.12, cz=0.02, cup=0.33)
    if n == "mochi":
        b = mat("#fff3e0", 0.4, 0.4)
        ball(b, g, s=(1.05, 0.95, 0.8))
        eyes(g, z=0.08)
        smile(g, y=-0.975, z=-0.12)
        cheeks(g, "#ff8fb0")
        rbox(mat("#2f7d54", 0.35), g, (0, 0, 0.74), (0.62, 0.5, 0.2), 0.09, (0, 6, 0))
        tube([(0, 0, 0.8), (0.03, 0, 1.0), (0.16, 0, 1.12)], 0.035, mat("#2f7d54"), g)
    if n == "luna":
        b = mat("#7a4dff")
        ball(b, g, (0, 0, -0.12), (0.95, 0.9, 0.88))
        eyes(g, y=-0.9, z=0)
        smile(g, y=-0.915, z=-0.24)
        for i in (-1, 1):
            ball(b, g, (i * 0.36, 0.05, 0.98), (0.2, 0.16, 0.52), (0, i * 12, 0))
            ball(mat("#ffb3d2", 0.4), g, (i * 0.375, -0.08, 1.0), (0.11, 0.07, 0.36), (0, i * 12, 0))
    if n == "pixel":
        b = mat("#0fae7a")
        rbox(b, g, dim=(1.75, 1.6, 1.65), r=0.42)
        eyes(g, y=-0.8, z=0.12, x=0.34)
        smile(g, y=-0.81)
        tube([(0, 0, 0.8), (0, 0, 1.15)], 0.05, mat("#1d1424"), g)
        ball(mat("#ffd84d"), g, (0, 0, 1.22), 0.16)
    if n == "otis":
        b = mat("#9a5a34", 0.35)
        ball(b, g, s=(1, 0.95, 0.93))
        eyes(g, z=0.2)
        for i in (-1, 1):
            ball(b, g, (i * 0.68, 0.05, 0.72), (0.31, 0.2, 0.31))
            ball(mat("#f0c79a", 0.4), g, (i * 0.68, -0.1, 0.72), (0.17, 0.1, 0.17))
        ball(mat("#f0c79a", 0.4), g, (0, -0.8, -0.16), (0.4, 0.28, 0.3))
        ball(mat("#1d1424"), g, (0, -1.06, -0.04), (0.13, 0.07, 0.09))
        smile(g, y=-1.08, z=-0.24, w=0.08)
    if n == "biscuit":
        b = mat("#e9a35b", 0.55, 0.1)
        cyl(b, g, (0, 0, 0), 1.02, 0.55, 0.2, (90, 0, 0))
        eyes(g, y=-0.28, z=0.12)
        smile(g, y=-0.3, z=-0.1)
        for x, z, r in (
            (-0.62, 0.5, 0.11),
            (0.55, 0.6, 0.13),
            (0.72, -0.28, 0.12),
            (-0.5, -0.55, 0.14),
            (0.2, -0.7, 0.1),
            (0, 0.72, 0.09),
        ):
            ball(mat("#54301f", 0.3), g, (x, -0.26, z), (r, 0.08, r))
    if n == "ferris":
        b = mat("#ff5a2a")
        ball(b, g, (0, 0, -0.2), (1.02, 0.8, 0.66))
        smile(g, y=-0.8, z=-0.24)
        for i in (-1, 1):
            tube([(i * 0.3, -0.2, 0.3), (i * 0.33, -0.25, 0.62)], 0.07, b, g)
            ball(mat("#ffffff", 0.2), g, (i * 0.33, -0.28, 0.74), 0.21)
            ball(mat("#1d1424", 0.1), g, (i * 0.32, -0.45, 0.75), (0.11, 0.07, 0.13))
            tube([(i * 0.85, 0, 0), (i * 1.12, -0.05, 0.2), (i * 1.08, -0.1, 0.42)], 0.09, b, g)
            ball(b, g, (i * 1.0, -0.12, 0.66), (0.17, 0.15, 0.27), (0, i * -28, 0))
            ball(b, g, (i * 1.22, -0.12, 0.62), (0.11, 0.12, 0.22), (0, i * 18, 0))
    if n == "wren":
        b = mat("#2257ff")
        ball(b, g, s=(0.95, 0.95, 0.97))
        ball(mat("#dbe6ff", 0.4), g, (0, -0.42, -0.42), (0.64, 0.55, 0.5))
        eyes(g, z=0.22, y=-0.88)
        bpy.ops.mesh.primitive_cone_add(vertices=64, radius1=0.19, depth=0.42)
        put(C.object, mat("#ffab1f"), g, (0, -1.08, 0.0), (90, 0, 0), (1.15, 0.75, 1))
        for i in (-1, 0, 1):
            tube([(i * 0.05, 0.05, 0.92), (i * 0.18, 0.08, 1.24 - 0.05 * abs(i))], 0.06, b, g, radii=[1, 0.7])
        for i in (-1, 1):
            ball(b, g, (i * 0.93, 0.05, -0.15), (0.16, 0.4, 0.46), (0, i * -14, 0))
    if n == "kiki":
        b = mat("#ff4a3d")
        pts = []
        for k in range(5):
            t = math.radians(90 + 72 * k)
            ball(
                b, g, (0.62 * math.cos(t), 0, 0.62 * math.sin(t)), (0.6, 0.34, 0.36), (0, -math.degrees(t), 0)
            )
        ball(b, g, s=(0.72, 0.46, 0.7))
        eyes(g, y=-0.42, z=0.1, x=0.24, s=0.12)
        smile(g, y=-0.455, z=-0.1)
        cheeks(g, "#ffc0b8", x=0.42, z=-0.06, y=-0.36)
