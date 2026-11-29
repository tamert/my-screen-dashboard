"""Gerçekçi tema canlı nesne ve gök assetleri. Ölçümler: Dayı (KAYNAK 2752x1536 koordinatı).

kullanım: arsiv/venv/bin/python tools/canli.py [nesneli.jpg] [önizleme klasörü]
nesneli.jpg: gercek_gunduz.jpg ile piksel hizalı, nesneli (kayık, araba, çift...) gündüz fotoğrafı.
Yazar: assets/canli_gunduz.jpg, canli_gece.jpg (atlas: üst yarı renk, alt yarı alfa), on_maske.bin,
gok_sentez.bin, gok_taban.bin, bulut_gunduz.jpg, bulut_gece.jpg. Rust tablosunu (CANLI_SPRITE) ekrana basar.
"""
import os, struct, sys
import numpy as np
from PIL import Image, ImageDraw, ImageFilter

W, H = 2752, 1536
A = os.path.join(os.path.dirname(__file__), '..', 'assets')
NESNE = sys.argv[1] if len(sys.argv) > 1 else os.path.expanduser('~/Downloads/Gemini_Generated_Image_aqjuj5aqjuj5aqju.jpg')
ON = sys.argv[2] if len(sys.argv) > 2 else '/tmp/canli_onizleme'
os.makedirs(ON, exist_ok=True)
L = np.array([.3, .59, .11], np.float32)


def oku(p): return np.asarray(Image.open(p).convert('RGB')).astype(np.float32)


def maske_ac(b):
    y0, n, w = struct.unpack_from('<3H', b, 0); o = 6
    M = np.zeros((H, W), bool); M[:y0] = True
    for y in range(n):
        k, = struct.unpack_from('<H', b, o); o += 2
        for _ in range(k):
            a, e = struct.unpack_from('<2H', b, o); o += 4; M[y0 + y, a:e] = True
    assert o == len(b)
    return M


def maske_yaz(M, y0, y1):
    """Maske biçimi (Rust Maske::ac): u16 y0, satır, genişlik; satır başına n ve [x0, x1) aralıkları. y0 üstü true sayılır."""
    out = [struct.pack('<3H', y0, y1 - y0, W)]
    for y in range(y0, y1):
        r = np.concatenate([[0], M[y].astype(np.int8), [0]])
        d = np.diff(r); a = np.nonzero(d == 1)[0]; e = np.nonzero(d == -1)[0]
        out.append(struct.pack('<H', len(a)) + b''.join(struct.pack('<2H', x0, x1) for x0, x1 in zip(a, e)))
    return b''.join(out)


def kutu(x, r):
    """Ayrılabilir kutu bulanıklığı, kenarda tekrar."""
    for ax in (0, 1):
        p = np.concatenate([np.repeat(np.take(x, [0], ax), r, ax), x, np.repeat(np.take(x, [-1], ax), r, ax)], ax)
        c = np.cumsum(p, ax, dtype=np.float64); c = np.concatenate([np.zeros_like(np.take(c, [0], ax)), c], ax)
        n = x.shape[ax]; x = ((np.take(c, range(2 * r + 1, 2 * r + 1 + n), ax) - np.take(c, range(0, n), ax)) / (2 * r + 1)).astype(np.float32)
    return x


def yay(v, m, it=200, r=4):
    """m dışındaki pikselleri komşuların ağırlıklı ortalamasıyla doldurur (kutu bulanıklığıyla yumuşak)."""
    v = v.copy(); mm = m.astype(np.float32)
    for _ in range(it):
        den = kutu(mm, r); f = kutu(v * mm[..., None], r) / np.maximum(den, 1e-4)[..., None]
        ok = den > 0.02
        v = np.where((mm > 0.5)[..., None], v, np.where(ok[..., None], f, v)); mm = np.maximum(mm, ok.astype(np.float32))
        if mm.min() > 0.5: break
    return v


