"""The crew together: blender -b -P group.py -- row (the end of the page) or night (the photo in the chat)."""

import sys, os

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from crew import *
import random

a = sys.argv[sys.argv.index("--") + 1 :]
night = a[0] == "night"
# name, x, y, scale, bottom of the body below its centre, turn
L = [
    ("wren", -5.45, 0.3, 0.92, 0.97, 14),
    ("biscuit", -3.7, -0.2, 0.8, 1.0, 10),
    ("luna", -2.3, 0.5, 0.95, 1.0, 8),
    ("otis", -0.55, -0.3, 1.0, 0.93, 4),
    ("juno", 1.35, 0.25, 1.08, 0.94, -6),
    ("pixel", 3.05, -0.2, 0.85, 0.82, -12),
    ("mochi", 4.65, 0.35, 0.95, 0.8, -14),
    ("ferris", 6.3, -0.35, 0.8, 0.86, -16),
    ("kiki", 8.0, 0.2, 0.95, 1.0, -18),
]
if night:
    L = [
        ("otis", -2.9, 0.3, 0.95, 0.93, 16),
        ("luna", -1.25, -0.1, 0.85, 1.0, 10),
        ("juno", 0.5, 0.35, 1.0, 0.94, -2),
        ("mochi", 2.2, -0.15, 0.8, 0.8, -10),
        ("wren", 3.75, 0.2, 0.85, 0.97, -16),
    ]
reset((1600, 900) if night else (2400, 520), 40 if night else 48)
for n, x, y, s, b, t in L:
    build(n, empty((x, y, b * s), (0, 0, t), s))
if not night:
    studio("#ffffff")
    light((-6, -6, 6), (-3, 0, 0), 3, 600)
    light((8, -6, 6), (5, 0, 0), 3, 600)
    camera((1.25, -16, 2.2), (1.25, 0, 1.28), 85, ortho=15.9)
else:
    C.scene.render.film_transparent = False
    C.scene.world.node_tree.nodes["Background"].inputs[0].default_value = lin("#1a0f3a")
    C.scene.world.node_tree.nodes["Background"].inputs[1].default_value = 0.8
    rbox(mat("#3b2166", 0.6, 0.1), None, (0, 0, -1), (40, 7, 2), 0.12)

    def glow(h, p):
        m = D.materials.new("g")
        m.use_nodes = True
        q = m.node_tree.nodes["Principled BSDF"].inputs
        q["Base Color"].default_value = (0, 0, 0, 1)
        q["Emission Color"].default_value = lin(h)
        q["Emission Strength"].default_value = p
        return m

    ball(glow("#ffe7a6", 1.0), None, (4.6, 9, 5.2), 1.05)
    st = glow("#ffffff", 1.2)
    random.seed(5)
    for i in range(60):
        ball(st, None, (random.uniform(-9, 9), 10, random.uniform(1.2, 8.5)), random.uniform(0.015, 0.045))
    for x, z, l in ((-4.6, 5.6, 1.7), (-1.4, 6.3, 1.2), (0.9, 4.9, 0.9), (-6.4, 4.2, 1.0)):
        tube([(x, 9.5, z), (x + l * 0.9, 9.5, z + l * 0.5)], 0.05, glow("#ffd0e6", 1.4), radii=[1, 0.05])
    light((-4, -5, 5), (0, 0, 0.8), 3, 520, "#ffc4dd")
    light((5, 3, 5), (1, 0, 0.8), 2, 500, "#9d8bff")
    light((5, -6, 2), (0, 0, 0.8), 3, 120, "#8fb4ff")
    camera((0, -15, 2.0), (0.45, 0, 2.05), 62)
render(f"{HERE}/group-{a[0]}.png")
