"""The balloon letter in the colour of a theme: blender -b -P hero.py -- diddy,butter 1200 64"""

import sys, os

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from lib import *

T = {
    "diddy": ("#f0147e", "#ff9cc6", "#ffd84d"),
    "butter": ("#ffab00", "#ffd35c", "#ff5c9e"),
    "easter": ("#7440ff", "#b79dff", "#ffd84d"),
    "newyear": ("#1f55ff", "#8db2ff", "#ffd23f"),
    "green": ("#0fae5c", "#7df0b2", "#ffe27a"),
    "daaark": ("#08080c", "#346bf1", "#346bf1"),
}
a = sys.argv[sys.argv.index("--") + 1 :]
res = int(a[1])
for t in a[0].split(","):
    col, soft, acc = T[t]
    reset((res, res), int(a[2]))
    studio(soft)
    d = mat(col, 0.18)
    if t == "daaark":
        # Black on black: the edges have to draw the letter.
        d = mat(col, 0.12)
        C.scene.world.node_tree.nodes["Background"].inputs[1].default_value = 0.12
        light((-2.6, 1.6, 2.2), (0, 0, 1), 1.6, 700, soft, 3)
        light((3.4, 1.8, 1.6), (0, 0, 1), 1.6, 700, soft, 3)
        light((0, 2.5, 4.5), (0, 0, 1.2), 2.5, 500, soft)
    cream = mat("#fff6ea", 0.3)
    ink = mat("#241a2b", 0.45, 0.3)
    ac = mat(acc, 0.2)
    red = mat("#f0147e" if t != "diddy" else "#7440ff", 0.25)
    g = empty((0.12, 0, 0), (0, 0, -24))
    letter(d, g, loc=(0, 0, 0.966))
    headphones(cream, ink, g, cz=0.05).location = (0, 0, 0.966)
    camera((0, -9, 2.1), (0, 0, 1.08), 85, ortho=3.15)
    # die
    e = empty((-1.02, -0.35, 0.2), (0, 0, 32))
    rbox(cream, e, dim=(0.4, 0.4, 0.4), r=0.075)
    for f, dots in (
        ((0, -1), [(-0.1, -0.1), (0.1, 0.1), (0, 0), (-0.1, 0.1), (0.1, -0.1)]),
        ((-1, 0), [(-0.09, -0.09), (0.09, 0.09)]),
    ):
        for u, v in dots:
            ball(
                ink,
                e,
                (u, -0.198, v) if f == (0, -1) else (-0.198, u, v),
                (0.034, 0.012, 0.034) if f == (0, -1) else (0.012, 0.034, 0.034),
            )
    for u, v in ((-0.09, -0.09), (0.09, 0.09), (0, 0)):
        ball(ink, e, (u, v, 0.198), (0.034, 0.034, 0.012))
    # chips
    for i, (m, dx) in enumerate(((ac, 0), (cream, 0.03), (ac, -0.02))):
        c = empty((1.13 + dx, -0.45, 0.045 + i * 0.092), (0, 0, 20 * i))
        cyl(m, c, (0, 0, 0), 0.27, 0.086, 0.018)
        torus(cream if m is ac else ac, c, (0, 0, 0.043), 0.17, 0.012)
        for k in range(6):
            rbox(
                cream if m is ac else ac,
                c,
                (0.262 * math.cos(k * math.pi / 3), 0.262 * math.sin(k * math.pi / 3), 0),
                (0.03, 0.09, 0.07),
                0.01,
                (0, 0, 60 * k),
                3,
            )
    # bubble
    b = empty((-1.02, 0.1, 1.82), (4, 8, 14))
    rbox(ac, b, dim=(0.78, 0.3, 0.56), r=0.149)
    tube([(-0.18, 0, -0.2), (-0.24, 0, -0.32), (-0.34, 0, -0.42)], 0.1, ac, b, radii=[1, 0.7, 0.2])
    for i in (-1, 0, 1):
        ball(ink, b, (i * 0.19, -0.15, 0), (0.06, 0.03, 0.06))
    heart(red, None, loc=(1.12, 0.0, 2.25), rot=(86, -14, -16), scale=0.2)
    render(f"{HERE}/hero-{t}.png")