# ---------------- gök ----------------
YB, K = 864, 2  # gök bandı satırı, doku ölçeği
gunduz, gece = oku(os.path.join(A, 'gercek_gunduz.jpg')), oku(os.path.join(A, 'gercek_gece.jpg'))
M0 = maske_ac(open(os.path.join(A, 'gok_maske.bin'), 'rb').read())

# N1/N2 ışın kuleleri gökte sayılıyor: sentezde silinmesin diye kule pikselleri sentez maskesinden çıkar
M = M0.copy()
for x0, y0, x1, y1 in [(312, 345, 379, 810), (514, 505, 569, 692)]:
    t = np.zeros((y1 - y0, x1 - x0), bool)
    for im in (gunduz, gece):
        dis = np.concatenate([im[y0:y1, x0 - 40:x0 - 4], im[y0:y1, x1 + 4:x1 + 40]], 1)
        ref = np.median(dis, 1)[:, None, :]
        t |= np.abs(im[y0:y1, x0:x1] - ref).max(2) > 14
    t = np.asarray(Image.fromarray((t * 255).astype(np.uint8)).filter(ImageFilter.MaxFilter(5))) > 0
    M[y0:y1, x0:x1] &= ~t
open(os.path.join(A, 'gok_sentez.bin'), 'wb').write(maske_yaz(M, 328, 862))


def taban(im, gecemi):
    lum = im @ L; ys = []; cs = []
    for y in range(0, 862, 8):
        m = M[y:y + 8]
        if m.sum() < 400: continue
        px = im[y:y + 8][m]; l = lum[y:y + 8][m]
        if gecemi: lo, hi = np.percentile(l, [60, 85]); s = (l >= lo) & (l <= hi)
        else: bl = px[:, 2] - px[:, 0]; s = bl >= np.percentile(bl, 85)
        ys.append(y + 4); cs.append(px[s].mean(0))
    ys = np.array(ys, float); cs = np.array(cs)
    return np.stack([np.polyval(np.polyfit(ys, cs[:, c], 3), np.clip(np.arange(YB), ys.min(), ys.max())) for c in range(3)], 1).clip(0, 255).astype(np.float32)


