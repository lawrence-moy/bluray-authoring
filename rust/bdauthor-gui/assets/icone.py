"""Dessine l'icone de l'application : icone.png (fenetre) et icone.ico (programme Windows).

A relancer apres une retouche du dessin : python assets/icone.py   (demande Pillow, une dizaine de secondes)
"""
import io
import struct
from math import atan2, hypot, pi
from pathlib import Path

from PIL import Image

HERE = Path(__file__).parent
SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]
# reflets en eventail : direction (radians), demi-largeur, couleur, force
SHINE = [(-2.36, 0.42, (255, 255, 255), 0.62), (0.78, 0.42, (190, 150, 255), 0.55), (-1.55, 0.25, (120, 255, 240), 0.35), (1.6, 0.25, (120, 220, 255), 0.30)]


def mix(a, b, t):
    return tuple(p + (q - p) * t for p, q in zip(a, b))


def color(x, y, small):
    """Couleur au point (x, y), de -1 a 1 ; None hors du disque. `small` : dessin simplifie des petites tailles."""
    edge, hub = 0.97, (0.56 if small else 0.47)
    r = hypot(x, y)
    if r > edge:
        return None
    if r <= hub:
        # centre sombre et triangle de lecture
        h = hub * (0.66 if small else 0.60)
        left, right = -h * 0.72, h * 1.06
        return (255, 255, 255) if x >= left and abs(y) <= h * (right - x) / (right - left) else (12, 22, 52)
    # disque : degrade bleu, du clair en haut a gauche au fonce en bas a droite
    c = mix((70, 176, 255), (14, 58, 168), min(max((x + y) / 2.4 + 0.5, 0), 1))
    if small:
        return c
    a = atan2(y, x)
    for a0, width, tint, force in SHINE:
        d = abs((a - a0 + pi) % (2 * pi) - pi)
        if d < width:
            c = mix(c, tint, (1 - d / width) ** 1.5 * force)
    if abs(r - 0.62) < 0.006 or abs(r - 0.76) < 0.006:
        c = mix(c, (255, 255, 255), 0.28)
    if r > edge - 0.035:
        c = mix(c, (8, 34, 104), 0.75)
    if r <= hub + 0.05:
        c = mix(c, (225, 240, 255), 0.85)
    return c


def draw(size):
    """Icone de `size` pixels : moyenne de k x k points par pixel."""
    k = 4 if size >= 128 else 8
    n = size * k
    out = []
    for py in range(size):
        for px in range(size):
            pts = [color((px * k + i + 0.5) / n * 2 - 1, (py * k + j + 0.5) / n * 2 - 1, size <= 32) for j in range(k) for i in range(k)]
            seen = [p for p in pts if p]
            # moyenne des seuls points couverts : pas de lisere sombre autour du disque
            out.append(tuple(round(sum(c) / len(seen)) for c in zip(*seen)) + (round(255 * len(seen) / len(pts)),) if seen else (0, 0, 0, 0))
    im = Image.new("RGBA", (size, size))
    im.putdata(out)
    return im


def payload(im):
    """Image d'un .ico : PNG en 256 pixels, BMP 32 bits (lu partout) en dessous."""
    b = io.BytesIO()
    if im.width >= 256:
        im.save(b, "PNG", optimize=True)
        return b.getvalue()
    im.save(b, "ICO", sizes=[im.size], bitmap_format="bmp")
    d = b.getvalue()
    size, off = struct.unpack("<II", d[14:22])
    return d[off:off + size]


images = [draw(s) for s in SIZES]
images[-1].save(HERE / "icone.png", optimize=True)
data = [payload(i) for i in images]
out, pos = struct.pack("<HHH", 0, 1, len(data)), 6 + 16 * len(data)
for i, d in zip(images, data):
    out += struct.pack("<BBBBHHII", i.width % 256, i.height % 256, 0, 0, 1, 32, len(d), pos)
    pos += len(d)
(HERE / "icone.ico").write_bytes(out + b"".join(data))
