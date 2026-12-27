"""K tuşuyla gezilen saat kadranları: siyah fonlu iki görselden (siber, nixie, kristal, neon ve holo, led satırları) assets/kadran_*.jpg.

Kullanım: python3 tools/kadran.py <dortlu_gorsel> <ikili_gorsel>   (Pillow + numpy). Basılan sayılar src/main.rs `KADRANLAR`a yazılır.
Atlas rakam.jpg düzeninde ("0123456789:" yan yana, üst yarı renk, alt yarı alfa), ama hücreler eşit genişlikte ve
çevresinde ışıma payı var. Rakam sütunları ilk görselde eşit aralıklı, ikincide her rakam kendi sınırlarından ortalanır.
"""
import sys
import numpy as np
from PIL import Image, ImageFilter

BOY = 400
SUTUN = [164 + 246.7 * i for i in range(10)] + [2588]  # hücre ortaları, 2720 px genişlikte
# ikinci görselde rakamların sol ve sağ sınırları
HOLO = [(82, 309), (341, 475), (536, 737), (782, 984), (1032, 1246), (1298, 1498), (1542, 1751), (1795, 1992), (2033, 2246), (2283, 2505), (2549, 2638)]
LED = [(91, 294), (340, 460), (534, 734), (786, 987), (1038, 1238), (1295, 1497), (1545, 1748), (1795, 1996), (2044, 2245), (2296, 2498), (2568, 2627)]
# ad: (gövde üstü, gövde altı, dikey pay, yarım hücre)
SATIR = {"siber": (114, 332, 36, 118), "nixie": (472, 742, 18, 84), "kristal": (876, 1096, 36, 118), "neon": (1262, 1473, 36, 118),
         "holo": (295, 586, 36, 144), "led": (1027, 1311, 36, 132)}
G = [Image.open(p).convert("RGB") for p in sys.argv[1:3]]
assert [g.width for g in G] == [2720, 2720]


def bulan(m, r):
    return np.asarray(Image.fromarray(m.clip(0, 255).astype("uint8")).filter(ImageFilter.GaussianBlur(r))).astype(float)


def rampa(n, pay):  # hücre kenarına doğru sönme: ışıma düz çizgiyle kesilmesin
    d = np.minimum(np.arange(n), np.arange(n)[::-1]) / pay
    d = d.clip(0, 1)
    return d * d * (3 - 2 * d)


def ayir(g, sinir):  # her rakam tek başına: komşuya giden boşluğun yarısında ışıma söner
    x, a = np.arange(g.width), np.asarray(g).astype(float)
    for i, (p, q) in enumerate(sinir):
        sol = min(30, (p - sinir[i - 1][1]) / 2) if i else 30
        sag = min(30, (sinir[i + 1][0] - q) / 2) if i < 10 else 30
        w = np.minimum(1 - (p - x) / sol, 1 - (x - q) / sag).clip(0, 1)
        yield (p + q) / 2, Image.fromarray((a * w[None, :, None]).astype("uint8"))


for ad, (y0, y1, pay, yarim) in SATIR.items():
    sutun = list(ayir(G[1], {"holo": HOLO, "led": LED}[ad])) if ad in ("holo", "led") else [(x, G[0]) for x in SUTUN]
    h = y1 - y0 + 2 * pay
    en = round(2 * yarim * BOY / h)
    hucre = [np.asarray(g.crop((round(x) - yarim, y0 - pay, round(x) + yarim, y1 + pay)).resize((en, BOY), Image.LANCZOS)).astype(float) for x, g in sutun]
    if ad == "nixie":  # tüpün dolu silueti: 11 tüpün ortancasında satırın ilk ve son parlak pikselinin arası
        orta = bulan(np.median([c[..., 2] for c in hucre], 0), 1.5)  # mavi kanal: kırmızı ışıma siluete girmesin
        dolu = np.zeros((BOY, en))
        for y in range(BOY):
            k = np.where(orta[y] > 26)[0]
            if len(k) > 8:
                dolu[y, k[0]:k[-1] + 1] = 255
        # siyah taban eşiğin altında kalıyor: altı hafif yuvarlak bir silindir olarak çizilir
        xs = (np.arange(en) - 112) / 92
        alt = 350 + 16 * np.sqrt((1 - xs ** 2).clip(0))
        dolu[322:] = np.where((np.abs(xs) <= 1) & (np.arange(322, BOY)[:, None] <= alt), 255, 0)
    renk, alfa = [], []
    for c in hucre:
        m = c.max(2)
        isik = (np.maximum(c[..., 0] - c[..., 1], (m - 110) * 255 / 145) - 14) * 1.35  # gri kablolar elenir, pembe ışıma kalır
        if ad == "nixie":
            a = ((bulan(dolu, 2) - 127) * 2 + 127).clip(0, 255)
            r = c
        else:
            a = isik.clip(0, 255)
            if ad == "kristal":  # koyu yüzeyler de dolu: siluetin küçük delikleri kapatılır (mavi kanal: sarı parıltı girmesin)
                s = Image.fromarray(((c[..., 2] > 95) * 255).astype("uint8")).filter(ImageFilter.MaxFilter(9)).filter(ImageFilter.MinFilter(9))
                ic = s.filter(ImageFilter.MaxFilter(21)).filter(ImageFilter.MinFilter(21))  # koyu yüzey delikleri: çevresi dolu ve fon kadar siyah değil
                s = np.where((np.asarray(ic) > 0) & (m > 60), 255, np.asarray(s))
                s = np.asarray(Image.fromarray(s.astype("uint8")).filter(ImageFilter.MedianFilter(7)))
                s = ((bulan(s, 1.5) - 127) * 2 + 127).clip(0, 255)
                a = np.maximum(a * 0.6, s)
            r = c * 255 / np.maximum(a, m)[..., None].clip(24)  # fonun siyahı renkten çıkar
            if ad == "kristal":
                r = np.where((s > 200)[..., None], c, r)
            a = a * rampa(BOY, pay * BOY / h * 0.8)[:, None] * rampa(en, 30)[None]
        renk.append(r.clip(0, 255))
        alfa.append(a)
    c, a = np.concatenate(renk, 1), np.concatenate(alfa, 1)
    out = np.concatenate([c, np.repeat(a[..., None], 3, 2)], 0).round().astype("uint8")
    Image.fromarray(out).save(f"assets/kadran_{ad}.jpg", quality=90, subsampling=0)
    print(ad, "en", en, "pay", round(pay * BOY / h))