tabanlar = []
for ad, im, gecemi in (('gunduz', gunduz, False), ('gece', gece, True)):
    base = taban(im, gecemi); tabanlar.append(base)
    B = np.broadcast_to(base[:, None, :], (YB, W, 3))
    d = im[:YB] - B
    dist = np.clip(-(d @ L), 0, None) * 2.2 if gecemi else np.abs(d).max(2)
    a = np.clip((dist - 6) / 40, 0, 1)
    Ms = M[:YB]
    def kucult(x): return x.reshape(YB // K, K, W // K, K, -1).mean((1, 3))
    mk = kucult(Ms[..., None].astype(np.float32))[..., 0]
    ak = kucult((a * Ms)[..., None])[..., 0] / np.maximum(mk, 1e-3)
    ck = kucult(im[:YB] * Ms[..., None]) / np.maximum(mk, 1e-3)[..., None]
    Bk = np.broadcast_to(base[::K][:, None, :], ck.shape)
    # bulut rengi C = B + (P - B) / max(a, 0.25): kayma 0 ve kazanç 1'de foto geri gelir, küçük alfada gürültü büyümez
    guv = mk > 0.9
    C = np.where(guv[..., None], Bk + (ck - Bk) / np.maximum(ak, 0.25)[..., None], 0).astype(np.float32)
    C = np.clip(yay(C, guv), 0, 255)
    Al = yay(ak[..., None].astype(np.float32), mk > 0.9)[..., 0]
    # sarma dikişi: son 96 sütun ilk sütuna doğru çapraz geçiş (yalnız kayan üst bantta görünür)
    E = 96; t = np.linspace(0, 1, E)[None, :]
    C[:, -E:] = C[:, -E:] * (1 - t[..., None]) + C[:, :1] * t[..., None]
    Al[:, -E:] = Al[:, -E:] * (1 - t) + Al[:, :1] * t
    comp = np.concatenate([C, np.repeat(Al[..., None] * 255, 3, 2)], 0)
    Image.fromarray(np.clip(comp, 0, 255).round().astype(np.uint8)).save(os.path.join(A, 'bulut_%s.jpg' % ad), quality=80)
open(os.path.join(A, 'gok_taban.bin'), 'wb').write(np.concatenate(tabanlar).round().astype(np.uint8).tobytes())
Image.fromarray(np.where(M[:900, :, None], np.array([255, 0, 255], np.float32) * 0.5 + gece[:900] * 0.5, gece[:900]).astype(np.uint8)).resize((1376, 450)).save(os.path.join(ON, 'sentez_maske.png'))
print('gök tamam')

# ---------------- canlı nesneler ----------------
nesne = oku(NESNE)
KANAL, CADDE, KOPRU = (0.78, 0.72, 0.98), (0.56, 0.56, 0.84), (0.72, 0.72, 0.98)
SICAK, FAR = (255, 190, 110), (255, 240, 200)
YON = (0.787, 0.617)  # sağ cadde şeridi yönü
# ad: kutu (x0, y0, x1, y1), taban noktası, izin poligonu (None: kutu), gece oranı, kenar payı,
#     ışıklar [(tür, x, y, ...)] fener: (x, y, r) + yansıma; far: (x, y, r, yön, boy)
NESNELER = [
    ('kayik_yakin', (1125, 1285, 1355, 1485), (1250, 1470), None, KANAL, 12,
     [('fener', 1298, 1296, 14), ('yansima', 1309, 1325, 6, 40)]),
    ('kayik_uzak', (1410, 1135, 1538, 1235), (1475, 1228), None, KANAL, 12,
     [('fener', 1458, 1138, 9), ('yansima', 1452, 1160, 4, 26)]),
    ('beyaz', (1880, 1232, 2042, 1345), (1960, 1338), [(1882, 1262), (1905, 1238), (1985, 1236), (2015, 1262), (2044, 1300), (2044, 1345), (1882, 1345)], CADDE, 70,
     [('koni', 1928, 1290, YON, 70), ('koni', 1998, 1286, YON, 70), ('far', 1928, 1290, 5), ('far', 1998, 1286, 5)]),
    ('pembe', (1770, 1150, 1870, 1242), (1820, 1232), [(1770, 1170), (1785, 1153), (1838, 1153), (1858, 1178), (1869, 1200), (1869, 1242), (1770, 1242)], CADDE, 50,
     [('koni', 1806, 1205, YON, 50), ('koni', 1853, 1201, YON, 50), ('far', 1806, 1205, 4), ('far', 1853, 1201, 4)]),
    ('kopru', (1326, 998, 1398, 1026), (1360, 1024), None, KOPRU, 24,
     [('koni', 1332, 1018, (-1.0, 0.0), 22), ('far', 1332, 1018, 3)]),
    ('cift', (2100, 1345, 2255, 1505), (2160, 1492), [(2108, 1350), (2206, 1350), (2206, 1470), (2252, 1478), (2252, 1505), (2108, 1505)], CADDE, 4, []),
    ('yaya', (726, 1265, 772, 1390), (750, 1386), [(742, 1267), (752, 1267), (756, 1282), (767, 1290), (770, 1328), (762, 1330), (760, 1386), (741, 1387), (737, 1330), (729, 1326), (731, 1290), (740, 1282)], CADDE, 4, []),
    ('sol_araba', (1160, 1056, 1222, 1100), (1191, 1098), None, CADDE, 8, [('far', 1172, 1088, 3), ('far', 1196, 1088, 3)]),
]


def bilesenler(m):
    """4-komşu bağlı bileşen etiketleri (küçük kutular için düz BFS)."""
    h, w = m.shape; lab = np.zeros((h, w), np.int32); n = 0
    for y, x in zip(*np.nonzero(m)):
        if lab[y, x]: continue
        n += 1; st = [(y, x)]; lab[y, x] = n
        while st:
            cy, cx = st.pop()
            for ny, nx in ((cy + 1, cx), (cy - 1, cx), (cy, cx + 1), (cy, cx - 1)):
                if 0 <= ny < h and 0 <= nx < w and m[ny, nx] and not lab[ny, nx]: lab[ny, nx] = n; st.append((ny, nx))
    return lab, n


def poligon(pts, x0, y0, w, h):
    im = Image.new('L', (w, h), 0); ImageDraw.Draw(im).polygon([(x - x0, y - y0) for x, y in pts], fill=255)
    return np.asarray(im) > 0


hucreler = []
for ad, (x0, y0, x1, y1), (bx, by), izin, oran, pay, isiklar in NESNELER:
    w, h = x1 - x0, y1 - y0
    a_im, g_im = nesne[y0:y1, x0:x1], gunduz[y0:y1, x0:x1]
    d = np.abs(a_im - g_im).max(2)
    if ad == 'yaya':  # fark zayıf: elle poligon, kenar yumuşak
        al = poligon(izin, x0, y0, w, h).astype(np.float32)
    else:
        al = np.clip((d - 14) / 26, 0, 1)
        al = np.asarray(Image.fromarray((al * 255).astype(np.uint8)).filter(ImageFilter.MedianFilter(5))).astype(np.float32) / 255
        if izin: al *= poligon(izin, x0, y0, w, h)
        # en büyük sağlam bileşen + ona değen yumuşak kısım (gölge, dümen suyu)
        lab, n = bilesenler(al > 0.5)
        en = np.argmax(np.bincount(lab.ravel())[1:]) + 1
        lab2, _ = bilesenler(al > 0.02)
        tut = np.isin(lab2, np.unique(lab2[lab == en]))
        # 40 px altı adacıklar zaten tutulmadı; delikleri doldur (direk arkası gibi)
        lab3, n3 = bilesenler(~tut)
        kenar = set(np.unique(np.concatenate([lab3[0], lab3[-1], lab3[:, 0], lab3[:, -1]])))
        say = np.bincount(lab3.ravel())
        delik = np.isin(lab3, [i for i in range(1, n3 + 1) if i not in kenar and say[i] < 1500])
        al = np.where(tut, al, 0); al[delik] = np.maximum(al[delik], 0.9)
    al = np.asarray(Image.fromarray((al * 255).astype(np.uint8)).filter(ImageFilter.GaussianBlur(0.7))).astype(np.float32) / 255
    rgb = yay(a_im.copy(), al > 0.5, it=60, r=2)  # alfa dışı RGB kenar renginden taşar
    # hücre: kutu + pay (gece ışıkları için)
    W2, H2 = w + 2 * pay, h + 2 * pay
    gd = np.zeros((H2, W2, 3), np.float32); ga = np.zeros((H2, W2), np.float32)
    gd[pay:pay + h, pay:pay + w] = rgb; ga[pay:pay + h, pay:pay + w] = al
    gd = yay(gd, ga > 0.5, it=60, r=3)
    gc = gd * np.array(oran, np.float32); gca = ga.copy()
    yy, xx = np.mgrid[0:H2, 0:W2].astype(np.float32)
    ox, oy = x0 - pay, y0 - pay
    def ekle(renk, alfa):
        global gc, gca
        alfa = np.clip(alfa, 0, 1)
        top = alfa + gca * (1 - alfa)
        gc = (np.array(renk, np.float32) * alfa[..., None] + gc * (gca * (1 - alfa))[..., None]) / np.maximum(top, 1e-4)[..., None]
        gc = np.where(top[..., None] > 1e-4, gc, gd * np.array(oran, np.float32)); gca = top
    for l in isiklar:
        if l[0] == 'koni':
            _, lx, ly, (dx, dy), boy = l
            rx, ry = xx - (lx - ox), yy - (ly - oy)
            i = rx * dx + ry * dy; dk = np.abs(-rx * dy + ry * dx)
            ekle(FAR, np.where(i > 0, (1 - i / boy).clip(0, 1) ** 1.5 * (1 - dk / (2 + 0.45 * i)).clip(0, 1) * 70 / 255, 0))
    for l in isiklar:
        if l[0] in ('fener', 'far'):
            _, lx, ly, r = l
            dd = np.hypot(xx - (lx - ox), yy - (ly - oy))
            ekle(SICAK if l[0] == 'fener' else FAR, (1 - dd / r).clip(0, 1) ** 2 + (dd < r * 0.25))
        elif l[0] == 'yansima':
            _, lx, ly, rw, rh = l
            fx = (1 - np.abs(xx - (lx - ox)) / (rw / 2)).clip(0, 1)
            fy = ((yy - (ly - oy) + rh / 2) / rh).clip(0, 1); fy = np.where(fy < 1, (1 - fy) * (fy > 0), 0)
            ekle(SICAK, fx * fy * 90 / 255 * (0.6 + 0.4 * np.sin(yy * 1.3) ** 2))
    hucreler.append((ad, gd, ga, gc, gca, bx - ox, by - oy))

# atlas: raf yerleşimi
AW = 760; x = y = rh = 0; yer = []
for ad, gd, ga, gc, gca, bx, by in hucreler:
    h, w = ga.shape
    if x + w > AW: x, y, rh = 0, y + rh + 2, 0
    yer.append((x, y)); x += w + 2; rh = max(rh, h)
AH = y + rh
for son, idx in (('gunduz', (1, 2)), ('gece', (3, 4))):
    at = np.zeros((2 * AH, AW, 3), np.float32)
    for (x, y), hc in zip(yer, hucreler):
        c, a = hc[idx[0]], hc[idx[1]]; h, w = a.shape
        at[y:y + h, x:x + w] = c; at[AH + y:AH + y + h, x:x + w] = a[..., None] * 255
    Image.fromarray(at.clip(0, 255).round().astype(np.uint8)).save(os.path.join(A, 'canli_%s.jpg' % son), quality=90)
    Image.fromarray(at.clip(0, 255).astype(np.uint8)).save(os.path.join(ON, 'atlas_%s.png' % son))
print('const CANLI_ATLAS: (i32, i32) = (%d, %d);' % (AW, AH))
print('/// (atlas x, y, w, h, taban x, taban y) hücre yerel; sıra: %s' % ', '.join(h[0] for h in hucreler))
print('const CANLI_SPRITE: [(i32, i32, i32, i32, f32, f32); %d] = [' % len(hucreler))
for (x, y), hc in zip(yer, hucreler):
    print('    (%d, %d, %d, %d, %.1f, %.1f), // %s' % (x, y, hc[2].shape[1], hc[2].shape[0], hc[5], hc[6], hc[0]))
print('];')

# önündeki nesneler (direkler, saksı, durak çatısı, ön çatı): görünür = örtü dışı, bant 1040..1536
ort = Image.new('L', (W, H), 0); dr = ImageDraw.Draw(ort)
for x0, y0, x1, y1 in [(1869, 1125, 1880, 1300), (2088, 1280, 2100, 1500), (1744, 1100, 1751, 1205), (1656, 1050, 1662, 1130)]:
    dr.rectangle((x0, y0, x1, y1), fill=255)
dr.ellipse((2010, 1370, 2070, 1470), fill=255)
dr.polygon([(2040, 1262), (2140, 1240), (2300, 1300), (2300, 1345), (2170, 1345), (2085, 1290)], fill=255)
dr.polygon([(2255, 1390), (2520, 1215), (2752, 1300), (2752, 1536), (2330, 1536)], fill=255)
ON_M = np.asarray(ort) > 0
open(os.path.join(A, 'on_maske.bin'), 'wb').write(maske_yaz(~ON_M, 1040, 1536))
o = nesne.copy(); o[ON_M] = o[ON_M] * 0.5 + np.array([255, 0, 0]) * 0.5
Image.fromarray(o[1000:1536, 1550:2752].astype(np.uint8)).save(os.path.join(ON, 'on_maske.png'))
