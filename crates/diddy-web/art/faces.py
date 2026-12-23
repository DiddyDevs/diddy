"""Transparent portraits: blender -b -P faces.py -- juno,mochi"""

import sys, os

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from crew import *

a = sys.argv[sys.argv.index("--") + 1 :]
for n in a[0].split(","):
    reset((480, 480), 40)
    studio("#ffffff")
    camera((0, -9, 0.55), (0, 0, 0.12), 85, ortho=2.95)
    build(n, empty((0, 0, -0.12), (4, 0, -13)))
    render(f"{HERE}/av-{n}.png")
