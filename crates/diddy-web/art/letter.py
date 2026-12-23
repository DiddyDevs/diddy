"""Inflates the letter of the logo into a mesh: letter.png (letter.html at 1024x1024) -> letter.npz.

Needs numpy, scipy, scikit-image and pillow. The thickness solves Poisson's equation on the
letter, which is the shape of a membrane under pressure."""

import numpy as np
from PIL import Image
from scipy import ndimage as nd
from scipy.sparse import coo_matrix
from scipy.sparse.linalg import spsolve
from skimage.measure import marching_cubes

N = 320  # cells per side
EDGE = 26.0  # half the width of a stroke in cells: how steep the surface is at the outline

picture = Image.open("letter.png").convert("L")
inside = np.asarray(picture.resize((N, N), Image.LANCZOS)) < 128
fine = np.asarray(picture) < 128
distance = nd.distance_transform_edt(fine) - nd.distance_transform_edt(~fine)
distance = nd.zoom(distance, N / fine.shape[0], order=1) * N / fine.shape[0]

count = inside.sum()
index = -np.ones(inside.shape, int)
index[inside] = np.arange(count)
y, x = np.nonzero(inside)
rows, columns, values = [np.arange(count)], [np.arange(count)], [4 * np.ones(count)]
for dy, dx in ((0, 1), (0, -1), (1, 0), (-1, 0)):
    neighbour = index[y + dy, x + dx]
    known = neighbour >= 0
    rows.append(index[y, x][known])
    columns.append(neighbour[known])
    values.append(-np.ones(known.sum()))
matrix = coo_matrix(
    (np.concatenate(values), (np.concatenate(rows), np.concatenate(columns))), shape=(count, count)
)
pressure = np.zeros(inside.shape)
pressure[inside] = spsolve(matrix.tocsr(), np.ones(count))

# The square of half the thickness; negative outside, so that the outline comes out smooth.
rim = 2 * EDGE * np.clip(distance, 0, 3) * (distance < 3)
square = np.where(distance > 0, np.maximum(2 * pressure, rim), 2 * EDGE * distance)
square = nd.gaussian_filter(square, 1.2)
z = np.arange(-56, 57)
volume = nd.gaussian_filter((square[None] * 1.25 - (z**2)[:, None, None]).astype(np.float32), 1.0)
vertices, faces, _, _ = marching_cubes(volume, 0.0)
scale = 800 / N / 320
points = np.stack([vertices[:, 2] - N / 2, vertices[:, 0] - 56, N / 2 - vertices[:, 1]], 1) * scale
np.savez("letter.npz", v=points.astype(np.float32), f=faces.astype(np.int32))
