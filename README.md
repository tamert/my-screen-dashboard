# my-screen-dashboard

İkinci ekranda 7/24 açık duran bir pano: namaz vakitleri, saat, hava, günlük iş özetleri ve havaya göre değişen canlı bir şehir sahnesi. Rust ile yazıldı, her şey CPU'da çiziliyor ve yalnızca değişen alanlar yeniden boyanıyor. Böylece ekran gün boyu açık kalsa da makineyi yormuyor.

![Gündüz](ekran/gunduz.jpg)

## Hava ve gün saati

Sahne gerçek saate ve havaya göre değişir. Gün doğumu ve batımında renk yavaşça döner, bulutlar rüzgâr hızıyla kayar, kanal suyu dalgalanır, kayıklar, arabalar ve uçan araçlar geçer. Her vakit girdiğinde bir kuş sürüsü havalanır. Perşembe akşamları ve dini günlerde minare kandili yanar.

| Bulutlu | Gece |
|---|---|
| ![Bulutlu](ekran/bulutlu.jpg) | ![Gece](ekran/gece.jpg) |

Yağmur yağarken sahneye buğulu bir camın arkasından bakılır. Camda küçük damlalar durur, her biri arkasındaki şehri ters ve net gösterir. Arada bir damla takıla takıla aşağı kayar, arkasında buğusu silinmiş bir iz bırakır, iz de 20 saniyede yeniden buğulanır. Fikir BigWIngs'in [Heartfelt](https://www.shadertoy.com/view/ltffzl) shader'ından geliyor, kod bu repoya özel ve CPU'ya göre yazıldı: buğu fotoğrafa bir kez gömülür, kare başına yalnızca hareket eden damlalar çizilir.

| Yağmurlu | Yağmurlu gece |
|---|---|
| ![Yağmurlu (gök gürültülü)](ekran/yagmurlu.jpg) | ![Yağmurlu gece](ekran/yagmurlu_gece.jpg) |

Mübarek gecelerde ve Perşembe akşamları minare kandili yanar: minarenin gövdesinde noktalı LED şeritler, şerefelerde çelenkler ve çevresinde hafif bir hâle. Aşağıdaki görüntü yağmurlu bir mübarek gece.

![Yağmurlu mübarek gece](ekran/mubarek_gece.jpg)

## Saat kadranları

`K` kadranı değiştirir: parlak, siber neon, nixie tüp, kristal, neon çubuk, holografik cam, LED nokta. Gece saatin tamamı zemine yansır, gündüz yansıma yalnız suda görünür (sağ altta).

![Kadranlar](ekran/kadranlar.jpg)

`L` rengi değiştirir: kadranın kendi rengi, nane, kehribar, gök mavisi, lila.

![Renk tonları](ekran/tonlar.jpg)

## Panoda neler var

