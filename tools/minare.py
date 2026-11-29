"""Minare kandil görselini (siyah zemin) gerçekçi temadaki minareye oturtur: assets/minare_isik.jpg.

Kullanım: python tools/minare.py <kaynak.jpg>
Çıktı kaynak foto (2752x1536) koordinatında, OLC kat çözünürlükte: sol üst (X0, Y0). Siyah = ışık yok (pano screen ile karıştırır).
Yatayda tek ölçek, dikeyde katlar farklı oranlı olduğu için çapalarla parça parça eşlenir.
"""
import sys
import numpy as np
from PIL import Image

# (foto y, görsel y): külah üstü, külah altı halka, 1. şerefe korkuluk / balkon altı / kornişin dibi, 2. şerefe aynı, gövde dibi (çatı)
CAPA = [(470, 115), (505, 192), (574, 345), (602, 382), (625, 440), (692, 603), (717, 655), (752, 725), (892, 1024)]
FOTO_MERKEZ, GORSEL_MERKEZ, X_OLCEK = 922.0, 411.0, 2.24  # foto px başına görsel px
X0, X1 = 847, 997  # foto x aralığı (hâle payıyla)
OLC = 2
ESIK = 28  # gövdenin koyu turkuazı ve gürültü atılır, yalnız LED ve parıltı kalır

src = np.asarray(Image.open(sys.argv[1]).convert("RGB")).astype(np.float32)
fy, gy = zip(*CAPA)
Y0, Y1 = fy[0], fy[-1]
W, H = (X1 - X0) * OLC, (Y1 - Y0) * OLC
ys = np.interp(Y0 + (np.arange(H) + 0.5) / OLC, fy, gy)
xs = GORSEL_MERKEZ + (X0 + (np.arange(W) + 0.5) / OLC - FOTO_MERKEZ) * X_OLCEK
# çift doğrusal örnek
gx, gyy = np.meshgrid(xs, ys)
x0 = np.clip(np.floor(gx).astype(int), 0, src.shape[1] - 2)
y0 = np.clip(np.floor(gyy).astype(int), 0, src.shape[0] - 2)
ax, ay = (gx - x0)[..., None], (gyy - y0)[..., None]
o = (src[y0, x0] * (1 - ax) * (1 - ay) + src[y0, x0 + 1] * ax * (1 - ay) + src[y0 + 1, x0] * (1 - ax) * ay + src[y0 + 1, x0 + 1] * ax * ay)
# küçültmede noktalar kaybolmasın: görselde ~2.2 px bir foto px'e iner, OLC=2 ile ~1.1; yine de hafif bulanıklık yerine en parlak komşu
o = np.clip((o - ESIK) * 255.0 / (255.0 - ESIK), 0, 255)
# kenarlarda yumuşak sönüm (kesik kutu görünmesin)
fx = np.minimum(np.arange(W), W - 1 - np.arange(W)) / (6.0 * OLC)
fyy = np.minimum(np.arange(H), H - 1 - np.arange(H)) / (6.0 * OLC)
o *= np.clip(np.minimum.outer(fyy, fx), 0, 1)[..., None]
Image.fromarray(o.astype(np.uint8)).save("assets/minare_isik.jpg", quality=92)
print(f"assets/minare_isik.jpg {W}x{H}, X0={X0} Y0={Y0} OLC={OLC}")
