"""Writes the HEIC test pictures of `heif.rs`. All of them are synthetic.

Run it outside the repository's tree of dependencies, in a throwaway venv:

    python3 -m venv /tmp/heif && /tmp/heif/bin/pip install pillow-heif==1.9.0 numpy
    /tmp/heif/bin/python -I generate.py

pillow-heif brings libheif and x265; their C API is called through ctypes
because pillow-heif itself cannot write grids of tiles, which is how iPhones
store photos.
"""

import ctypes as C
import glob
import struct
from pathlib import Path

import numpy as np
import pillow_heif

LIBS = Path(pillow_heif.__file__).parent.parent / "pillow_heif.libs"
for name in ("libde265*", "libx265*"):
    C.CDLL(glob.glob(str(LIBS / name))[0], mode=C.RTLD_GLOBAL)
HEIF = C.CDLL(glob.glob(str(LIBS / "libheif*"))[0])


class Error(C.Structure):
    _fields_ = [("code", C.c_int), ("subcode", C.c_int), ("message", C.c_char_p)]


class Nclx(C.Structure):
    _fields_ = [
        ("version", C.c_uint8),
        ("primaries", C.c_int),
        ("transfer", C.c_int),
        ("matrix", C.c_int),
        ("full_range", C.c_uint8),
        ("floats", C.c_float * 8),
    ]


class Options(C.Structure):
    # The leading fields of heif_encoding_options, up to version 5.
    _fields_ = [
        ("version", C.c_uint8),
        ("save_alpha", C.c_uint8),
        ("macos_workaround", C.c_uint8),
        ("two_colr", C.c_uint8),
        ("nclx", C.POINTER(Nclx)),
        ("macos_no_nclx", C.c_uint8),
        ("orientation", C.c_int),
    ]


def function(name, restype, *argtypes):
    f = getattr(HEIF, name)
    f.restype = restype
    f.argtypes = list(argtypes)
    return f


P = C.c_void_p
OUT = C.POINTER(C.c_void_p)
OPTIONS = C.POINTER(Options)
context_alloc = function("heif_context_alloc", P)
get_encoder = function("heif_context_get_encoder_for_format", Error, P, C.c_int, OUT)
set_quality = function("heif_encoder_set_lossy_quality", Error, P, C.c_int)
set_parameter = function("heif_encoder_set_parameter_string", Error, P, C.c_char_p, C.c_char_p)
image_create = function("heif_image_create", Error, C.c_int, C.c_int, C.c_int, C.c_int, OUT)
add_plane = function("heif_image_add_plane", Error, P, C.c_int, C.c_int, C.c_int, C.c_int)
get_plane = function(
    "heif_image_get_plane", C.POINTER(C.c_uint8), P, C.c_int, C.POINTER(C.c_int)
)
options_alloc = function("heif_encoding_options_alloc", OPTIONS)
nclx_alloc = function("heif_nclx_color_profile_alloc", C.POINTER(Nclx))
set_icc = function("heif_image_set_raw_color_profile", Error, P, C.c_char_p, C.c_char_p, C.c_size_t)
set_nclx = function("heif_image_set_nclx_color_profile", Error, P, C.POINTER(Nclx))
encode_image = function("heif_context_encode_image", Error, P, P, P, OPTIONS, OUT)
add_grid = function(
    "heif_context_add_grid_image",
    Error, P, C.c_uint32, C.c_uint32, C.c_uint32, C.c_uint32, OPTIONS, OUT,
)
add_tile = function("heif_context_add_image_tile", Error, P, P, C.c_uint32, C.c_uint32, P, P)
set_primary = function("heif_context_set_primary_image", Error, P, P)
add_exif = function("heif_context_add_exif_metadata", Error, P, P, C.c_char_p, C.c_int)
write = function("heif_context_write_to_file", Error, P, C.c_char_p)


def check(error):
    if error.code:
        raise RuntimeError(error.message.decode())


def make_image(pixels, depth, icc):
    """`pixels` is height x width x 3 or 4 and holds `depth` bit values."""
    height, width, channels = pixels.shape
    if depth == 8:
        chroma, dtype = (10 if channels == 3 else 11), np.uint8
    else:
        chroma, dtype = (14 if channels == 3 else 15), "<u2"
    image = P()
    check(image_create(width, height, 1, chroma, C.byref(image)))
    check(add_plane(image, 10, width, height, depth))
    stride = C.c_int()
    plane = get_plane(image, 10, C.byref(stride))
    rows = pixels.astype(dtype).tobytes()
    line = len(rows) // height
    base = C.addressof(plane.contents)
    for y in range(height):
        C.memmove(base + y * stride.value, rows[y * line : (y + 1) * line], line)
    if icc:
        check(set_icc(image, b"prof", icc, len(icc)))
    return image


def options(orientation, color):
    result = options_alloc()
    result.contents.orientation = orientation
    result.contents.macos_no_nclx = 0
    nclx = nclx_alloc()
    primaries, transfer, matrix, full = color
    nclx.contents.primaries = primaries
    nclx.contents.transfer = transfer
    nclx.contents.matrix = matrix
    nclx.contents.full_range = full
    result.contents.nclx = nclx
    return result