- Namaz vakitleri, sıradaki vakte kalan süre, Ramazan'da iftar ve sahur sayacı ([Aladhan](https://aladhan.com/prayer-times-api), Diyanet yöntemi)
- Anlık hava, günlük en düşük ve en yüksek sıcaklık, saatlik sıcaklık grafiği ([Open-Meteo](https://open-meteo.com))
- Altın, dolar ve euro ([Truncgil Finans](https://finans.truncgil.com))
- Büyük saat (gerçekçi tema): `K` ile değişen yedi kadran (parlak, siber neon, nixie tüp, kristal, neon çubuk, holografik cam, LED nokta), altında yansıma: suda dalgayla kıpırdar, karada yalnız gece görünür (`assets/rakam.jpg` ve `assets/kadran_*.jpg`, `tools/rakam.py` ve `tools/kadran.py` üretir)
- Claude kotası (gerçekçi tema): 5 saatlik ve haftalık kullanım yüzdesi, sıfırlanma saati
- Dönüşümlü kartlar: dünkü commit sayısı, Loki hata özeti, ClickUp'ta biten ve açık işler
- Şaziye köşesi: masaüstü asistanının ruh hali ve 64x64 piksel çizimi

Kartlar liquid glass camdan, ince beyaz kenarlı ve altlarında yumuşak bir gölge var: arkadaki şehir kart kenarlarında hafifçe bükülür, kenarda ince bir renk saçağı ve köşelerde parlama olur. Fare bir kartın üstüne gelince o kartın kırılması kısa bir an güçlenir, fare ayrılınca eski haline döner. Cam, Amir Mushich'in [Liquid Glass](https://amirmushich.com/lab/liquid-glass/) WebGL shader'ının CPU'ya uyarlanmış hali.

Ekranda iz kalmasın diye arayüz katmanı 4 dakikada bir 2 piksel kayar.

## Kurulum

macOS'ta Rust kurulu olmalı.

```sh
./install.sh
```

Betik release derler, `~/Applications/Dashboard.app` paketini kurar ve oturum açılışına ekler. Pano en sağdaki monitörde tam ekran açılır. İlk açılışta şehir seçilir, Şaziye köşesinin açılıp açılmayacağı sorulur. Seçimler `~/.config/dashboard/ayar.json` dosyasına yazılır.

## Tuşlar

| Tuş | İş |
|---|---|
| `T` | Piksel ve gerçekçi tema arasında geçiş |
| `K` | Saat kadranını değiştirir (gerçekçi tema), seçim hatırlanır |
| `L` | Saatin rengini değiştirir: kendi rengi, nane, kehribar, gök mavisi, lila (gerçekçi tema), seçim hatırlanır |
| `M` | Tema menüsü |
| `Esc` | Menüyü kapatır, menü kapalıyken uygulamadan çıkar |

## Dış veri dosyaları

Pano bu dosyaları okur, yoksa ilgili kart görünmez.

- `~/.config/dashboard/saziye.txt`: Şaziye'nin duygusu, tek satır yazısı ve isteğe bağlı piksel çizimi. Biçim `src/main.rs` içindeki `parse_saziye` açıklamasında.
- `saziye.txt` ile aynı klasördeki `veri/pano_bilgi.json` (commit, Loki, ClickUp) ve `veri/duygu.json`
- `~/.config/dashboard/claude.json`: Claude Code'un durum satırına verdiği JSON (`rate_limits` alanı okunur). `~/.claude/settings.json` içindeki `statusLine.command` başına `tee ~/.config/dashboard/claude.json | ` eklenince Claude Code çalıştıkça güncellenir

## Deneme için ortam değişkenleri

| Değişken | Ne yapar |
|---|---|
| `PANO_DENE="61,720"` | Hava kodunu ve saati sabitler (burada yağmur, 12:00) |
| `PANO_HIZ=N` | Gerçek 1 saniye N dakika sayılır, gün hızla akar, hava 2 saatte bir değişir |
| `PANO_CAM=1` / `0` | Buğulu cam efektini havadan bağımsız açar ya da kapatır |
| `PANO_BUGU=0.55` | Buğunun yoğunluğu, 0 ile 0.75 arası |
| `PANO_LG=eski` | Kartlarda yeni liquid glass camı yerine eski liquidGL camını kullanır |
| `PANO_MINARE=1` | Minare kandilini her gece yakar |
| `PANO_KUS=1` | Kuş sürüsünü 20 saniyede bir uçurur |
| `PANO_OLC=1` | 5 saniyede bir kare sayısını, çizilen alanı ve çizim süresini stderr'e yazar |

Uygulama paketini değişkenle açmak için:

```sh
open --env PANO_DENE="61,1290" ~/Applications/Dashboard.app
```

## Yapı

Kodun tamamı `src/main.rs` dosyasında. Fotoğraflar, maskeler ve sprite'lar `assets/` altında, binary'nin içine gömülü. `tools/` altındaki Python betikleri bu assetleri üretir: `canli.py` canlı nesneleri ve gök dokularını, `minare.py` minare kandili görselini, `lucide_alt.py` ikon fontu alt kümesini. `arsiv/` panonun eski Python sürümü.

Fontlar: Nunito (OFL, `assets/Nunito-OFL.txt`), ikonlar için [Lucide](https://lucide.dev) ikon fontunun alt kümesi (ISC, `assets/Lucide-LICENSE.txt`; `tools/lucide_alt.py` üretir). `install.sh` sistemdeki SF Rounded'dan 500 ve 600 ağırlıklı kopyalar çıkarır, 600 yalnız hava kartındaki sıcaklıkta kullanılır. Piksel temada Pixellari kullanılıyor.
