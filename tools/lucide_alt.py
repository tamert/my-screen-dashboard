"""Lucide ikon fontundan (lucide-static paketindeki font/lucide.ttf) panonun kullandığı glifleri ayırır: assets/lucide-subset.ttf.

Kullanım: arsiv/venv/bin/python tools/lucide_alt.py <lucide.ttf> assets/lucide-subset.ttf <kodlar>
Bugünkü kodlar (src/main.rs `L_HEPSI` ile aynı):
E178,E11E,E216,E215,E088,E214,E08A,E08E,E090,E08C,E1B0,E052,E0F2,E562,E20C,E226,E111,E063,E1A5,E1A4,E4B0,E0E3,E0D7,E038,E193,E097,E0B1,E0B8,E164,E191,E190
Kod noktaları lucide-static font/info.json'da, panoda kullanılanlar src/main.rs'deki `L_*` sabitleri.
Lucide'in GSUB tablosu fontTools'ta açılmıyor (bozuk ligatür seti); ikonlar ligatür kullanmadığı için layout tabloları atılır.
"""
import sys
from fontTools.ttLib import TTFont
from fontTools import subset

f = TTFont(sys.argv[1])
for t in ("GSUB", "GPOS", "GDEF"):
    if t in f:
        del f[t]
o = subset.Options()
o.layout_features = []
s = subset.Subsetter(o)
s.populate(unicodes=[int(x, 16) for x in sys.argv[3].split(",")])
s.subset(f)
f.save(sys.argv[2])