def save(
    name,
    pixels,
    *,
    depth=8,
    tile=None,
    orientation=1,
    color=(1, 13, 6, 1),
    icc=None,
    exif=None,
    other=None,
):
    """Writes `pixels`, as a grid of `tile` x `tile` pieces if given.

    `color` is (primaries, transfer, matrix, full range) for the nclx box.
    `other` is a second picture, stored first, so that the primary picture is
    not the first item of the file.
    """
    context = context_alloc()
    encoder = P()
    check(get_encoder(context, 1, C.byref(encoder)))  # HEVC
    check(set_quality(encoder, 90))
    check(set_parameter(encoder, b"chroma", b"420"))
    settings = options(orientation, color)
    height, width, channels = pixels.shape
    if other is not None:
        ignored = P()
        check(encode_image(context, make_image(other, depth, None), encoder, settings, C.byref(ignored)))
    handle = P()
    if tile is None:
        check(encode_image(context, make_image(pixels, depth, icc), encoder, settings, C.byref(handle)))
    else:
        columns = (width + tile - 1) // tile
        rows = (height + tile - 1) // tile
        check(add_grid(context, width, height, columns, rows, settings, C.byref(handle)))
        padded = np.pad(
            pixels,
            ((0, rows * tile - height), (0, columns * tile - width), (0, 0)),
            mode="edge",
        )
        # The tiles carry the colour box; only the grid is rotated.
        unturned = options(1, color)
        for y in range(rows):
            for x in range(columns):
                piece = padded[y * tile : (y + 1) * tile, x * tile : (x + 1) * tile]
                part = make_image(piece, depth, icc)
                check(set_nclx(part, unturned.contents.nclx))
                check(add_tile(context, handle, x, y, part, encoder))
    check(set_primary(context, handle))
    if exif:
        check(add_exif(context, handle, exif, len(exif)))
    check(write(context, str(Path(__file__).parent / name).encode()))


def quarters(width, height):
    """Red, green / blue, grey quarters and a black mark near the top left corner.

    The same picture as `quarters` in the tests of `heif.rs`.
    """
    pixels = np.empty((height, width, 3), np.uint8)
    h, w = height // 2, width // 2
    pixels[:h, :w] = (220, 30, 30)
    pixels[:h, w:] = (30, 180, 40)
    pixels[h:, :w] = (30, 60, 210)
    pixels[h:, w:] = (200, 200, 200)
    pixels[height // 16 : height // 4, width // 16 : width // 4] = (10, 10, 10)
    return pixels


def exif_orientation(value):
    return b"II*\0\x08\0\0\0" + struct.pack("<HHHIHHI", 1, 0x0112, 3, 1, value, 0, 0)


def display_p3_profile():
    """A minimal ICC v4 matrix profile for Display P3, written from the numbers
    of the colour space (ICC.1:2010), so that no vendor's profile is needed."""

    def fixed(value):
        return struct.pack(">i", round(value * 65536))

    def xyz(x, y, z):
        return b"XYZ \0\0\0\0" + fixed(x) + fixed(y) + fixed(z)

    def text(value):
        data = value.encode("utf-16-be")
        return b"mluc\0\0\0\0" + struct.pack(">II2s2sII", 1, 12, b"en", b"US", len(data), 28) + data

    # The sRGB transfer curve as a parametric curve of type 3.
    curve = b"para\0\0\0\0" + struct.pack(">HH", 3, 0)
    curve += b"".join(fixed(v) for v in (2.4, 1 / 1.055, 0.055 / 1.055, 1 / 12.92, 0.04045))
    # Primaries adapted to the D50 of the profile connection space.
    tags = [
        (b"desc", text("Display P3")),
        (b"cprt", text("No copyright, use freely")),
        (b"wtpt", xyz(0.9642, 1.0, 0.8249)),
        (b"rXYZ", xyz(0.51512, 0.24120, -0.00105)),
        (b"gXYZ", xyz(0.29198, 0.69225, 0.04189)),
        (b"bXYZ", xyz(0.15710, 0.06657, 0.78407)),
        (b"rTRC", curve),
        (b"gTRC", curve),
        (b"bTRC", curve),
    ]
    table, data = struct.pack(">I", len(tags)), b""
    start = 128 + 4 + 12 * len(tags)
    for name, value in tags:
        value += b"\0" * (-len(value) % 4)
        table += name + struct.pack(">II", start + len(data), len(value))
        data += value
    size = 128 + len(table) + len(data)
    header = struct.pack(">I4sI4s4s4s", size, b"\0" * 4, 0x04300000, b"mntr", b"RGB ", b"XYZ ")
    header += struct.pack(">6H", 2026, 1, 1, 0, 0, 0) + b"acsp"
    header += b"\0" * 28 + fixed(0.9642) + fixed(1.0) + fixed(0.8249)
    header += b"\0" * (128 - len(header))
    return header + table + data


# A second picture that is nothing like the primary one.
thumb = np.full((32, 32, 3), 128, np.uint8)
save("plain.heic", quarters(96, 64), other=thumb)
# 3 x 2 tiles of 64 pixels, cropped to 160 x 112, as a phone's photo is.
save("grid.heic", quarters(160, 112), tile=64)
# Stored lying, shown upright (irot), with the EXIF orientation an iPhone
# writes along: applying both would turn it twice.
save("rotated.heic", quarters(160, 112), tile=64, orientation=6, exif=exif_orientation(6))
# Transposed: irot and imir together.
save("mirrored.heic", quarters(96, 64), orientation=5)
ramp = np.tile(np.linspace(0, 255, 96).astype(np.uint8), (64, 1))
save("alpha.heic", np.dstack([quarters(96, 64), ramp]))
ten_bit = (quarters(96, 64).astype(np.uint32) * 1023 + 127) // 255
save("ten_bit.heic", ten_bit, depth=10)
save("limited_bt709.heic", quarters(96, 64), color=(1, 1, 1, 0))
# One colour, stated as Display P3 once by an ICC profile and once by nclx.
orange = np.full((64, 64, 3), (200, 100, 50), np.uint8)
save("p3_icc.heic", orange, tile=64, icc=display_p3_profile())
save("p3_nclx.heic", orange, color=(12, 13, 6, 1))
