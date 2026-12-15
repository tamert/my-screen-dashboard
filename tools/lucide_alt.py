"""Lucide ikon fontundan (lucide-static paketindeki font/lucide.ttf) panonun kullandığı glifleri ayırır: assets/lucide-subset.ttf.

Kullanım: arsiv/venv/bin/python tools/lucide_alt.py <lucide.ttf> assets/lucide-subset.ttf E178,E11E,...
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
