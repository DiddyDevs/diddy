# Builds colr-v1.ttf: U+1F600 is a red square, without a v0 layer or an outline of its own.
# Needs fontTools: python3 colr-v1.py colr-v1.ttf
import sys
from fontTools.fontBuilder import FontBuilder
from fontTools.colorLib.builder import buildCOLR, buildCPAL
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib.tables import otTables as ot

order = [".notdef", "m", "emoji", "square"]
fb = FontBuilder(1000, isTTF=True)
fb.setupGlyphOrder(order)
fb.setupCharacterMap({ord("m"): "m", 0x1F600: "emoji"})
pen = TTGlyphPen(None)
pen.moveTo((100, 0)); pen.lineTo((100, 800)); pen.lineTo((900, 800)); pen.lineTo((900, 0)); pen.closePath()
glyphs = {name: TTGlyphPen(None).glyph() for name in order}
glyphs["square"] = pen.glyph()
fb.setupGlyf(glyphs)
fb.setupHorizontalMetrics({name: (1000, 0) for name in order})
fb.setupHorizontalHeader(ascent=800, descent=-200)
fb.setupNameTable({"familyName": "Diddy Colr Test", "styleName": "Regular", "psName": "DiddyColrTest-Regular"})
fb.setupOS2(sTypoAscender=800, sTypoDescender=-200, usWinAscent=800, usWinDescent=200)
fb.setupPost()
fb.font["CPAL"] = buildCPAL([[(1.0, 0.0, 0.0, 1.0)]])
fb.font["COLR"] = buildCOLR(
    {"emoji": {"Format": ot.PaintFormat.PaintGlyph, "Glyph": "square",
               "Paint": {"Format": ot.PaintFormat.PaintSolid, "PaletteIndex": 0, "Alpha": 1.0}}},
    version=1,
)
fb.font.recalcTimestamp = False
fb.font["head"].created = fb.font["head"].modified = 0
fb.save(sys.argv[1])
