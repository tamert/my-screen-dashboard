"""Büyük saatin parlak rakamları: siyah fonlu "0123456789:" görselinden assets/rakam.jpg atlası (üst yarı renk, alt yarı alfa).

Kullanım: python3 tools/rakam.py <gorsel>   (Pillow + numpy). Basılan genişlikler src/main.rs `KADRANLAR`ın ilk satırına (`en`) yazılır.
Kenardaki fonla karışmış pikseller atılır, renk içeriden dışa taşınır: her zeminde kontursuz durur.
"""
import sys
import numpy as np
from PIL import Image, ImageFilter

BOY, KES, PAY = 400, 3, 4
g = Image.open(sys.argv[1]).convert("RGB")
dolu = np.asarray(g).max(2) > 110
sat = np.where(dolu.sum(1) > 5)[0]
o = (BOY - 2 * PAY) / (sat[-1] + 1 - sat[0])
g = g.crop((0, sat[0] - 12, g.width, sat[-1] + 13))
g = g.resize((round(g.width * o), round(g.height * o)), Image.LANCZOS)
ust = round(12 * o) - PAY
rgb = np.asarray(g).astype(float)[ust:ust + BOY]


def asin(m, n):
    for _ in range(n):
        m = m.filter(ImageFilter.MinFilter(3))
    return m


def yay(z):
    return sum(np.roll(np.roll(z, i, 0), j, 1) for i in (-1, 0, 1) for j in (-1, 0, 1))


ic = Image.fromarray(((rgb.max(2) > 110) * 255).astype("uint8"))
temiz = np.asarray(asin(ic, KES + 1)) > 0
renk, d = np.where(temiz[..., None], rgb, 0), temiz.astype(float)
for _ in range(16):  # kenarın 16 px dışına kadar: JPEG blokları kenara siyah taşımasın
    t, r = yay(d), yay(renk * d[..., None])
    yeni = (d == 0) & (t > 0)
    renk[yeni] = (r / np.maximum(t, 1)[..., None])[yeni]
    d[yeni] = 1
renk[d == 0] = (230, 25, 95)
# geniş bulanık + dik eşik: basamaklı maske düz eğriye oturur, kenar ~2 px yumuşak kalır
alfa = np.asarray(asin(ic, KES - 1).filter(ImageFilter.GaussianBlur(3.0))).astype(float)
alfa = ((alfa - 127.5) * 3.2 + 127.5).clip(0, 255).astype("uint8")
kol = np.where((alfa > 20).any(0))[0]
par = [(p[0] - 1, p[-1] + 2) for p in np.split(kol, np.where(np.diff(kol) > 3)[0] + 1)]
assert len(par) == 11, par
a = np.concatenate([alfa[:, p:q] for p, q in par], 1)
c = np.concatenate([renk[:, p:q] for p, q in par], 1).clip(0, 255).astype("uint8")
Image.fromarray(np.concatenate([c, np.repeat(a[..., None], 3, 2)], 0)).save("assets/rakam.jpg", quality=93, subsampling=0)
print("RAKAM_EN:", [int(q - p) for p, q in par])
