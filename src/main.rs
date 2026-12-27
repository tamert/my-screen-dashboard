use std::{
    collections::HashMap,
    num::NonZeroU32,
    rc::Rc,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use chrono::{DateTime, Datelike, Local, Timelike};
use serde_json::Value;
use winit::{
    application::ApplicationHandler,
    event::{ElementState, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::{Key, NamedKey},
    window::{Fullscreen, Window, WindowId},
};

const PIYASA_URL: &str = "https://finans.truncgil.com/v4/today.json";
// Ekran yüksekliği yaklaşık bu kadar "LED noktası" olur; büyütürsen pikseller küçülür.
const DOTS_TALL: f32 = 288.0;

const NAMES: [&str; 6] = ["İmsak", "Güneş", "Öğle", "İkindi", "Akşam", "Yatsı"];
const UPPER: [&str; 6] = ["İMSAK", "GÜNEŞ", "ÖĞLE", "İKİNDİ", "AKŞAM", "YATSI"];
const TO: [&str; 6] = ["İMSAK'A", "GÜNEŞ'E", "ÖĞLE'YE", "İKİNDİ'YE", "AKŞAM'A", "YATSI'YA"];
const MONTHS: [&str; 12] = ["OCAK", "ŞUBAT", "MART", "NİSAN", "MAYIS", "HAZİRAN", "TEMMUZ", "AĞUSTOS", "EYLÜL", "EKİM", "KASIM", "ARALIK"];
const DAYS: [&str; 7] = ["PAZARTESİ", "SALI", "ÇARŞAMBA", "PERŞEMBE", "CUMA", "CUMARTESİ", "PAZAR"];
const DAYS_SHORT: [&str; 7] = ["PZT", "SAL", "ÇAR", "PER", "CUM", "CMT", "PAZ"];
const DAYS_TINY: [&str; 7] = ["Pt", "Sa", "Ça", "Pe", "Cu", "Ct", "Pz"];

const PANEL: u32 = 0x0b0b1e;
const FRAME: u32 = 0x3a4a7a;
const CYAN: u32 = 0x3ef0ff;
const PINK: u32 = 0xff4fa3;
const WHITE: u32 = 0xf0f4ff;
const DIM: u32 = 0x5a6080;
const YELLOW: u32 = 0xffd23f;
const FOTO: u32 = 0xff000000; // gerçekçi temada "burada fotoğraf görünsün" işareti

// ---------- veri ----------

struct Prayers {
    mins: [u32; 6],
    ramadan: bool,
}

struct Weather {
    temp: f64,
    code: i64,
    wind: f64,
    day: bool,
    hourly: Vec<f64>,
}

#[derive(Default)]
struct Data {
    sehir: &'static str,
    prayers: Option<Prayers>,
    weather: Option<Weather>,
    piyasa: Option<[(f64, f64); 3]>, // gram altın, dolar, euro: (satış, günlük değişim %)
    toplanti: Vec<(u32, String, u8)>, // bugünün toplantıları: (başlangıç dakikası, ad, platform), Şaziye'nin takvim.py'sinden
    kota: Kota,
}

/// Claude kullanım kotası: 5 saatlik ve haftalık pencere, her biri (kullanılan %, sıfırlanma epoch sn)
type Kota = [Option<(f64, i64)>; 2];

/// Claude Code'un durum satırına verdiği JSON'daki `rate_limits` (~/.config/dashboard/claude.json, bkz. README)
fn parse_kota(v: &Value) -> Kota {
    ["five_hour", "seven_day"].map(|k| { let p = &v["rate_limits"][k]; Some((p["used_percentage"].as_f64()?, p["resets_at"].as_i64()?)) })
}

/// Dosyayı birden çok Claude oturumu yazar, boştaki oturum bayat değer bırakabilir: yeni pencere kazanır,
/// aynı pencerede (±60 sn) kullanım yalnız artar, eski pencere yok sayılır.
fn kota_birlestir(eski: Kota, yeni: Kota) -> Kota {
    std::array::from_fn(|i| match (eski[i], yeni[i]) {
        (Some(e), Some(y)) if y.1 > e.1 + 60 => Some(y),
        (Some(e), Some(y)) if y.1 >= e.1 - 60 => Some((e.0.max(y.0), e.1)),
        (e, y) => e.or(y),
    })
}

/// Toplantı platformu (linkten): 0 diğer, 1 Meet, 2 Teams, 3 Zoom
const MEET: u8 = 1;
const TEAMS: u8 = 2;
const ZOOM: u8 = 3;
const KOTA_YAZI: f32 = 0.68; // Claude kotası kartında yazı, diğer kartlara göre
const TOPLANTI_YAZI: f32 = 0.8; // toplantı çipinde yazı, vakit çipine göre

/// Şaziye'nin takvim.py çıktısı ([{"title","start":"HH:MM","link",..}]) -> (dakika, ad, platform)
fn parse_toplanti(v: &Value) -> Vec<(u32, String, u8)> {
    let platform = |l: &str| if l.contains("meet.google.com") { MEET } else if l.contains("teams.") { TEAMS } else if l.contains("zoom.us") { ZOOM } else { 0 };
    v.as_array().map_or(vec![], |l| l.iter().filter_map(|e| Some((hm(e["start"].as_str()?)?, e["title"].as_str()?.to_string(), platform(e["link"].as_str().unwrap_or(""))))).collect())
}

/// Toplantıya kalan: 60 dk altı "N dk", üstü yarım saate yuvarlı "~2.5 Saat"
fn kalan_yazi(dk: u32) -> String {
    if dk < 60 { return format!("{dk} dk"); }
    let y = (dk + 15) / 30; // yarım saat adedi, en yakına
    if y % 2 == 0 { format!("~{} Saat", y / 2) } else { format!("~{}.5 Saat", y / 2) }
}

/// Hafta içi 09-18 arası, bugünün henüz başlamamış ilk toplantısı: ad, kalan dakika, saat, platform
fn siradaki_toplanti(l: &[(u32, String, u8)], now: DateTime<Local>) -> Option<(&str, u32, u32, u8)> {
    let m = now.hour() * 60 + now.minute();
    if now.weekday().num_days_from_monday() > 4 || !(540..1080).contains(&m) { return None; }
    l.iter().filter(|(b, ..)| *b > m).min_by_key(|(b, ..)| *b).map(|(b, ad, p)| (ad.as_str(), b - m, *b, *p))
}

fn parse_piyasa(v: &Value) -> Option<[(f64, f64); 3]> {
    let f = |k: &str| Some((v[k]["Selling"].as_f64()?, v[k]["Change"].as_f64().unwrap_or(0.0)));
    Some([f("GRA")?, f("USD")?, f("EUR")?])
}

fn get(url: &str) -> Option<Value> {
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(15)).build();
    agent.get(url).call().ok()?.into_json().ok()
}

fn hm(s: &str) -> Option<u32> {
    let (h, m) = s.get(..5)?.split_once(':')?;
    Some(h.parse::<u32>().ok()? * 60 + m.parse::<u32>().ok()?)
}

fn parse_prayers(v: &Value) -> Option<Prayers> {
    let t = &v["data"]["timings"];
    let mut mins = [0; 6];
    for (i, k) in ["Fajr", "Sunrise", "Dhuhr", "Asr", "Maghrib", "Isha"].iter().enumerate() {
        mins[i] = hm(t[k].as_str()?)?;
    }
    let month = &v["data"]["date"]["hijri"]["month"]["number"];
    let month = month.as_u64().or_else(|| month.as_str()?.parse().ok());
    Some(Prayers { mins, ramadan: month == Some(9) })
}

fn parse_weather(v: &Value) -> Option<Weather> {
    let c = &v["current"];
    Some(Weather {
        temp: c["temperature_2m"].as_f64()?,
        code: c["weather_code"].as_i64()?,
        wind: c["wind_speed_10m"].as_f64()?,
        day: c["is_day"].as_i64() == Some(1),
        hourly: v["hourly"]["temperature_2m"].as_array()?.iter().filter_map(Value::as_f64).collect(),
    })
}

fn spawn_fetcher(data: Arc<Mutex<Data>>, (_, lat, lon): (&str, f32, f32)) {
    let (takvim, piyasa) = (data.clone(), data.clone());
    // piyasa ayrı döngüde: Truncgil arada 200 ile boş/bozuk gövde dönüyor; 3 kez 2 sn arayla dener, olmazsa 60 sn sonra
    // yeniden (eskiden vakit/hava tamamken 30 dk bekliyor, piyasa kartı o süre hiç görünmüyordu)
    thread::spawn(move || loop {
        let m = (0..3).find_map(|i| {
            if i > 0 { thread::sleep(Duration::from_secs(2)); }
            get(PIYASA_URL).as_ref().and_then(parse_piyasa)
        });
        let ok = m.is_some();
        if ok { piyasa.lock().unwrap().piyasa = m; }
        thread::sleep(Duration::from_secs(if ok { 1800 } else { 60 }));
    });
    thread::spawn(move || loop {
        let tarih = Local::now().format("%d-%m-%Y");
        let p = get(&format!("https://api.aladhan.com/v1/timings/{tarih}?latitude={lat}&longitude={lon}&method=13")).as_ref().and_then(parse_prayers);
        let w = get(&format!("https://api.open-meteo.com/v1/forecast?latitude={lat}&longitude={lon}&current=temperature_2m,weather_code,wind_speed_10m,is_day&hourly=temperature_2m&forecast_days=1&timezone=auto")).as_ref().and_then(parse_weather);
        let ok = p.is_some() && w.is_some();
        {
            let mut d = data.lock().unwrap();
            if p.is_some() { d.prayers = p; }
            if w.is_some() { d.weather = w; }
        }
        // ponytail: gece yarısından sonra en geç 30 dk dünün vakitleri görünür
        thread::sleep(Duration::from_secs(if ok { 1800 } else { 60 }));
    });
    // toplantılar: Şaziye'nin Google takvim betiği, 5 dk'da bir (saziye.txt -> Saziye/veri/pano.txt, betik Saziye/entegrasyonlar/)
    thread::spawn(move || loop {
        let betik = std::fs::canonicalize(std::path::Path::new(&std::env::var("HOME").unwrap_or_default()).join(".config/dashboard/saziye.txt"))
            .ok().and_then(|p| Some(p.parent()?.parent()?.join("entegrasyonlar/takvim.py")));
        let l = betik.filter(|b| b.exists()).and_then(|b| std::process::Command::new("/usr/bin/python3").arg(b).output().ok())
            .filter(|o| o.status.success()).and_then(|o| serde_json::from_slice::<Value>(&o.stdout).ok()).map(|v| parse_toplanti(&v));
        if let Some(l) = l { takvim.lock().unwrap().toplanti = l; }
        thread::sleep(Duration::from_secs(300));
    });
}

/// Sıradaki vakit indeksi ve kalan saniye.
fn next_prayer(mins: &[u32; 6], now_s: u32) -> (usize, u32) {
    match mins.iter().position(|&m| m * 60 > now_s) {
        Some(i) => (i, mins[i] * 60 - now_s),
        None => (0, mins[0] * 60 + 86400 - now_s),
    }
}

/// Ramazan'da iftar/sahur sayacı (namaz-cli ile aynı mantık).
fn ramadan_left(mins: &[u32; 6], now_s: u32) -> (&'static str, u32) {
    let (imsak, aksam) = (mins[0] * 60, mins[4] * 60);
    if now_s > aksam { ("SAHURA", imsak + 86400 - now_s) }
    else if now_s > imsak { ("İFTARA", aksam - now_s) }
    else { ("SAHURA", imsak - now_s) }
}

/// Minarelerin ışıklandırıldığı akşamlar (yyyymmdd, iki uç dahil; ışık o günün akşamından ertesi sabaha).
/// Diyanet takvimi: kandiller, Ramazan geceleri (ilk teravihten bayramın 2. gecesine), Kurban arefesi ve bayram geceleri.
/// ponytail: 2027 sonrası elle eklenecek, Diyanet her yıl açıklıyor
const DINI: [(u32, u32); 13] = [
    (20260115, 20260115), (20260202, 20260202), // Miraç, Berat
    (20260218, 20260321),                       // Ramazan (Kadir 16 Mart) + Ramazan Bayramı
    (20260526, 20260529),                       // Kurban arefesi + bayram
    (20260824, 20260824), (20261210, 20261210), // Mevlid, Regaib
    (20270104, 20270104), (20270122, 20270122), // Miraç, Berat
    (20270207, 20270310),                       // Ramazan (Kadir 5 Mart) + Ramazan Bayramı
    (20270515, 20270518),                       // Kurban arefesi + bayram
    (20270813, 20270813), (20271202, 20271202), (20271224, 20271224), // Mevlid, Regaib, Miraç
];

/// Minare kandili yansın mı: Perşembe akşamı ya da dini gün akşamı, ikindiden ertesi öğleye kadar
/// (ışık gündüzlükle zaten söner, uçlarda sıçrama olmasın). m: gece yarısından dakika, mins: vakitler.
fn minare_gecesi(bugun: chrono::NaiveDate, m: u32, mins: Option<&[u32; 6]>) -> bool {
    let (ogle, ikindi) = mins.map_or((720, 900), |v| (v[2], v[3]));
    let gun = if m >= ikindi { bugun } else if m < ogle { match bugun.pred_opt() { Some(d) => d, None => return false } } else { return false };
    let n = gun.year() as u32 * 10000 + gun.month() * 100 + gun.day();
    gun.weekday() == chrono::Weekday::Thu || DINI.iter().any(|&(a, b)| a <= n && n <= b)
}

fn dur(s: u32) -> String {
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// "İZMİR" -> "İzmir": ilk harf aynen, kalanı Türkçe küçük harf (I -> ı, İ -> i).
fn baslik_harf(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_string() + &c.map(|ch| match ch { 'I' => "ı".into(), 'İ' => "i".into(), ch => ch.to_lowercase().to_string() }).collect::<String>())
}

fn hhmm(m: u32) -> String {
    format!("{:02}:{:02}", m / 60, m % 60)
}

fn desc(code: i64) -> &'static str {
    match code {
        0 => "Açık",
        1 => "Az Bulutlu",
        2 => "Parçalı Bulutlu",
        3 => "Kapalı",
        45 | 48 => "Sisli",
        51..=57 => "Çiseleme",
        61..=67 => "Yağmurlu",
        71..=77 => "Karlı",
        80..=82 => "Sağanak",
        85 | 86 => "Kar Sağanağı",
        _ => "Gök Gürültülü",
    }
}

// ---------- şaziye ----------

const MOODS: [&str; 8] = ["sakin", "mutlu", "uzgun", "saskin", "dusunceli", "uykulu", "kizgin", "heyecanli"];

/// Hazır yüzler: kafa ortak, satır 4-11 (göz/ağız) duyguya göre değişir. Biçim `cizim` ile aynı.
macro_rules! face {
    ($($row:literal)*) => { concat!(
        "....CCCCCCCC....\n", "..CCCCCCCCCCCC..\n", ".CCCCCCCCCCCCCC.\n", ".CCCCCCCCCCCCCC.\n",
        $($row, "\n",)*
        ".CCCCCCCCCCCCCC.\n", ".CCCCCCCCCCCCCC.\n", "..CCCCCCCCCCCC..\n", "....CCCCCCCC...."
    ) };
}
const FACES: [&str; 8] = [
    face!("CCCCCCCCCCCCCCCC" "CCCCNNCCCCNNCCCC" "CCCCNNCCCCNNCCCC" "CCCCCCCCCCCCCCCC"
          "CCPPCCCCCCCCPPCC" "CCCCCNCCCCNCCCCC" "CCCCCCNNNNCCCCCC" "CCCCCCCCCCCCCCCC"),
    face!("CCCCCCCCCCCCCCCC" "CCCCNNCCCCNNCCCC" "CCCNCCNCCNCCNCCC" "CCCCCCCCCCCCCCCC"
          "CCPPCCCCCCCCPPCC" "CCCCNNNNNNNNCCCC" "CCCCCNWWWWNCCCCC" "CCCCCCNNNNCCCCCC"),
    face!("CCCCCNCCCCNCCCCC" "CCCNNCCCCCCNNCCC" "CCCCNNCCCCNNCCCC" "CCCCNNCCCCNNCCCC"
          "CCCCCBCCCCCCCCCC" "CCCCCBCCCCCCCCCC" "CCCCCCNNNNCCCCCC" "CCCCCNCCCCNCCCCC"),
    face!("CCCWWWCCCCWWWCCC" "CCCWNWCCCCWNWCCC" "CCCWWWCCCCWWWCCC" "CCCCCCCCCCCCCCCC"
          "CCCCCCCNNCCCCCCC" "CCCCCCNRRNCCCCCC" "CCCCCCNRRNCCCCCC" "CCCCCCCNNCCCCCCC"),
    face!("CCCCCCCCCNNNCCCC" "CCCNNNCCCCCCCCCC" "CCCCWNCCCCWNCCCC" "CCCCWWCCCCWWCCCC"
          "CCCCCCCCCCCCCCCC" "CCCCCCCCCCCCCCCC" "CCCCCCCNNNNCCCCC" "CCCCCCCCCCCCCCCC"),
    face!("CCCCCCCCCCCCCCCC" "CCCCCCCCCCCCCCCC" "CCCNNNNCCNNNNCCC" "CCCCCCCCCCCCCCCC"
          "CCPPCCCCCCCCPPCC" "CCCCCCCNNCCCCCCC" "CCCCCCCNNCCCCCCC" "CCCCCCCCCCCCCCCC"),
    face!("CCCNNCCCCCCNNCCC" "CCCCCNNCCNNCCCCC" "CCCCNNCCCCNNCCCC" "CCCCNNCCCCNNCCCC"
          "CCRRCCCCCCCCRRCC" "CCCCCCNNNNCCCCCC" "CCCCCNCCCCNCCCCC" "CCCCCCCCCCCCCCCC"),
    face!("CCCCNCCCCCCNCCCC" "CCCNWNCCCCNWNCCC" "CCCCNCCCCCCNCCCC" "CCCCCCCCCCCCCCCC"
          "CCPPCCCCCCCCPPCC" "CCCCNNNNNNNNCCCC" "CCCCNRRRRRRNCCCC" "CCCCCNNNNNNCCCCC"),
];

#[derive(Default)]
struct Saziye {
    mood: usize,  // MOODS indeksi
    text: String,
    art: String,  // satırlar '\n' ile ayrık; boşsa FACES[mood] çizilir
    yeni: bool,   // dosya son 20 dk'da yazıldı: yazı/çizim gösterilir, yoksa kartlar döner
    bilgi: Value, // veri/pano_bilgi.json (sabah: commit, loki, clickup)
    duygu: Value, // veri/duygu.json (Şaziye'nin duygu sinyalleri, aura)
}

fn pal(ch: char) -> Option<u32> {
    Some(match ch {
        'R' => 0xff3b5c, 'O' => 0xffa62b, 'Y' => YELLOW, 'G' => 0x2ee87a, 'C' => CYAN, 'B' => 0x3a8bff,
        'P' => PINK, 'M' => 0xa64dff, 'W' => WHITE, 'K' => DIM, 'N' => 0x1d1248,
        _ => return None,
    })
}

/// Şaziye'nin yazdığı ~/.config/dashboard/saziye.txt biçimi (dosya olmayabilir, satırlar isteğe bağlı):
///
/// ```text
/// duygu: mutlu          <- sakin | mutlu | uzgun | saskin | dusunceli | uykulu | kizgin | heyecanli
/// yazi: Deploy bitti!   <- çizimin altında küçük, tek satır yazı
/// cizim:                <- sonraki HER satır bir piksel satırıdır (en fazla 64x64)
/// ....YYYY....
/// ..YY....YY..
/// ```
///
/// Çizim renkleri: R kırmızı, O turuncu, Y sarı, G yeşil, C camgöbeği, B mavi, P pembe, M mor,
/// W beyaz, K gri, N lacivert; '.', boşluk ve tanınmayan her karakter boş pikseldir.
/// `cizim` varsa o çizilir, yoksa `duygu`nun hazır yüzü. Bilinmeyen duygu -> sakin; bozuk satır yok sayılır.
fn parse_saziye(s: &str) -> Saziye {
    let mut z = Saziye::default();
    let mut lines = s.lines();
    while let Some(l) = lines.next() {
        let Some((k, v)) = l.split_once(':') else { continue };
        match k.trim() {
            "duygu" => z.mood = MOODS.iter().position(|m| *m == v.trim()).unwrap_or(0),
            "yazi" => z.text = v.trim().to_string(),
            "cizim" => {
                let row = |r: &str| r.chars().take(64).map(|ch| ch.to_ascii_uppercase()).map(|ch| if pal(ch).is_some() { ch } else { '.' }).collect::<String>();
                z.art = lines.by_ref().take(64).map(row).collect::<Vec<_>>().join("\n");
                break;
            }
            _ => {}
        }
    }
    if !z.art.contains(|ch| ch != '.' && ch != '\n') { z.art.clear(); }
    z
}

// ---------- çizim ----------

#[derive(Clone, Copy, PartialEq)]
struct R { x: i32, y: i32, w: i32, h: i32 }

impl R {
    fn inset(self, p: i32) -> R { R { x: self.x + p, y: self.y + p, w: self.w - 2 * p, h: self.h - 2 * p } }
    fn split_v(self, pct: i32) -> (R, R) {
        let h = self.h * pct / 100;
        (R { h, ..self }, R { y: self.y + h, h: self.h - h, ..self })
    }
    fn split_h(self, pct: i32) -> (R, R) {
        let w = self.w * pct / 100;
        (R { w, ..self }, R { x: self.x + w, w: self.w - w, ..self })
    }
}

fn mix(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let ch = |s: u32| {
        let (x, y) = (((a >> s) & 255) as f32, ((b >> s) & 255) as f32);
        ((x + (y - x) * t) as u32) << s
    };
    ch(16) | ch(8) | ch(0)
}

struct Canvas { w: i32, h: i32, px: Vec<u32>, clip: Option<R> }

impl Canvas {
    fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, col: u32) {
        let k = self.clip.unwrap_or(R { x: 0, y: 0, w: self.w, h: self.h });
        let (x0, y0, x1, y1) = (k.x.max(0), k.y.max(0), (k.x + k.w).min(self.w), (k.y + k.h).min(self.h));
        for yy in y.max(y0)..(y + h).min(y1) {
            let row = (yy * self.w) as usize;
            let (a, b) = (x.max(x0), (x + w).min(x1));
            if a < b { self.px[row + a as usize..row + b as usize].fill(col); }
        }
    }
    fn fill(&mut self, r: R, col: u32) { self.rect(r.x, r.y, r.w, r.h, col) }
    fn frame(&mut self, r: R, col: u32) {
        self.rect(r.x, r.y, r.w, 1, col);
        self.rect(r.x, r.y + r.h - 1, r.w, 1, col);
        self.rect(r.x, r.y, 1, r.h, col);
        self.rect(r.x + r.w - 1, r.y, 1, r.h, col);
    }
    fn circle(&mut self, cx: i32, cy: i32, r: i32, col: u32) {
        for dy in -r..=r {
            let dx = (((r * r - dy * dy) as f32) + r as f32 * 0.8).sqrt() as i32;
            self.rect(cx - dx, cy + dy, dx * 2 + 1, 1, col);
        }
    }
}

const PX: f32 = 16.0; // Pixellari'nin doğal ızgarası: 12 ascent + 4 descent
const CAP: i32 = 12;

// golge: gerçekçi temada çıplak foto üstündeki yazılara 1 noktalık sağ-alt cam gölge (üst baytlı renk)
// kayit: Some iken (gerçekçi tema) draw piksel basmaz, yazıyı listeye atar; `yazilar` ekran çözünürlüğünde yumuşak fontla basar.
// hiza (0 sol, 1 orta, 2 sağ) ve parilti yalnız kayıtta: yumuşak yazı pikseldekinden dar, kutusunda nereye otursun.
struct Text {
    font: fontdue::Font,
    cache: HashMap<char, (fontdue::Metrics, Vec<u8>)>,
    golge: Option<u32>,
    kayit: Option<Vec<Yazi>>,
    camlar: Vec<Cam>,
    ortu: Option<(R, usize, usize)>, // menü kutusu: kayıtlardaki ilk n yazı ve m cam onun altında kalır (kutunun içine basılmaz)
    hiza: u8,
    parilti: bool,
    kalin: bool, // kayıtta: SF Rounded 600 (sıcaklık), yoksa normal font
    hale: u8, // kayıtta: parıltılı yazının hâle gücü (0..255, varsayılan HALE)
    solma: bool, // kayıtta: yazı kırpmanın (c.clip) sağ kenarına doğru solarak biter
    balon: Option<(usize, usize)>, // kayıtta: büyük saat, `balonlar` bu kadran ve tonla çizer (rakam görselleri + yansıma)
    kadran: (usize, usize), // seçili KADRANLAR (K tuşu) ve TONLAR (L tuşu) sırası
    olcek: f32, // kayıtta ek küçültme (gerçekçi tema, dar kutular): yazı kutusunda ortalı küçülür
}

/// Kayıtlı cam panel: canvas kutusu, o anki clip, kenar rengi (üst bayt geçirgenlik), köşe yarıçapı (nokta), üst parlaklık.
#[derive(Clone, Copy, PartialEq)]
struct Cam { r: R, clip: Option<R>, kenar: u32, yaricap: f32, parlak: bool, golge_yalniz: bool }

/// Kayıtlı yazı: canvas koordinatında piksel kutusu (x, y büyük harf üstü, w genişlik) ve çizim ayarları.
#[derive(Clone, PartialEq)]
struct Yazi { s: String, x: i32, y: i32, w: i32, k: i32, top: u32, bot: u32, golge: Option<u32>, clip: Option<R>, hiza: u8, parilti: bool, kalin: bool, hale: u8, olcek: f32, solma: bool, balon: Option<(usize, usize)> }

impl Text {
    fn yeni(font: fontdue::Font) -> Text { Text { font, cache: HashMap::new(), golge: None, kayit: None, camlar: vec![], ortu: None, hiza: 0, parilti: false, kalin: false, hale: HALE, olcek: 1.0, solma: false, balon: None, kadran: (0, 0) } }
    /// Cam panelin kenarı: kayıtta ekran çözünürlüğünde yuvarlak köşe + ince kenar (+ üst parlaklık), yoksa piksel çerçeve.
    fn cam(&mut self, c: &mut Canvas, r: R, kenar: u32, yaricap: f32, parlak: bool) {
        if self.kayit.is_some() { self.camlar.push(Cam { r, clip: c.clip, kenar, yaricap, parlak, golge_yalniz: false }) } else { c.frame(r, kenar) }
    }
    /// Kayıtta yalnız dış gölge: cam, kenar ve kırılma yok (kayan kartların sabit yuvası).
    fn golge(&mut self, c: &Canvas, r: R) {
        if self.kayit.is_some() { self.camlar.push(Cam { r, clip: c.clip, kenar: 0, yaricap: KOSE, parlak: false, golge_yalniz: true }) }
    }
    /// Bir sonraki draw'ı geçici hizayla çağırır.
    fn hizali(&mut self, hiza: u8, c: &mut Canvas, s: &str, x: i32, y: i32, k: i32, top: u32, bot: u32) -> i32 {
        let h = std::mem::replace(&mut self.hiza, hiza);
        let e = self.draw(c, s, x, y, k, top, bot);
        self.hiza = h;
        e
    }
    fn glyph(&mut self, ch: char) -> &(fontdue::Metrics, Vec<u8>) {
        let f = &self.font;
        self.cache.entry(ch).or_insert_with(|| f.rasterize(ch, PX))
    }
    fn adv(&mut self, ch: char) -> i32 { if ikon_mu(ch) { CAP + 2 } else { self.glyph(ch).0.advance_width.round() as i32 } }
    fn width(&mut self, s: &str, k: i32) -> i32 { s.chars().map(|c| self.adv(c)).sum::<i32>() * k }
    fn fit(&mut self, s: &str, w: i32, h: i32) -> i32 { (w / self.width(s, 1).max(1)).min(h / 16).max(1) }

    /// `y` büyük harf üst hizası; renk üstten alta geçişli; k>=2 ise gölgeli.
    fn draw(&mut self, c: &mut Canvas, s: &str, x: i32, y: i32, k: i32, top: u32, bot: u32) -> i32 {
        let golge = self.golge;
        if self.kayit.is_some() {
            let w = self.width(s, k);
            let golge = golge.or((k >= 2).then_some(0x50_000000));
            let y_ = Yazi { s: s.to_string(), x, y, w, k, top, bot, golge, clip: c.clip, hiza: self.hiza, parilti: self.parilti, kalin: self.kalin, hale: self.hale, olcek: self.olcek, solma: self.solma, balon: self.balon };
            self.kayit.as_mut().unwrap().push(y_);
            return x + w;
        }
        let passes: &[(i32, bool)] = if golge.is_some() { &[(1, true), (0, false)] } else if k >= 2 { &[((k / 3).max(1), true), (0, false)] } else { &[(0, false)] };
        let mut end = x;
        for &(off, shadow) in passes {
            let mut pen = x;
            for ch in s.chars() {
                let (m, bmp) = self.glyph(ch);
                // fontta ":" alta yakın, rakam yüksekliğinde ortala
                let gy = if ch == ':' { (CAP - m.height as i32) / 2 } else { CAP - m.height as i32 - m.ymin };
                for r in 0..m.height {
                    for col in 0..m.width {
                        if bmp[r * m.width + col] > 127 {
                            let py = gy + r as i32;
                            let mut color = mix(top, bot, py as f32 / (CAP - 1) as f32);
                            if shadow { color = golge.unwrap_or(mix(color, 0, 0.75)); }
                            c.rect(pen + (m.xmin + col as i32) * k + off, y + py * k + off, k, k, color);
                        }
                    }
                }
                pen += m.advance_width.round() as i32 * k;
            }
            end = pen;
        }
        end
    }
    fn center(&mut self, c: &mut Canvas, s: &str, r: R, k: i32, top: u32, bot: u32) {
        let w = self.width(s, k);
        self.hizali(1, c, s, r.x + (r.w - w) / 2, r.y + (r.h - CAP * k) / 2, k, top, bot);
    }
}

/// Gerçekçi temanın yumuşak fontu: gömülü Nunito Bold (OFL, assets/Nunito-OFL.txt), yalnız gerçekçi temada parse edilir.
static NUNITO: &[u8] = include_bytes!("../assets/Nunito-Bold.ttf");
/// Lucide (ISC, assets/Lucide-LICENSE.txt): çizgisel, yuvarlak uçlu ikon fontu, yalnız kullanılan glifler
/// (tools/lucide_alt.py ile lucide-static font/lucide.ttf'ten). Yazıda özel kullanım alanı (U+E000..U+F8FF)
/// karakterleri bu fonttan çizilir; yeni ikon eklerken alt kümeyi yeniden üret ve `L_HEPSI`'ne ekle.
static IKON_FONT: &[u8] = include_bytes!("../assets/lucide-subset.ttf");
const L_GUNES: &str = "\u{e178}"; // sun
const L_AY: &str = "\u{e11e}"; // moon
const L_BULUT_GUNES: &str = "\u{e216}"; // cloud-sun
const L_BULUT_AY: &str = "\u{e215}"; // cloud-moon
const L_BULUT: &str = "\u{e088}"; // cloud
const L_SIS: &str = "\u{e214}"; // cloud-fog
const L_CISENTI: &str = "\u{e08a}"; // cloud-drizzle
const L_YAGMUR: &str = "\u{e08e}"; // cloud-rain
const L_KAR: &str = "\u{e090}"; // cloud-snow
const L_FIRTINA: &str = "\u{e08c}"; // cloud-lightning
const L_RUZGAR: &str = "\u{e1b0}"; // wind
const L_PARA: &str = "\u{e052}"; // banknote
const L_KALP: &str = "\u{e0f2}"; // heart
const L_KOD: &str = "\u{e562}"; // message-circle-code
const L_BOCEK: &str = "\u{e20c}"; // bug
const L_TIK: &str = "\u{e226}"; // circle-check
const IKON_KONUM: &str = "\u{e111}"; // map-pin
const IKON_TAKVIM: &str = "\u{e063}"; // calendar
const L_VIDEO: &str = "\u{e1a5}"; // video
const L_KISILER: &str = "\u{e1a4}"; // users
// dönen kartların alt satırları ve okları
const L_ACIK: &str = "\u{e4b0}"; // circle-dashed
const L_COMMIT: &str = "\u{e0e3}"; // git-commit-horizontal
const L_KLASOR: &str = "\u{e0d7}"; // folder
const L_NABIZ: &str = "\u{e038}"; // activity
const L_UYARI: &str = "\u{e193}"; // triangle-alert
const L_ALTIN: &str = "\u{e097}"; // coins
const L_DOLAR: &str = "\u{e0b1}"; // dollar-sign
const L_EURO: &str = "\u{e0b8}"; // euro
const L_GULEN: &str = "\u{e164}"; // smile
const L_YUKARI: &str = "\u{e191}"; // trending-up
const L_ASAGI: &str = "\u{e190}"; // trending-down
#[cfg(test)]
const L_HEPSI: [&str; 31] = [L_GUNES, L_AY, L_BULUT_GUNES, L_BULUT_AY, L_BULUT, L_SIS, L_CISENTI, L_YAGMUR, L_KAR, L_FIRTINA,
    L_RUZGAR, L_PARA, L_KALP, L_KOD, L_BOCEK, L_TIK, IKON_KONUM, IKON_TAKVIM, L_VIDEO, L_KISILER,
    L_ACIK, L_COMMIT, L_KLASOR, L_NABIZ, L_UYARI, L_ALTIN, L_DOLAR, L_EURO, L_GULEN, L_YUKARI, L_ASAGI];
fn ikon_mu(ch: char) -> bool { ('\u{e000}'..='\u{f8ff}').contains(&ch) }

struct Yazici {
    font: fontdue::Font,
    kalin: Option<fontdue::Font>, // SF Rounded 600 (install.sh üretir); yoksa kalın yazılar da `font`la
    agir: bool, // şu an basılan yazı kalın mı: glyph/hale önbelleği bunu anahtara katar
    ikon: fontdue::Font,
    oran: f32, // yumuşak fontta büyük harf yüksekliği / px
    pcap: f32, // Pixellari'de büyük harf yüksekliği (nokta, PX'te)
    cache: HashMap<(char, u32, bool), (fontdue::Metrics, Vec<u8>, Vec<u8>, usize)>, // (metrik, kaplama, gölge bulanığı, bulanık payı)
    hale: HashMap<(char, u32, bool), (Vec<u8>, usize)>, // neon hâlesi: geniş bulanık, yalnız parıltılı yazılarda, glif başına bir kez
}

impl Yazici {
    fn yukle(piksel: &fontdue::Font) -> Yazici {
        // SF Rounded 500: Apple fontu repoya gömülmez, install.sh sistemdeki değişken fonttan orta kalın kopyasını üretir; yoksa Nunito
        // ligatür/alternatif glifler yüklenmez: yalnız karakterle çiziliyor, font başına ~4 MB
        let ayar = || fontdue::FontSettings { load_substitutions: false, ..Default::default() };
        let oku = |ad: &str| std::fs::read(ayar_yolu().with_file_name(ad)).ok().and_then(|b| fontdue::Font::from_bytes(b, ayar()).ok());
        let font = oku("sf_rounded.ttf").unwrap_or_else(|| fontdue::Font::from_bytes(NUNITO, ayar()).expect("Nunito-Bold.ttf"));
        let oran = font.metrics('H', 100.0).height as f32 / 100.0;
        let ikon = fontdue::Font::from_bytes(IKON_FONT, Default::default()).expect("lucide-subset.ttf");
        Yazici { font, kalin: oku("sf_rounded_600.ttf"), agir: false, ikon, oran, pcap: piksel.metrics('H', PX).height as f32, cache: HashMap::new(), hale: HashMap::new() }
    }

    fn glyph(&mut self, ch: char, px: u32) -> &(fontdue::Metrics, Vec<u8>, Vec<u8>, usize) {
        // ponytail: boyutlar sabit kümeden gelir ama sığdırma küçültmesi çeşitlendirir; büyürse topluca sil
        if self.cache.len() > 1500 { self.cache.clear(); self.hale.clear(); }
        let f = yazi_fontu(&self.ikon, &self.kalin, &self.font, self.agir, ch);
        self.cache.entry((ch, px, self.agir)).or_insert_with(|| {
            let (m, b) = f.rasterize(ch, px as f32);
            let r = (px as usize / 40).max(1);
            let bl = bulanik(&m, &b, r);
            (m, b, bl, 2 * r)
        })
    }

    /// Glifin geniş neon hâlesini (bulanık kaplama, pay ile) önbelleğe alır.
    fn hale(&mut self, ch: char, px: u32) {
        self.glyph(ch, px);
        let a = (ch, px, self.agir);
        if self.hale.contains_key(&a) { return; }
        let (m, b, ..) = &self.cache[&a];
        // dar ve soluk hâle (maketteki kadar ince): rakamın kenarı net kalsın
        let r = (px as usize / 28).max(2);
        let h = (bulanik(m, b, r), 2 * r);
        self.hale.insert(a, h);
    }

    /// Sığdırma genişliği: her rakam en geniş rakam sayılır. Tek tek basılan saat rakamlarında dar "1" diğerlerinden
    /// büyük çıkıyordu; böylece aynı kutudaki her rakam aynı boyda olur.
    /// Yalnız ölçü: glif rasterlenmez, önbelleğe girmez.
    fn sigdirma(&self, s: &str, px: u32) -> f32 {
        let rakam = self.rakam(px);
        s.chars().map(|ch| if ch.is_ascii_digit() { rakam } else { self.en(ch, px) }).sum()
    }
    fn en(&self, ch: char, px: u32) -> f32 { yazi_fontu(&self.ikon, &self.kalin, &self.font, self.agir, ch).metrics(ch, px as f32).advance_width }
    fn rakam(&self, px: u32) -> f32 { ('0'..='9').map(|d| self.en(d, px)).fold(0.0, f32::max) }
}

fn yazi_fontu<'a>(ikon: &'a fontdue::Font, kalin: &'a Option<fontdue::Font>, font: &'a fontdue::Font, agir: bool, ch: char) -> &'a fontdue::Font {
    if ikon_mu(ch) { ikon } else if agir { kalin.as_ref().unwrap_or(font) } else { font }
}

/// Glif kaplamasının iki geçişli kutu bulanığı (çadır profil), her yönde 2r pay; kayan toplamla O(piksel).
fn bulanik(m: &fontdue::Metrics, b: &[u8], r: usize) -> Vec<u8> {
    let p = 2 * r;
    let (w, h) = (m.width + 2 * p, m.height + 2 * p);
    let mut a = vec![0u32; w * h];
    for y in 0..m.height { for x in 0..m.width { a[(y + p) * w + x + p] = b[y * m.width + x] as u32; } }
    let n = 2 * r as u32 + 1;
    let mut tmp = vec![0u32; w.max(h)];
    for _ in 0..2 {
        // satır ve sütun: (başlangıç, adım, uzunluk) ile aynı kayan toplam
        for (sayi, adim, uzun, dis) in [(h, 1, w, w), (w, w, h, 1)] {
            for q in 0..sayi {
                let o = q * dis;
                let mut s: u32 = (0..=r.min(uzun - 1)).map(|j| a[o + j * adim]).sum();
                for x in 0..uzun {
                    tmp[x] = s / n;
                    if x + r + 1 < uzun { s += a[o + (x + r + 1) * adim]; }
                    if x >= r { s -= a[o + (x - r) * adim]; }
                }
                for x in 0..uzun { a[o + x * adim] = tmp[x]; }
            }
        }
    }
    a.into_iter().map(|v| v.min(255) as u8).collect()
}

/// Kaplama bitmap'ini (bw genişlik) ekran tamponuna (o, genişlik ow) gx,gy'ye, kırpma kutusu k [x0,y0,x1,y1] içinde
/// satır rengi `renk(y)` ve alfa (0..255) ile karıştırır.
/// sol: (bitiş x, genişlik) solma; genişlik 0 ise yok, varsa bitişe yaklaştıkça saydamlaşır
fn bas(o: &mut [u32], ow: i32, k: [i32; 4], bmp: &[u8], bw: usize, gx: i32, gy: i32, renk: &dyn Fn(i32) -> u32, alfa: u32, sol: (i32, i32)) {
    if bw == 0 { return; }
    let bh = (bmp.len() / bw) as i32;
    for yy in gy.max(k[1])..(gy + bh).min(k[3]) {
        let col = renk(yy);
        let satir = &bmp[(yy - gy) as usize * bw..][..bw];
        for xx in gx.max(k[0])..(gx + bw as i32).min(k[2]) {
            let mut a = satir[(xx - gx) as usize] as u32 * alfa / 255;
            if sol.1 > 0 { a = a * (sol.0 - xx).clamp(0, sol.1) as u32 / sol.1 as u32; }
            if a > 0 {
                let d = &mut o[(yy * ow + xx) as usize];
                *d = karis(*d, col, a);
            }
        }
    }
}

/// Cam panelleri ekran çözünürlüğünde bitirir: köşe dışı alttaki katmana döner (yuvarlak köşe, kenar yumuşak),
/// ince kenar çizgisi ve üstte hafif parlaklık. Yalnız kenar bandı gezilir.
/// k'nin o dışında kalan parçaları (en fazla 4 dikdörtgen); örtüşme yoksa k'nin kendisi.
fn disla(k: [i32; 4], o: Option<[i32; 4]>) -> Vec<[i32; 4]> {
    let Some(o) = o.filter(|o| o[0] < k[2] && o[2] > k[0] && o[1] < k[3] && o[3] > k[1]) else { return vec![k] };
    [[k[0], k[1], k[2], o[1]], [k[0], o[3], k[2], k[3]], [k[0], o[1].max(k[1]), o[0], o[3].min(k[3])], [o[2], o[1].max(k[1]), k[2], o[3].min(k[3])]]
        .into_iter().filter(|q| q[0] < q[2] && q[1] < q[3]).collect()
}

/// ortu: (ekran dikdörtgeni, n): listedeki ilk n öğe bu dikdörtgenin içine basılmaz (üstünde menü var).
fn camlar(f: &mut Foto, c: &Canvas, l: &[Cam], dot: i32, r: [i32; 4], kay: (i32, i32), ortu: Option<([i32; 4], usize)>) {
    let (ow, oh) = (f.w, f.h);
    for (n, cm) in l.iter().enumerate() {
        let (x0, y0, x1, y1) = (cm.r.x * dot - kay.0, cm.r.y * dot - kay.1, (cm.r.x + cm.r.w) * dot - kay.0, (cm.r.y + cm.r.h) * dot - kay.1);
        let mut k = [r[0].max(0).max(x0), r[1].max(0).max(y0), r[2].min(ow).min(x1), r[3].min(oh).min(y1)];
        if let Some(q) = cm.clip {
            k = [k[0].max(q.x * dot - kay.0), k[1].max(q.y * dot - kay.1), k[2].min((q.x + q.w) * dot - kay.0), k[3].min((q.y + q.h) * dot - kay.1)];
        }
        // kart gölgesi: büyük kartların altında, biraz aşağı kaymış geniş yumuşak koyuluk (panel dışında). En çok sg + dot
        // (4 nokta) uzanır, ARA'dan kısa: komşu kartın camına düşmez
        let golgeli = cm.yaricap >= KOSE && cm.clip.is_none();
        let sg = 3 * dot;
        let ge = (x0, y0 + dot, x1, y1 + dot, cm.yaricap * dot as f32);
        // gölgenin (x, y)'deki karartma çarpanı (256 = yok)
        let golge = |x: i32, y: i32| {
            let (d, ..) = cam_sdf(ge, x as f32 + 0.5, y as f32 + 0.5);
            let a = (1.0 - (d + sg as f32 * 0.3) / (sg as f32 * 1.3)).clamp(0.0, 1.0).powi(2);
            256 - (a * 45.0) as u32
        };
        if golgeli {
            let g = [r[0].max(0).max(x0 - sg), r[1].max(0).max(y0), r[2].min(ow).min(x1 + sg), r[3].min(oh).min(y1 + sg + dot)];
            for y in g[1]..g[3] {
                let mut x = g[0];
                while x < g[2] {
                    // panelin içi atlanır (yalnız dış bant gezilir); köşe yayının dışını normal camda köşe döngüsü
                    // gölgeler, yalnız gölge camında (köşe döngüsü yok) burada
                    if x >= x0 && x < x1 && y >= y0 && y < y1 {
                        let rad = cm.yaricap * dot as f32;
                        let kose = cm.golge_yalniz && ((y as f32) < y0 as f32 + rad || (y as f32) >= y1 as f32 - rad);
                        if !kose { x = x1; continue; }
                        if (x as f32) >= x0 as f32 + rad && (x as f32) < x1 as f32 - rad { x = (x1 as f32 - rad).ceil() as i32; continue; }
                        if cam_sdf((x0, y0, x1, y1, rad), x as f32 + 0.5, y as f32 + 0.5).0 < 0.0 { x += 1; continue; }
                    }
                    let g = golge(x, y);
                    if g < 256 { let i = (y * ow + x) as usize; f.cikis[i] = carp(f.cikis[i], g); }
                    x += 1;
                }
            }
        }
        if cm.golge_yalniz || k[0] >= k[2] || k[1] >= k[3] { continue; }
        let rad = cm.yaricap * dot as f32;
        let (cx, cy, hw, hh) = ((x0 + x1) as f32 / 2.0, (y0 + y1) as f32 / 2.0, (x1 - x0) as f32 / 2.0, (y1 - y0) as f32 / 2.0);
        let ust = if cm.parlak { dot as f32 * 1.5 } else { 0.0 };
        let bant = rad.max(ust) as i32 + 3;
        let (kc, ka) = (cm.kenar & 0xffffff, 255 - (cm.kenar >> 24));
        for k in disla(k, ortu.filter(|o| n < o.1).map(|o| o.0)) {
        for y in k[1]..k[3] {
            let tum = y < y0 + bant || y >= y1 - bant;
            let parca = [(k[0], if tum { k[2] } else { k[2].min(x0 + bant) }), (if tum { k[2] } else { k[0].max(x1 - bant) }, k[2])];
            for (a, b) in parca {
                for x in a..b {
                    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                    let (qx, qy) = ((px - cx).abs() - (hw - rad), (py - cy).abs() - (hh - rad));
                    let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - rad;
                    let i = (y * ow + x) as usize;
                    let ic = (0.5 - d).clamp(0.0, 1.0);
                    let mut o = f.cikis[i];
                    if ic < 1.0 {
                        // köşe dışı: panelin dışındaki canvas pikseli (çoğu zaman çıplak foto) + foto
                        let dx = if px < cx { cm.r.x - 1 } else { cm.r.x + cm.r.w };
                        let dy = if py < cy { cm.r.y - 1 } else { cm.r.y + cm.r.h };
                        let p = c.px[(dy.clamp(0, c.h - 1) * c.w + dx.clamp(0, c.w - 1)) as usize];
                        // kutunun köşesi gölge döngüsünde atlandı: yayın dışı da gölgeyi alsın
                        let dis = piksel(p, f.hazir[i]);
                        let dis = if golgeli { carp(dis, golge(x, y)) } else { dis };
                        o = karis(dis, o, (ic * 255.0) as u32);
                    }
                    let kenar = (1.25 - (d + 1.0).abs()).clamp(0.0, 1.0);
                    if kenar > 0.0 { o = karis(o, kc, (kenar * ka as f32) as u32); }
                    if ust > 0.0 && d < 0.0 && py - (y0 as f32) < ust { o = karis(o, 0xffffff, ((1.0 - (py - y0 as f32) / ust) * 50.0 * ic) as u32); }
                    // liquid glass: kenarın içinde yumuşak ışık halkası
                    let halka = 2.5 * dot as f32;
                    if cm.parlak && d < 0.0 && d > -halka { o = karis(o, 0xffffff, ((1.0 + d / halka).powi(2) * 40.0 * ic) as u32); }
                    f.cikis[i] = o;
                }
            }
        }
        }
    }
}

/// Kayıtlı yazıları ekran tamponuna basar (canvas × dot - kay); r dışına ve yazının clip'i dışına taşmaz.
/// ortu: camlar'daki gibi, ilk n yazı menü kutusunun içine basılmaz.
fn yazilar(o: &mut [u32], ow: i32, oh: i32, y: &mut Yazici, l: &[Yazi], dot: i32, r: [i32; 4], kay: (i32, i32), ortu: Option<([i32; 4], usize)>) {
    let ekran = |x: i32, yy: i32| (x * dot - kay.0, yy * dot - kay.1);
    for (n, t) in l.iter().enumerate().filter(|(_, t)| t.balon.is_none()) {
        let (bx, by) = ekran(t.x, t.y);
        let (bw, bh) = (t.w * dot, 16 * t.k * dot);
        // kırpma: r ∩ clip ∩ ekran (gölge/parıltı kutudan biraz taşabilir, payı var)
        let pay = 6 * t.k * dot;
        let mut k = [r[0].max(0).max(bx - pay), r[1].max(0).max(by - pay), r[2].min(ow).min(bx + bw + pay), r[3].min(oh).min(by + bh + pay)];
        if let Some(c) = t.clip {
            let (x0, y0) = ekran(c.x, c.y);
            k = [k[0].max(x0), k[1].max(y0), k[2].min(x0 + c.w * dot), k[3].min(y0 + c.h * dot)];
        }
        if k[0] >= k[2] || k[1] >= k[3] { continue; }
        y.agir = t.kalin;
        // tek başına ikon (Lucide): em boyu CAP·k·olcek, kutunun dikey ortasında; yazı küçültmesi ve sığdırma uygulanmaz
        let tek_ikon = t.s.chars().count() == 1 && t.s.chars().all(ikon_mu);
        // boy: büyük harf yüksekliği piksel fonttakiyle aynı, kutuya sığmazsa küçülür
        let olcek = if t.k < 5 && !tek_ikon { YAZI } else { 1.0 } * t.olcek;
        let cap = y.pcap * (t.k * dot) as f32 * olcek;
        let mut px = if tek_ikon { ((CAP * t.k * dot) as f32 * olcek).round().max(6.0) as u32 } else { (cap / y.oran).round().max(6.0) as u32 };
        let g = y.sigdirma(&t.s, px);
        if g > bw as f32 && !tek_ikon { px = ((px as f32 * bw as f32 / g) as u32).max(6); }
        // rakamlar eşit genişlikte (tabular): sayı değişince yazı sağa sola kaymasın
        let g = y.sigdirma(&t.s, px);
        let rakam_w = y.rakam(px);
        let x0 = bx as f32 + match t.hiza { 1 => (bw as f32 - g) / 2.0, 2 => bw as f32 - g, _ => 0.0 };
        // piksel fontla aynı taban çizgisi; küçültülen yazı kutusunda dikey ortada kalsın
        // tek ikonda ust..taban (renk geçişi ve ikonun dikey ortası) kutunun ortasına oturur
        let taban = if tek_ikon { ((t.y * 2 + CAP * t.k) * dot) / 2 - kay.1 + (y.oran * px as f32 / 2.0) as i32 }
            else { (t.y + CAP * t.k) * dot - kay.1 - ((1.0 - olcek) * (CAP * t.k * dot) as f32 / 2.0) as i32 };
        let ust = taban as f32 - y.oran * px as f32;
        let (top, bot) = (t.top, t.bot);
        let renk = move |yy: i32| mix(top, bot, (yy as f32 - ust) / (taban as f32 - ust).max(1.0));
        let golge = t.golge.map(|c| (c & 0xffffff, 255 - (c >> 24)));
        let ofs = (dot / 3).clamp(1, 2);
        for k in disla(k, ortu.filter(|o| n < o.1).map(|o| o.0)) {
        // solma: kırpmanın sağ kenarındaki son ~1 satır boyu
        let sol = match (t.solma, t.clip) { (true, Some(c)) => (ekran(c.x + c.w, 0).0, CAP * dot), _ => (0, 0) };
        let mut pen = x0;
        for ch in t.s.chars() {
            // önce önbelleğe al, sonra iki alanı birlikte salt okunur kullan
            if t.parilti { y.hale(ch, px); } else { y.glyph(ch, px); }
            let Some((m, b, bl, rr)) = y.cache.get(&(ch, px, y.agir)) else { continue };
            // ':' Russo One'da tabana yakın: büyük harf yüksekliğinin dikey ortasına (piksel fonttaki gibi); hâle ve gölge de onunla
            let gy = if ch == ':' || ikon_mu(ch) { ((ust + taban as f32 - m.height as f32) / 2.0).round() as i32 } else { taban - m.ymin - m.height as i32 };
            let (gx, ilerle) = if ch.is_ascii_digit() { ((pen + (rakam_w - m.advance_width) / 2.0).round() as i32 + m.xmin, rakam_w) } else { (pen.round() as i32 + m.xmin, m.advance_width) };
            pen += ilerle;
            if m.width == 0 { continue; }
            if let Some((hb, hp)) = y.hale.get(&(ch, px, y.agir)).filter(|_| t.parilti) {
                // neon: rengin geniş yumuşak hâlesi, yazıyla aynı dikey gradyan
                bas(o, ow, k, hb, m.width + 2 * hp, gx - *hp as i32, gy - *hp as i32, &renk, t.hale as u32, sol);
            }
            if let Some((gc, ga)) = golge {
                bas(o, ow, k, bl, m.width + 2 * rr, gx - *rr as i32 + ofs, gy - *rr as i32 + ofs, &|_| gc, ga, sol);
            }
            // tek karakterde rengin üst baytı saydamlık (0 opak)
            bas(o, ow, k, b, m.width, gx, gy, &renk, if t.s.chars().count() == 1 { 255 - (top >> 24) } else { 255 }, sol);
        }
        }
    }
}

/// Gerçekçi tema hava ikonu (Lucide): glif (gun: gündüz/gece) ve üstten alta renk (acik: kart açık cam). Glif tek parça olduğu için güneş/ay üstte, bulut ve
/// yağış altta kalacak şekilde dikey geçişle boyanır. Gece koyu camda açık renkler; gündüz açık camda beyaz bulut
/// kaybolduğu için bulut kısmı lacivert.
fn hava_ikon(code: i64, gun: bool, acik: bool) -> (&'static str, u32, u32) {
    let (gunes, lac) = (0xffa31a, 0x2a3f80);
    let (bulut, yagmur, kar, firtina) = if acik { ((0x5a6585, lac), (lac, 0x3a8bff), (lac, 0x0f5f8a), (lac, 0x8a6aff)) }
        else { ((0xffffff, 0xb8c4dc), (0x9fd0ff, 0x3a8bff), (0xffffff, 0xa8d8ff), (0xd8c8ff, 0x8a6aff)) };
    let (g, (a, b)) = match code {
        0 | 1 if !gun => (L_AY, (0xfff0b0, 0xf5c84a)),
        0 => (L_GUNES, (0xffd54a, gunes)),
        // parçalı: üstte güneş/ay rengi, altta bulut
        1 | 2 => if gun { (L_BULUT_GUNES, (gunes, if acik { 0x7cc0f5 } else { 0xe8eef8 })) } else { (L_BULUT_AY, (0xfff0b0, if acik { lac } else { 0xb8c4dc })) },
        45 | 48 => (L_SIS, bulut),
        51 | 53 | 61 | 80 => (L_CISENTI, yagmur),
        51..=67 | 80..=82 => (L_YAGMUR, yagmur),
        71..=77 | 85 | 86 => (L_KAR, kar),
        95.. => (L_FIRTINA, firtina),
        _ => (L_BULUT, bulut),
    };
    (g, a, b)
}

/// Metni `w` genişliğe kelime kelime böler, en fazla `max` satır; sığmayan uzun kelime harften bölünür, fazlası atılır.
fn wrap(s: &str, w: i32, max: usize, mut adv: impl FnMut(char) -> i32) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let (mut cur, mut cw) = (String::new(), 0);
    for word in s.split_whitespace() {
        let ww: i32 = word.chars().map(&mut adv).sum();
        let sp = if cur.is_empty() { 0 } else { adv(' ') };
        if !cur.is_empty() && cw + sp + ww > w {
            out.push(std::mem::take(&mut cur));
            cw = 0;
        } else if !cur.is_empty() {
            cur.push(' ');
            cw += sp;
        }
        for ch in word.chars() {
            let a = adv(ch);
            if cw + a > w && !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
                cw = 0;
            }
            cur.push(ch);
            cw += a;
        }
    }
    if !cur.is_empty() { out.push(cur); }
    out.truncate(max);
    out
}

// ---------- kartlar: Şaziye bir şey yazmıyorken Şaziye alanında kayarak döner ----------

const KART_MS: i64 = 12000; // kart başına süre (kayma 1.4 Mpx cam kart, 30 fps: 8 sn çok sıktı)
const KAYMA_MS: i64 = 400; // sondaki kayma animasyonu (30 fps, 12 kare)

/// 12x12 piksel ikonlar (pal() harfleri).
const IKON_PARA: [&str; 12] = [
    "....OOOO....", "..OOYYYYOO..", ".OYYWWYYYYO.", ".OYWYYYYYYO.", "OYYYYYYYYYYO", "OYYYKYYKYYYO",
    "OYYYKYYKYYYO", "OYYPYYYYPYYO", ".OYYYKKYYYO.", ".OYYYYYYYYO.", "..OOYYYYOO..", "....OOOO....",
];
const IKON_KALP: [&str; 12] = [
    "............", ".PPP....PPP.", "PPWPP..PPPPP", "PWPPPPPPPPPP", "PPPPPPPPPPPP", "PPPKPPPPKPPP",
    ".PPKPPPPKPP.", "..PPPKKPPP..", "...PPPPPP...", "....PPPP....", ".....PP.....", "............",
];
const IKON_KOD: [&str; 12] = [
    "............", ".KKKKKKKKKK.", ".KCCCCCCCCK.", ".KCNCCCCNCK.", ".KCNCCCCNCK.", ".KCCCCCCCCK.",
    ".KCCCNNCCCK.", ".KCCCCCCCCK.", ".KKKKKKKKKK.", "KKKKKKKKKKKK", "KWWWWWWWWWWK", "KKKKKKKKKKKK",
];
const IKON_BOCEK: [&str; 12] = [
    "..K......K..", "...K....K...", "....KKKK....", "...KWKKWK...", "..RRRKKRRR..", ".RRKRKKRKRR.",
    ".RKKRKKRKKR.", ".RRRRKKRRRR.", ".RKRRKKRRKR.", "..RRRKKRRR..", "...RRKKRR...", "....RRRR....",
];
const IKON_TIK: [&str; 12] = [
    "....KKKK....", ".BBBKBBKBBB.", ".BWWWWWWWWB.", ".BWWWWWWWGB.", ".BWWWWWWGGB.", ".BWGWWWGGWB.",
    ".BWGGWGGWWB.", ".BWWGGGWWWB.", ".BWWWGWWWWB.", ".BWWWWWWWWB.", ".BWWWWWWWWB.", ".BBBBBBBBBB.",
];

/// 6109.92 -> "6.110", 50.45 -> "50,45" (Türkçe binlik/ondalık).
fn tr_sayi(x: f64, ondalik: usize) -> String {
    let m = format!("{:.*}", ondalik, x.abs());
    let (tam, kes) = m.split_once('.').map_or((m.as_str(), ""), |(a, b)| (a, b));
    let mut t = String::new();
    for (i, ch) in tam.chars().enumerate() {
        if i > 0 && (tam.len() - i) % 3 == 0 { t.push('.'); }
        t.push(ch);
    }
    if !kes.is_empty() { t.push(','); t.push_str(kes); }
    if x < 0.0 { format!("-{t}") } else { t }
}

/// Aura: olumlu sinyallerin ve olumsuzların tersinin ortalaması (0-100).
fn aura(d: &Value) -> Option<(i64, &'static str)> {
    let s = &d["sinyaller"];
    let g = |k: &str| s[k].as_f64();
    let p = (g("merak")? + g("odul")? + g("denge")? + g("empati")? + (100.0 - g("uzuntu")?) + (100.0 - g("hayal_kirikligi")?)) / 6.0;
    let ad = match d["baskin"].as_str().unwrap_or("") {
        "merak" => "meraklı", "odul" => "keyifli", "denge" => "dengede", "uzuntu" => "hüzünlü",
        "hayal_kirikligi" => "biraz bozuk", "empati" => "şefkatli", _ => "sakin",
    };
    Some((p.round() as i64, ad))
}

/// Kart içeriği: ikon (piksel tema 12x12, gerçekçi tema Lucide), başlık, büyük değer, alt satırlar (metin, ok).
/// ok: 0 yok; 1/-1 yukarı yeşil / aşağı kırmızı (piyasa); 2/-2 yukarı kırmızı / aşağı yeşil (hata); 9 kırmızı yazı (kritik).
struct Kart { ikon: &'static [&'static str; 12], mikon: &'static str, baslik: &'static str, buyuk: String, alt: Vec<(&'static str, String, i8)>, cubuk: Vec<(f32, u32)> }

fn kart_listesi(d: &Data, z: &Saziye) -> Vec<Kart> {
    let mut l = vec![];
    if let Some(p) = &d.piyasa {
        let yon = |c: f64| if c > 0.05 { 1 } else if c < -0.05 { -1 } else { 0 };
        l.push(Kart { ikon: &IKON_PARA, mikon: L_PARA, baslik: "PİYASA", buyuk: String::new(), cubuk: vec![], alt: vec![
            (L_ALTIN, tr_sayi(p[0].0, 0), yon(p[0].1)),
            (L_DOLAR, tr_sayi(p[1].0, 2), yon(p[1].1)),
            (L_EURO, tr_sayi(p[2].0, 2), yon(p[2].1)),
        ] });
    }
    if let Some((a, ad)) = aura(&z.duygu) {
        let s = &z.duygu["sinyaller"];
        let cubuk = [("merak", CYAN), ("odul", YELLOW), ("denge", 0x2ee87a), ("empati", PINK), ("uzuntu", 0x3a8bff), ("hayal_kirikligi", 0xff3b5c)]
            .iter().map(|(k, col)| (s[*k].as_f64().unwrap_or(0.0) as f32 / 100.0, *col)).collect();
        l.push(Kart { ikon: &IKON_KALP, mikon: L_KALP, baslik: "AURA", buyuk: a.to_string(), cubuk, alt: vec![(L_GULEN, ad.into(), 0)] });
    }
    let b = &z.bilgi;
    if let Some(n) = b["commit"]["adet"].as_i64() {
        l.push(Kart { ikon: &IKON_KOD, mikon: L_KOD, baslik: "DÜN", buyuk: n.to_string(), cubuk: vec![],
            alt: vec![(L_COMMIT, "commit".into(), 0), (L_KLASOR, format!("{} projede", b["commit"]["proje"].as_i64().unwrap_or(0)), 0)] });
    }
    if let (Some(n), Some(o)) = (b["loki"]["son"].as_i64(), b["loki"]["ort"].as_i64()) {
        let yon = if n as f64 > o as f64 * 1.1 { 2 } else if (n as f64) < o as f64 * 0.9 { -2 } else { 0 };
        let mut alt = vec![(L_BOCEK, "hata".into(), 0), (L_NABIZ, format!("ort {o}"), yon)];
        if let Some(k) = b["loki"]["critical"].as_i64().filter(|&k| k > 0) { alt.push((L_UYARI, format!("{k} kritik"), 9)); }
        l.push(Kart { ikon: &IKON_BOCEK, mikon: L_BOCEK, baslik: "LOKİ", buyuk: n.to_string(), cubuk: vec![], alt });
    }
    if let Some(n) = b["clickup"]["biten"].as_i64() {
        l.push(Kart { ikon: &IKON_TIK, mikon: L_TIK, baslik: "BU HAFTA", buyuk: n.to_string(), cubuk: vec![],
            alt: vec![(L_TIK, "iş bitti".into(), 0), (L_ACIK, format!("{} açık", b["clickup"]["acik"].as_i64().unwrap_or(0)), 0)] });
    }
    l
}

/// Kayma: o anki kart ve kayma oranı (0 = sabit). Hem çizim hem kare hızı bunu kullanır.
fn kart_zamani(ms: i64, n: usize) -> (usize, f32) {
    let i = (ms / KART_MS) as usize % n.max(1);
    let f = ms % KART_MS;
    let x = if f > KART_MS - KAYMA_MS { (f - (KART_MS - KAYMA_MS)) as f32 / KAYMA_MS as f32 } else { 0.0 };
    (i, x * x * (3.0 - 2.0 * x)) // yumuşak başla/bitir
}

/// İkonun 144 pal() harfi, satır satır; gece kalp mora döner.
fn ikon_dizi(rows: &[&str; 12], gece: bool) -> String {
    let kalp = gece && rows[1] == IKON_KALP[1];
    rows.concat().chars().map(|ch| if kalp && ch == 'P' { 'M' } else { ch }).collect()
}

fn ikon(c: &mut Canvas, rows: &[&str; 12], x: i32, y: i32, k: i32, gece: bool) {
    for (i, ch) in ikon_dizi(rows, gece).chars().enumerate() {
        if let Some(col) = pal(ch) { c.rect(x + (i % 12) as i32 * k, y + (i / 12) as i32 * k, k, k, col); }
    }
}

/// Kartları çizer; gösterilecek kart yoksa false (Şaziye'nin yüzü çizilir).
/// gun: gündüz renkleri; gercek: fotoğraf temasında zemin ve noktalar cam.
fn kartlar(c: &mut Canvas, t: &mut Text, d: &Data, z: &Saziye, s: R, now: DateTime<Local>, gun: bool, gercek: bool) -> bool {
    let l = kart_listesi(d, z);
    if l.is_empty() { return false; }
    let (i, kay) = kart_zamani(now.timestamp_millis(), l.len());
    let off = (kay * (s.w + 4) as f32) as i32;
    // gerçekçi: kayan kartlar clip'li olduğu için gölge almaz; yuvaya sabit, yalnız gölge veren saydam cam
    if gercek { t.golge(c, s); }
    c.clip = Some(s);
    for (j, dx) in [(i, -off), ((i + 1) % l.len(), s.w + 4 - off)] {
        if dx >= s.w + 4 { continue; }
        kart(c, t, &l[j], R { x: s.x + dx, ..s }, gun, now, gercek);
    }
    c.clip = None;
    // sayfa noktaları: piksel temada kare; gerçekçi temada yuvarlak (yazı fontunun "•" glifi), aktif kartın vurgu
    // renginde (nane), pasifler aynı tonun kart zeminine karışmış soluk hali
    let y = s.y + s.h - 7;
    let x0 = s.x + (s.w - (l.len() as i32 * 6 - 2)) / 2;
    let aktif = if kay > 0.5 { (i + 1) % l.len() } else { i };
    for j in 0..l.len() {
        if gercek {
            let nane = if gun { NANE_K.0 } else { NANE.0 };
            let col = if j == aktif { nane } else { if gun { mix(nane, 0xe8eef6, 0.35) } else { mix(nane, 0x1a2040, 0.6) } };
            t.olcek = NOKTA;
            t.center(c, "•", R { x: x0 + j as i32 * 6 - 1, y: y - 9, w: 6, h: CAP }, 1, col, col);
            t.olcek = 1.0;
            continue;
        }
        let col = if j == aktif { if gun { 0xc0503a } else { PINK } } else if gun { 0xe8c8b0 } else { 0x4a3a7a };
        c.rect(x0 + j as i32 * 6, y, 4, 4, col);
    }
    true
}

/// Gerçekçi temada bölüm kartı: yarı saydam cam zemin + yuvarlak ince kenar (namaz tablosuyla aynı renkler).
fn cam_kart(c: &mut Canvas, t: &mut Text, r: R, gun: bool) {
    // liquid glass: altındaki foto `birlestir`de bulanık gelir, üstüne hafif renk; kenar ve iç parıltı `camlar`da
    c.fill(r, if gun { 0xc8_ffffff } else { 0xa8_0c1434 });
    t.cam(c, r, if gun { 0x20_ffffff } else { 0x70_c8d4ff }, KOSE, true);
}

/// Claude kotası kartı: 5 saatlik ve haftalık pencere yan yana (kullanılan %, sıfırlanma saati, altında doluluk çubuğu).
fn kota_kart(c: &mut Canvas, t: &mut Text, r: R, kota: &Kota, now: DateTime<Local>, gun: bool) {
    // küçük ve renkli yazı gündüz açık camda, açık cephenin önünde okunmuyor: zemin gündüz de koyu cam, yazı her vakit açık
    c.fill(r, if gun { 0x73_0c1434 } else { 0xa8_0c1434 });
    t.cam(c, r, if gun { 0x20_ffffff } else { 0x70_c8d4ff }, KOSE, true);
    let (yazi, soluk) = (WHITE, 0xc8e4ff);
    let golge = std::mem::replace(&mut t.golge, gun.then_some(0x30_0a1430));
    let (x0, x1) = (r.x + DOLGU + 2, r.x + r.w - DOLGU - 2);
    // yazı satırı üstte, çubuk altında; kart alçaksa (küçük ekran) yalnız yazı
    let cubuk = r.h >= 17;
    let y = r.y + (r.h - CAP) / 2 - if cubuk { 3 } else { 0 };
    // Claude işareti: büyütülmüş "*"
    t.olcek = 2.2;
    t.center(c, "*", R { x: x0 - 2, y: r.y, w: 14, h: r.h }, 1, 0xf09a78, 0xe07a52);
    t.olcek = KOTA_YAZI;
    let en = |t: &mut Text, s: &str| (t.width(s, 1) as f32 * YAZI * KOTA_YAZI).ceil() as i32;
    let bas = x0 + 14;
    let orta = bas + (x1 - bas) * 47 / 100; // haftalık sütun geniş: sıfırlanmada gün adı da var
    for (i, (p, (a, b))) in kota.iter().zip([(bas, orta - 4), (orta + 4, x1)]).enumerate() {
        let Some((yuzde, sifir)) = *p else { continue };
        let kalan = sifir - now.timestamp();
        // sıfırlanma saati geçtiyse pencere boşaldı, yeni değer Claude kullanılınca gelir
        let yuzde = if kalan > 0 { yuzde.clamp(0.0, 100.0) } else { 0.0 };
        let saat = DateTime::from_timestamp(sifir, 0).filter(|_| kalan > 0).map_or("-".to_string(), |z| {
            let z = z.with_timezone(&Local);
            let s = hhmm(z.hour() * 60 + z.minute());
            if i == 0 { s } else { format!("{} {s}", DAYS_TINY[z.weekday().num_days_from_monday() as usize]) }
        });
        let renk = if yuzde >= 90.0 { 0xff7a90 } else if yuzde >= 70.0 { 0xffb347 } else { NANE.0 };
        let ad = ["5s", "7g"][i];
        t.draw(c, ad, a, y, 1, yazi, yazi);
        let yx = a + en(t, ad) + 3;
        let yr = if yuzde >= 90.0 { 0xffb0bc } else { renk }; // kritikte yazı çubuktan açık: okunsun, alarmı çubuk taşır
        t.draw(c, &format!("%{}", yuzde.round() as i64), yx, y, 1, yr, yr);
        let w = t.width(&saat, 1);
        t.hizali(2, c, &saat, b - w, y, 1, soluk, soluk);
        if cubuk {
            let cb = R { x: a, y: r.y + r.h - DOLGU - 3, w: b - a, h: 2 };
            c.fill(cb, 0xa0_c0d0f0);
            let dolu = (cb.w as f64 * yuzde / 100.0).round() as i32;
            c.fill(R { w: if yuzde > 0.0 { dolu.max(1) } else { 0 }, ..cb }, renk);
        }
    }
    (t.olcek, t.golge) = (1.0, golge);
}

// gerçekçi tema kart düzeni (canvas noktası, ~7 ekran px): kartlar arası ve kenar boşluğu, kart içi dolgu, köşe (~1rem)
const ARA: i32 = 6;
// gerçekçi tema vurgu paleti (3 renk): nane (sayı, ikon, sıcaklık), turuncu (sıradaki vakit), pembe (saat, bugün)
const NANE: (u32, u32) = (0x8ff5dc, 0x4cd6c0);   // gece/koyu cam: üst, alt
const NANE_K: (u32, u32) = (0x0f9e8a, 0x0b7a6c); // gündüz/açık cam
const PEMBE: u32 = 0xff5f9e;
const DOLGU: i32 = 3;
const KART_IKON: f32 = 1.15; // dönen kartta Lucide ikonun em boyu, ikon kutusuna (12·ik) göre
const OK_IKON: f32 = 0.7; // dönen kart satırındaki yukarı/aşağı ok ikonunun boyu
const HALE: u8 = 110; // parıltılı yazının hâle gücü
const NOKTA: f32 = 1.6; // gerçekçi temada sayfa noktası ("•") boyu, yazı boyuna göre
const RUZGAR_OLCEK: f32 = 0.85; // hava kartında rüzgâr satırı durumdan küçük (en düşük/yüksek yanına sığsın)
const KOSE: f32 = 4.5;
const YAZI: f32 = 0.74; // gerçekçi temada yazılar kutularına göre biraz küçük (saat gibi dev yazılar hariç), dikeyde ortalı
const BUZ: i32 = 4;   // cam arkası bulanığı: küçültme katı
const BUZ_R: i32 = 2; // ve küçük ölçekte kutu yarıçapı
const CAM_BANT: f32 = 0.18;  // liquid glass: kenar (bevel) bandı, kısa kenarın oranı
const CAM_DERIN: f32 = 0.09; // kenarda kırılma kayması, kısa kenarın oranı

fn kart(c: &mut Canvas, t: &mut Text, k: &Kart, r: R, gun: bool, now: DateTime<Local>, gercek: bool) {
    // zemin: köşeleri kırpık kart, gündüz krem, gece mor (gerçekçi temada gece lacivert cam)
    let (bg, kenar) = match (gercek, gun) {
        (false, true) => (0xfff6e8, 0xf4c49c),
        (false, false) => (0x1d1248, 0x5a3a9a),
        (true, true) => (0x40_fff6e8, 0x40_ffffff),
        (true, false) => (0x40_1a2841, 0x60_a8b8f0),
    };
    if gercek {
        // cam kart: ekran çözünürlüğünde yuvarlak köşe, ince kenar, üst parlaklık
        // tam boy: alt kenar hava grafiği kartıyla aynı hizada, sayfa noktaları kartın içinde altta
        let _ = (bg, kenar);
        cam_kart(c, t, r, gun);
    } else {
    c.rect(r.x + 1, r.y, r.w - 2, r.h - 12, bg);
    c.rect(r.x, r.y + 1, r.w, r.h - 14, bg);
    c.rect(r.x + 1, r.y, r.w - 2, 1, kenar);
    c.rect(r.x + 1, r.y + r.h - 13, r.w - 2, 1, kenar);
    c.rect(r.x, r.y + 1, 1, r.h - 14, kenar);
    c.rect(r.x + r.w - 1, r.y + 1, 1, r.h - 14, kenar);
    }
    let (yazi, soluk, ust, alt) = match (gercek, gun) {
        (true, true) => (0x14204a, 0x5a6585, NANE_K.0, NANE_K.1),
        (true, false) => (WHITE, 0xb0bce0, NANE.0, NANE.1),
        (false, true) => (0x14204a, 0x9a7a6a, 0xc0503a, 0x8a2a1e),
        (false, false) => (WHITE, 0x9fb4ff, CYAN, PINK),
    };
    let ik = ((r.w - 8) / 12).min(3);
    // sabit satır ızgarası: her kartta ikon, başlık, sayı ve alt satırlar aynı y'de (kartlar kayarken hizalı dursun).
    // Izgara çoğunluk kartına (ikon, başlık, 3 katlı sayı, 2 alt satır) göre kartta dikey ortalı; sayı yuvası hep
    // CAP·3, küçük sayı yuvada ortalanır, sayısız kartta (piyasa) satırlar yuvanın başından başlar
    let kb = if k.buyuk.is_empty() { 0 } else { ((r.w - 6) / t.width(&k.buyuk, 1).max(1)).clamp(1, 3) };
    let blok = 12 * ik + 6 + 16 + CAP * 3 + 6 + 14 * 2;
    let iy = r.y + ((r.h - 13 - blok) / 2).max(6);
    let ix = r.x + (r.w - 12 * ik) / 2;
    // ikon zıplar: kart başına bir kez yumuşak bir hop
    let hop = (((now.timestamp_millis() % KART_MS) as f32 / 400.0).min(std::f32::consts::PI)).sin();
    // gerçekçi temada ekran çözünürlüğünde Lucide ikon, piksel temada canvas'a piksel ikon
    let iky = iy - (hop * 3.0) as i32;
    if gercek {
        // Lucide ikon, kartın vurgu renginde (gündüz biraz koyu); em boyu CAP·ik·olcek, kutudan biraz büyük (çizgi
        // ikonun boşluk payı var, görünen boy eski dolgulu ikonla aynı kalsın)
        let kutu = R { x: ix, y: iky, w: 12 * ik, h: 12 * ik };
        let col = if gun { NANE_K.0 } else { NANE.0 };
        t.olcek = KART_IKON;
        t.parilti = !gun;
        t.center(c, k.mikon, kutu, ik, col, mix(col, 0x000000, 0.25));
        (t.olcek, t.parilti) = (1.0, false);
    } else { ikon(c, k.ikon, ix, iky, ik, !gun); }
    if !gun {
        // gece: ikonun çevresinde göz kırpan yıldızlar
        let sn = now.timestamp() as i32;
        for (n, (dx, dy)) in [(-6, 2), (12 * ik + 3, 6), (-3, 12 * ik - 2), (12 * ik + 1, -2)].into_iter().enumerate() {
            if (sn + n as i32) % 3 != 0 {
                let col = if n % 2 == 0 { WHITE } else { CYAN };
                c.rect(ix + dx, iy + dy, 1, 1, col);
                if (sn + n as i32) % 3 == 1 { for (a, b) in [(-1, 0), (1, 0), (0, -1), (0, 1)] { c.rect(ix + dx + a, iy + dy + b, 1, 1, mix(col, 0x1d1248, 0.5)); } }
            }
        }
    }
    let mut y = iy + 12 * ik + 6;
    t.center(c, k.baslik, R { y, h: 12, ..r }, 1, soluk, soluk);
    y += 16;
    if kb > 0 {
        // gündüz yazının varsayılan koyu gölgesi yerine çok hafif gölge (%15)
        let g = t.golge;
        if gercek && gun { t.golge = Some(0xd9_000000); }
        t.center(c, &k.buyuk, R { y, h: CAP * 3, ..r }, kb, ust, alt);
        t.golge = g;
        y += CAP * 3 + 6;
    }
    if !k.cubuk.is_empty() {
        // aura: 6 duygu sinyali mini çubuklar
        let (bw, bh) = (5, 18);
        let x0 = r.x + (r.w - (k.cubuk.len() as i32 * (bw + 2) - 2)) / 2;
        for (j, (v, col)) in k.cubuk.iter().enumerate() {
            let h = 2 + (v * (bh - 2) as f32) as i32;
            let x = x0 + j as i32 * (bw + 2);
            c.rect(x, y, bw, bh, if gun { 0xf0e0d0 } else { 0x2a1d5a });
            c.rect(x, y + bh - h, bw, h, if gun { mix(*col, 0x14204a, 0.25) } else { *col });
        }
        y += bh + 6;
    }
    for (ikon_, metin, yon) in &k.alt {
        let (kirmizi, yesil) = if gun { (0xc0283c, 0x1f8a3a) } else { (0xff3b5c, 0x2ee87a) };
        let ok = matches!(yon, 1 | -1 | 2 | -2);
        let renk = if *yon == 9 { kirmizi } else { yazi };
        // gerçekçi: satır başında metinle aynı renkte Lucide ikon; piksel temada ikon yok, piyasa etiketi yazıda
        let metin = if gercek { format!("{ikon_} {metin}") } else {
            match *ikon_ { L_ALTIN => format!("Altın {metin}"), L_DOLAR => format!("$ {metin}"), L_EURO => format!("€ {metin}"), _ => metin.clone() }
        };
        // ok: yeşil iyi, kırmızı kötü; gerçekçi temada Lucide trending-up/down, piksel temada üçgen
        let col = if matches!(yon, 1 | -2) { yesil } else { kirmizi };
        let ok_ikon = if *yon > 0 { L_YUKARI } else { L_ASAGI };
        // dar kartta satır taşmasın: ok ikonu yazıdan küçük (OK_IKON)
        let ok_w = if !ok { 0 } else if gercek { 2 + (t.width(ok_ikon, 1) as f32 * OK_IKON) as i32 } else { 7 };
        let w = t.width(&metin, 1) + ok_w;
        let end = t.hizali(if ok { 2 } else { 1 }, c, &metin, r.x + (r.w - w) / 2, y, 1, renk, renk);
        if ok && gercek {
            t.olcek = OK_IKON;
            t.draw(c, ok_ikon, end + 2, y, 1, col, col);
            t.olcek = 1.0;
        } else if ok {
            let (ax, ay) = (end + 2, y + 3);
            for row in 0..3 {
                let yy = if *yon > 0 { ay + row } else { ay + 2 - row };
                c.rect(ax + 2 - row, yy, 1 + 2 * row, 1, col);
            }
        }
        y += 14;
    }
}

/// Caminin iki yanında aynı tonlarda apartmanlar; pencerelerin bir kısmı yanar, birkaç dakikada bir değişir.
/// Ölçek ve merkez `mosque` ile aynı; cami üstüne çizildiği için arkada kalırlar.
/// dl (gündüzlük 0..1): ışıklar akşam yanmaya başlar, gündüz camlar gök rengini yansıtır.
fn city(c: &mut Canvas, r: R, secs: u32, dl: f32) {
    let u = (r.w / 114).min(r.h / 52).max(1);
    let (cx, gy) = (r.x + r.w / 2, r.y + r.h);
    let k = |n: u32, d: u32| mix(n, d, dl);
    let (shade, roof, dark, lit) = (k(0x5a1a50, 0x7a6aa8), k(0x29c6d6, 0x6ab8c4), 0x2a0d3a, [YELLOW, 0xffa3cf, 0x9ff6ff]);
    let tick = secs / 300;
    for side in [-1, 1] {
        // caminin dış minaresinden (±56 birim) panelin kenarına kadar
        let (mut x, mut i) = (58 * u, 0u32);
        // sağ tarafta kart yanında ~3 minare genişliğinde boşluk kalsın
        let bosluk = if side > 0 { 15 * u } else { 0 };
        let mut son = cx + 58 * u; // sağdaki son binanın sağ kenarı
        while x < r.w / 2 - bosluk {
            let h0 = (i + 7).wrapping_mul(2654435761) ^ if side < 0 { 0x9e37 } else { 0 };
            let (bw, mut bh) = (12 + (h0 >> 27) as i32 % 8, 16 + (h0 >> 20) as i32 % 18);
            // sağda kenara doğru evler alçalır, boşluğa küt diye bitmesin
            if side > 0 { bh -= (bh - 12).max(0) * (x - 58 * u) / (r.w / 2 - bosluk - 58 * u).max(1); }
            let left0 = if side < 0 { cx - x - bw * u } else { cx + x };
            // panel kenarında kırp (komşu alana taşmasın)
            let left = left0.max(r.x + 1);
            let w = (left0 + bw * u).min(r.x + r.w - 1 - bosluk) - left;
            if w < 4 * u { break; }
            let bw = w / u;
            // gündüz duvarlar lavanta / tuğla / leylak sırayla
            let wall = k(0x7a2266, [0x9e8cc0, 0xb8786a, 0x8a7ab4][(i % 3) as usize]);
            let pencere = |wx: i32, wy: i32| {
                let k = (h0 ^ (wy as u32 * 31 + wx as u32)).wrapping_mul(0x2c1b3c6d) ^ tick.wrapping_mul(0x9e3779b9);
                // her pencerenin kendi yanma eşiği: gün batarken teker teker yanar
                let esik = (k >> 8 & 0xff) as f32 / 255.0 * 0.6 + 0.2;
                if k >> 29 < 3 && dl < esik { lit[(k >> 26) as usize % 3] } else { mix(dark, 0x6e7fae, dl * 0.8) }
            };
            let kapi = k(0x2a0d3a, 0x5a3a5a);
            // şehir sahnesindeki gibi üç tip: kırma çatılı ev, tenteli dükkân, tuğla bantlı apartman
            let tip = (h0 >> 13) % 3;
            let bh = if tip == 0 { bh.min(20) } else { bh };
            let top = gy - bh * u;
            c.rect(left, top, w, bh * u, wall);
            c.rect(left + w - 2 * u, top, 2 * u, bh * u, shade);
            let mut ust = bh - 2; // pencerelerin çıkabileceği en üst birim
            match tip {
                0 => {
                    // kiremit çatı: her sırada bir birim içeri, sıralar açık/koyu
                    let rh = (bw / 2).min(9);
                    for row in 0..rh {
                        let col = if row % 2 == 0 { k(0x3a1048, 0x7a4a5a) } else { k(0x4a1a58, 0x8e5a64) };
                        c.rect(left + row * u, top - (row + 1) * u, w - 2 * row * u, u, col);
                    }
                    if rh >= 5 { c.rect(left + w / 2 - u, top - (rh / 2 + 1) * u, 2 * u, 2 * u, pencere(0, 99)); }
                    c.rect(left, top, w, u, k(0x9a3a8a, 0xd8c8b0)); // saçak
                    c.rect(left + 2 * u, gy - 5 * u, 3 * u, 5 * u, kapi);
                }
                1 => {
                    // dükkân: çıkıntılı korniş, çizgili tente, geniş vitrin
                    c.rect(left - u, top - u, w + 2 * u, 2 * u, k(0x9a3a8a, 0xd8c8b0));
                    for s in 0..(w / u) {
                        c.rect(left + s * u, gy - 8 * u, u, 2 * u, if s % 2 == 0 { k(PINK, 0xe0603a) } else { k(0x5a1a50, 0xf6d6a8) });
                    }
                    let vitrin = if dl < 0.5 { 0xffb070 } else { 0xf6c8a4 };
                    c.rect(left + u, gy - 5 * u, w - 6 * u, 4 * u, vitrin);
                    c.rect(left + w - 5 * u, gy - 6 * u, 2 * u, 6 * u, kapi);
                    ust = bh - 3;
                }
                _ => {
                    // apartman: korniş ve 5 birimde bir tuğla bandı
                    c.rect(left, top - u, w, u, roof);
                    for by in (5..bh).step_by(5) { c.rect(left, gy - by * u, w - 2 * u, u, mix(wall, shade, 0.5)); }
                }
            }
            // pencereler: 2x2 birim, 2 birim arayla (dükkânda tentenin üstünden başlar)
            let alt = if tip == 1 { 10 } else if tip == 0 { 7 } else { 3 };
            for wy in (alt..ust).step_by(4) {
                for wx in (if tip == 0 { 6 } else { 2 }..bw - 3).step_by(4) {
                    c.rect(left + wx * u, gy - (wy + 2) * u, 2 * u, 2 * u, pencere(wx, wy));
                }
            }
            x += bw * u + u;
            i += 1;
            son = left + w;
        }
        // sağdaki boşluk: sokak lambası ve ağaçlar
        let g1 = r.x + r.w - 1;
        if side > 0 && g1 - son >= 8 * u {
            let direk = k(0x3a2a5a, 0x6a6a8a);
            let lx = son + 2 * u;
            c.rect(lx, gy - 10 * u, u, 10 * u, direk);
            c.rect(lx, gy - 10 * u, 3 * u, u, direk);
            c.rect(lx + 2 * u, gy - 9 * u, u, u, if dl < 0.5 { YELLOW } else { 0xd8d8e0 });
            let (mut tx, mut j) = (lx + 8 * u, 0);
            loop {
                let rr = 3 * u + (j % 2) * u;
                if tx + rr >= g1 { break; }
                c.rect(tx - u / 2, gy - 4 * u, u, 4 * u, k(0x2a0d3a, 0x6a4a4a));
                c.circle(tx, gy - 4 * u - rr, rr, k(0x1f5a6a, 0x6aa88a));
                c.circle(tx - u, gy - 4 * u - rr - u, rr / 2, k(0x2a7a7a, 0x8cc8a4));
                tx += 2 * rr + u;
                j += 1;
            }
        }
    }
}

/// Piksel-art cami: `r`'nin tabanına oturur, yatayda ortalanır. Tasarım ızgarası 114x52 birim.
/// dl (gündüzlük 0..1): gece neon pembe, gündüz pastel lavanta.
fn mosque(c: &mut Canvas, r: R, dl: f32) {
    let k = |n: u32, d: u32| mix(n, d, dl);
    let k3 = |n: [u32; 3], d: [u32; 3]| [k(n[0], d[0]), k(n[1], d[1]), k(n[2], d[2])];
    // [ana, ışık, gölge]
    let shaft = k3([0x9ff6ff, 0xe8feff, 0x5fc0d8], [0xd8ccf0, 0xf4effc, 0xa898d0]);
    let teal = k3([0x29c6d6, 0x9ff6ff, 0x148aa0], [0x5cc4c8, 0xa8ecea, 0x3a9aa4]);
    let rose = k3([0xe0559f, 0xffa3cf, 0x9a2f74], [0xb8a0dc, 0xe0d4f4, 0x8a74b8]);
    let (body, wing, trim, ring, arch) = (k(0xc2367a, 0xb49ad8), k(0xa62c6e, 0x9a84c4), k(0x9ff6ff, 0xe8e0f8), k(0xff4fa3, 0xd98ab0), k(0x2a0d3a, 0x5a4a8a));
    let u = (r.w / 114).min(r.h / 52).max(1);
    let (cx, gy) = (r.x + r.w / 2, r.y + r.h);
    // yerel ızgara: x merkeze göre, y zeminden yukarı
    let mut b = |x: i32, y: i32, w: i32, h: i32, col: u32| c.rect(cx + x * u, gy - (y + h) * u, w * u, h * u, col);

    // minareler: (x, gövde boyu, şerefe yükseklikleri)
    for (x, h, bal) in [(-54, 27, [18, 18]), (54, 27, [18, 18]), (-26, 40, [21, 31]), (26, 40, [21, 31])] {
        b(x - 1, 0, 3, h, shaft[0]);
        b(x - 1, 0, 1, h, shaft[1]);
        b(x + 1, 0, 1, h, shaft[2]);
        for y in bal {
            b(x - 2, y, 5, 1, ring);
            b(x - 1, y - 1, 3, 1, rose[2]);
        }
        for (i, hw) in [2, 1, 1, 1, 0, 0].into_iter().enumerate() {
            b(x - hw, h + i as i32, 2 * hw + 1, 1, teal[0]);
            if hw > 0 { b(x - hw, h + i as i32, 1, 1, teal[1]); }
        }
        b(x, h + 6, 1, 2, YELLOW);
    }
    // gövde: orta blok, kanatlar, ana kubbenin kasnağı
    b(-22, 0, 45, 18, body);
    b(-23, 17, 47, 1, trim);
    for x in [-50, 28] {
        b(x, 0, 23, 11, wing);
        b(x, 10, 23, 1, trim);
    }
    b(-11, 18, 23, 3, body);
    for i in -3..=3 { b(i * 3, 19, 1, 1, arch); }
    // kubbeler: (x, taban, yarıçap, renk) - arkadan öne; camgöbeği kubbelerin tepesi ve kuşağı pembe
    for (x, base, rad, col) in [(0, 21, 13, teal), (-16, 18, 6, rose), (16, 18, 6, rose),
                                (-36, 11, 5, teal), (36, 11, 5, teal), (-46, 11, 3, rose), (46, 11, 3, rose)] {
        for dy in 0..=rad {
            let dx = (((rad * rad - dy * dy) as f32).sqrt() + 0.5) as i32;
            let col = if col[0] == teal[0] && dy * 4 >= rad * 3 { rose } else { col };
            b(x - dx, base + dy, 2 * dx + 1, 1, col[0]);
            b(x + dx / 2 + 1, base + dy, dx - dx / 2, 1, col[2]);
            if dx > 1 { b(x - dx * 2 / 3, base + dy, 1, 1, col[1]); }
        }
        b(x - rad, base, 2 * rad + 1, 1, if col[0] == teal[0] { ring } else { trim });
        b(x, base + rad + 1, 1, 2, YELLOW);
    }
    // hilal
    for (i, row) in [0b01100, 0b10000, 0b10000, 0b10001, 0b01110].into_iter().enumerate() {
        for j in 0..5 {
            if row >> (4 - j) & 1 == 1 { b(j - 2, 41 - i as i32, 1, 1, YELLOW); }
        }
    }
    // sivri kemerler: (x, genişlik, yükseklik)
    let side = [9, 16, 32, 39, 46].into_iter().flat_map(|x| { let h = if x < 28 { 10 } else { 7 }; [(-x, 5, h), (x, 5, h)] });
    for (x, w, h) in [(0, 9, 14)].into_iter().chain(side) {
        b(x - w / 2, 0, w, h - w / 2, arch);
        for i in 0..w / 2 { b(x - w / 2 + i + 1, h - w / 2 + i, w - 2 * (i + 1), 1, arch); }
    }
}

/// Piksel matrisi (FACES / `cizim` biçimi): alana sığan en büyük tam ölçekle, ortalı.
fn matrix(c: &mut Canvas, art: &str, r: R) {
    let w = art.lines().map(|l| l.chars().count()).max().unwrap_or(0) as i32;
    let h = art.lines().count() as i32;
    if w == 0 { return; }
    let k = (r.w / w).min(r.h / h).max(1);
    let (x0, y0) = (r.x + (r.w - w * k) / 2, r.y + (r.h - h * k) / 2);
    for (y, row) in art.lines().enumerate() {
        for (x, ch) in row.chars().enumerate() {
            if let Some(col) = pal(ch) { c.rect(x0 + x as i32 * k, y0 + y as i32 * k, k, k, col); }
        }
    }
}

fn icon(c: &mut Canvas, r: R, code: i64, day: bool, bg: u32) {
    let u = (r.w / 16).max(1);
    let (cx, cy) = (r.x + r.w / 2, r.y + r.h / 2);
    if code <= 2 {
        let (sx, sy) = if code == 2 { (cx - 2 * u, cy - 2 * u) } else { (cx, cy) };
        if day {
            // fotoğrafın açık göğünde sarı erimesin: gerçekçi temada (bg == FOTO) dış halka koyu turuncu
            let halka = if bg == FOTO { 0xd07a10 } else { 0xffa62b };
            for (dx, dy) in [(0, -1), (0, 1), (-1, 0), (1, 0)] {
                c.rect(sx + dx * 7 * u - u / 2, sy + dy * 7 * u - u / 2, u + 1, u + 1, halka);
            }
            for (dx, dy) in [(-1, -1), (1, -1), (-1, 1), (1, 1)] {
                c.rect(sx + dx * 5 * u - u / 2, sy + dy * 5 * u - u / 2, u + 1, u + 1, halka);
            }
            c.circle(sx, sy, 5 * u, halka);
            c.circle(sx, sy, 5 * u - u / 2 - 1, YELLOW);
            c.rect(sx - 2 * u, sy - u, u.max(1), u + u / 2, 0x5a3000);
            c.rect(sx + u, sy - u, u.max(1), u + u / 2, 0x5a3000);
            c.rect(sx - u, sy + 2 * u, 2 * u + 1, (u / 2).max(1), 0x5a3000);
        } else {
            c.circle(sx, sy, 5 * u, 0xf5e6a0);
            c.circle(sx + 2 * u, sy - u, 4 * u, bg);
        }
    }
    if code >= 2 {
        let (x, y) = if code == 2 { (cx + 2 * u, cy + 2 * u) } else { (cx, cy - u) };
        for (col, o) in [(0x7f9cc0, u / 2 + 1), (0xeef6ff, 0)] {
            c.circle(x - 3 * u + o, y + o, 3 * u, col);
            c.circle(x + o, y - 2 * u + o, 4 * u, col);
            c.circle(x + 4 * u + o, y + o, 3 * u, col);
            c.rect(x - 6 * u + o, y, 13 * u, 3 * u + o, col);
        }
        let below = y + 4 * u + 2;
        for i in 0..4 {
            let px = x - 4 * u + i * 3 * u;
            match code {
                45 | 48 => c.rect(x - 6 * u, below + i * u, 13 * u, (u / 2).max(1), 0x9aa3b8),
                51..=67 | 80..=82 => c.rect(px - (i % 2) * u / 2, below + (i % 2) * u, (u / 2).max(1), 2 * u, 0x4fa8ff),
                71..=77 | 85 | 86 => c.rect(px, below + (i % 2) * u, u, u, WHITE),
                95.. if i == 0 => {
                    c.rect(x, below, u, 2 * u, YELLOW);
                    c.rect(x - u, below + 2 * u, 2 * u, u, YELLOW);
                    c.rect(x - u, below + 3 * u, u, 2 * u, YELLOW);
                }
                _ => {}
            }
        }
    }
}

/// Paneli çizer; gündüzlük (dl, 0..1), hava kodu ve kart alanını (canvas; kart çizilmediyse boş) döner. `gercek`: fotoğraf teması; üst bayt
/// fotoğraf geçirgenliği (0 opak, 0xFF saf fotoğraf, arası cam), piksel gök/şehir çizilmez, birleştirmeyi `birlestir` yapar.
fn draw(c: &mut Canvas, t: &mut Text, d: &Data, z: Option<&Saziye>, now: DateTime<Local>, gercek: bool) -> (f32, i64, R) {
    c.px.fill(if gercek { FOTO } else { PANEL });
    let full = R { x: 0, y: 0, w: c.w, h: c.h };
    // yatay: üstte namaz | şaziye | hava, altta saat | tarih. Dikey: hepsi alt alta.
    let (pr, sz, mut we, cl, dt) = if gercek && c.w >= c.h {
        // kartlar arası ve kenarlarda eşit ARA boşluk
        let f = full.inset(ARA);
        let th = (f.h - ARA) * 66 / 100;
        let (top, bot) = (R { h: th, ..f }, R { y: f.y + th + ARA, h: f.h - th - ARA, ..f });
        let aw = (top.w - 2 * ARA) * 48 / 100;
        let sw = (top.w - 2 * ARA - aw) * 38 / 100;
        let a = R { w: aw, ..top };
        let s = R { x: a.x + aw + ARA, w: sw, ..top };
        let b = R { x: s.x + sw + ARA, w: top.x + top.w - s.x - sw - ARA, ..top };
        (a, s, b, R { w: b.x - ARA - bot.x, ..bot }, R { x: b.x, w: b.w, ..bot })
    } else if c.w >= c.h {
        let (top, bot) = full.split_v(66);
        let (a, rest) = top.split_h(48);
        let (s, b) = rest.split_h(38);
        // alt ayraç şaziye|hava çizgisinin devamı
        (a, s, b, R { w: b.x, ..bot }, R { x: b.x, w: bot.w - b.x, ..bot })
    } else {
        let (a, rest) = full.split_v(34);
        let (s, rest) = rest.split_v(21);
        let (b, rest) = rest.split_v(48);
        let (x, y) = rest.split_v(50);
        (a, s, b, x, y)
    };
    // sıradaki toplantı (gerçekçi tema, yatay): hava sütununun en üstünde vakit çipi boyunda; hava kartı onun altına kayar
    let toplanti = siradaki_toplanti(&d.toplanti, now).filter(|_| gercek && c.w >= c.h);
    let tk = R { h: CAP + 2 * DOLGU, ..we };
    if toplanti.is_some() { we = R { y: we.y + tk.h + ARA, h: we.h - tk.h - ARA, ..we }; }
    let mut secs = now.num_seconds_from_midnight();
    // deneme: PANO_DENE="kod,dakika" havayı ve saati sabitler (ör. "3,720" = kapalı, 12:00)
    let dene = std::env::var("PANO_DENE").ok().and_then(|v| { let (a, b) = v.split_once(',')?; Some((a.parse::<i64>().ok()?, b.parse::<u32>().ok()?)) });
    if let Some((_, m)) = dene { secs = m * 60 + secs % 60; }
    // deneme: PANO_HIZ=N gerçek 1 sn = N dakika; gün akar, hava her 2 saatte sıradaki duruma geçer
    static BAS: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let hiz = std::env::var("PANO_HIZ").ok().and_then(|v| v.parse::<u32>().ok());
    if let Some(n) = hiz { secs = (secs + BAS.get_or_init(Instant::now).elapsed().as_secs() as u32 * n * 60) % 86400; }

    // --- gökyüzü: namaz, şaziye ve hava alanlarının ortak zemini ---
    // gündüzlük: güneş..akşam vakti arası 1, 40 dk'lık geçişle; vakit yoksa havanın is_day'i
    let code = dene.map_or(d.weather.as_ref().map_or(0, |w| w.code), |(k, _)| k);
    let code = if hiz.is_some() { [0, 1, 2, 3, 45, 61, 65, 71, 95][(secs / 7200) as usize % 9] } else { code };
    let dl = match &d.prayers {
        Some(ps) => {
            let m = secs as f32 / 60.0;
            let ramp = |a: f32| ((m - a) / 40.0 + 0.5).clamp(0.0, 1.0);
            ramp(ps.mins[1] as f32).min(1.0 - ramp(ps.mins[4] as f32))
        }
        None => if d.weather.as_ref().is_some_and(|w| w.day) { 1.0 } else { 0.0 },
    };
    let gray = code >= 3; // kapalı, sis, yağış
    let wet = matches!(code, 51..=67 | 80..=82 | 95..);
    let snow = matches!(code, 71..=77 | 85 | 86);
    let (day_top, day_bot) = if wet || snow { (0x7d889e, 0xa6aebe) } else if gray { (0x95a1b8, 0xc2c9d6) } else { (0x9ccff2, 0xd4ecfa) };
    let sky = R { h: we.y + we.h, ..full };
    let sky_col = |y: i32| {
        let t = y as f32 / sky.h as f32;
        let base = mix(mix(0x0a0b26, 0x3b1658, t), mix(day_top, day_bot, t), dl);
        // gün doğumu/batımı: geçişin ortasında ufuk turuncuya çalar
        let tw = 1.0 - (2.0 * dl - 1.0).abs();
        mix(base, if gray { 0xa07888 } else { 0xff8a5c }, 0.6 * tw * t * t)
    };
    // gökteki yazılar gündüz koyulaşır; geçişte karışık ton bulanık kalıyordu, gök yeterince açılınca tek seferde döner
    // gerçekçi temada foto karışımı smoothstep(0.3, 0.7, dl); yazılar onun ortasında (dl 0.5) döner
    let esik = if gercek { 0.5 } else { 0.6 };
    let ink = |night: u32, day: u32| if dl > esik { day } else { night };
    let golge = gercek.then(|| ink(0x60_050818, 0x90_ffffff));
    if gercek {
        // alt bant yok: saat ve tarih doğrudan fotoğraf üstünde (tarih kendi cam kartında)
    } else { // piksel tema: gök, yıldız, bulut, yağış, şehir, cami
    for y in 0..sky.h { c.rect(sky.x, y, sky.w, 1, sky_col(y)); }
    // güneş: doğudan batıya yay çizer (sadece açık/az bulutlu gündüz)
    if let (Some(ps), true) = (&d.prayers, dl > 0.0 && code <= 2) {
        let (a, b) = (ps.mins[1] as f32 * 60.0, ps.mins[4] as f32 * 60.0);
        let p = ((secs as f32 - a) / (b - a)).clamp(0.0, 1.0);
        let (sx, sy) = (sky.x + (sky.w as f32 * (0.06 + 0.88 * p)) as i32, sky.y + sky.h / 2 - ((p * std::f32::consts::PI).sin() * sky.h as f32 * 0.4) as i32);
        let glow = mix(sky_col(sy), 0xffe9a8, 0.35 * dl);
        c.circle(sx, sy, 13, glow);
        c.circle(sx, sy, 9, mix(sky_col(sy), 0xffa62b, dl));
        c.circle(sx, sy, 7, mix(sky_col(sy), YELLOW, dl));
    }
    if dl < 1.0 && !wet && !snow {
        // gece: silik "dijital yağmur" sütunları, saniyede 2 nokta aşağı kayar; gündüze doğru söner
        for i in 0..(sky.w / 10) as u32 {
            let h = (i + 1).wrapping_mul(2654435761);
            let (x, len) = (i as i32 * 10 + (h >> 28) as i32 % 10, 10 + (h >> 20) as i32 % 24);
            let head = ((h >> 8).wrapping_add(secs * 2) % (sky.h + len) as u32) as i32;
            for j in (0..len).step_by(2) {
                let y = head - j;
                if y >= 0 && y < sky.h {
                    c.rect(x, y, 1, 1, mix(sky_col(y), if h & 1 == 0 { CYAN } else { PINK }, 0.3 * (1.0 - dl) * (1.0 - j as f32 / len as f32)));
                }
            }
        }
    }
    if dl < 1.0 {
        // yıldızlar: bulut arttıkça azalır
        let n = sky.w * sky.h / if gray { 900 } else if code > 0 { 450 } else { 250 };
        for i in 0..n as u32 {
            let mut h = i.wrapping_mul(2654435761);
            h ^= h >> 15;
            h = h.wrapping_mul(0x2c1b3c6d);
            h ^= h >> 12;
            let x = sky.x + (h % sky.w as u32) as i32;
            let y = sky.y + ((h >> 12) % (sky.h as u32 * 2 / 3).max(1)) as i32;
            let col = if (h >> 5).wrapping_add(secs) % 7 == 0 { 0x3a3a60 } else { [CYAN, PINK, WHITE, 0x8a7aff][(h & 3) as usize] };
            c.rect(x, y, 1, 1, mix(col, sky_col(y), dl));
        }
    }
    // bulutlar: hava koduna göre sayı ve renk, saniyede 1 nokta (kapalıda 2) sağa kayar
    let clouds = match code { 0 => 0, 1 => 2, 2 => 4, 3 | 45 | 48 => 7, _ => 6 };
    let (lit, shade) = if wet || snow { (0x6a7388, 0x545c70) } else if gray { (0xdfe4ec, 0xaab3c4) } else { (0xfff6e8, 0xf4c49c) }; // gündüz: krem, şeftali gölge
    for i in 0..clouds as u32 {
        let h = (i + 3).wrapping_mul(2654435761);
        let (cw, y) = (28 + (h >> 27) as i32 * 2, sky.y + 8 + ((h >> 16) % (sky.h as u32 / 3).max(1)) as i32);
        let speed = if gray { 2 } else { 1 } + (h & 1);
        let x = sky.x - cw + ((h >> 4).wrapping_add(secs * speed) % (sky.w + 2 * cw) as u32) as i32;
        let (top, bot) = (mix(sky_col(y), lit, 0.15 + 0.75 * dl), mix(sky_col(y), shade, 0.15 + 0.75 * dl));
        for (col, o) in [(bot, 2), (top, 0)] {
            c.circle(x + cw / 4, y + 4 + o, cw / 5, col);
            c.circle(x + cw / 2, y + o, cw / 4, col);
            c.circle(x + cw * 3 / 4, y + 5 + o, cw / 6, col);
            c.rect(x, y + 6 + o, cw, cw / 6, col);
        }
    }
    // yağmur / kar: her kare yeni konum (1 fps), yağmur eğik çizgi, kar nokta
    if wet || snow {
        let n = sky.w * sky.h / if matches!(code, 51..=57) { 600 } else { 300 };
        for i in 0..n as u32 {
            let h = (i + 1).wrapping_mul(2654435761) ^ secs.wrapping_mul(0x9e3779b9);
            let h = h ^ (h >> 13);
            let (x, y) = (sky.x + (h % sky.w as u32) as i32, sky.y + ((h >> 11) % sky.h as u32) as i32);
            if snow {
                c.rect(x, y, 1, 1, WHITE);
            } else {
                for k in 0..3 { c.rect(x - k / 2, y + k, 1, 1, mix(sky_col(y), 0x7fbfff, 0.7)); }
            }
        }
    }
    let mh = pr.h * 30 / 100;
    let mr = R { y: pr.y + pr.h - mh, h: mh, ..pr };
    city(c, mr, secs, dl);
    mosque(c, mr, dl);
    }

    // --- şaziye alanı: Şaziye son 20 dk'da yazdıysa onun çizimi/yazısı, yoksa kayan kartlar ---
    // Şaziye bağlı değilse yalnız piyasa kartı döner, yüz/yazı çizilmez
    let bos = Saziye::default();
    let bagli = z.is_some();
    let z = z.unwrap_or(&bos);
    let s = if gercek { sz } else { sz.inset(4) };
    let kart_var = !(z.yeni && (!z.text.is_empty() || !z.art.is_empty())) && kartlar(c, t, d, z, s, now, dl > esik, gercek);
    if kart_var {
    } else if bagli {
    // yazı kelime sınırından en fazla 3 satıra bölünür, matris kalan yüksekliğe sığar
    let lines = wrap(&z.text, s.w, 3, |ch| t.adv(ch));
    let th = if lines.is_empty() { 0 } else { 2 + 14 * lines.len() as i32 };
    let art = if z.art.is_empty() { FACES[z.mood] } else { &z.art };
    if gercek {
        // cam kartta küçük yüz (kartın yarısı), altında yazı; kart orta kart ile aynı boyda
        cam_kart(c, t, s, dl > esik);
        let q = R { h: s.h - 12, ..s }.inset(DOLGU);
        let yuz = (q.w / 2).min(q.h - th - 2 * DOLGU);
        let blok = yuz + DOLGU + th;
        let y0 = q.y + (q.h - blok) / 2;
        matrix(c, art, R { x: q.x + (q.w - yuz) / 2, y: y0, w: yuz, h: yuz });
        let lines = wrap(&z.text, q.w, 3, |ch| t.adv(ch));
        for (i, l) in lines.iter().enumerate() {
            t.center(c, l, R { y: y0 + yuz + DOLGU + 14 * i as i32, h: 14, ..q }, 1, ink(WHITE, 0x14204a), ink(0xe8eeff, 0x2a3f80));
        }
    } else {
    matrix(c, art, R { h: s.h - th, ..s });
    for (i, l) in lines.iter().enumerate() {
        t.center(c, l, R { y: s.y + s.h - th + 2 + 14 * i as i32, h: 14, ..s }, 1, ink(WHITE, 0x14204a), ink(PINK, 0x14204a));
    }
    }
    }

    // --- namaz alanı ---
    let p = if gercek { pr } else { pr.inset(4) };
    let head = R { h: 14, ..p };
    if let (Some(ps), true) = (&d.prayers, gercek) {
        // gerçekçi tema (maket): ikonlu çipler, cam tablo ve turuncu vurgu hapı, geri sayım cam kutuda
        let (ni, left) = next_prayer(&ps.mins, secs);
        let gun = dl > esik;
        let sehir = baslik_harf(d.sehir);
        let vakit = format!("{}: {}", UPPER[ni], hhmm(ps.mins[ni]));
        let cip_h = CAP + 2 * DOLGU;
        let cip = |t: &mut Text, c: &mut Canvas, x: i32, ikon: (&str, u32), yazi: &str, renk: (u32, u32)| -> i32 {
            let iw = t.width(ikon.0, 1);
            let w = DOLGU + iw + 2 + t.width(yazi, 1) + DOLGU;
            cam_kart(c, t, R { x, y: head.y, w, h: cip_h }, gun);
            t.draw(c, ikon.0, x + DOLGU, head.y + DOLGU, 1, ikon.1, ikon.1);
            t.draw(c, yazi, x + DOLGU + iw + 2, head.y + DOLGU, 1, renk.0, renk.1);
            x + w
        };
        t.golge = None;
        let x = cip(t, c, head.x, (IKON_KONUM, ink(NANE.0, NANE_K.0)), &sehir, (ink(WHITE, 0x14204a), ink(0xd8e0ff, 0x2a3f80)));
        cip(t, c, x + ARA, (IKON_TAKVIM, ink(NANE.0, NANE_K.0)), &vakit, (ink(NANE.0, NANE_K.0), ink(NANE.1, NANE_K.1)));

        let tbl_y = head.y + cip_h + ARA;
        let rh = ((p.y + p.h - tbl_y - 2 * DOLGU) / 6).clamp(13, 18);
        let tw = NAMES.iter().map(|n| t.width(n, 1)).max().unwrap_or(0) + t.width("00:00", 1) + 6 * DOLGU;
        let card = R { x: p.x, y: tbl_y, w: tw.min(p.w * 55 / 100), h: rh * 6 + 2 * DOLGU };
        cam_kart(c, t, card, gun);
        let tbl = R { x: card.x + DOLGU, y: card.y + DOLGU, w: card.w - 2 * DOLGU, h: rh * 6 };
        let past = ps.mins.map(|m| m * 60 <= secs);
        // silik ayraçlar, sıradaki vakit turuncu parlayan hap
        for i in 1..6 { if i != ni as i32 && i != ni as i32 + 1 { c.rect(tbl.x + 2, tbl.y + i * rh, tbl.w - 4, 1, ink(0xb0_8090c0, 0xa0_c9d3e6)); } }
        let hap = R { y: tbl.y + ni as i32 * rh, h: rh, ..tbl };
        c.fill(hap, 0x30_f5a030);
        t.cam(c, hap, 0x20_ffe0a0, 3.0, true);
        let soluk = ink(0x9aa3c8, 0x6a7590);
        t.golge = golge; // parlak neonun önünde de okunsun
        for i in 0..6 {
            let (nc, tc) = if i == ni { (0x2a1406, 0x2a1406) } else if past[i] { (soluk, soluk) } else { (ink(WHITE, 0x14204a), ink(0xe0e8ff, 0x14204a)) };
            let ty = tbl.y + i as i32 * rh + (rh - CAP) / 2;
            t.draw(c, NAMES[i], tbl.x + DOLGU + 1, ty, 1, nc, nc);
            let tm = hhmm(ps.mins[i]);
            let tmw = t.width(&tm, 1);
            t.hizali(2, c, &tm, tbl.x + tbl.w - tmw - DOLGU - 1, ty, 1, tc, tc);
        }

        // geri sayım: başlık fotoğraf üstünde (gölgeli), rakamlar camgöbeği kenarlı cam kutuda
        let cr = R { x: card.x + card.w + ARA, y: card.y, w: p.x + p.w - card.x - card.w - ARA, h: card.h };
        t.golge = golge;
        let label = format!("{} KALAN", TO[ni]);
        let label = if t.width(&label, 1) as f32 * YAZI > cr.w as f32 { TO[ni].to_string() } else { label };
        t.center(c, &label, R { y: cr.y + DOLGU, h: CAP, ..cr }, 1, ink(WHITE, 0x14204a), ink(0xd0d8ff, 0x2a3f80));
        t.golge = None;
        let cd = dur(left);
        // rakamlar k=2 boyunda, genişliğe sığmazsa olcek ile küçülür (k tam sayı, 1 çok küçük kalıyor)
        let k = 2;
        let kutu = R { y: cr.y + CAP + 3 * DOLGU, h: CAP * k + 3 * DOLGU, ..cr };
        let sig = (kutu.w - 4 * DOLGU) as f32 / (t.width("0:00:00", k) as f32 * YAZI);
        cam_kart(c, t, kutu, gun);
        let w = t.width(&cd, k);
        (t.parilti, t.olcek) = (!gun, sig.min(1.0));
        t.hizali(1, c, &cd, kutu.x + (kutu.w - w) / 2, kutu.y + (kutu.h - CAP * k) / 2, k, ink(NANE.0, NANE_K.0), ink(NANE.1, NANE_K.1));
        (t.parilti, t.olcek) = (false, 1.0);
        if ps.ramadan {
            let (lbl, l) = ramadan_left(&ps.mins, secs);
            t.golge = golge;
            t.center(c, &format!("{lbl} {}", dur(l)), R { y: kutu.y + kutu.h + DOLGU, h: CAP, ..cr }, 1, ink(YELLOW, 0x7a4a00), ink(YELLOW, 0x7a4a00));
        }
    } else if let Some(ps) = &d.prayers {
        let (ni, left) = next_prayer(&ps.mins, secs);
        t.golge = golge;
        let vakit = format!("{}: {}", UPPER[ni], hhmm(ps.mins[ni]));
        if gercek {
            // şehir ve sıradaki vakit ayrı cam çiplerde
            let (sw, vw) = (t.width(d.sehir, 1), t.width(&vakit, 1));
            let cip = |x: i32, w: i32| R { x, y: head.y, w: w + 2 * DOLGU, h: CAP + 2 * DOLGU };
            cam_kart(c, t, cip(head.x, sw), dl > esik);
            cam_kart(c, t, cip(head.x + sw + 2 * DOLGU + ARA, vw), dl > esik);
            t.draw(c, d.sehir, head.x + DOLGU, head.y + DOLGU, 1, ink(0xffb347, 0xa8321e), ink(PINK, 0x8a2a1e));
            t.draw(c, &vakit, head.x + sw + 3 * DOLGU + ARA, head.y + DOLGU, 1, ink(CYAN, 0x0a4a6e), ink(CYAN, 0x0a4a6e));
        } else {
            let x = t.draw(c, d.sehir, head.x, head.y, 1, ink(0xffb347, 0xa8321e), ink(PINK, 0x8a2a1e));
            t.draw(c, &format!("  {vakit}"), x, head.y, 1, ink(CYAN, 0x0a4a6e), ink(CYAN, 0x0a4a6e));
        }

        let rh = ((p.h - 18) / 12).clamp(13, 16);
        let tw = NAMES.iter().map(|n| t.width(n, 1)).max().unwrap_or(0) + t.width("00:00", 1) + 16;
        let ust = if gercek { CAP + 2 * DOLGU + ARA } else { 18 };
        let tbl = R { x: p.x, y: p.y + ust, w: tw.min(p.w), h: rh * 6 };
        let past = ps.mins.map(|m| m * 60 <= secs);
        // tablo: tek çerçeveli kart, silik ayraçlar, sıradaki vakit vurgulu
        let card = R { h: rh * 6 + 1, ..tbl };
        // gerçekçi temada kart, ayraç, vurgu ve çerçeve cam: gece koyu, gündüz açık (gece, gündüz, piksel tema)
        let cam = |n: u32, d: u32, piksel: u32| if gercek { ink(n, d) } else { piksel };
        t.golge = None;
        if gercek { cam_kart(c, t, card, dl > esik) } else { c.fill(card, 0x08081c) }
        for i in 1..6 { c.rect(tbl.x, tbl.y + i * rh, tbl.w, 1, cam(0x66_2a3466, 0x59_c9d3e6, 0x1c1e40)); }
        c.fill(R { y: tbl.y + ni as i32 * rh, h: rh + 1, ..tbl }, cam(0x33_8a1f4f, 0x1a_f5a24c, ink(0x3a1458, 0xf5a24c)));
        if !gercek { t.cam(c, card, FRAME, 2.0, true) }
        let soluk = cam(0x7a82a8, 0x8a93ad, DIM);
        // sıradaki vakit: solda renkli şerit (gerçekçi temada ince)
        c.rect(tbl.x, tbl.y + ni as i32 * rh, if gercek { 1 } else { 2 }, rh + 1, ink(PINK, 0xc8461c));
        for i in 0..6 {
            let (nc, tc) = if i == ni { (ink(PINK, 0x3a1a10), ink(YELLOW, 0x3a1a10)) } else if past[i] { (soluk, soluk) } else if gercek { (ink(WHITE, 0x14204a), ink(CYAN, 0x0a4a6e)) } else { (WHITE, CYAN) };
            let ty = tbl.y + i as i32 * rh + (rh + 1 - CAP) / 2;
            t.draw(c, NAMES[i], tbl.x + 5, ty, 1, nc, nc);
            let tm = hhmm(ps.mins[i]);
            let tw = t.width(&tm, 1);
            t.hizali(2, c, &tm, tbl.x + tbl.w - tw - 4, ty, 1, tc, tc);
        }

        // geri sayım
        t.golge = golge;
        let cr = R { x: tbl.x + tbl.w + 6, y: tbl.y, w: p.x + p.w - tbl.x - tbl.w - 6, h: tbl.h * 70 / 100 };
        // gerçekçi temada geri sayım kartı tablonun sağında ARA boşlukla, içerik DOLGU içeride
        let ckart = R { x: tbl.x + tbl.w + ARA, y: tbl.y, w: p.x + p.w - tbl.x - tbl.w - ARA, h: 0 };
        let cr = if gercek { R { x: ckart.x + DOLGU, y: ckart.y + DOLGU, w: ckart.w - 2 * DOLGU, h: cr.h - 2 * DOLGU } } else { cr };
        let label = format!("{} KALAN", TO[ni]);
        let lw = t.width(&label, 1) as f32 * if gercek { YAZI } else { 1.0 };
        let label = if lw > cr.w as f32 { TO[ni].to_string() } else { label };
        t.center(c, &label, R { h: 12, ..cr }, 1, ink(WHITE, 0x14204a), ink(0xc0c8ff, 0x2a3f80));
        let cd = dur(left);
        let k = t.fit("0:00:00", cr.w, cr.h - 16);
        if gercek { cam_kart(c, t, R { h: 2 * DOLGU + 16 + CAP * k + if ps.ramadan { 16 } else { 0 }, ..ckart }, dl > esik); }
        let w = t.width(&cd, k);
        t.parilti = gercek && dl <= esik; // neon hâle gece; gündüz koyu yazının hâlesi bulanık leke gibi duruyor
        t.hizali(1, c, &cd, cr.x + (cr.w - w) / 2, cr.y + 16, k, ink(if gercek { 0x6fd8f0 } else { 0x1980a9 }, 0xc0503a), ink(0xf38b94, 0x8a2a1e));
        t.parilti = false;
        if ps.ramadan {
            let (lbl, l) = ramadan_left(&ps.mins, secs);
            t.center(c, &format!("{lbl} {}", dur(l)), R { y: cr.y + 18 + CAP * k, h: 12, ..cr }, 1, ink(YELLOW, 0x7a4a00), ink(YELLOW, 0x7a4a00));
        }
    } else {
        t.draw(c, &format!("{}  VAKİTLER YÜKLENİYOR", d.sehir), head.x, head.y, 1, ink(CYAN, 0x0a4a6e), ink(CYAN, 0x0a4a6e));
    }

    // --- toplantı çipi: platform ikonu, ad (sığmazsa sağ ucu solar), sağa yaslı "10 dk / 13:46" ---
    if let Some((ad, kalan, bas, pl)) = toplanti {
        let gun = dl > esik;
        t.golge = None;
        let son = format!("{} / {}", kalan_yazi(kalan), hhmm(bas));
        let (ix, iy, iw) = (tk.x + DOLGU, tk.y + DOLGU, CAP);
        // yazılar YAZI oranında, bu çipte ayrıca TOPLANTI_YAZI oranında küçük basılır: sığma ölçüsü de öyle
        let gw = |t: &mut Text, s: &str| (t.width(s, 1) as f32 * YAZI * TOPLANTI_YAZI) as i32;
        cam_kart(c, t, tk, gun);
        let ik = R { x: ix, y: iy, w: iw, h: CAP };
        match pl {
            MEET => t.center(c, L_VIDEO, ik, 1, 0x34c759, 0x00ac47),
            ZOOM => t.center(c, L_VIDEO, ik, 1, 0x4a9cff, 0x0b5cff),
            TEAMS => { c.fill(ik, 0x5b5fc7); t.cam(c, ik, 0x5b5fc7, 2.0, false); t.center(c, "T", ik, 1, WHITE, WHITE); }
            _ => t.center(c, L_KISILER, ik, 1, ink(NANE.0, NANE_K.0), ink(NANE.1, NANE_K.1)),
        }
        // süre ve saat sağa yaslı; ad solda kalan yere, sığmazsa sağ ucu solarak biter
        let (yazi, soluk) = ((ink(WHITE, 0x14204a), ink(0xd8e0ff, 0x2a3f80)), (ink(0xc8d4ff, 0x3a4a78), ink(0xb0bce0, 0x4a5a88)));
        let sag = tk.x + tk.w - DOLGU;
        t.olcek = TOPLANTI_YAZI;
        let sx = sag - t.width(&son, 1);
        t.hizali(2, c, &son, sx, iy, 1, soluk.0, soluk.1);
        let ax = ix + iw + 3;
        let alan = R { x: ax, y: tk.y, w: sag - gw(t, &son) - 4 - ax, h: tk.h };
        t.solma = gw(t, ad) > alan.w;
        let eski = std::mem::replace(&mut c.clip, Some(alan));
        t.draw(c, ad, ax, iy, 1, yazi.0, yazi.1);
        (c.clip, t.solma, t.olcek) = (eski, false, 1.0);
    }

    // --- hava alanı ---
    t.golge = golge;
    // gerçekçi temada yanlarda DOLGU'dan biraz fazla boşluk: ikon ve sıcaklık kart kenarına yapışık durmasın
    let q = if gercek { let q = we.inset(DOLGU); R { x: q.x + 3, w: q.w - 6, ..q } } else { we.inset(4) };
    if let Some(w) = &d.weather {
        let s = (q.h * 52 / 100).min(q.w * 42 / 100);
        // üst kart: ikon + sıcaklık, durum, rüzgâr (rüzgâr satırı s+18'de, 12 yüksek)
        // üst kart diğer kartlar gibi: gündüz açık cam, koyu yazı; gece koyu cam, açık yazı
        let gk = gercek && dl > esik;
        if gercek {
            let k = R { h: 2 * DOLGU + s + 30, ..we };
            cam_kart(c, t, k, gk);
        }
        let gun = if hiz.is_some() || dene.is_some() { dl > 0.5 } else { w.day };
        let temp = format!("{}°C", w.temp.round() as i64);
        let rest = R { y: q.y + s + 3, h: q.h - s - 3, ..q };
        let by = rest.y + 15;
        let acik = |gece: u32, gun: u32| if gercek { ink(WHITE, 0x14204a) } else { ink(gece, gun) };
        let ruzgar = format!("Rüzgar {} km/s", w.wind.round() as i64);
        if gercek {
            // düzen: sol üstte ikon, sağ üstte kalın büyük sıcaklık; altta solda durum (nane, kalın) ve rüzgâr (gri),
            // rüzgâr satırının sağında en düşük / en yüksek. Yazılar gölgesiz (açık camda beyaz gölge leke gibi)
            t.golge = None;
            let ik = s * 3 / 4;
            let (g, a, b) = hava_ikon(code, gun, gk);
            // Lucide ikon: em boyu ik (kutu CAP·k'ya yakın olsun diye k ondan, olcek farkı kapatır)
            let kk = (ik / CAP).max(1);
            (t.olcek, t.parilti) = (ik as f32 / (CAP * kk) as f32, !gk);
            t.center(c, g, R { x: q.x, y: q.y + (s - ik) / 2, w: ik, h: ik }, kk, a, b);
            t.olcek = 1.0;
            let tr = R { x: q.x + ik + ARA, y: q.y, w: q.w - ik - ARA, h: s };
            let k = t.fit(&temp, tr.w, tr.h * 16 / 12);
            let w_ = t.width(&temp, k);
            // gündüz çok hafif gölge (%15), gece parıltı yarı güçte (yazının varsayılan koyu gölgesi abartılıydı)
            (t.kalin, t.hale, t.golge) = (true, HALE / 2, Some(if gk { 0xd9_000000 } else { 0x50_000000 }));
            t.hizali(2, c, &temp, tr.x + tr.w - w_, tr.y + (tr.h - CAP * k) / 2, k, ink(NANE.0, 0x14204a), ink(NANE.1, 0x14204a));
            (t.kalin, t.parilti, t.hale, t.golge) = (false, false, HALE, None);
            t.draw(c, desc(code), rest.x, rest.y, 1, ink(NANE.0, NANE_K.1), ink(NANE.1, NANE_K.1));
            // rüzgâr: durumdan küçük, Lucide wind ikonu yazının başında, aynı gri
            let gri = ink(0xb0bce0, 0x5a6585);
            t.olcek = RUZGAR_OLCEK;
            t.draw(c, &format!("{L_RUZGAR} {ruzgar}"), rest.x, by, 1, gri, gri);
            t.olcek = 1.0;
        } else {
            icon(c, R { x: q.x, y: q.y, w: s, h: s }, code, gun, sky_col(q.y + s / 2));
            // ikonun sağı: sıcaklık (şehir adı sol üstte, tek yerde)
            let tr = R { x: q.x + s, y: q.y, w: q.w - s, h: s };
            let k = t.fit(&temp, tr.w - 4, tr.h * 16 / 12);
            let ty = tr.y + (tr.h - CAP * k) / 2;
            t.center(c, &temp, R { y: ty, h: CAP * k, ..tr }, k, ink(WHITE, 0x14204a), ink(0xb8c8ff, 0x2a3f80));
            t.draw(c, desc(code), rest.x, rest.y, 1, ink(0x9cff57, 0x1f5a10), ink(YELLOW, 0x5a4a00));
            t.draw(c, &ruzgar, rest.x, by, 1, acik(0x9fb4ff, 0x23306e), acik(0x9fb4ff, 0x23306e));
        }
        // altta 14 nokta saat etiketlerine
        // gerçekçi: grafik kartı üst kartın ARA altında, çubuklar DOLGU içeride
        let ust = if gercek { 12 + 2 * DOLGU + ARA } else { 16 };
        let bars = R { y: by + ust, h: rest.y + rest.h - by - ust - if gercek { 18 } else { 14 }, ..rest };
        // grafik kartı üst kartın yan boşluğunu almaz, çubuklar eski genişliğinde kalır
        let bars = if gercek { R { x: we.x + DOLGU, w: we.w - 2 * DOLGU, ..bars } } else { bars };
        if !w.hourly.is_empty() && bars.h > 2 {
            let (lo, hi) = w.hourly.iter().fold((f64::MAX, f64::MIN), |(a, b), &v| (a.min(v), b.max(v)));
            let n = w.hourly.len() as i32;
            let bw = bars.w / n;
            // günün en düşük/en yüksek derecesi: piksel temada durum satırının, gerçekçi temada rüzgâr satırının sağında (sığarsa)
            let (lo_d, hi_d) = (lo.round() as i64, hi.round() as i64);
            let mm = format!("{lo_d}° / {hi_d}°");
            let sol = if gercek { (t.width(&format!("{L_RUZGAR} {ruzgar}"), 1) as f32 * RUZGAR_OLCEK) as i32 } else { t.width(desc(code), 1) };
            // gerçekçi temada yazılar YAZI oranında küçük basılır: sığma ölçüsü de öyle (sağa hizalı min/maks)
            let ol = if gercek { YAZI } else { 1.0 };
            if (rest.w as f32 - (t.width(&mm, 1) + sol) as f32 * ol) > 6.0 {
                let sag = rest.x + rest.w;
                let my = if gercek { by } else { rest.y };
                // üç renk: aynı sağ kenara hizalı sonekler (tabular rakam, kerning yok) öncekinin tam üstüne oturur
                let parca = if gercek { vec![(mm.clone(), ink(0x9fd0ff, 0x0f5f8a)), (format!("/ {hi_d}°"), ink(0xb0bce0, 0x5a6585)), (format!("{hi_d}°"), ink(PEMBE, 0xc0283c))] }
                    else { vec![(mm.clone(), acik(0x9fb4ff, 0x23306e))] };
                for (p, col) in parca { let pw = t.width(&p, 1); t.hizali(2, c, &p, sag - pw, my, 1, col, col); }
            }
            // gündüz fotoğrafında grafiğin arkası açık cam
            // grafik kartı her vakit açık cam; etiketler açık mavi, gölgeli
            if gercek { cam_kart(c, t, R { y: bars.y - DOLGU, h: we.y + we.h - bars.y + DOLGU, ..we }, true); }
            if gercek { (t.olcek, t.golge) = (0.8, Some(0x60_0a1430)); }
            for h in [0, 6, 12, 18] {
                if h < n {
                    let l = format!("{h:02}");
                    let lw = t.width(&l, 1);
                    // ilk etiket kartın kenarından taşmasın
                    let lx = bars.x + h * bw + (bw - 1 - lw) / 2;
                    t.hizali(1, c, &l, if gercek { lx.max(bars.x) } else { lx }, bars.y + bars.h + 2, 1, if gercek { 0xe4f2ff } else { ink(0x9fb0f0, 0x23306e) }, if gercek { 0xc8e4ff } else { ink(0x9fb0f0, 0x23306e) });
                }
            }
            t.olcek = 1.0;
            if gercek { t.golge = None; }
            for (i, &v) in w.hourly.iter().enumerate() {
                let f = if hi > lo { ((v - lo) / (hi - lo)) as f32 } else { 0.5 };
                let bh = 2 + (f * (bars.h - 2) as f32) as i32;
                // gerçekçi: açık maviden beyaza (maketteki gibi şimdiki saat ayrılmaz)
                let col = if gercek { mix(0xa8d8ff, 0xf4f9ff, f) }
                    else if i as u32 == now.hour() { ink(PINK, 0xf0704a) }
                    else { ink(if gercek { mix(0x3a7cff, 0x8fe6ff, f) } else { mix(0x2ee87a, CYAN, f) }, if gercek { mix(0x1f7f95, 0x0f5f8a, f) } else { mix(0x7cc8d4, 0x3aa8bc, f) }) };
                let (bx, by) = (bars.x + i as i32 * bw, bars.y + bars.h - bh);
                if gercek {
                    // buzlu cam çubuk: kontursuz, yarı saydam beyaz dolgu aşağı doğru silikleşir, üstte ince parlak kenar
                    // (üst bayt saydamlık: 0 opak, 255 tam saydam)
                    let _ = col;
                    let ton = mix(0xd4e8ff, 0xffffff, f);
                    for yy in 0..bh {
                        let a = if yy == 0 { 0x18 } else { 0x58 + (0x50 * yy / bh.max(2)) as u32 };
                        c.rect(bx, by + yy, (bw - 1).max(1), 1, a << 24 | ton);
                    }
                } else {
                    c.rect(bx, by, (bw - 1).max(1), bh, col);
                }
                // gerçekçi: şimdiki saatin çubuğunun üstünde küçük aşağı üçgen
                if gercek && i as u32 == now.hour() {
                    let olc = 0.5;
                    (t.olcek, t.golge) = (olc, (dl <= esik).then_some(0xb0_0a1430)); // gündüz gölgesiz
                    // taban çizgisi çubuğun 1 birim üstünde (küçültülen yazı kutuda dikey ortalanır)
                    let oy = (by - 1 - CAP + ((1.0 - YAZI * olc) * CAP as f32 / 2.0) as i32).max(bars.y - DOLGU - 2);
                    // renk o saatin derecesinden: 5° ve altı mavi, 30° ve üstü pembe (min/maks renklerinin parlağı), gündüz %50 saydam
                    let r = ink(0, 0x80 << 24) | mix(ink(0xb8e0ff, 0x1a7ab0), ink(0xff9cc0, 0xe0365a), ((v - 5.0) / 25.0) as f32);
                    t.hizali(1, c, "▼", bx, oy, 1, r, r);
                    // kutu çubukla aynı genişlikte: üçgen ekran çözünürlüğünde çubuğun tam ortasına oturur
                    if let Some(y) = t.kayit.as_mut().and_then(|l| l.last_mut()) { y.w = (bw - 1).max(1); }
                    (t.olcek, t.golge) = (1.0, None);
                }
            }
        }
    } else {
        t.center(c, "HAVA YÜKLENİYOR", q, 1, ink(CYAN, 0x0a4a6e), ink(CYAN, 0x0a4a6e));
    }

    t.golge = None; // saat ve tarih cam üstünde
    // --- saat: rakamlar sabit genişlikte, saniye değişince titremesin ---
    // gerçekçi temada SS:DD (saniyesiz, daha büyük); piksel temada saniyeli
    let time = if gercek { format!("{:02}:{:02}", secs / 3600, secs / 60 % 60) } else { format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60) };
    let (dw, colw) = (t.adv('0'), t.adv(':'));
    let unit = if gercek { 4 * dw + colw } else { 6 * dw + 2 * colw };
    let r = cl.inset(5);
    let k = ((r.w) / unit).min(r.h / CAP).max(1);
    let mut x = r.x + (r.w - unit * k) / 2;
    let y = r.y + (r.h - CAP * k) / 2;
    if gercek {
        // saniyesiz: tek yazı, tek boy (rakam rakam basınca sığdırma her rakamda ayrı ölçülüyordu, "1" büyük çıkıyordu)
        (t.parilti, t.balon) = (true, Some(t.kadran)); // parilti: değişim kutusunun payı yansımayı da kapsasın
        t.hizali(1, c, &time, x, y, k, 0xff7aa8, 0xff1e4e);
        (t.parilti, t.balon) = (false, None);
        // fontta 0 1 4 7 daha geniş: kutu yazıya göre ölçülünce rakam değiştikçe bütün saat kayıyordu
        if let Some(y) = t.kayit.as_mut().and_then(|l| l.last_mut()) { y.w = unit * k; }
    } else {
    for ch in time.chars() {
        let cell = if ch == ':' { colw } else { dw } * k;
        let w = t.width(&ch.to_string(), k);
        t.hizali(1, c, &ch.to_string(), x + (cell - w) / 2, y, k, 0xff7aa8, 0xff1e4e);
        x += cell;
    }
    }

    // --- tarih ---
    let wd = now.weekday().num_days_from_monday() as usize;
    if gercek {
        // üstte tarih kartı (ikon + tarih, altında gün hapı), altta ayrı kartta gün kutuları; bugün mor dolu
        let gun = dl > esik;
        let serit_h = CAP + 2 * DOLGU + 4;
        // tarih kartı içeriği kadar (tarih + hap), şeridin hemen üstünde; üstünde foto açık kalır
        let ust_h = (2 * DOLGU + 2 * (CAP + 8)).min(dt.h - ARA - serit_h);
        let ust = R { y: dt.y + dt.h - serit_h - ARA - ust_h, h: ust_h, ..dt };
        let alt = R { y: dt.y + dt.h - serit_h, h: serit_h, ..dt };
        cam_kart(c, t, ust, gun);
        cam_kart(c, t, alt, gun);
        // Claude kotası: hava grafiği ile tarih kartı arasındaki boşlukta, yer varsa
        let kk = R { h: ust.y - ARA - dt.y, ..dt };
        if kk.h >= 12 && d.kota.iter().any(Option::is_some) { kota_kart(c, t, kk, &d.kota, now, gun); }
        let q = ust.inset(DOLGU);
        let (s1, s2) = q.split_v(50);
        let date = format!("{} {} {}", now.day(), MONTHS[now.month0() as usize], now.year());
        let ty = s1.y + (s1.h - CAP) / 2;
        // gündüz hava grafiğinin saat etiketleriyle aynı: açık mavi, koyu gölgeli
        t.golge = gun.then_some(0x60_0a1430);
        t.center(c, &date, R { y: ty, h: CAP, ..q }, 1, ink(0xf4f0ff, 0xe4f2ff), ink(0xd8d0f8, 0xc8e4ff));
        // gün hapı
        let pw = (t.width(DAYS[wd], 1) + 6 * DOLGU).min(q.w);
        let ph = (CAP + 6).min(s2.h);
        let hap = R { x: q.x + (q.w - pw) / 2, y: s2.y + (s2.h - ph) / 2, w: pw, h: ph };
        // beyaz hap, mor yazı
        c.fill(hap, 0x30_ffffff);
        t.cam(c, hap, 0x40_ffb0d0, 3.0, false);
        t.golge = None;
        t.center(c, DAYS[wd], hap, 1, PEMBE, 0xd8407e);
        t.golge = gun.then_some(0x30_0a1430);
        // gün kutuları
        let g = alt.inset(2);
        let cw = g.w / 7;
        let gx = g.x + (g.w - 7 * cw) / 2;
        t.olcek = 0.8;
        for (i, name) in DAYS_TINY.iter().enumerate() {
            let cell = R { x: gx + i as i32 * cw + 1, y: g.y, w: cw - 2, h: g.h };
            if i == wd {
                c.fill(cell, 0x30_000000 | PEMBE);
                t.cam(c, cell, 0x20_ffd0e4, 2.5, true);
                t.center(c, name, cell, 1, WHITE, 0xf0e8ff);
            } else {
                c.fill(cell, if gun { 0xc8_ffffff } else { 0xb8_1e2440 });
                t.cam(c, cell, if gun { 0x60_ffffff } else { 0x70_a0b0d8 }, 2.5, false);
                t.center(c, name, cell, 1, ink(0xe2e8f0, WHITE), ink(0xc8d0e0, 0xe8eeff));
            }
        }
        (t.olcek, t.golge) = (1.0, None);
        return (dl, code, if kart_var { s } else { R { x: 0, y: 0, w: 0, h: 0 } });
    }
    let r = dt.inset(5);
    let date = format!("{} {} {}", now.day(), MONTHS[now.month0() as usize], now.year());
    let line = format!("{date} {}", DAYS[wd]);
    let (top, bot) = r.split_v(55);
    let bot = if gercek { bot } else { R { x: dt.x + 3, w: dt.w - 7, ..bot } }; // gün şeridi alanın tüm genişliğini kullanır
    // gerçekçi temada tarih açık lavanta, gün adı pembe-mor (maketteki gibi)
    let tarih_renk = if gercek { (ink(0xf4f0ff, 0x14204a), ink(0xc8b8f0, 0x2a3f80)) } else { (0xff6ad5, 0xa64dff) };
    if t.width(&line, 1) <= top.w {
        let k = t.fit(&line, top.w, top.h * 16 / 12);
        t.center(c, &line, top, k, 0xff6ad5, 0xa64dff);
    } else {
        // dar alanda gün adı alt satıra
        let (a, b) = top.split_v(50);
        t.center(c, &date, a, 1, tarih_renk.0, tarih_renk.1);
        let gun_renk = if gercek { (ink(0xff6ad5, 0xd0359a), ink(0xa64dff, 0x7a2ac0)) } else { (0xff6ad5, 0xa64dff) };
        t.center(c, DAYS[wd], b, 1, gun_renk.0, gun_renk.1);
    }
    let cw = bot.w / 7;
    // dar ekranda 3 harf sığmazsa 2 harf
    let names = if t.width("ÇAR", 1) <= cw - 3 { DAYS_SHORT.map(|d| d.to_string()) } else { DAYS_TINY.map(|d| d.to_string()) };
    // sade şerit: kutusuz, küçük, soluk; bugün yalnız renkle öne çıkar
    let y = bot.y + (bot.h - CAP) / 2;
    for (i, name) in names.iter().enumerate() {
        let cell = R { x: bot.x + (bot.w - 7 * cw) / 2 + i as i32 * cw, y, w: cw, h: CAP };
        if i == wd { t.center(c, name, cell, 1, 0xff6ad5, 0xa64dff) } else { t.center(c, name, cell, 1, 0x6a6290, 0x4a4270) }
    }
    (dl, code, if kart_var { s } else { R { x: 0, y: 0, w: 0, h: 0 } })
}

/// Pencerenin içerik katmanı (softbuffer kurar): ekrana gerdirilir, büyütmede en yakın komşu (piksel tema).
fn katman(window: &Window) -> Option<objc2::rc::Retained<objc2_quartz_core::CALayer>> {
    use objc2::{msg_send, rc::Retained, runtime::AnyObject};
    use objc2_quartz_core::{CALayer, kCAFilterNearest, kCAGravityResize};
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let RawWindowHandle::AppKit(h) = window.window_handle().ok()?.as_raw() else { return None };
    unsafe {
        let view = h.ns_view.as_ptr() as *mut AnyObject;
        let root: Option<Retained<CALayer>> = msg_send![view, layer];
        let subs: *mut AnyObject = msg_send![&*root?, sublayers];
        if subs.is_null() { return None; }
        let l: Option<Retained<CALayer>> = msg_send![subs, lastObject];
        let l = l?;
        l.setContentsGravity(kCAGravityResize);
        l.setMagnificationFilter(kCAFilterNearest);
        Some(l)
    }
}

#[link(name = "IOSurface", kind = "framework")]
unsafe extern "C" {
    fn IOSurfaceSetValue(s: *mut objc2::runtime::AnyObject, key: *const objc2::runtime::AnyObject, v: *const std::ffi::c_void);
    fn IOSurfaceLock(s: *mut objc2::runtime::AnyObject, opt: u32, seed: *mut u32) -> i32;
    fn IOSurfaceUnlock(s: *mut objc2::runtime::AnyObject, opt: u32, seed: *mut u32) -> i32;
    fn IOSurfaceGetBaseAddress(s: *mut objc2::runtime::AnyObject) -> *mut u8;
    fn IOSurfaceGetBytesPerRow(s: *mut objc2::runtime::AnyObject) -> usize;
}

/// Ekrana basılan çift IOSurface (BGRA, sRGB etiketli), katmanın contents'i olur. softbuffer'ın present'i her karede
/// CGImage kurup renk dönüşümünden geçiriyordu (2940 ekranda 30 fps'te ~%50 CPU); IOSurface'ı WindowServer doğrudan kullanır.
/// Bütün unsafe burada.
struct Yuzey { s: [objc2::rc::Retained<objc2::runtime::AnyObject>; 2], w: usize, h: usize, i: usize, taze: u8, son: Vec<[i32; 4]> }

impl Yuzey {
    fn yeni(w: usize, h: usize) -> Option<Yuzey> {
        use objc2::{msg_send, rc::Retained, runtime::{AnyClass, AnyObject}};
        let tek = || unsafe {
            let num = |v: usize| -> Retained<AnyObject> { msg_send![AnyClass::get(c"NSNumber").unwrap(), numberWithUnsignedLong: v] };
            let yazi = |t: &std::ffi::CStr| -> Retained<AnyObject> { msg_send![AnyClass::get(c"NSString").unwrap(), stringWithUTF8String: t.as_ptr()] };
            let keys = [yazi(c"IOSurfaceWidth"), yazi(c"IOSurfaceHeight"), yazi(c"IOSurfaceBytesPerElement"), yazi(c"IOSurfacePixelFormat")];
            let vals = [num(w), num(h), num(4), num(0x42475241)]; // 'BGRA'
            let kp: Vec<&AnyObject> = keys.iter().map(|k| &**k).collect();
            let vp: Vec<&AnyObject> = vals.iter().map(|v| &**v).collect();
            let dict: Retained<AnyObject> = msg_send![AnyClass::get(c"NSDictionary")?, dictionaryWithObjects: vp.as_ptr(), forKeys: kp.as_ptr(), count: 4usize];
            let o: objc2::rc::Allocated<AnyObject> = msg_send![AnyClass::get(c"IOSurface")?, alloc];
            let surf: Option<Retained<AnyObject>> = msg_send![o, initWithProperties: &*dict];
            let surf = surf?;
            // renk etiketi şart: etiketsiz yüzey ekran uzayında yorumlanır, renkler sessizce doygunlaşır
            IOSurfaceSetValue(Retained::as_ptr(&surf) as *mut _, &*yazi(c"IOSurfaceColorSpace"), &*yazi(c"kCGColorSpaceSRGB") as *const AnyObject as *const _);
            Some(surf)
        };
        Some(Yuzey { s: [tek()?, tek()?], w, h, i: 0, taze: 2, son: vec![] })
    }

    /// px'i (w x h) sıradaki yüzeye kopyalayıp katmana verir. rs: bu karede değişen dikdörtgenler (None: hepsi);
    /// çift tampon olduğu için bir önceki karenin dikdörtgenleri de kopyalanır. Alfa 0xff yapılır (canvas üst baytı boş).
    fn sun(&mut self, katman: &objc2_quartz_core::CALayer, px: &[u32], rs: Option<&[[i32; 4]]>) {
        use objc2::{msg_send, rc::Retained, runtime::{AnyClass, AnyObject}};
        let (w, h) = (self.w as i32, self.h as i32);
        let tum = [[0, 0, w, h]];
        let simdi: Vec<[i32; 4]> = rs.unwrap_or(&tum).iter().map(|r| [r[0].max(0), r[1].max(0), r[2].min(w), r[3].min(h)]).filter(|r| r[0] < r[2] && r[1] < r[3]).collect();
        let kopya: Vec<[i32; 4]> = if self.taze > 0 { tum.to_vec() } else { simdi.iter().chain(&self.son).copied().collect() };
        if kopya.is_empty() { return; } // değişen yoksa yüzey ve CATransaction yok
        let surf = &self.s[self.i];
        let p = Retained::as_ptr(surf) as *mut AnyObject;
        unsafe {
            if IOSurfaceLock(p, 0, std::ptr::null_mut()) != 0 { self.taze = 2; return; }
            let base = IOSurfaceGetBaseAddress(p) as *mut u32;
            let bpr = IOSurfaceGetBytesPerRow(p) / 4;
            for r in &kopya {
                for y in r[1]..r[3] {
                    let src = &px[(y * w + r[0]) as usize..(y * w + r[2]) as usize];
                    let dst = std::slice::from_raw_parts_mut(base.add(y as usize * bpr + r[0] as usize), src.len());
                    for (d, s) in dst.iter_mut().zip(src) { *d = s | 0xff00_0000; }
                }
            }
            IOSurfaceUnlock(p, 0, std::ptr::null_mut());
            self.taze = self.taze.saturating_sub(1);
            // kare başına havuz: 7/24 çalışırken otomatik bırakılan nesneler birikmesin
            objc2::rc::autoreleasepool(|_| {
                let ct = AnyClass::get(c"CATransaction").unwrap();
                let _: () = msg_send![ct, begin];
                let _: () = msg_send![ct, setDisableActions: true];
                let _: () = msg_send![katman, setContents: &**surf];
                let _: () = msg_send![ct, commit];
            });
        }
        self.son = simdi;
        self.i = 1 - self.i;
    }
}

// ---------- ilk açılış: şehir ve Şaziye seçimi (~/.config/dashboard/ayar.json) ----------

/// 81 il merkezi (ad, enlem, boylam): İzmir, Ankara, İstanbul başta, gerisi alfabetik.
const SEHIRLER: [(&str, f32, f32); 81] = [
    ("İZMİR", 38.42, 27.14), ("ANKARA", 39.93, 32.86), ("İSTANBUL", 41.01, 28.98),
    ("ADANA", 37.00, 35.32), ("ADIYAMAN", 37.76, 38.28), ("AFYONKARAHİSAR", 38.76, 30.54), ("AĞRI", 39.72, 43.05),
    ("AKSARAY", 38.37, 34.03), ("AMASYA", 40.65, 35.83), ("ANTALYA", 36.89, 30.71), ("ARDAHAN", 41.11, 42.70),
    ("ARTVİN", 41.18, 41.82), ("AYDIN", 37.85, 27.85), ("BALIKESİR", 39.65, 27.89), ("BARTIN", 41.64, 32.34),
    ("BATMAN", 37.88, 41.13), ("BAYBURT", 40.26, 40.23), ("BİLECİK", 40.14, 29.98), ("BİNGÖL", 38.88, 40.50),
    ("BİTLİS", 38.40, 42.11), ("BOLU", 40.74, 31.61), ("BURDUR", 37.72, 30.29), ("BURSA", 40.19, 29.06),
    ("ÇANAKKALE", 40.15, 26.41), ("ÇANKIRI", 40.60, 33.62), ("ÇORUM", 40.55, 34.95), ("DENİZLİ", 37.78, 29.09),
    ("DİYARBAKIR", 37.91, 40.24), ("DÜZCE", 40.84, 31.16), ("EDİRNE", 41.68, 26.56), ("ELAZIĞ", 38.67, 39.22),
    ("ERZİNCAN", 39.75, 39.49), ("ERZURUM", 39.90, 41.27), ("ESKİŞEHİR", 39.78, 30.52), ("GAZİANTEP", 37.07, 37.38),
    ("GİRESUN", 40.91, 38.39), ("GÜMÜŞHANE", 40.46, 39.48), ("HAKKARİ", 37.57, 43.74), ("HATAY", 36.20, 36.16),
    ("IĞDIR", 39.92, 44.05), ("ISPARTA", 37.76, 30.55), ("KAHRAMANMARAŞ", 37.58, 36.94), ("KARABÜK", 41.20, 32.62),
    ("KARAMAN", 37.18, 33.22), ("KARS", 40.60, 43.10), ("KASTAMONU", 41.38, 33.78), ("KAYSERİ", 38.73, 35.48),
    ("KIRIKKALE", 39.85, 33.51), ("KIRKLARELİ", 41.73, 27.22), ("KIRŞEHİR", 39.15, 34.16), ("KİLİS", 36.72, 37.12),
    ("KOCAELİ", 40.77, 29.94), ("KONYA", 37.87, 32.48), ("KÜTAHYA", 39.42, 29.98), ("MALATYA", 38.35, 38.31),
    ("MANİSA", 38.61, 27.43), ("MARDİN", 37.31, 40.74), ("MERSİN", 36.81, 34.64), ("MUĞLA", 37.22, 28.36),
    ("MUŞ", 38.74, 41.49), ("NEVŞEHİR", 38.62, 34.71), ("NİĞDE", 37.97, 34.68), ("ORDU", 40.98, 37.88),
    ("OSMANİYE", 37.07, 36.25), ("RİZE", 41.03, 40.52), ("SAKARYA", 40.78, 30.40), ("SAMSUN", 41.29, 36.33),
    ("SİİRT", 37.93, 41.94), ("SİNOP", 42.03, 35.15), ("SİVAS", 39.75, 37.02), ("ŞANLIURFA", 37.17, 38.79),
    ("ŞIRNAK", 37.52, 42.46), ("TEKİRDAĞ", 40.98, 27.51), ("TOKAT", 40.31, 36.55), ("TRABZON", 41.00, 39.72),
    ("TUNCELİ", 39.11, 39.55), ("UŞAK", 38.68, 29.41), ("VAN", 38.49, 43.38), ("YALOVA", 40.66, 29.27),
    ("YOZGAT", 39.82, 34.81), ("ZONGULDAK", 41.45, 31.79),
];

fn ayar_yolu() -> std::path::PathBuf {
    std::path::Path::new(&std::env::var("HOME").unwrap_or_default()).join(".config/dashboard/ayar.json")
}

/// Kayıtlı ayar: (şehir indeksi, Şaziye bağlı mı). Yoksa ya da bozuksa kurulum ekranı açılır.
fn ayar_oku(s: &str) -> Option<(usize, bool)> {
    let v: Value = serde_json::from_str(s).ok()?;
    let i = SEHIRLER.iter().position(|c| Some(c.0) == v["sehir"].as_str())?;
    Some((i, v["saziye"].as_bool().unwrap_or(false)))
}

/// Yazılan harflerle başlayan şehirler (liste sırası korunur).
fn suz(f: &str) -> Vec<usize> {
    (0..SEHIRLER.len()).filter(|&i| SEHIRLER[i].0.starts_with(f)).collect()
}

#[derive(Default)]
struct Kurulum { filtre: String, sec: usize, sehir: Option<usize>, evet: bool }

impl Kurulum {
    /// Tuşu işler; kurulum bittiyse (şehir, şaziye) döner.
    fn tus(&mut self, key: &Key) -> Option<(usize, bool)> {
        let n = suz(&self.filtre).len();
        match (key, self.sehir) {
            (Key::Named(NamedKey::Enter), None) => if self.sec < n { self.sehir = Some(suz(&self.filtre)[self.sec]) },
            (Key::Named(NamedKey::Enter), Some(i)) => return Some((i, self.evet)),
            (Key::Named(NamedKey::ArrowDown), None) => self.sec = (self.sec + 1).min(n.saturating_sub(1)),
            (Key::Named(NamedKey::ArrowUp), None) => self.sec = self.sec.saturating_sub(1),
            (Key::Named(NamedKey::ArrowLeft | NamedKey::ArrowRight | NamedKey::ArrowUp | NamedKey::ArrowDown), Some(_)) => self.evet = !self.evet,
            (Key::Named(NamedKey::Backspace), None) => { self.filtre.pop(); self.sec = 0; }
            (Key::Named(NamedKey::Backspace), Some(_)) => self.sehir = None,
            (Key::Character(ch), None) => {
                // Türkçe büyük harf: i -> İ, ı -> I
                self.filtre.extend(ch.chars().filter(|c| c.is_alphabetic()).map(|c| match c { 'i' => 'İ', 'ı' => 'I', c => c.to_uppercase().next().unwrap_or(c) }));
                self.sec = 0;
            }
            _ => {}
        }
        None
    }

    fn ciz(&self, c: &mut Canvas, t: &mut Text) {
        c.px.fill(PANEL);
        let r = R { x: 0, y: 0, w: c.w, h: c.h }.inset(16);
        let (baslik, ipucu) = match self.sehir {
            None => ("ŞEHİR SEÇ", "HARF YAZ: SÜZ   YUKARI/AŞAĞI: SEÇ   ENTER: TAMAM"),
            Some(_) => ("ŞAZİYE BAĞLANSIN MI?", "SAĞ/SOL: SEÇ   ENTER: TAMAM   SİL: GERİ"),
        };
        t.draw(c, baslik, r.x, r.y, 2, CYAN, PINK);
        t.draw(c, ipucu, r.x, r.y + 32, 1, DIM, DIM);
        let y0 = r.y + 56;
        match self.sehir {
            None => {
                t.draw(c, &format!("> {}_", self.filtre), r.x, y0, 1, YELLOW, YELLOW);
                let l = suz(&self.filtre);
                let n = ((r.y + r.h - y0 - 20) / 16).max(1) as usize;
                let bas = self.sec.saturating_sub(n - 1); // seçili satır hep görünür
                for (j, &i) in l.iter().enumerate().skip(bas).take(n) {
                    let y = y0 + 22 + (j - bas) as i32 * 16;
                    let col = if j == self.sec { c.rect(r.x, y - 2, r.w, 16, 0x3a1458); YELLOW } else { WHITE };
                    t.draw(c, SEHIRLER[i].0, r.x + 6, y, 1, col, col);
                }
            }
            Some(i) => {
                t.draw(c, &format!("ŞEHİR: {}", SEHIRLER[i].0), r.x, y0, 1, WHITE, WHITE);
                t.draw(c, "BAĞLI DEĞİLSE ŞAZİYE ALANLARI GÖSTERİLMEZ", r.x, y0 + 18, 1, DIM, DIM);
                for (k, ad) in ["HAYIR", "EVET"].iter().enumerate() {
                    let b = R { x: r.x + k as i32 * 80, y: y0 + 44, w: 72, h: 22 };
                    if (k == 1) == self.evet { c.fill(b, PINK); t.center(c, ad, b, 1, WHITE, WHITE); }
                    else { c.frame(b, FRAME); t.center(c, ad, b, 1, DIM, DIM); }
                }
            }
        }
    }
}

// ---------- pencere ----------

struct Win {
    window: Rc<Window>,
    surface: softbuffer::Surface<Rc<Window>, Rc<Window>>, // yalnız katmanı kurar; katman yoksa yedek present
    _ctx: softbuffer::Context<Rc<Window>>,
    katman: Option<objc2::rc::Retained<objc2_quartz_core::CALayer>>,
    yuzey: Option<Yuzey>, // tampon boyutunda; boyut değişince (tema geçişi) yeniden kurulur
}

impl Win {
    /// px (w x h) ekrana: IOSurface ile; katman/yüzey kurulamazsa softbuffer.
    fn sun(&mut self, px: &[u32], w: usize, h: usize, rs: Option<&[[i32; 4]]>) {
        if self.katman.is_some() && self.yuzey.as_ref().is_none_or(|y| (y.w, y.h) != (w, h)) {
            self.yuzey = None; // eskisi (tam ekran iki yüzey) yenisinden önce düşsün
            self.yuzey = Yuzey::yeni(w, h);
            // kurulamadıysa her karede yeniden denenmesin: softbuffer'a kalıcı geç
            if self.yuzey.is_none() { self.katman = None; }
        }
        if let (Some(k), Some(y)) = (&self.katman, &mut self.yuzey) { return y.sun(k, px, rs); }
        let (Some(nw), Some(nh)) = (NonZeroU32::new(w as u32), NonZeroU32::new(h as u32)) else { return };
        self.surface.resize(nw, nh).unwrap();
        let mut buf = self.surface.buffer_mut().unwrap();
        buf.copy_from_slice(px);
        buf.present().unwrap();
    }
}

struct App {
    data: Arc<Mutex<Data>>,
    text: Text,
    canvas: Canvas,
    win: Option<Win>,
    last: u32,
    saziye: Option<Saziye>, // None: Şaziye bağlı değil
    kurulum: Option<Kurulum>, // Some: ilk açılış ekranı
    saziye_path: std::path::PathBuf,
    saziye_mtime: Option<std::time::SystemTime>,
    tema: usize,          // 0 piksel, 1 gerçekçi
    menu: Option<usize>,  // M menüsü açıkken seçili satır
    foto: Option<Foto>,   // yalnız gerçekçi temada, ekran boyutunda
    onceki: Option<(Vec<u32>, Vec<Yazi>, Vec<Cam>, (i32, i32))>, // son birleştirilen kare (canvas, yazılar, camlar, kayma): fark alanı bulunur
    menu_kirli: bool,     // menü değişti: aynı saniyedeki karede menü kutusu da yeniden birleşsin
    kare: Instant,          // animasyonda sıradaki kare zamanı (~30 fps)
    kart_var: bool,         // son karede kart çizildi: kayma/zıplama penceresinde 30 fps
    yazici: Option<Yazici>, // gerçekçi temanın yumuşak fontu; tema 0'da bırakılır
    birak: bool,          // piksel temaya dönüldü: ilk present'ten sonra (son tam boy tampon da düşünce) bellek geri verilsin
    vakitler: Option<[u32; 6]>, // son redraw'daki vakitler: about_to_wait kuş kontrolünde kilit almasın
    yagmur: bool,         // camda damla var: about_to_wait DAMLA_KARE ile uyansın
    fare: Option<(i32, i32)>, // pencere içindeki fare (ekran px)
    fare_yeni: bool,          // fare kıpırdadı, henüz çizilmedi
    vurgu_anim: bool,         // fare üstündeki kartın kırılması değişiyor
    ortulu: bool,         // pencere görünmüyor (başka pencere üstte, ekran uykuda): çizim yok
}

// ---------- şehir sahnesi: ekranda kalıcı iz olmasın diye dakikada bir pano sağa kayar, şehir gelir ----------

const DONGU: i64 = 180_000; // sahne 3 dakikada bir gelir
const SAHNE: i64 = 30_000; // döngünün kaçıncı ms'inde başlar
const SAHNE_MS: i64 = 20_000;
const TABELA: (std::ops::Range<i32>, std::ops::Range<i32>) = (160..200, 71..85); // görseldeki LED tabelanın içi
const GECIS_MS: i64 = 700;
const SW: i32 = 255; // görselin asıl piksel boyutu (8x büyütülmüş halinden küçültüldü)
const SH: i32 = 144;
const YOL: i32 = 126; // görselin kendi yolu bu satırda başlar; yol yerine saatin koyu şeridi kullanılır
static SEHIR: &[u8] = include_bytes!("../assets/sehir.rgb");

fn sehir_px(x: i32, y: i32) -> u32 {
    let i = ((y.clamp(0, SH - 1) * SW + x.rem_euclid(SW)) * 3) as usize;
    (SEHIR[i] as u32) << 16 | (SEHIR[i + 1] as u32) << 8 | SEHIR[i + 2] as u32
}

/// Görseldeki (x, y) noktasının `t` saniyedeki rengi: bulutlar kayar, tren ilerler, tabela pırıldar.
fn sehir_renk(x: i32, y: i32, t: f32) -> u32 {
    const GOK: u32 = 0x70f0ca;
    const BULUT: u32 = 0xffffd1;
    let gok = |x: i32, y: i32| {
        let c = sehir_px(x, y);
        c == GOK || c == BULUT || (27..=37).contains(&y) && (0..57).contains(&x) // trenin eski yeri de gök
    };
    // tren: burnu 57'den sağa gider, gövde pencereleri 32'lik adımla tekrarlar; binaların arkasından geçer, çıkınca soldan yeniden girer
    if (27..=37).contains(&y) && gok(x, y) {
        const L: i32 = 17 + 32 * 3; // tren boyu
        let d = (57 + (t * 35.0) as i32) % (SW + L + 40) - x; // burundan geriye uzaklık
        if (1..=L).contains(&d) {
            let sx = if d <= 17 { 57 - d } else { 40 - (d - 17) % 32 };
            return sehir_px(sx, y);
        }
    }
    if gok(x, y) {
        let c = sehir_px(x - (t * 4.0) as i32, y);
        return if c == BULUT { c } else { GOK };
    }
    let c = sehir_px(x, y);
    // LED tabela: noktalar söner, üstüne sahne() bir sonraki vakti kaydırır
    if TABELA.0.contains(&x) && TABELA.1.contains(&y) && c >> 16 > 0x80 { return 0x4d5382; }
    c
}

/// `p`: sahne başından beri geçen ms (sahne dışındaysa hiçbir şey yapmaz). `yazi` tabelada kayar.
fn sahne(c: &mut Canvas, tx: &mut Text, p: i64, yazi: &str) {
    // ponytail: yalnız yatay yerleşim; dikey ekranda sahne yok, gerekirse draw'daki bölgeyi buraya geçir
    if !(0..SAHNE_MS).contains(&p) || c.w < c.h { return; }
    let w = c.w;
    // yalnız üst bölge (gök) kayar; saatin koyu şeridi yerinde kalır, şehrin kaldırımı onun üstüne oturur
    let bh = c.h * 66 / 100; // draw'daki full.split_v(66) ile aynı
    let ease = |f: f32| { let f = f.clamp(0.0, 1.0); f * f * (3.0 - 2.0 * f) };
    // giriş: pano sağa kayar, şehir soldan gelir; çıkış: şehir sağa gider, pano soldan döner
    let (pano, ox) = if p < SAHNE_MS - GECIS_MS {
        let d = (ease(p as f32 / GECIS_MS as f32) * w as f32) as i32;
        (d, d - w)
    } else {
        let d = (ease((p - (SAHNE_MS - GECIS_MS)) as f32 / GECIS_MS as f32) * w as f32) as i32;
        (d - w, d)
    };
    for row in c.px.chunks_mut(w as usize).take(bh as usize) {
        if pano >= 0 { row.copy_within(0..(w - pano) as usize, pano as usize) } else { row.copy_within((-pano) as usize.., 0) }
    }
    let t = p as f32 / 1000.0;
    // genişliğe sığdır, alttan hizala (gökyüzünün tepesi kırpılır; bölge daha uzunsa üst gök rengiyle uzar)
    let s = w as f32 / SW as f32;
    for y in 0..bh {
        let sy = YOL - 1 - ((bh - 1 - y) as f32 / s) as i32;
        for x in ox.max(0)..(ox + w).min(w) {
            c.px[(y * w + x) as usize] = sehir_renk(((x - ox) as f32 / s) as i32, sy, t);
        }
    }
    // tabela yazısı: sağdan sola kayar, metin kendini tekrarlar
    let tw = tx.width(yazi, 1);
    if tw > 0 {
        let gx = |sx: i32| ox + (sx as f32 * s) as i32;
        let gy = |sy: i32| bh - 1 - ((YOL - 1 - sy) as f32 * s) as i32;
        let r = R { x: gx(TABELA.0.start), y: gy(TABELA.1.start), w: gx(TABELA.0.end) - gx(TABELA.0.start), h: gy(TABELA.1.end) - gy(TABELA.1.start) };
        c.clip = Some(r);
        let pos = r.x + r.w - (t * 25.0) as i32 % tw;
        for x in [pos - tw, pos] { tx.draw(c, yazi, x, r.y + (r.h - CAP) / 2, 1, YELLOW, 0xffa62b); }
        c.clip = None;
    }
}

// ---------- gerçekçi tema: fotoğraf arka plan, canvas üstüne cam/opak katman ----------

const TEMALAR: [&str; 2] = ["PİKSEL", "GERÇEKÇİ"];
static GUNDUZ_JPG: &[u8] = include_bytes!("../assets/gercek_gunduz.jpg");
static GECE_JPG: &[u8] = include_bytes!("../assets/gercek_gece.jpg");

fn tema_yolu() -> std::path::PathBuf { ayar_yolu().with_file_name("tema") }

/// Ham decode: (piksel baytları, genişlik, yükseklik, piksel başına bayt).
fn jpeg_ac(jpg: &[u8]) -> Option<(Vec<u8>, i32, i32, i32)> {
    let mut dec = jpeg_decoder::Decoder::new(jpg);
    let raw = dec.decode().ok()?;
    let info = dec.info()?;
    Some((raw, info.width as i32, info.height as i32, if info.pixel_format == jpeg_decoder::PixelFormat::L8 { 1 } else { 3 }))
}

/// Serbest bırakılmış büyük tamponların sayfalarını işletim sistemine geri verir (malloc bunları önbellekte tutuyor).
fn bellek_birak() {
    unsafe extern "C" { fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize; }
    unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) };
}

/// JPEG'i w x h'ye kırparak doldurur (cover) ve bilineer ölçekler; ham decode tamponu dönüşte düşer.
fn foto_yukle(jpg: &[u8], w: i32, h: i32) -> Vec<u32> {
    let Some((raw, iw, ih, bpp)) = jpeg_ac(jpg) else { return vec![0; (w * h) as usize] };
    let px = |x: i32, y: i32| {
        let i = ((y.clamp(0, ih - 1) * iw + x.clamp(0, iw - 1)) * bpp) as usize;
        let b = &raw[i..i + bpp as usize];
        [b[0], b[(bpp - 1) as usize / 2], b[(bpp - 1) as usize]].map(|v| v as f32)
    };
    let k = (iw as f32 / w as f32).min(ih as f32 / h as f32); // hedef piksel başına kaynak piksel
    let (ox, oy) = ((iw as f32 - w as f32 * k) / 2.0, (ih as f32 - h as f32 * k) / 2.0);
    let mut out = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        let sy = oy + (y as f32 + 0.5) * k - 0.5;
        let (y0, fy) = (sy.floor() as i32, sy - sy.floor());
        for x in 0..w {
            let sx = ox + (x as f32 + 0.5) * k - 0.5;
            let (x0, fx) = (sx.floor() as i32, sx - sx.floor());
            let (a, b, c, d) = (px(x0, y0), px(x0 + 1, y0), px(x0, y0 + 1), px(x0 + 1, y0 + 1));
            let ch = |i: usize| {
                let v = (a[i] * (1.0 - fx) + b[i] * fx) * (1.0 - fy) + (c[i] * (1.0 - fx) + d[i] * fx) * fy;
                (v.round() as u32).min(255)
            };
            out.push(ch(0) << 16 | ch(1) << 8 | ch(2));
        }
    }
    out
}

/// İki rengin tamsayı karışımı, t 0..=255 (0: a, 255: b).
fn karis(a: u32, b: u32, t: u32) -> u32 {
    let ch = |s: u32| (((a >> s & 255) * (255 - t) + (b >> s & 255) * t) / 255) << s;
    ch(16) | ch(8) | ch(0)
}

/// p'nin kanallarını k/256 ile çarpar (255'te kırpar).
fn carp(p: u32, k: u32) -> u32 {
    let ch = |s: u32| ((p >> s & 255) * k >> 8).min(255) << s;
    ch(16) | ch(8) | ch(0)
}

/// Efekt kazancını (g, 256 = 1.0) pikselin ağırlığıyla (w, 0..255) uygular: w 0 ya da g 256 iken piksel aynı kalır.
fn parlat(p: u32, g: i32, w: u32) -> u32 { carp(p, (256 + (g - 256) * w as i32 / 255).max(0) as u32) }

/// Canvas pikseli üstüne foto: üst bayt 0 opak canvas, 0xFF saf foto, arası cam.
fn piksel(p: u32, foto: u32) -> u32 {
    match p >> 24 { 0 => p, 255 => foto, a => karis(p, foto, a) }
}

fn hash(x: u32) -> u32 {
    let x = (x ^ x >> 16).wrapping_mul(0x7feb352d);
    let x = (x ^ x >> 15).wrapping_mul(0x846ca68b);
    x ^ x >> 16
}

/// Gündüz/gece karışımı: geçişin gri ortası kısalsın diye smoothstep(0.3, 0.7, dl).
fn yumusak(dl: f32) -> f32 {
    let t = ((dl - 0.3) / 0.4).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Fotoğraf derecelendirmesi için hava sınıfı: 0 açık, 1 kapalı/sis, 2 yağış/kar.
fn hava_sinifi(code: i64) -> u8 {
    match code { 3 | 45 | 48 => 1, 51..=67 | 71..=77 | 80..=82 | 85 | 86 | 95.. => 2, _ => 0 }
}

#[derive(Clone, Copy, PartialEq)]
enum Tur { Akan, Nefes, Nabiz, Ariza, Huzme, Pencere }

/// Gece fotoğrafındaki ışıklı bölgeler, KAYNAK foto (2752x1536) koordinatında (x0, y0, x1, y1). Ölçüm: Dayı.
/// Neonlar önce: pencere kutusu bir neonla çakışırsa o pikseller neonda kalır.
const EFEKT: [(i32, i32, i32, i32, Tur); 25] = [
    (316, 363, 375, 810, Tur::Akan),    // N1 neon kule: dilimler aşağı akar
    (518, 529, 565, 692, Tur::Nabiz),   // N2 ince kule
    (12, 670, 98, 828, Tur::Ariza),     // N3 sol pembe tabela, arada bir göz kırpar
    (450, 775, 715, 800, Tur::Nefes),   // N4a-d cami: kubbe altı şerit, kubbe pencereleri, saçak neonu, kemerli pencereler birlikte nefes alır
    (515, 750, 705, 785, Tur::Nefes),
    (700, 893, 950, 928, Tur::Nefes),
    (740, 955, 910, 1035, Tur::Nefes),
    (1065, 830, 1145, 855, Tur::Nabiz), // N6 pembe pano
    (880, 803, 900, 862, Tur::Nabiz),   // N7 minare dibindeki dikey pembe tabela
    (2621, 637, 2740, 825, Tur::Nabiz), // N10-13 sağdaki panolar (grafiğin arkası)
    (2358, 681, 2464, 847, Tur::Nabiz),
    (2148, 729, 2205, 785, Tur::Nabiz),
    (1851, 762, 2006, 829, Tur::Nabiz),
    (636, 1086, 676, 1182, Tur::Nabiz), // N8, N9, N14-18: cam altındakiler
    (830, 1058, 868, 1133, Tur::Nabiz),
    (1733, 873, 1774, 1006, Tur::Nabiz),
    (1968, 941, 2006, 1051, Tur::Nabiz),
    (1871, 1033, 1907, 1118, Tur::Nabiz),
    (2158, 1018, 2201, 1188, Tur::Nabiz),
    (2324, 1013, 2343, 1092, Tur::Nabiz),
    (16, 622, 180, 768, Tur::Pencere),  // P1-5 pencere blokları
    (380, 586, 519, 767, Tur::Pencere),
    (651, 369, 861, 765, Tur::Pencere),
    (917, 486, 1021, 746, Tur::Pencere),
    (1040, 640, 1195, 768, Tur::Pencere),
];

/// Bölge b'nin sn saniyesindeki kazancı (256 = 1.0); (dx, dy) piksel kutunun sol üstüne göre, k ekran/kaynak ölçeği.
fn kazanc(b: usize, sn: u32, dx: i32, dy: i32, h: i32, k: f32) -> i32 {
    match EFEKT[b].4 {
        Tur::Akan => {
            // 10 dilim, saniyede bir aşağı kayan parlak dilim ve komşuları
            let (d, s) = (dy * 10 / h.max(1), (sn % 10) as i32);
            if d == s { 333 } else if (d - s).abs() == 1 { 282 } else { 236 }
        }
        Tur::Nefes => [225, 241, 256, 271, 287, 271, 256, 241][(sn % 8) as usize],
        Tur::Nabiz => [236, 256, 282, 256][((sn + b as u32 * 3) % 4) as usize],
        Tur::Ariza => if hash(sn) % 23 == 0 { 90 } else if hash(sn.wrapping_sub(1)) % 23 == 0 { 307 } else { 256 },
        Tur::Huzme => 179 + 128 * (6 - ((sn % 12) as i32 - 6).abs()) / 6,
        Tur::Pencere => {
            // 17x13 kaynak px'lik hücreler; her hücre 45 sn'de bir zar atar, ~%12'si sönük
            let hc = hash((b as u32) << 20 ^ ((dx as f32 / (17.0 * k)) as u32) << 10 ^ (dy as f32 / (13.0 * k)) as u32);
            let donem = (sn + hc % 45) / 45;
            if hash(hc ^ donem) % 8 == 0 { 90 } else { 256 }
        }
    }
}

/// Minare kandili katmanı (tools/minare.py): siyah zemin, kaynak foto koordinatında (MINARE_X0, MINARE_Y0)'dan MINARE_OLC kat çözünürlük.
static MINARE_JPG: &[u8] = include_bytes!("../assets/minare_isik.jpg");
const MINARE_X0: f32 = 847.0;
const MINARE_Y0: f32 = 470.0;
const MINARE_OLC: f32 = 2.0;

/// Minare kandilini `hazir`a gömer (kare başına iş yok): katman screen karışımıyla, siyahı etkisiz. guc 0..1.
fn minare_isik(h: &mut [u32], w: i32, hh: i32, k: f32, ox: f32, oy: f32, guc: f32) {
    let Some((m, mw, mh, 3)) = jpeg_ac(MINARE_JPG) else { return };
    let ekran = |v: f32, o: f32| v * k - o;
    let (x0, y0) = (ekran(MINARE_X0, ox).floor().max(0.0) as i32, ekran(MINARE_Y0, oy).floor().max(0.0) as i32);
    let (x1, y1) = ((ekran(MINARE_X0 + mw as f32 / MINARE_OLC, ox).ceil() as i32).min(w), (ekran(MINARE_Y0 + mh as f32 / MINARE_OLC, oy).ceil() as i32).min(hh));
    for y in y0..y1 {
        for x in x0..x1 {
            // ekran pikselinin katmandaki yeri, çift doğrusal
            let fx = (((x as f32 + 0.5 + ox) / k) - MINARE_X0) * MINARE_OLC - 0.5;
            let fy = (((y as f32 + 0.5 + oy) / k) - MINARE_Y0) * MINARE_OLC - 0.5;
            let (ix, iy) = (fx.floor() as i32, fy.floor() as i32);
            if ix < 0 || iy < 0 || ix >= mw - 1 || iy >= mh - 1 { continue; }
            let (ax, ay) = (fx - ix as f32, fy - iy as f32);
            let ornek = |c: usize| {
                let p = |xx: i32, yy: i32| m[((yy * mw + xx) * 3) as usize + c] as f32;
                p(ix, iy) * (1.0 - ax) * (1.0 - ay) + p(ix + 1, iy) * ax * (1.0 - ay) + p(ix, iy + 1) * (1.0 - ax) * ay + p(ix + 1, iy + 1) * ax * ay
            };
            let l = [ornek(0) * guc, ornek(1) * guc, ornek(2) * guc];
            if l[0] + l[1] + l[2] < 1.0 { continue; }
            let p = &mut h[(y * w + x) as usize];
            let ch = |s: u32, c: usize| { let q = (*p >> s & 255) as f32; ((q + (255.0 - q) * l[c] / 255.0).round() as u32) << s };
            *p = ch(16, 0) | ch(8, 1) | ch(0, 2);
        }
    }
}

/// Gök maskesi ikili: bina kenarındaki yumuşatılmış pikseller fotoğrafın eski göğünü taşır, yeni gök koyuysa açık çizgi kalır.
/// Gökten en çok 3 px içerideki bina pikseli için (8 yön): eski gök (komşu), bina (4 px içeri) ve piksel üzerinden bina payı.
fn gok_kenari(h: &[u32], w: i32, hh: i32, aralik: &[(i32, i32, i32)]) -> Vec<(u32, u32, u8, u32)> {
    let ymax = aralik.iter().map(|a| a.0 + 4).max().unwrap_or(0).min(hh);
    let mut gok = vec![false; (w * ymax) as usize];
    for &(y, x0, x1) in aralik { gok[(y * w + x0) as usize..(y * w + x1) as usize].fill(true); }
    let gokmu = |x: i32, y: i32| x >= 0 && y >= 0 && x < w && y < ymax && gok[(y * w + x) as usize];
    let rgb = |p: u32| [(p >> 16 & 255) as f32, (p >> 8 & 255) as f32, (p & 255) as f32];
    let mut l = vec![];
    for y in 0..ymax {
        for x in 0..w {
            if gokmu(x, y) { continue; }
            let Some((dx, dy, d)) = (1..=3).flat_map(|d| [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (-1, 1), (1, -1), (-1, -1)].map(move |(dx, dy)| (dx, dy, d))).find(|&(dx, dy, d)| gokmu(x + dx * d, y + dy * d)) else { continue };
            let (bx, by) = (x - dx * 4, y - dy * 4);
            if bx < 0 || by < 0 || bx >= w || by >= hh || gokmu(bx, by) { continue; }
            let (n, i) = (((y + dy * d) * w + x + dx * d) as u32, (y * w + x) as u32);
            let (s, b, p) = (rgb(h[n as usize]), rgb(h[(by * w + bx) as usize]), rgb(h[i as usize]));
            let bs = [b[0] - s[0], b[1] - s[1], b[2] - s[2]];
            let uz = bs.iter().map(|v| v * v).sum::<f32>();
            if uz < 200.0 { continue; } // bina gökle aynı tonda: ayırt edilemez
            let a = ((0..3).map(|c| (p[c] - s[c]) * bs[c]).sum::<f32>() / uz).clamp(0.0, 1.0);
            if a > 0.97 { continue; }
            // bina rengi: pikselden eski gök payı çıkarılmış hali (a küçükse 3 px içerideki renk)
            let renk = if a > 0.25 { (0..3).map(|c| ((p[c] - (1.0 - a) * s[c]) / a).clamp(0.0, 255.0) as u32).fold(0, |o, v| o << 8 | v) } else { h[(by * w + bx) as usize] };
            l.push((i, n, (a * 255.0) as u8, renk));
        }
    }
    l
}

/// Gündüz/gece geçişinde `hazir` kaç adımda yeniden karıştırılır (her adım iki JPEG decode eder).
const ADIM: u8 = 8;

/// Gerçekçi tema durumu, ekran boyutunda. İki kaynak foto tutulmaz: `hazir` karışmış + derecelendirilmiş tek kopya.
struct Foto {
    w: i32,
    h: i32,
    k: f32,                 // ekran px / kaynak px
    anahtar: (u8, u8, u8, bool), // (round(dl' * ADIM), hava sınıfı, gök sınıfı, minare kandili): değişince `hazir` yeniden kurulur
    hazir: Vec<u32>,
    cikis: Vec<u32>,        // son kompozit; aynı saniyede yalnız değişen dikdörtgen yeniden kurulur
    son_sn: u32,
    kutular: Vec<[i32; 4]>, // EFEKT kutuları, ekran px
    efekt: Vec<(u32, u16)>, // gece fotoğrafının parlak pikselleri: (ekran indeksi, ağırlık << 8 | bölge)
    ox: f32,                // cover-crop kırpma payı, ekran px
    oy: f32,
    maske: Maske,           // gök maskesi (araç binaların arkasında kalsın)
    arac: Vec<Sprite>,      // karışmış + derecelendirilmiş araç sprite'ları, `kur`da
    son_arac: Vec<(usize, [i32; 4])>, // önceki karedeki (rota, ekran dikdörtgeni): ara karede temizlenir
    gok_aralik: Vec<(i32, i32, i32)>, // sentezlenen gök, ekran px (y, x0, x1): `hazir`da yalnız bunlar yeniden yazılır
    kenar: Vec<(u32, u32, u8, u32)>, // gök kenarındaki bina pikseli: (indeks, gök komşusu, bina payı 0..255, bina rengi); `gok_kur` yeni gökle karıştırır
    su: Vec<(i32, i32)>,    // kanal suyu, ekran satırı başına [x0, x1)
    su_kutu: [i32; 4],      // suyu kapsayan ekran kutusu (dalga karesinde yeniden birleştirilir)
    taban: Vec<[f32; 3]>,   // bulutsuz gök, kaynak satırı başına (gece/gündüz karışmış)
    bulut: Vec<u32>,        // bulut dokusu BTW x BTH, ARGB (A alfa), karışmış; kazanç 0'da boş
    gok_sn: u32,            // son gök kurulumunun saniyesi
    canli: Vec<Sprite>,     // karışmış + derecelendirilmiş canlı sprite'ları (CANLI_SPRITE sırası), `kur`da
    on: Maske,              // cadde önündeki direk/çatı örtüsü: görünür bölge
    sentez: Maske,          // gök sentezi maskesi (N1/N2 kuleleri hariç): yıldızlar kulelere düşmesin
    vurgu: Vec<([i32; 4], f32, f32)>, // amir camı: fare değen kartlar (ekran kutusu, 0..1 ilerleme, çizilen kırılma)
    vurgu_ms: i64,
    cam_onbellek: Vec<([i32; 4], Vec<u32>, bool)>, // cam kartın hazır arka planı (kırılma + buz + ışık), ekran kutusu başına; `hazir` değişince boşalır
    buzlu: Vec<u32>,        // `hazir`ın 1/4 ölçekli bulanığı (BUZ x): cam kartların arkası, `kur`da
    kay: f32,               // bulut kayması, kaynak px: rüzgâr hızıyla birikir (rüzgâr değişince sıçramaz)
    kay_ms: i64,            // kaymanın son güncellendiği an
    iz_t: f32,              // önceki karenin günlük saniyesi (iz tikleri)
    rakam: Option<((usize, usize, i32), Vec<Sprite>, Vec<Sprite>)>, // büyük saat: ((kadran, ton, hücre boyu px), rakamlar, yansıma için 1/3 boyları), ilk çizimde
    su_ms: i64,             // son çizilen su fazı
    bugu8: u32,             // camın buğusu 0..191 (0 yok): `hazir`a gömülü; net piksel `netle` ile geri çıkar
    sisli: Vec<u32>,        // karis(buzlu, ton, 70): buğunun 1/BUZ ölçekli sisi (buğu yoksa boş)
    son_damla: HashMap<u32, [i32; 4]>, // önceki karedeki cam damlaları (id, ekran kutusu): değişen yeniden birleşir
}

/// Kanal suyu, kaynak foto koordinatında çokgen (köprünün altından ekranın dibine, duvarlardan birkaç px içeride).
const SU: [(f32, f32); 13] = [(1295.0, 1048.0), (1528.0, 1048.0), (1590.0, 1150.0), (1645.0, 1250.0), (1690.0, 1320.0), (1740.0, 1420.0), (1790.0, 1536.0),
    (935.0, 1536.0), (1030.0, 1450.0), (1145.0, 1350.0), (1215.0, 1260.0), (1255.0, 1160.0), (1280.0, 1100.0)];
const SU_KARE: u64 = 200; // ms: dalga 5 fps (10 fps ~%5.6, 5 fps ~yarısı)
/// Ekran satırı başına su aralığı [x0, x1) (yoksa (0, 0)) ve kapsayan kutu.
fn su_satirlari(w: i32, h: i32, k: f32, ox: f32, oy: f32) -> (Vec<(i32, i32)>, [i32; 4]) {
    let mut s = vec![(0, 0); h as usize];
    let mut kutu = [w, h, 0, 0];
    for y in 0..h {
        let sy = (y as f32 + 0.5 + oy) / k;
        // çokgen kenarlarıyla kesişimler (çift-tek kuralı; çokgen dışbükeye yakın: en soldaki ve en sağdaki)
        let xs: Vec<f32> = (0..SU.len()).filter_map(|i| {
            let ((x0, y0), (x1, y1)) = (SU[i], SU[(i + 1) % SU.len()]);
            ((y0 <= sy) != (y1 <= sy)).then(|| x0 + (sy - y0) / (y1 - y0) * (x1 - x0))
        }).collect();
        if xs.len() < 2 { continue; }
        let (a, b) = (xs.iter().cloned().fold(f32::MAX, f32::min), xs.iter().cloned().fold(f32::MIN, f32::max));
        let (a, b) = (((a * k - ox).ceil() as i32).clamp(0, w), ((b * k - ox).floor() as i32).clamp(0, w));
        if a < b { s[y as usize] = (a, b); kutu = [kutu[0].min(a), kutu[1].min(y), kutu[2].max(b), kutu[3].max(y + 1)]; }
    }
    (s, kutu)
}

/// Satır y.nin dalgası: (yatay kayma ekran px, parlaklık 256 tabanlı). Kısa dalga boyu: yan satırlar farklı kayar, yansımalar
/// titreşen çizgilere bölünür; yavaş üçüncü dalga genliği gruplar. Kameraya yaklaştıkça büyük ve uzun. t saniye.
fn su_dalga(y: i32, k: f32, oy: f32, t: f32) -> (i32, u32) {
    let sy = (y as f32 + 0.5 + oy) / k;
    let sc = ((sy - UFUK) / (1536.0 - UFUK)).max(0.05);
    let ph = sy / (1.1 * sc);
    let (w1, w2, w3) = ((ph + t * 3.1).sin(), (ph * 2.7 - t * 4.3).sin(), (sy / (6.0 * sc) + t * 1.3).sin());
    ((SU_GENLIK * sc * k * (0.6 * w1 + 0.4 * w2) * (0.6 + 0.4 * w3)).round() as i32, (256.0 + 12.0 * w1 * w2) as u32)
}
const SU_GENLIK: f32 = 7.0; // ekranın altında en büyük kayma, kaynak px

impl Foto {
    fn yeni(w: i32, h: i32) -> Foto {
        let k = (w as f32 / 2752.0).max(h as f32 / 1536.0);
        let (ox, oy) = ((2752.0 * k - w as f32) / 2.0, (1536.0 * k - h as f32) / 2.0);
        let kutular: Vec<[i32; 4]> = EFEKT.iter().map(|&(x0, y0, x1, y1, _)| {
            let e = |v: i32, o: f32, m: i32| ((v as f32 * k - o) as i32).clamp(0, m);
            [e(x0, ox, w), e(y0, oy, h), e(x1, ox, w), e(y1, oy, h)]
        }).collect();
        // maske: gece fotoğrafının kendi parlaklığı (neon: parlak ve doygun, pencere/iz: parlak);
        // tam çözünürlüklü kopya yerine ham decode'dan en yakın komşu ile örneklenir
        let (raw, iw, ih, bpp) = jpeg_ac(GECE_JPG).unwrap_or((vec![0; 3], 1, 1, 3));
        let ornek = |x: i32, y: i32| {
            let (sx, sy) = ((((x as f32 + 0.5 + ox) / k) as i32).clamp(0, iw - 1), (((y as f32 + 0.5 + oy) / k) as i32).clamp(0, ih - 1));
            let i = ((sy * iw + sx) * bpp) as usize;
            let (r, g, b) = (raw[i] as u32, raw[i + (bpp as usize - 1) / 2] as u32, raw[i + bpp as usize - 1] as u32);
            (r.max(g).max(b), r.min(g).min(b))
        };
        let mut efekt = vec![];
        for (b, kt) in kutular.iter().enumerate() {
            let neon = EFEKT[b].4 != Tur::Pencere;
            for y in kt[1]..kt[3] {
                for x in kt[0]..kt[2] {
                    if !neon && kutular[..b].iter().zip(EFEKT).any(|(n, e)| e.4 != Tur::Pencere && x >= n[0] && x < n[2] && y >= n[1] && y < n[3]) { continue; }
                    let i = (y * w + x) as u32;
                    let (mx, mn) = ornek(x, y);
                    // pencere: çevresinden (4 px) belirgin parlak olmalı, yoksa kulelerin puslu ışıltısı kare kare söner
                    let kontrast = || [(-4, 0), (4, 0), (0, -4), (0, 4)].iter().map(|(dx, dy)| ornek(x + dx, y + dy).0).min().unwrap_or(0) + 40 <= mx;
                    let ok = match EFEKT[b].4 { Tur::Pencere => mx >= 150 && kontrast(), _ => mx >= 165 && mx - mn >= 50 };
                    if ok {
                        efekt.push((i, (((mx - 120) * 2).min(255) << 8 | b as u32) as u16));
                    }
                }
            }
        }
        drop(raw);
        efekt.sort_by_key(|e| e.0); // kararlı: aynı piksel için bölge sırası korunur; birlestir satır aralığını ikili aramayla bulur
        efekt.shrink_to_fit();
        let maske = Maske::ac(GOK_MASKE).expect("gok_maske.bin");
        // gök sentezi aralıkları: sentez maskesi (gök maskesi eksi N1/N2 kuleleri), piksel merkezinden
        let sentez = Maske::ac(GOK_SENTEZ).expect("gok_sentez.bin");
        let mut gok_aralik = vec![];
        for y in 0..h {
            let sy = (y as f32 + 0.5 + oy) / k;
            if sy >= (sentez.y0 + sentez.n) as f32 { break; }
            let mut bas = None;
            for x in 0..=w {
                let g = x < w && sentez.gok(((x as f32 + 0.5 + ox) / k) as i32, sy as i32);
                match (g, bas) { (true, None) => bas = Some(x), (false, Some(b)) => { gok_aralik.push((y, b, x)); bas = None } _ => {} }
            }
        }
        gok_aralik.shrink_to_fit();
        let (su, su_kutu) = su_satirlari(w, h, k, ox, oy);
        Foto { su, su_kutu, w, h, k, anahtar: (255, 255, 255, false), hazir: vec![], buzlu: vec![], vurgu: vec![], vurgu_ms: 0, cam_onbellek: vec![], cikis: vec![0; (w * h) as usize], son_sn: 0, kutular, efekt, ox, oy, maske, arac: vec![], son_arac: vec![],
               gok_aralik, kenar: vec![], taban: vec![], bulut: vec![], gok_sn: 0, canli: vec![], rakam: None, on: Maske::ac(ON_MASKE).expect("on_maske.bin"),
               sentez, kay: 0.0, kay_ms: 0, son_damla: HashMap::new(), bugu8: 0, sisli: vec![], su_ms: -1, iz_t: 0.0 }
    }

    /// `hazir`ı kurar: dl' 0/1'de tek foto, arada iki foto karışımı; gün batımı tonu ve hava derecelendirmesi.
    /// Ham decode ve ikinci foto tamponları dönüşte düşer.
    fn kur(&mut self, (adim, hava, gok, minare): (u8, u8, u8, bool), kay: f32) {
        self.hazir = vec![]; // eskisi yenisinden önce bırakılsın
        let mut h = foto_yukle(if adim == 0 { GECE_JPG } else { GUNDUZ_JPG }, self.w, self.h);
        if adim > 0 && adim < ADIM {
            let t = adim as u32 * 255 / ADIM as u32;
            for (p, q) in h.iter_mut().zip(foto_yukle(GECE_JPG, self.w, self.h)) { *p = karis(q, *p, t); }
        }
        let ton = gun_tonu(adim);
        if ton > 0 || hava > 0 {
            for p in &mut h { *p = derece(*p, ton, hava); }
        }
        // araç sprite'ları: gece/gündüz aynı karışım ve aynı derecelendirme, kare başına iş kalmasın
        let t = adim as u32 * 255 / ADIM as u32;
        self.arac = sprite_ac(ARAC_GECE).into_iter().zip(sprite_ac(ARAC_GUNDUZ)).map(|((w, hh, g), (_, _, d))| Sprite {
            w, h: hh,
            renk: g.chunks(4).zip(d.chunks(4)).map(|(a, b)| {
                let rgb = |c: &[u8]| (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32;
                derece(karis(rgb(a), rgb(b), t), ton, hava)
            }).collect(),
            alfa: g.chunks(4).map(|c| c[3]).collect(),
        }).collect();
        // canlı sprite'ları: atlas gece/gündüz karışımı ve aynı derecelendirme; park halindeki sol araba `hazir`a gömülür
        let ac = |j: &[u8]| jpeg_ac(j).filter(|r| (r.1, r.2, r.3) == (CANLI_ATLAS.0, 2 * CANLI_ATLAS.1, 3)).map(|r| r.0);
        if let (Some(gc), Some(gn)) = (ac(CANLI_GECE), ac(CANLI_GUNDUZ)) {
            let aw = CANLI_ATLAS.0 as usize;
            let alt = aw * CANLI_ATLAS.1 as usize;
            self.canli = CANLI_SPRITE.iter().map(|&(ax, ay, w, hh, _, _)| {
                let ix = |x: i32, y: i32| (y + ay) as usize * aw + (x + ax) as usize;
                let (mut renk, mut alfa) = (Vec::with_capacity((w * hh) as usize), Vec::with_capacity((w * hh) as usize));
                for y in 0..hh {
                    for x in 0..w {
                        let i = ix(x, y);
                        let rgb = |r: &[u8]| (r[3 * i] as u32) << 16 | (r[3 * i + 1] as u32) << 8 | r[3 * i + 2] as u32;
                        renk.push(derece(karis(rgb(&gc), rgb(&gn), t), ton, hava));
                        alfa.push(((gc[3 * (alt + i) + 1] as u32 * (255 - t) + gn[3 * (alt + i) + 1] as u32 * t) / 255) as u8);
                    }
                }
                Sprite { w, h: hh, renk, alfa }
            }).collect();
            let park = Canli { r: 0, s: 7, yon: 1.0, x: 1191.0, y: 1098.0, olc: 1.0, opak: 1.0, yol: Yol::Park };
            let k = park.kutu(self, false);
            for y in k[1]..k[3] {
                for x in k[0]..k[2] {
                    let i = (y * self.w + x) as usize;
                    if let Some(q) = canli_piksel(self, &park, x, y, h[i]) { h[i] = q; }
                }
            }
        }
        self.kenar = gok_kenari(&h, self.w, self.h, &self.gok_aralik);
        self.hazir = h;
        self.anahtar = (adim, hava, gok, minare);
        // gök: taban satırları ve (bulut kazancı varsa) bulut dokusu gece/gündüz karışımıyla, sonra gök aralıkları yeniden yazılır
        let tf = t as f32 / 255.0;
        self.taban = (0..GOK_Y).map(|y| {
            let (g, d) = (&GOK_TABAN[3 * y..3 * y + 3], &GOK_TABAN[3 * (GOK_Y + y)..3 * (GOK_Y + y) + 3]);
            [0, 1, 2].map(|c| d[c] as f32 * (1.0 - tf) + g[c] as f32 * tf)
        }).collect();
        self.bulut = vec![];
        if GOK[gok as usize].0 > 0.0 {
            let ac = |j: &[u8]| jpeg_ac(j).filter(|r| (r.1, r.2, r.3) == (BTW, 2 * BTH, 3)).map(|r| r.0);
            let (gn, gc) = (if adim > 0 { ac(BULUT_GUNDUZ) } else { None }, if adim < ADIM { ac(BULUT_GECE) } else { None });
            let n = (BTW * BTH) as usize;
            let px = |r: &Option<Vec<u8>>, i: usize| r.as_ref().map(|r| [r[3 * i] as u32, r[3 * i + 1] as u32, r[3 * i + 2] as u32, r[3 * (n + i) + 1] as u32]);
            self.bulut = (0..n).map(|i| {
                let q = match (px(&gn, i), px(&gc, i)) {
                    (Some(a), Some(b)) => [0, 1, 2, 3].map(|c| (a[c] * t + b[c] * (255 - t)) / 255),
                    (Some(a), None) | (None, Some(a)) => a,
                    _ => [0; 4],
                };
                q[3] << 24 | q[0] << 16 | q[1] << 8 | q[2]
            }).collect();
        }
        self.gok_kur(kay, true);
        // minare kandili gökten sonra (hâlesi göğe taşar), buzludan önce (cam kartın arkasında da görünsün)
        if minare && adim < ADIM { minare_isik(&mut self.hazir, self.w, self.h, self.k, self.ox, self.oy, 1.0 - adim as f32 / ADIM as f32) }
        self.buzlu_kur();
        // buğu: net `hazir`dan kurulan bulanığın üstüne gömülür (kare başına iş yok)
        let ton = karis(0x353a52, 0xd6dce4, t); // buğunun soluk tonu: gece koyu mavi, gündüz açık gri
        self.sisli = if self.bugu8 > 0 { self.buzlu.iter().map(|&p| karis(p, ton, 70)).collect() } else { vec![] };
        if self.bugu8 > 0 {
            for y in 0..self.h { for x in 0..self.w { let i = (y * self.w + x) as usize; self.hazir[i] = karis(self.hazir[i], sis(&self.sisli, self.w, self.h, x, y), self.bugu8); } }
        }
    }

    /// Cam kartların arkası: `hazir` BUZ kat küçültülüp iki geçiş kutu bulanığı (ekranda ~BUZ*2*BUZ_R px yarıçap).
    /// ponytail: yalnız `kur`da; 4 sn'lik bulut kayması bulanıkta görünmez, gerekirse gok_kur'da da çağır
    fn buzlu_kur(&mut self) {
        let (bw, bh) = (self.w / BUZ + 1, self.h / BUZ + 1);
        let mut a: Vec<[u32; 3]> = vec![[0; 3]; (bw * bh) as usize];
        for y in 0..bh {
            for x in 0..bw {
                let mut t = [0u32; 3];
                let mut n = 0;
                for yy in y * BUZ..((y + 1) * BUZ).min(self.h) {
                    for xx in x * BUZ..((x + 1) * BUZ).min(self.w) {
                        let p = self.hazir[(yy * self.w + xx) as usize];
                        t = [t[0] + (p >> 16 & 255), t[1] + (p >> 8 & 255), t[2] + (p & 255)];
                        n += 1;
                    }
                }
                a[(y * bw + x) as usize] = t.map(|v| v / n.max(1));
            }
        }
        let mut tmp = a.clone();
        for _ in 0..2 {
            for (sayi, uzun, adim, dis) in [(bh, bw, 1, bw), (bw, bh, bw, 1)] {
                for q in 0..sayi {
                    for i in 0..uzun {
                        let mut t = [0u32; 3];
                        let (lo, hi) = ((i - BUZ_R).max(0), (i + BUZ_R).min(uzun - 1));
                        for j in lo..=hi { let v = a[(q * dis + j * adim) as usize]; t = [t[0] + v[0], t[1] + v[1], t[2] + v[2]]; }
                        let n = (hi - lo + 1) as u32;
                        tmp[(q * dis + i * adim) as usize] = t.map(|v| v / n);
                    }
                }
                std::mem::swap(&mut a, &mut tmp);
            }
        }
        self.buzlu = a.into_iter().map(|v| v[0] << 16 | v[1] << 8 | v[2]).collect();
        self.cam_onbellek.clear();
    }

}

/// Cam panelin ekran kutusu ve köşe yarıçapı: (x0, y0, x1, y1, yarıçap).
fn cam_ekran(cm: &Cam, dot: i32, kay: (i32, i32)) -> (i32, i32, i32, i32, f32) {
    (cm.r.x * dot - kay.0, cm.r.y * dot - kay.1, (cm.r.x + cm.r.w) * dot - kay.0, (cm.r.y + cm.r.h) * dot - kay.1, cm.yaricap * dot as f32)
}

/// Yuvarlak dikdörtgenin işaretli uzaklığı (içeride negatif) ve dışa bakan birim normali.
fn cam_sdf(e: (i32, i32, i32, i32, f32), x: f32, y: f32) -> (f32, f32, f32) {
    let (cx, cy, hw, hh) = ((e.0 + e.2) as f32 / 2.0, (e.1 + e.3) as f32 / 2.0, (e.2 - e.0) as f32 / 2.0, (e.3 - e.1) as f32 / 2.0);
    let rad = e.4.min(hw).min(hh);
    let (dx, dy) = (x - cx, y - cy);
    let (qx, qy) = (dx.abs() - (hw - rad), dy.abs() - (hh - rad));
    let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - rad;
    // normal: köşede yay yönü, kenarda yakın kenarın ekseni
    let (nx, ny) = if qx > 0.0 && qy > 0.0 { let l = (qx * qx + qy * qy).sqrt().max(1e-3); (qx / l, qy / l) } else if qx > qy { (1.0, 0.0) } else { (0.0, 1.0) };
    (d, nx * dx.signum(), ny * dy.signum())
}

/// liquidGL tarzı cam: kenar bandında (kısa kenarın CAM_BANT'ı) arka plan dışarıdan içe kırılır, merkez neredeyse net
/// (hafif buzlu), sol üstten ışık parlar, sağ altta hafif koyulaşır.
fn sivi_cam(foto: &[u32], bz: &[u32], w: i32, h: i32, e: (i32, i32, i32, i32, f32), x: i32, y: i32) -> u32 {
    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
    let (d, nx, ny) = cam_sdf(e, px, py);
    let kisa = ((e.2 - e.0).min(e.3 - e.1)) as f32;
    let bant = (kisa * CAM_BANT).max(4.0);
    let s = (1.0 + d / bant).clamp(0.0, 1.0).powi(2); // kenarda 1, bant içinde 0'a
    let off = s * kisa * CAM_DERIN;
    let (sx, sy) = ((px + nx * off) as i32, (py + ny * off) as i32);
    let net = foto[(sy.clamp(0, h - 1) * w + sx.clamp(0, w - 1)) as usize];
    // liquidGL varsayılanı gibi buzsuz: arka plan net, yalnız kenarda kırılır
    let _ = bz;
    let mut q = net;
    // ışık: sol üstten (-0.6, -0.8); bantta yüze dönük kenar parlar, karşısı koyulaşır
    let isik = -(nx * -0.6 + ny * -0.8) * -1.0;
    if s > 0.0 {
        if isik > 0.0 { q = karis(q, 0xffffff, (isik * s * 110.0) as u32); } else { q = carp(q, 256 - (-isik * s * 40.0) as u32); }
    }
    q
}

/// Cam stili: 1 amirmushich.com/lab/liquid-glass shader'ı (varsayılan), 0 liquidGL (eski). Eskisi: PANO_LG=eski
fn cam_stil() -> u8 {
    static S: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *S.get_or_init(|| u8::from(!std::env::var("PANO_LG").is_ok_and(|v| v == "eski")))
}

/// Fotonun (x, y) noktasındaki bilineer örneği, kanallar 0..255.
fn foto_kanal(foto: &[u32], w: i32, h: i32, x: f32, y: f32, s: u32) -> f32 {
    let (fx, fy) = ((x - 0.5).clamp(0.0, (w - 1) as f32), (y - 0.5).clamp(0.0, (h - 1) as f32));
    let (x0, y0) = (fx as i32, fy as i32);
    let (x1, y1, tx, ty) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1), fx - x0 as f32, fy - y0 as f32);
    let p = |xx: i32, yy: i32| (foto[(yy * w + xx) as usize] >> s & 255) as f32;
    p(x0, y0) * ((1.0 - tx) * (1.0 - ty)) + p(x1, y0) * (tx * (1.0 - ty)) + p(x0, y1) * ((1.0 - tx) * ty) + p(x1, y1) * (tx * ty)
}

const AMIR_BUK: f32 = 0.2;   // kırılma (refraction/100); shader varsayılanı 1, bizde köşeye uzak görüntü katlanmasın diye düşük
const AMIR_TEPE: f32 = 0.5;  // fare üstündeki kartın kırılması
const AMIR_AYRIS: f32 = 0.35; // renk ayrışması (dispersion/100)
const AMIR_PARLA: f32 = 1.0;  // kenar parlaması (highlight/100)
const VURGU_MS: i64 = 350;   // fare kartın üstüne gelince kırılmanın AMIR_TEPE'ye çıkışı (ve inişi)

type Harita = std::rc::Rc<Vec<[f32; 5]>>;
// kart boyu (en, boy, yarıçap) -> geometri haritası ve ekranda son görüldüğü an (`cam_supur` bayatları bırakır)
thread_local!(static HARITA: std::cell::RefCell<Vec<((i32, i32, u32), Harita, Instant)>> = const { std::cell::RefCell::new(Vec::new()) });

/// Kart geometrisi merkeze göre nokta simetrik: yalnız üst yarı saklanır (20 bayt/px), alt yarı `harita_oku`da aynalanır.
fn amir_harita(kw: i32, kh: i32, yaricap: f32) -> Vec<[f32; 5]> {
    (0..(kh + 1) / 2).flat_map(|y| (0..kw).map(move |x| amir_geo(kw, kh, yaricap, x, y))).collect()
}

fn harita_oku(h: &[[f32; 5]], n: usize, i: usize) -> [f32; 5] {
    if i < h.len() { return h[i]; }
    let g = h[n - 1 - i];
    [-g[0], -g[1], g[2], g[3], g[4]]
}

/// Ekranda olmayan kartların arka planını ve 2 dakikadır görülmeyen boyların haritasını bırakır (harita kurmak 50-100 ms,
/// iki boy arasında gidip gelen kart takılmasın). Bir şey bırakıldıysa true.
fn cam_supur(onbellek: &mut Vec<([i32; 4], Vec<u32>, bool)>, ekranda: &[(i32, i32, i32, i32, f32)]) -> bool {
    let n = onbellek.len();
    onbellek.retain(|c| ekranda.iter().any(|e| c.0 == [e.0, e.1, e.2, e.3]));
    HARITA.with(|h| {
        let mut h = h.borrow_mut();
        let m = h.len();
        for k in h.iter_mut().filter(|k| ekranda.iter().any(|e| k.0 == (e.2 - e.0, e.3 - e.1, e.4.to_bits()))) { k.2 = Instant::now(); }
        h.retain(|k| k.2.elapsed() < Duration::from_secs(120));
        h.len() < m
    }) || onbellek.len() < n
}

/// amirmushich.com liquid glass: WebGL2 fragment shader'ının CPU karşılığı (buzsuz, blur 0), kartın tamamı.
/// Kırılma, tül ve parlama yalnız kart boyuna bağlı: boyut başına bir kez hesaplanır, kayan kartta her kare yalnız foto örneklenir.
/// `gor`: kartın görünen sütunları (ekran x aralığı), dışı hesaplanmaz (0 kalır). Büyük kartta satırlar çekirdeklere bölünür:
/// kayan kart her karede yeniden hesaplanıyor, tek çekirdekte kare ~100 ms sürüyordu.
fn amir_kutu(foto: &[u32], w: i32, h: i32, e: (i32, i32, i32, i32, f32), buk: f32, gor: (i32, i32)) -> Vec<u32> {
    let (kw, kh) = (e.2 - e.0, e.3 - e.1);
    let key = (kw, kh, e.4.to_bits());
    let harita = HARITA.with(|h| {
        let mut h = h.borrow_mut();
        if let Some(m) = h.iter().find(|m| m.0 == key) { return m.1.clone(); }
        if h.len() >= 16 { h.remove(0); }
        let m = std::rc::Rc::new(amir_harita(kw, kh, e.4));
        h.push((key, m.clone(), Instant::now()));
        m
    });
    let (harita, n) = (&harita[..], (kw * kh).max(0) as usize);
    let (g0, g1) = ((gor.0 - e.0).clamp(0, kw) as usize, (gor.1 - e.0).clamp(0, kw) as usize);
    let mut cikis = vec![0u32; n];
    if g0 >= g1 || n == 0 { return cikis; }
    let piksel = |i: usize| {
        let g = harita_oku(harita, n, i);
        let (x, y) = ((e.0 + i as i32 % kw) as f32 + 0.5, (e.1 + i as i32 / kw) as f32 + 0.5);
        let (ox, oy) = (g[0] * buk, g[1] * buk);
        let (sx, sy) = (x + ox, y + oy);
        let (kx, ky) = (ox * AMIR_AYRIS * 0.032, oy * AMIR_AYRIS * 0.032);
        let c = if g[0] == 0.0 && g[1] == 0.0 {
            let p = foto[((y as i32).clamp(0, h - 1) * w + (x as i32).clamp(0, w - 1)) as usize];
            [(p >> 16 & 255) as f32, (p >> 8 & 255) as f32, (p & 255) as f32]
        } else {
            [foto_kanal(foto, w, h, sx + kx, sy + ky, 16), foto_kanal(foto, w, h, sx, sy, 8), foto_kanal(foto, w, h, sx - kx, sy - ky, 0)]
        };
        let mut out = 0;
        for (k, t) in [0.91f32, 0.94, 1.0].into_iter().enumerate() {
            let v = (c[k] + (t * 255.0 - c[k]) * g[2]) * g[3];
            out = out << 8 | (v + (255.0 - v) * g[4]).round().clamp(0.0, 255.0) as u32;
        }
        out
    };
    let satirlar = |y0: usize, parca: &mut [u32]| for (y, s) in parca.chunks_mut(kw as usize).enumerate() {
        for x in g0..g1 { s[x] = piksel((y0 + y) * kw as usize + x); }
    };
    let is = if n < 100_000 { 1 } else { thread::available_parallelism().map_or(1, |c| c.get()) };
    if is == 1 { satirlar(0, &mut cikis); } else {
        // 16 satırlık parçalar ortak sıradan alınır: yavaş (E) çekirdek diğerlerini bekletmez
        let sira = Mutex::new(cikis.chunks_mut(16 * kw as usize).enumerate());
        let calis = || loop {
            let Some((j, parca)) = sira.lock().unwrap().next() else { break };
            satirlar(j * 16, parca);
        };
        thread::scope(|sc| { for _ in 1..is { sc.spawn(calis); } calis(); });
    }
    cikis
}

/// Kart içindeki (x, y) pikselinin geometrisi: [kırılma x, kırılma y (kırılma 1 için, doğrusal), tül, koyulaşma çarpanı, parlama].
fn amir_geo(kw: i32, kh: i32, yaricap: f32, x: i32, y: i32) -> [f32; 5] {
    let (hx, hy) = (kw as f32 / 2.0, kh as f32 / 2.0);
    let (px, py) = (x as f32 + 0.5 - hx, y as f32 + 0.5 - hy);
    let s = (hx / 141.5).min(hy / 194.5);
    let r = yaricap.min(hx).min(hy);
    let (qx, qy) = (px.abs() - hx + r, py.abs() - hy + r);
    let d = (qx.max(0.0).hypot(qy.max(0.0))) + qx.max(qy).min(0.0) - r;
    // kenara uzaklıkla azalan kırılma: iki eksenin zarfı tek normalde birleşir
    let (tx, ty) = (((hx - px.abs()) / s).max(0.0), ((hy - py.abs()) / s).max(0.0));
    let u = |t: f32| (1.0 - t / 107.0).max(0.0).powf(4.44);
    let wz = |t: f32| (-t / 34.0).exp() * ((95.0 - t) / 44.0).clamp(0.0, 1.0).powf(1.6);
    let (wx, wy) = (wz(tx), wz(ty));
    let boy = (u(tx).powf(2.55) + u(ty).powf(2.55)).powf(1.0 / 2.55);
    let n = 1.0 / (wx * wx + wy * wy + 1e-9).sqrt();
    let k = boy * 77.75 * s;
    let (mut ox, mut oy) = (-px.signum() * wx * n * k, -py.signum() * wy * n * k);
    // kapsül uçlarında sürekli radyal normal
    let yuvar = { let t = ((r / hx.min(hy) - 0.28) / 0.72).clamp(0.0, 1.0); t * t * (3.0 - 2.0 * t) };
    if yuvar > 0.0 {
        let (ax, ay) = ((hx - r).max(0.0), (hy - r).max(0.0));
        let (vx, vy) = (px - px.clamp(-ax, ax), py - py.clamp(-ay, ay));
        let l = vx.hypot(vy).max(0.001);
        let dus = (1.0 + d.min(0.0) / (107.0 * s)).max(0.0).powf(4.44) * 77.75 * s;
        ox += (-vx / l * dus - ox) * yuvar;
        oy += (-vy / l * dus - oy) * yuvar;
    }
    // ortadaki net alanda kayma yok: foto doğrudan okunur
    if ox.abs() < 0.02 && oy.abs() < 0.02 { (ox, oy) = (0.0, 0.0); }
    // kenara yakın hafif beyaz-mavi tül ve koyulaşma
    let kenar = (-d / s).max(0.0);
    let tul = 0.021 + 0.011 * (-kenar / 16.0).exp();
    let koyu = 1.0 - 0.038 * (-kenar / 17.0).exp();
    // köşegen ağırlıklı yumuşak kenar parlaması (karşılıklı köşeler); yalnız camın içinde
    let kose = (px / hx * 0.5 + py / hy * 0.5).abs();
    let ss = |a: f32, b: f32, v: f32| { let t = ((v - a) / (b - a)).clamp(0.0, 1.0); t * t * (3.0 - 2.0 * t) };
    let isik = 0.24 + 0.25 * ss(0.05, 0.83, kose);
    let jant = if d > 0.0 { 0.0 } else { 1.0 - ss(0.12 * s, 0.78 * s + 0.3, -d) };
    [ox, oy, tul, koyu, (isik * jant * AMIR_PARLA).clamp(0.0, 1.0)]
}

/// Ekran pikselinin bulanık arka planı (`Foto::buzlu`, ekran w x h; bilineer, blok görünmesin).
fn buz(buzlu: &[u32], w: i32, h: i32, x: i32, y: i32) -> u32 {
    {
        let (bw, bh) = (w / BUZ + 1, h / BUZ + 1);
        let (fx, fy) = ((x as f32 + 0.5) / BUZ as f32 - 0.5, (y as f32 + 0.5) / BUZ as f32 - 0.5);
        let (x0, y0) = (fx.floor().clamp(0.0, (bw - 1) as f32) as i32, fy.floor().clamp(0.0, (bh - 1) as f32) as i32);
        let (x1, y1) = ((x0 + 1).min(bw - 1), (y0 + 1).min(bh - 1));
        let (tx, ty) = (((fx - x0 as f32).clamp(0.0, 1.0) * 255.0) as u32, ((fy - y0 as f32).clamp(0.0, 1.0) * 255.0) as u32);
        let g = |x: i32, y: i32| buzlu[(y * bw + x) as usize];
        karis(karis(g(x0, y0), g(x1, y0), tx), karis(g(x0, y1), g(x1, y1), tx), ty)
    }
}

impl Foto {

    /// `hazir`ın gök aralıklarını yazar: taban + bulut (kazançlı; üst bant `kay` kaynak px kayar, alt bant yerinde) + yıldız + derece + perde.
    /// tum false: yalnız kayan üst bant (alt bant kaymayla değişmez).
    fn gok_kur(&mut self, kay: f32, tum: bool) {
        // kart arkasındaki gök değişti; kısmi kurulumda yalnız kayan banda (kırılma payıyla) değen kartlar
        let sinir = GOK_KAYAN * self.k - self.oy;
        self.cam_onbellek.retain(|c| !tum && (c.0[1] as f32 - ((c.0[2] - c.0[0]).min(c.0[3] - c.0[1]) as f32 * CAM_DERIN + 2.0)) >= sinir);
        let (adim, hava, gok, _) = self.anahtar;
        let (kaz, perde, pg, pn) = GOK[gok as usize];
        let t = adim as u32 * 255 / ADIM as u32;
        let ton = gun_tonu(adim);
        let pr = karis(pn, pg, t);
        let (w, bw, bh) = (self.w as usize, BTW as usize, BTH);
        let bulut = &self.bulut;
        // çift doğrusal doku örneği; x sarmalı, y kırpık: (renk, alfa 0..1)
        let ornek = |tx: f32, ty: f32| -> ([f32; 3], f32) {
            let (x0, y0) = (tx.floor(), ty.floor());
            let (fx, fy) = (tx - x0, ty - y0);
            let xs = [(x0 as i32).rem_euclid(BTW) as usize, (x0 as i32 + 1).rem_euclid(BTW) as usize];
            let ys = [(y0 as i32).clamp(0, bh - 1) as usize, (y0 as i32 + 1).clamp(0, bh - 1) as usize];
            let (mut c, mut a) = ([0.0f32; 3], 0.0);
            for (j, wy) in [(0, 1.0 - fy), (1, fy)] {
                for (i, wx) in [(0, 1.0 - fx), (1, fx)] {
                    let (p, ww) = (bulut[ys[j] * bw + xs[i]], wx * wy);
                    c[0] += (p >> 16 & 255) as f32 * ww;
                    c[1] += (p >> 8 & 255) as f32 * ww;
                    c[2] += (p & 255) as f32 * ww;
                    a += (p >> 24) as f32 * ww;
                }
            }
            (c, a / 255.0)
        };
        let bulutlu = kaz > 0.0 && !bulut.is_empty();
        // doku x koordinatı sütun başına bir kez (satırlar arasında aynı)
        let txs: Vec<f32> = (0..self.w).map(|x| (x as f32 + 0.5 + self.ox) / self.k / 2.0 - 0.5).collect();
        // satır içi örnek: y ağırlıkları satır başına hazır, x sarmalı; (r, g, b, a 0..255) önceden çarpılmamış
        let satir_ornek = |r0: &[u32], r1: &[u32], fy: f32, tx: f32| -> [f32; 4] {
            let x0 = tx.floor();
            let fx = tx - x0;
            let i0 = (x0 as i32).rem_euclid(BTW) as usize;
            let i1 = if i0 + 1 == bw { 0 } else { i0 + 1 };
            let mut o = [0.0f32; 4];
            for (p, ww) in [(r0[i0], (1.0 - fx) * (1.0 - fy)), (r0[i1], fx * (1.0 - fy)), (r1[i0], (1.0 - fx) * fy), (r1[i1], fx * fy)] {
                o[0] += (p >> 16 & 255) as f32 * ww;
                o[1] += (p >> 8 & 255) as f32 * ww;
                o[2] += (p & 255) as f32 * ww;
                o[3] += (p >> 24) as f32 * ww;
            }
            o
        };
        let sade = ton == 0 && hava == 0;
        let bg = !tum && self.bugu8 > 0; // tam kurulumda buğu `kur`un sonunda gömülür
        for &(y, x0, x1) in &self.gok_aralik {
            let sy = (y as f32 + 0.5 + self.oy) / self.k;
            if !tum && sy >= GOK_KAYAN { break; } // aralıklar y sıralı
            let tb = self.taban[(sy as usize).min(GOK_Y - 1)];
            let wm = ((GOK_KAYAN - sy) / 80.0).clamp(0.0, 1.0); // üst bant kayar, binaların hizasında durur
            let ty = sy / 2.0 - 0.5;
            let (yf, fy) = (ty.floor(), ty - ty.floor());
            let (j0, j1) = ((yf as i32).clamp(0, bh - 1) as usize, (yf as i32 + 1).clamp(0, bh - 1) as usize);
            let (r0, r1) = if bulutlu { (&bulut[j0 * bw..][..bw], &bulut[j1 * bw..][..bw]) } else { (&[][..], &[][..]) };
            let satir = &mut self.hazir[y as usize * w..][..w];
            for x in x0..x1 {
                let mut c = tb;
                if bulutlu {
                    let tx = txs[x as usize];
                    let mut o = if wm > 0.0 { satir_ornek(r0, r1, fy, tx - kay / 2.0) } else { [0.0; 4] };
                    if wm < 1.0 {
                        let q = satir_ornek(r0, r1, fy, tx);
                        for i in 0..4 { o[i] = o[i] * wm + q[i] * (1.0 - wm); }
                    }
                    let a = (o[3] / 255.0 * kaz).min(1.0);
                    for i in 0..3 { c[i] += (o[i] - c[i]) * a; }
                }
                let d = (hash(x as u32 ^ (y as u32) << 16) % 3) as f32 - 1.0; // ±1 titretme: gradyan bantlanmasın
                let ch = |v: f32| (v + d).clamp(0.0, 255.0) as u32;
                let p = ch(c[0]) << 16 | ch(c[1]) << 8 | ch(c[2]);
                let p = if sade { p } else { derece(p, ton, hava) };
                let p = if perde > 0 { karis(p, pr, perde) } else { p };
                satir[x as usize] = if bg { karis(p, sis(&self.sisli, self.w, self.h, x, y), self.bugu8) } else { p };
            }
        }
        // yıldızlar: kaynakta hash'le sabit 350 nokta, gece ve bulutsuzlukla çarpılır
        let gece = 1.0 - adim as f32 / ADIM as f32;
        if gece > 0.0 {
            for i in 0..350u32 {
                let hs = hash(i.wrapping_mul(2654435761) ^ 0x5eed);
                let (sx, sy) = ((hs % 2752) as f32, (hash(hs) % 600) as f32);
                let (x, y) = ((sx * self.k - self.ox) as i32, (sy * self.k - self.oy) as i32);
                if x < 0 || y < 0 || x >= self.w || y >= self.h || !self.sentez.gok(sx as i32, sy as i32) || (!tum && sy >= GOK_KAYAN) { continue; }
                let wm = ((GOK_KAYAN - sy) / 80.0).clamp(0.0, 1.0);
                let ort = if bulutlu { ornek(sx / 2.0 - 0.5 - kay * wm / 2.0, sy / 2.0 - 0.5).1 * kaz } else { 0.0 };
                let g = (30 + hash(hs ^ 0xa5a5) % 120) as f32 * gece * (1.0 - ort.min(1.0)) * (1.0 - perde as f32 / 255.0)
                    * if bg { (255 - self.bugu8) as f32 / 255.0 } else { 1.0 }; // buğulu gök: tam kurulumdaki gibi sönük
                let i = y as usize * w + x as usize;
                let p = self.hazir[i];
                let ch = |s: u32| (((p >> s & 255) as f32 + g).min(255.0) as u32) << s;
                self.hazir[i] = ch(16) | ch(8) | ch(0);
            }
        }
        // bina kenarı: eski göğün payı yeni gökle değişsin (açık/pembe çizgi kalmasın)
        for &(i, n, a, b) in &self.kenar {
            let b = if bg { karis(b, sis(&self.sisli, self.w, self.h, (i % w as u32) as i32, (i / w as u32) as i32), self.bugu8) } else { b };
            self.hazir[i as usize] = karis(self.hazir[n as usize], b, a as u32);
        }
    }
}

/// Gün doğumu/batımı tonu (0..255), dl' adımından.
fn gun_tonu(adim: u8) -> u32 { ((1.0 - (2.0 * adim as f32 / ADIM as f32 - 1.0).abs()) * 0.18 * 255.0) as u32 }

// ---------- gök: havaya göre bulut ve perde (gerçekçi tema). Doku ve tabanlar tools/canli.py ile ----------

static GOK_SENTEZ: &[u8] = include_bytes!("../assets/gok_sentez.bin");
static GOK_TABAN: &[u8] = include_bytes!("../assets/gok_taban.bin"); // gündüz sonra gece, GOK_Y satır x RGB
static BULUT_GUNDUZ: &[u8] = include_bytes!("../assets/bulut_gunduz.jpg"); // BTW x 2*BTH: üst renk, alt alfa
static BULUT_GECE: &[u8] = include_bytes!("../assets/bulut_gece.jpg");
const GOK_Y: usize = 864;
const BTW: i32 = 1376;
const BTH: i32 = 432;
const GOK_KAYAN: f32 = 330.0; // kaynak satırı: bunun üstü (ilk binaların tepesi) rüzgârla kayar, 80 satırda yerine oturur

/// Gök sınıfı başına (bulut kazancı, perde 0..255, gündüz perde rengi, gece perde rengi).
const GOK: [(f32, u32, u32, u32); 6] = [
    (0.0, 0, 0, 0),                 // açık
    (0.45, 0, 0, 0),                // az bulutlu
    (1.0, 0, 0, 0),                 // parçalı
    (1.0, 153, 0xb2bac4, 0x34364e), // kapalı
    (0.6, 191, 0xcdd2d8, 0x484a5e), // sis
    (1.0, 179, 0xa9b0bb, 0x30324a), // yağış/kar
];

fn gok_sinifi(code: i64) -> u8 {
    match code { 0 => 0, 1 => 1, 2 => 2, 3 => 3, 45 | 48 => 4, 51.. => 5, _ => 2 }
}

/// Bulut kayma hızı, kaynak px/sn: rüzgâra göre clamp(rüzgâr/10, 0.3, 2) ekran px/sn.
fn gok_hizi(ruzgar: f64, k: f32) -> f32 { (ruzgar / 10.0).clamp(0.3, 2.0) as f32 / k }

/// Fotoğraf derecelendirmesi: gün doğumu/batımı tonu (0..255) ve hava sınıfı (0 açık, 1 kapalı, 2 yağış).
fn derece(p: u32, ton: u32, hava: u8) -> u32 {
    let mut q = karis(p, 0xff8a5c, ton);
    if hava == 1 {
        // kapalı: doygunluk -%40, parlaklık -%12
        let l = ((q >> 16 & 255) * 77 + (q >> 8 & 255) * 150 + (q & 255) * 29) >> 8;
        q = carp(karis(q, l * 0x010101, 102), 225);
    } else if hava == 2 {
        // yağış/kar: parlaklık -%25, griye %20
        q = karis(carp(q, 192), 0x7d889e, 51);
    }
    q
}

// ---------- buğulu camda yağmur (gerçekçi tema, deney). Fikir: BigWIngs "Heartfelt" (shadertoy ltffzl); kod bizim ----------
// Durumsuz: damlalar ve silinen izler duvar saatinden ve hash'ten çıkar. Kare başına iş yalnız kutusu değişen damlalar kadar,
// izlerin yeniden buğulanması saniyede bir.

const DAMLA_KARE: u64 = 100; // ms: kayan damlalar 10 fps
const DAMLA_HUCRE: f32 = 42.0; // sabit damla ızgarası, kaynak px
const KAYAN: u32 = 7; // kayan damla şeridi (12 çok kalabalıktı)
const IZ_OMUR: f32 = 6.0; // sn: kayan damlanın arkasında kalan iz damlalarının küçülüp kaybolması
const BUGU_YENI: f32 = 20.0; // sn: damlanın sildiği iz bu sürede yeniden buğulanır
const IZ_TIK: f32 = 3.0; // sn: iz şeridi bu aralıkla, şeritler sırayla yeniden buğulanır (yaş şeridin son tikinden)

/// Buğu yoğunluğu 0..1 (0 buğusuz, 1 şehir yalnız bulanık). Deneme: PANO_BUGU=0.7
fn bugu() -> f32 {
    static B: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *B.get_or_init(|| std::env::var("PANO_BUGU").ok().and_then(|v| v.parse().ok()).unwrap_or(0.55f32).clamp(0.0, 0.75))
}

/// Camdaki damla: merkez ve yarıçap ekran px; uz üst yarının uzaması (kayan damla gözyaşı gibi).
#[derive(Clone, Copy)]
struct Damla { id: u32, x: f32, y: f32, r: f32, uz: f32 }

impl Damla {
    fn kutu(&self, w: i32, h: i32) -> [i32; 4] {
        [((self.x - self.r) as i32 - 1).clamp(0, w), ((self.y - self.r * self.uz) as i32 - 1).clamp(0, h),
         ((self.x + self.r) as i32 + 2).clamp(0, w), ((self.y + self.r) as i32 + 2).clamp(0, h)]
    }
}

/// Kayan damlanın bir turu: yol x(q) = x0 + salınım, baş y, yarıçap; gecen: turun başından beri sn, p: tur süresi.
#[derive(Clone, Copy)]
struct Serit { id: u32, faz: f32, x0: f32, fz: f32, y: f32, r: f32, gecen: f32, p: f32, boy: f32, k: f32 }

impl Serit {
    fn x(&self, y: f32) -> f32 { self.x0 + 7.0 * self.k * (((y + 40.0 * self.k) / self.boy) * 9.0 + self.fz).sin() }
    /// Yolun y satırından geçeli kaç sn oldu (doğrusal yaklaşım); baş henüz gelmediyse None.
    fn yas(&self, y: f32) -> Option<f32> { (y <= self.y).then(|| (self.gecen - (y + 40.0 * self.k) / self.boy * self.p).max(0.0)) }
    /// Şeridin t'den önceki son tikinden beri geçen sn: iz yaşı o tikteki haliyle donar.
    fn gecikme(&self, t: f32) -> f32 { (t + self.faz).rem_euclid(IZ_TIK) }
}

/// Şerit başına şimdiki ve önceki tur (önceki turun izi hâlâ buğulanıyor olabilir).
fn yollar(t: f32, w: i32, h: i32, k: f32) -> Vec<Serit> {
    let boy = h as f32 + 80.0 * k;
    let ilerle = |u: f32| u - (u * std::f32::consts::TAU * 5.0).sin() / (std::f32::consts::TAU * 5.0) * 0.85;
    let mut v = vec![];
    for i in 0..KAYAN {
        let hs = hash(i ^ 0xa11ce);
        let p = 9.0 + (hs % 9) as f32;
        let e = t / p + (hs >> 8 & 1023) as f32 / 1024.0;
        for geri in 0..3u32 { // 9 sn'lik turda 20 sn'lik iz: son üç tur
            let tur = (e.floor() as u32).wrapping_sub(geri);
            let h1 = hash(hs ^ tur.wrapping_mul(0x85ebca6b));
            let u = e - e.floor();
            let y = if geri == 0 { ilerle(u) * boy - 40.0 * k } else { boy };
            v.push(Serit { id: 0x8000_0000 | i << 20 | (tur & 255) << 12, faz: i as f32 * IZ_TIK / KAYAN as f32, x0: (h1 % 1000) as f32 / 1000.0 * w as f32, fz: (h1 >> 12 & 63) as f32,
                         y, r: ((14.0 + (h1 >> 20 & 7) as f32) * k).round(), gecen: (u + geri as f32) * p, p, boy, k });
        }
    }
    v
}

/// ms anındaki damlalar. Yarıçap 1 px'e yuvarlanır: küçülen damla saniyede ~bir kez kirlenir, her karede değil.
fn damlalar(ms: i64, w: i32, h: i32, k: f32) -> Vec<Damla> {
    let t = (ms.rem_euclid(86_400_000)) as f32 / 1000.0;
    let fr = |v: f32| v - v.floor();
    let mut v = vec![];
    // sabit damlalar: hücre başına en çok bir tane; belirir, durur, buharlaşır
    let g = DAMLA_HUCRE * k;
    let (nx, ny) = ((w as f32 / g).ceil() as u32, (h as f32 / g).ceil() as u32);
    for cy in 0..ny {
        for cx in 0..nx {
            let id = cy * 1000 + cx;
            let h0 = hash(id.wrapping_mul(2654435761) ^ 0x51ed);
            let p = 25.0 + (h0 % 35) as f32;
            let e = t / p + (h0 >> 8 & 1023) as f32 / 1024.0;
            let h1 = hash(h0 ^ (e.floor() as u32).wrapping_mul(0x9e3779b9));
            if h1 % 100 >= 60 { continue; }
            let u = fr(e);
            // ömür boyu aynı boy (yalnız doğarken ve kaybolurken kirlenir); çoğu küçük, arada iri
            let z = (h1 >> 24 & 255) as f32 / 255.0;
            let r = ((2.5 + 10.0 * z * z * z) * k).round();
            if u > 0.75 { continue; }
            let (x, y) = ((cx as f32 + (h1 >> 8 & 255) as f32 / 256.0) * g, (cy as f32 + (h1 >> 16 & 255) as f32 / 256.0) * g);
            v.push(Damla { id: id << 1, x, y, r, uz: 1.0 });
        }
    }
    // kayan damlalar: takıl-kay hareketi, arkada küçülen iz damlaları
    for yl in yollar(t, w, h, k) {
        if yl.y < h as f32 + yl.r { v.push(Damla { id: yl.id, x: yl.x(yl.y), y: yl.y, r: yl.r, uz: 1.5 }); }
        let aralik = 2.2 * yl.r;
        let mut n = (yl.y.min(h as f32 + aralik) / aralik).floor() as i32;
        while n as f32 * aralik > -10.0 {
            let yj = n as f32 * aralik;
            n -= 1;
            let Some(yas) = yl.yas(yj) else { continue };
            if yas > IZ_OMUR { break; }
            let rj = (yl.r * 0.3 * (1.0 - yas / IZ_OMUR)).round();
            if rj >= 2.0 && yl.y - yj > yl.r * 1.5 {
                v.push(Damla { id: yl.id | 0x800 | ((n + 1) & 0x7ff) as u32, x: yl.x(yj), y: yj, r: rj, uz: 1.0 });
            }
        }
    }
    v
}

/// Tiki bu karede gelen iz şeritleri (ekran kutusu): t0 önceki kare, t şimdiki (sn).
fn iz_kutulari(t0: f32, t: f32, w: i32, h: i32, k: f32) -> Vec<[i32; 4]> {
    yollar(t, w, h, k).iter().filter(|yl| ((t + yl.faz) / IZ_TIK).floor() != ((t0 + yl.faz) / IZ_TIK).floor()).filter_map(|yl| {
        let ust = (yl.gecen - BUGU_YENI - IZ_TIK) / yl.p * yl.boy - 40.0 * yl.k; // bundan yukarısı çoktan buğulandı
        let (y0, y1) = ((ust as i32).clamp(0, h), ((yl.y + yl.r) as i32 + 2).clamp(0, h));
        (y0 < y1).then(|| [((yl.x0 - 8.0 * yl.k - yl.r) as i32 - 2).clamp(0, w), y0, ((yl.x0 + 8.0 * yl.k + yl.r) as i32 + 3).clamp(0, w), y1])
    }).collect()
}

/// Buğunun sisi: `sisli`den (1/BUZ ölçekte tonlanmış bulanık) tamsayı bilineer örnek. `hazir` = karis(net, sis, bugu8);
/// gömme ve `netle` aynı fonksiyonu kullanır, yoksa net piksel kayar.
fn sis(sl: &[u32], w: i32, h: i32, x: i32, y: i32) -> u32 {
    const _: () = assert!(BUZ == 4);
    let (bw, bh) = (w / BUZ + 1, h / BUZ + 1);
    // örnek merkezi (x + 0.5) / 4 - 0.5 = (2x - 3) / 8; ağırlık 1/8 adımla 0..224
    let (nx, ny) = ((2 * x - 3).max(0), (2 * y - 3).max(0));
    let (x0, y0) = ((nx >> 3).min(bw - 1), (ny >> 3).min(bh - 1));
    let (x1, y1) = ((x0 + 1).min(bw - 1), (y0 + 1).min(bh - 1));
    let (tx, ty) = ((nx & 7) as u32 * 32, (ny & 7) as u32 * 32);
    let (a, b, c, d) = (sl[(y0 * bw + x0) as usize], sl[(y0 * bw + x1) as usize], sl[(y1 * bw + x0) as usize], sl[(y1 * bw + x1) as usize]);
    let ch = |k: u32| ((((a >> k & 255) * (256 - tx) + (b >> k & 255) * tx) * (256 - ty) + ((c >> k & 255) * (256 - tx) + (d >> k & 255) * tx) * ty) >> 16) << k;
    ch(16) | ch(8) | ch(0)
}

/// Buğulu pikselden net olanı geri çıkarır: q = net + (s - net) * b  =>  net = (q - s * b) / (1 - b). b en çok 191 (hata en çok x4).
fn netle(q: u32, s: u32, b: u32) -> u32 {
    let ch = |k: u32| (((q >> k & 255) as i32 * 255 - (s >> k & 255) as i32 * b as i32) / (255 - b as i32)).clamp(0, 255) as u32;
    ch(16) << 16 | ch(8) << 8 | ch(0)
}

/// Kayan damlaların sildiği izler: r içinde buğulu pikseli nete doğru açar (20 sn'de yeniden buğulanır). Arayüz ve cam kart atlanır.
fn iz_ciz(f: &mut Foto, c: &Canvas, dot: i32, r: [i32; 4], kay: (i32, i32), yl: &[Serit], cam: &[bool], t: f32) {
    if f.bugu8 == 0 { return; }
    let (w, h) = (f.w, f.h);
    let yl: Vec<&Serit> = yl.iter().filter(|y| (y.x0 + 8.0 * y.k + y.r) as i32 >= r[0] && (y.x0 - 8.0 * y.k - y.r) as i32 <= r[2]).collect();
    if yl.is_empty() { return; }
    let mut izler: Vec<(f32, f32, f32)> = Vec::with_capacity(yl.len());
    for y in r[1]..r[3] {
        let fy = y as f32 + 0.5;
        // satırdan geçen izler: (merkez x, yarı genişlik, silinme 0..1)
        izler.clear();
        izler.extend(yl.iter().filter_map(|l| {
            let s = 1.0 - (l.yas(fy)? - l.gecikme(t)).max(0.0) / BUGU_YENI;
            (s > 0.0).then(|| (l.x(fy), l.r * 0.85, s * s))
        }));
        let cy = ((y + kay.1) / dot).min(c.h - 1);
        for &(cx, yg, s) in &izler {
            for x in ((cx - yg) as i32).max(r[0])..((cx + yg) as i32 + 1).min(r[2]) {
                let sil = s * (1.0 - ((x as f32 + 0.5 - cx).abs() - yg * 0.6) / (yg * 0.4)).clamp(0.0, 1.0);
                if sil <= 0.01 { continue; }
                let ci = (cy * c.w + ((x + kay.0) / dot).min(c.w - 1)) as usize;
                if c.px[ci] >> 24 != 255 || cam.get(ci) == Some(&true) { continue; }
                let i = (y * w + x) as usize;
                let q = f.cikis[i];
                f.cikis[i] = karis(q, netle(q, sis(&f.sisli, w, h, x, y), f.bugu8), (sil * 255.0) as u32);
            }
        }
    }
}

/// Damlaları r içinde `cikis`a basar: damla arkasındaki geniş alanı ters ve net gösteren mercek, koyu kenar, sol üstte parıltı.
/// Opak arayüzün altına basmaz; cam ve yazılar sonra üstüne gelir.
fn damla_ciz(f: &mut Foto, c: &Canvas, dot: i32, r: [i32; 4], kay: (i32, i32), ds: &[Damla], gece: f32) {
    let (w, h) = (f.w, f.h);
    let parilti = 170.0 - 90.0 * gece;
    for d in ds {
        let b = d.kutu(w, h);
        for y in b[1].max(r[1])..b[3].min(r[3]) {
            let cy = ((y + kay.1) / dot).min(c.h - 1);
            for x in b[0].max(r[0])..b[2].min(r[2]) {
                let p = c.px[(cy * c.w + ((x + kay.0) / dot).min(c.w - 1)) as usize];
                if p >> 24 == 0 { continue; }
                let dx = (x as f32 + 0.5 - d.x) / d.r;
                let dy = (y as f32 + 0.5 - d.y) / d.r;
                let dy = if dy < 0.0 { dy / d.uz } else { dy };
                let r2 = dx * dx + dy * dy;
                if r2 >= 1.0 { continue; }
                let rr = r2.sqrt();
                let (sx, sy) = ((d.x - dx * d.r * 2.6) as i32, (d.y - dy * d.r * 2.6) as i32);
                let (sx, sy) = (sx.clamp(0, w - 1), sy.clamp(0, h - 1));
                let mut q = f.hazir[(sy * w + sx) as usize];
                if f.bugu8 > 0 { q = netle(q, sis(&f.sisli, w, h, sx, sy), f.bugu8); } // damla buğuyu deler: arkası net
                q = carp(q, (256.0 * (1.08 - 0.45 * r2 * r2)) as u32);
                let s = 1.0 - ((dx + 0.35).powi(2) + (dy + 0.45).powi(2)) / 0.06;
                if s > 0.0 { q = karis(q, 0xffffff, (s * parilti) as u32); }
                let i = (y * w + x) as usize;
                let a = ((1.0 - rr) * d.r).clamp(0.0, 1.0);
                let taban = if p >> 24 == 255 { f.cikis[i] } else { f.hazir[i] };
                f.cikis[i] = piksel(p, karis(taban, q, (a * 255.0) as u32));
            }
        }
    }
}

// ---------- uçan araçlar (gerçekçi tema). Şartname ve ölçümler: Dayı ----------
// Sabitler KAYNAK foto (2752x1536) koordinatında; sprite ve maske Foto ile kurulur, piksel temada bellekte yok.

static ARAC_GUNDUZ: &[u8] = include_bytes!("../assets/arac_gunduz.rgba");
static ARAC_GECE: &[u8] = include_bytes!("../assets/arac_gece.rgba");
static GOK_MASKE: &[u8] = include_bytes!("../assets/gok_maske.bin");
const UCUS_DONGU: i64 = 100_000; // ms; uçuş planı bu döngüde döner

/// (sprite, ayna, başlangıç, bitiş, ölçek başı/sonu, süre ms); nokta sprite merkezi, konum ve ölçek doğrusal.
const ROTALAR: [(usize, bool, (f32, f32), (f32, f32), (f32, f32), i64); 3] = [
    (0, false, (1900.0, 640.0), (-70.0, 400.0), (0.80, 1.00), 11_000), // A yakın: kulelerin arkasından sola
    (1, false, (1420.0, 650.0), (-50.0, 520.0), (0.55, 0.70), 14_000), // B uzak: kubbenin üstünden
    (0, true, (1800.0, 470.0), (2830.0, 370.0), (0.75, 0.60), 9_000),  // C Fuji üstü, sağa
];

/// Sprite başına: kuyruk ve lamba (sprite yerel px), gece iz şeritleri (dik kayma, eklemeli RGB, boy), kuyruk alevi.
const EKLER: [((f32, f32), (f32, f32), &[(f32, [f32; 3], f32)], Option<[f32; 3]>); 2] = [
    ((98.0, 26.0), (36.0, 9.0), &[(-5.0, [88.0, 45.0, 70.0], 300.0), (5.0, [66.0, 68.0, 80.0], 70.0), (17.0, [70.0, 42.0, 64.0], 300.0)], None),
    ((59.0, 12.0), (38.0, 2.0), &[(2.0, [40.0, 80.0, 68.0], 220.0)], Some([163.0, 104.0, 102.0])),
];

/// ms anında uçan araçlar: (rota, 0..1 ilerleme). Duvar saatinden, durumsuz.
fn ucuslar(ms: i64) -> [Option<(usize, f32)>; 2] {
    let (n, p) = (ms.div_euclid(UCUS_DONGU), ms.rem_euclid(UCUS_DONGU));
    let plan: [Option<(usize, i64)>; 2] = match n % 4 { 0 => [Some((0, 0)), None], 1 => [Some((1, 0)), None], 2 => [Some((2, 0)), None], _ => [Some((0, 0)), Some((1, 2500))] };
    plan.map(|o| o.and_then(|(r, bas)| { let t = p - bas; (0..ROTALAR[r].5).contains(&t).then(|| (r, t as f32 / ROTALAR[r].5 as f32)) }))
}

struct Sprite { w: i32, h: i32, renk: Vec<u32>, alfa: Vec<u8> }

// ---------- büyük saat: parlak rakam görselleri ve deredeki yansıması ----------

/// Saat kadranı: "0123456789:" atlası (yan yana, üst yarı renk, alt yarı alfa), hücre genişlikleri, hücrenin üst ve altındaki
/// ışıma payı, rakam ve ":" yerleşim genişliği. Hepsi atlas pikseli, hücre RAKAM_BOY yüksek.
struct Kadran { jpg: &'static [u8], en: [i32; 11], pay: i32, yer: (i32, i32) }
const RAKAM_BOY: i32 = 400;
static KADRANLAR: [Kadran; 7] = [
    Kadran { jpg: include_bytes!("../assets/rakam.jpg"), en: [319, 186, 276, 279, 316, 279, 293, 273, 305, 296, 83], pay: 0, yer: (346, 134) }, // tools/rakam.py
    // kalanlar tools/kadran.py
    Kadran { jpg: include_bytes!("../assets/kadran_siber.jpg"), en: [326; 11], pay: 50, yer: (240, 110) },
    Kadran { jpg: include_bytes!("../assets/kadran_nixie.jpg"), en: [220; 11], pay: 24, yer: (212, 212) },
    Kadran { jpg: include_bytes!("../assets/kadran_kristal.jpg"), en: [323; 11], pay: 49, yer: (246, 110) },
    Kadran { jpg: include_bytes!("../assets/kadran_neon.jpg"), en: [334; 11], pay: 51, yer: (254, 110) },
    Kadran { jpg: include_bytes!("../assets/kadran_holo.jpg"), en: [317; 11], pay: 40, yer: (262, 130) },
    Kadran { jpg: include_bytes!("../assets/kadran_led.jpg"), en: [297; 11], pay: 40, yer: (250, 120) },
];
/// Saatin tonları: ilki görselin kendi rengi, kalanlar pano tonları (nane, kehribar, gök mavisi, lila).
const TONLAR: [Option<[u32; 3]>; 5] = [None, Some([80, 255, 195]), Some([255, 165, 50]), Some([85, 170, 255]), Some([170, 120, 255])];

/// Rengi tona çevirir: gri payı (beyaz parlama, siyah cam) kalır, renkli payı tonun rengini alır.
fn tonla(p: u32, ton: Option<[u32; 3]>) -> u32 {
    let Some(t) = ton else { return p };
    let k = [p >> 16 & 255, p >> 8 & 255, p & 255];
    let (az, cok) = (k[0].min(k[1]).min(k[2]), k[0].max(k[1]).max(k[2]));
    t.iter().fold(0, |o, c| o << 8 | (az + (cok - az) * c / 255))
}

fn kadran_yolu() -> std::path::PathBuf { ayar_yolu().with_file_name("kadran") }
/// "kadran ton": eksik ya da geçersiz olan 0.
fn kadran_oku(s: &str) -> (usize, usize) {
    let mut i = s.split_whitespace().map(|v| v.parse().unwrap_or(0));
    (i.next().filter(|k| *k < KADRANLAR.len()).unwrap_or(0), i.next().filter(|k| *k < TONLAR.len()).unwrap_or(0))
}
const RAKAM_OLCEK: f32 = 0.9;  // rakam boyu, yazı kutusunun büyük harf boyuna göre
const YANSIMA_BOY: f32 = 0.45; // yansımanın söndüğü uzaklık, rakam boyuna göre
const YANSIMA: (f32, f32, f32) = (0.04, 0.4, 0.45); // yansımanın gücü: karada gündüz, karada gece (cam zemin gibi), suyun ortasında
const KIYI: f32 = 90.0;        // ekran px: gücün kıyıda sudan karaya indiği bant

/// Kadranın rakamlarını `h` hücre boyunda, `ton` renginde açar; yanında yansımada kullanılan 1/3 boyları (küçük olduğu için zaten yumuşak).
fn rakam_ac(kd: &Kadran, ton: Option<[u32; 3]>, h: i32) -> (Vec<Sprite>, Vec<Sprite>) {
    let aw: i32 = kd.en.iter().sum();
    let Some((raw, ..)) = jpeg_ac(kd.jpg).filter(|r| (r.1, r.2, r.3) == (aw, 2 * RAKAM_BOY, 3)) else { return (vec![], vec![]) };
    let o = RAKAM_BOY as f32 / h as f32;
    let mut x0 = 0;
    let buyuk: Vec<Sprite> = kd.en.iter().map(|&en| {
        let w = (en as f32 / o).round() as i32;
        let mut sp = Sprite { w, h, renk: Vec::with_capacity((w * h) as usize), alfa: Vec::with_capacity((w * h) as usize) };
        for i in 0..w * h {
            let (fx, fy) = ((((i % w) as f32 + 0.5) * o - 0.5).max(0.0), (((i / w) as f32 + 0.5) * o - 0.5).max(0.0));
            let (ix, iy) = (fx as i32, fy as i32);
            let (ax, ay) = (fx - ix as f32, fy - iy as f32);
            let oku = |kat: i32, ch: i32| {
                let p = |dx: i32, dy: i32| raw[((((iy + dy).min(RAKAM_BOY - 1) + kat) * aw + x0 + (ix + dx).min(en - 1)) * 3 + ch) as usize] as f32;
                (p(0, 0) * (1.0 - ax) + p(1, 0) * ax) * (1.0 - ay) + (p(0, 1) * (1.0 - ax) + p(1, 1) * ax) * ay
            };
            sp.renk.push(tonla((oku(0, 0).round() as u32) << 16 | (oku(0, 1).round() as u32) << 8 | oku(0, 2).round() as u32, ton));
            // JPEG alfa gürültüsü uçlarda kesilir
            sp.alfa.push(match oku(RAKAM_BOY, 0) as u8 { 0..=11 => 0, 244.. => 255, a => a });
        }
        x0 += en;
        sp
    }).collect();
    let kucuk = buyuk.iter().map(|b| {
        let (w, h) = (b.w / 3, b.h / 3);
        let ort = |i: i32, al: &dyn Fn(usize) -> u32| (0..9).map(|j| al(((i / w * 3 + j / 3) * b.w + i % w * 3 + j % 3) as usize)).sum::<u32>() / 9;
        Sprite { w, h, alfa: (0..w * h).map(|i| ort(i, &|j| b.alfa[j] as u32) as u8).collect(),
            renk: (0..w * h).map(|i| [16, 8, 0].iter().map(|s| ort(i, &|j| b.renk[j] >> s & 255) << s).sum()).collect() }
    }).collect();
    (buyuk, kucuk)
}

/// Büyük saat (Yazi::balon): eşit aralıklı rakamlar, altında yansıma: suda derenin dalgasıyla kıpırdar, karada gece cam zemindeki gibi durur, gündüz söner.
fn balonlar(f: &mut Foto, l: &[Yazi], dot: i32, r: [i32; 4], kay: (i32, i32), gece: f32, su_t: Option<f32>, ortu: Option<([i32; 4], usize)>) {
    for (n, t, (no, ton)) in l.iter().enumerate().filter_map(|(n, t)| Some((n, t, t.balon?))) {
        let kd = &KADRANLAR[no];
        let (bx, by, bw, cap) = (t.x * dot - kay.0, t.y * dot - kay.1, (t.w * dot) as f32, (CAP * t.k * dot) as f32);
        let idx: Vec<usize> = t.s.chars().filter_map(|c| "0123456789:".find(c)).collect();
        // yerleşim rakam boyu cinsinden: her rakam aynı yeri tutar, saat değişince kaymaz
        let en = |i: usize| if i == 10 { kd.yer.1 } else { kd.yer.0 } as f32 / (RAKAM_BOY - 2 * kd.pay) as f32;
        let top: f32 = idx.iter().map(|&i| en(i)).sum();
        let h = ((cap * RAKAM_OLCEK).min(bw / top) as i32).max(3);
        let taban = by + (cap as i32 + h) / 2; // gövde boşluğun dikey ortasında, yansıma hesaba katılmaz
        // hücre: gövde (h) ile üstündeki ve altındaki ışıma payı
        let hh = h * RAKAM_BOY / (RAKAM_BOY - 2 * kd.pay);
        let pay = (hh - h) / 2;
        let boy = h as f32 * YANSIMA_BOY;
        let k = [r[0].max(0), r[1].max(taban - h - pay), r[2].min(f.w), r[3].min(f.h).min(taban + boy as i32)];
        if k[0] >= k[2] || k[1] >= k[3] { continue; }
        if f.rakam.as_ref().is_none_or(|b| b.0 != (no, ton, hh)) { let (b, c) = rakam_ac(kd, TONLAR[ton], hh); f.rakam = Some(((no, ton, hh), b, c)); bellek_birak(); }
        let Some((_, buyuk, kucuk)) = &f.rakam else { continue };
        let isik = 256 - (gece * 26.0) as u32; // gece biraz kısık
        let kara = YANSIMA.0 + (YANSIMA.1 - YANSIMA.0) * gece;
        let mut pen = bx as f32 + (bw - top * h as f32) / 2.0;
        for &i in &idx {
            let (Some(b), Some(kc)) = (buyuk.get(i), kucuk.get(i)) else { break };
            let gx = (pen + (en(i) * h as f32 - b.w as f32) / 2.0).round() as i32;
            pen += en(i) * h as f32;
            for q in disla([k[0].max(gx - 12), k[1], k[2].min(gx + b.w + 12), k[3]], ortu.filter(|o| n < o.1).map(|o| o.0)) {
                for y in q[1].max(taban)..q[3] {
                    let d = (y - taban) as f32;
                    let sol = (1.0 - d / boy).max(0.0).powf(1.3) * 256.0;
                    let (a, z) = f.su.get(y as usize).copied().unwrap_or((0, 0));
                    let dalga = su_t.map_or(0, |t| su_dalga(y, f.k, f.oy, t).0) as f32;
                    // su perspektifle basık: yansıma dikeyde biraz sıkışır
                    let fy = (pay as f32 + h as f32 * 0.975 - d * 1.25) / 3.0 - 0.5; // glif hücresinin alt boşluğu atlanır
                    let iy = fy.floor() as i32;
                    if iy < 0 || iy + 1 >= kc.h { continue; }
                    let ay = ((fy - iy as f32) * 16.0) as u32;
                    for x in q[0]..q[2] {
                        let su = if a < z { (((x - a).min(z - x)) as f32 / KIYI + 0.5).clamp(0.0, 1.0) } else { 0.0 };
                        let su = su * su * (3.0 - 2.0 * su);
                        let fx = ((x - gx) as f32 + 0.5 + dalga * su) / 3.0 - 0.5;
                        let ix = fx.floor() as i32;
                        if ix < 0 || ix + 1 >= kc.w { continue; }
                        let ax = ((fx - ix as f32) * 16.0) as u32;
                        let j = (iy * kc.w + ix) as usize;
                        let orta = |v: &dyn Fn(usize) -> u32| ((v(j) * (16 - ax) + v(j + 1) * ax) * (16 - ay) + (v(j + kc.w as usize) * (16 - ax) + v(j + kc.w as usize + 1) * ax) * ay) >> 8;
                        let al = (orta(&|j| kc.alfa[j] as u32) as f32 * (kara + (YANSIMA.2 - kara) * su) * sol) as u32 >> 8;
                        if al == 0 { continue; }
                        let c = [16, 8, 0].iter().map(|s| orta(&|j| kc.renk[j] >> s & 255) << s).sum();
                        let o = &mut f.cikis[(y * f.w + x) as usize];
                        *o = karis(*o, carp(c, isik), al);
                    }
                }
                for y in q[1]..q[3].min(taban - h - pay + b.h) {
                    for x in q[0].max(gx)..q[2].min(gx + b.w) {
                        let j = ((y - taban + h + pay) * b.w + x - gx) as usize;
                        if b.alfa[j] > 0 { let o = &mut f.cikis[(y * f.w + x) as usize]; *o = karis(*o, carp(b.renk[j], isik), b.alfa[j] as u32); }
                    }
                }
            }
        }
    }
}

/// arac_*.rgba: art arda (u16le w, u16le h, w*h RGBA).
fn sprite_ac(b: &[u8]) -> Vec<(i32, i32, &[u8])> {
    let mut v = vec![];
    let mut o = 0;
    while o + 4 <= b.len() {
        let (w, h) = (u16::from_le_bytes([b[o], b[o + 1]]) as i32, u16::from_le_bytes([b[o + 2], b[o + 3]]) as i32);
        let n = (w * h * 4) as usize;
        let Some(d) = b.get(o + 4..o + 4 + n) else { break };
        v.push((w, h, d));
        o += 4 + n;
    }
    v
}

/// Gök maskesi, kaynak çözünürlükte bit dizisi: bandın üstü gök, altı bina.
struct Maske { y0: i32, n: i32, w: i32, bit: Vec<u64> }

impl Maske {
    /// gok_maske.bin: u16le y0, satır, genişlik; satır başına u16le n ve n adet [x0, x1) gök aralığı. Dosya tam tükenmezse None.
    fn ac(b: &[u8]) -> Option<Maske> {
        let u = |o: usize| b.get(o..o + 2).map(|s| u16::from_le_bytes([s[0], s[1]]) as i32);
        let (y0, n, w) = (u(0)?, u(2)?, u(4)?);
        let mut bit = vec![0u64; ((n * w) as usize).div_ceil(64)];
        let mut o = 6;
        for y in 0..n {
            let k = u(o)?;
            o += 2;
            for _ in 0..k {
                let (a, e) = (u(o)?, u(o + 2)?);
                o += 4;
                for x in a..e.min(w) { let i = (y * w + x) as usize; bit[i / 64] |= 1 << (i % 64); }
            }
        }
        (o == b.len()).then_some(Maske { y0, n, w, bit })
    }
    fn gok(&self, x: i32, y: i32) -> bool {
        if y < self.y0 { return true; }
        if y >= self.y0 + self.n { return false; }
        let i = ((y - self.y0) * self.w + x.clamp(0, self.w - 1)) as usize;
        self.bit[i / 64] >> (i % 64) & 1 == 1
    }
    /// Kaynak noktadaki gök kaplaması 0..=255, bilineer (büyütülmüş ekranda kenar basamaklanmasın).
    fn kapsam(&self, kx: f32, ky: f32) -> u32 {
        let (x, y) = (kx - 0.5, ky - 0.5);
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let g = |dx: i32, dy: i32| self.gok(x0 as i32 + dx, y0 as i32 + dy) as u32 as f32;
        (((g(0, 0) * (1.0 - fx) + g(1, 0) * fx) * (1.0 - fy) + (g(0, 1) * (1.0 - fx) + g(1, 1) * fx) * fy) * 255.0) as u32
    }
}

/// Bir anlık araç: kaynak koordinatında merkez, ölçek, yön (aynalı -1), iz yönü (hızın tersi) ve lamba durumu.
struct Arac { rota: usize, s: usize, yon: f32, cx: f32, cy: f32, olc: f32, d: (f32, f32), lamba: bool }

impl Arac {
    fn yeni(rota: usize, u: f32, ms: i64) -> Arac {
        let (s, ayna, (x0, y0), (x1, y1), (k0, k1), _) = ROTALAR[rota];
        let l = ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt();
        Arac { rota, s, yon: if ayna { -1.0 } else { 1.0 }, cx: x0 + (x1 - x0) * u, cy: y0 + (y1 - y0) * u, olc: k0 + (k1 - k0) * u,
               d: (-(x1 - x0) / l, -(y1 - y0) / l), lamba: ms.rem_euclid(1000) < 500 }
    }
    /// Sprite yerel noktasının kaynak koordinatı.
    fn yerel(&self, (px, py): (f32, f32), sp: &Sprite) -> (f32, f32) {
        (self.cx + self.yon * (px - sp.w as f32 / 2.0) * self.olc, self.cy + (py - sp.h as f32 / 2.0) * self.olc)
    }
    /// Kirli dikdörtgen, ekran px [x0, y0, x1, y1]: gövde + 2 px, gece iz ve alev dahil.
    fn kutu(&self, f: &Foto, gece: f32) -> [i32; 4] {
        let sp = &f.arac[self.s];
        let (hw, hh) = (sp.w as f32 * self.olc / 2.0 + 2.0, sp.h as f32 * self.olc / 2.0 + 2.0);
        let mut k = [self.cx - hw, self.cy - hh, self.cx + hw, self.cy + hh];
        if gece > 0.0 {
            let (kx, ky) = self.yerel(EKLER[self.s].0, sp);
            let boy = EKLER[self.s].2.iter().map(|z| z.2).fold(0.0, f32::max) * self.olc;
            let (ex, ey) = (kx + self.d.0 * boy, ky + self.d.1 * boy);
            let p = 22.0 * self.olc;
            k = [k[0].min(ex - 3.0).min(kx - 3.0), k[1].min(ey - p).min(ky - p), k[2].max(ex + 3.0).max(kx + 3.0), k[3].max(ey + p).max(ky + p)];
        }
        let e = |v: f32, o: f32, m: i32| ((v * f.k - o) as i32).clamp(0, m);
        [e(k[0], f.ox, f.w), e(k[1], f.oy, f.h), (e(k[2], f.ox, f.w) + 1).min(f.w), (e(k[3], f.oy, f.h) + 1).min(f.h)]
    }
}

/// Ekran pikselindeki araç rengi (iz + gövde + lamba, gök maskesiyle) `foto` üstüne; değişmezse None.
fn arac_piksel(f: &Foto, a: &Arac, x: i32, y: i32, foto: u32, gece: f32) -> Option<u32> {
    let (kx, ky) = ((x as f32 + 0.5 + f.ox) / f.k, (y as f32 + 0.5 + f.oy) / f.k);
    let m = f.maske.kapsam(kx, ky);
    if m == 0 { return None; }
    let sp = &f.arac[a.s];
    let (kuyruk, lamba, iz, alev) = EKLER[a.s];
    let mut ek = [0.0f32; 3];
    if gece > 0.0 {
        let (tx, ty) = a.yerel(kuyruk, sp);
        let (rx, ry) = (kx - tx, ky - ty);
        let i = rx * a.d.0 + ry * a.d.1;
        // dik eksen hep aşağı baksın: şerit kaymaları aynalı uçuşta da gövdeye göre aynı yerde
        let n = if a.d.0 >= 0.0 { (-a.d.1, a.d.0) } else { (a.d.1, -a.d.0) };
        let dik = rx * n.0 + ry * n.1;
        for &(kayma, rgb, boy) in iz {
            let boy = boy * a.olc;
            if i < 0.0 || i >= boy { continue; }
            let g = (1.0 - i / boy).powf(1.5) * (1.0 - ((dik - kayma * a.olc * (1.0 - 0.8 * i / boy)).abs() / 1.8)).max(0.0) * gece;
            for c in 0..3 { ek[c] += rgb[c] * g; }
        }
        if let Some(rgb) = alev {
            let g = (1.0 - (rx * rx + ry * ry).sqrt() / (5.0 * a.olc)).max(0.0) * gece;
            for c in 0..3 { ek[c] += rgb[c] * g; }
        }
    }
    // gövde: ters eşleme, çift doğrusal
    let (fx, fy) = (a.yon * (kx - a.cx) / a.olc + sp.w as f32 / 2.0 - 0.5, (ky - a.cy) / a.olc + sp.h as f32 / 2.0 - 0.5);
    let (ix, iy) = (fx.floor() as i32, fy.floor() as i32);
    let govde = (ix >= 0 && iy >= 0 && ix < sp.w - 1 && iy < sp.h - 1).then(|| {
        let (ax, ay) = (fx - ix as f32, fy - iy as f32);
        let ws = [(1.0 - ax) * (1.0 - ay), ax * (1.0 - ay), (1.0 - ax) * ay, ax * ay];
        let j = [(iy * sp.w + ix) as usize, (iy * sp.w + ix + 1) as usize, ((iy + 1) * sp.w + ix) as usize, ((iy + 1) * sp.w + ix + 1) as usize];
        let al: f32 = (0..4).map(|q| sp.alfa[j[q]] as f32 * ws[q]).sum();
        let ch = |s: u32| (0..4).map(|q| (sp.renk[j[q]] >> s & 255) as f32 * ws[q]).sum::<f32>().round() as u32;
        (ch(16) << 16 | ch(8) << 8 | ch(0), al as u32)
    });
    let (lx, ly) = a.yerel(lamba, sp);
    let r = (2.2 * a.olc).max(1.5);
    let lg = if a.lamba { (r - ((kx - lx).powi(2) + (ky - ly).powi(2)).sqrt() + 0.5).clamp(0.0, 1.0) } else { 0.0 };
    if ek == [0.0; 3] && govde.is_none_or(|g| g.1 == 0) && lg == 0.0 { return None; }
    let ch = |s: u32, c: usize| (((foto >> s & 255) as f32 + ek[c]).min(255.0) as u32) << s;
    let mut q = ch(16, 0) | ch(8, 1) | ch(0, 2);
    if let Some((rgb, al)) = govde { q = karis(q, rgb, al.min(255)); }
    q = karis(q, 0xff3040, (lg * 255.0) as u32);
    Some(karis(foto, q, m))
}

// ---------- canlı nesneler ve kuş sürüsü (gerçekçi tema). Ölçümler: Dayı, assetler tools/canli.py ----------

static CANLI_GUNDUZ: &[u8] = include_bytes!("../assets/canli_gunduz.jpg"); // atlas: üst yarı renk, alt yarı alfa
static CANLI_GECE: &[u8] = include_bytes!("../assets/canli_gece.jpg");      // gece: kararmış + gömülü fener/far
static ON_MASKE: &[u8] = include_bytes!("../assets/on_maske.bin");          // cadde önündeki direk/saksı/çatı dışı
const CANLI_ATLAS: (i32, i32) = (760, 447);
/// (atlas x, y, w, h, taban x, taban y) hücre yerel; sıra: kayik_yakin, kayik_uzak, beyaz, pembe, kopru, cift, yaya, sol_araba
const CANLI_SPRITE: [(i32, i32, i32, i32, f32, f32); 8] = [
    (0, 0, 254, 224, 137.0, 197.0), // kayik_yakin
    (256, 0, 152, 124, 77.0, 105.0), // kayik_uzak
    (410, 0, 302, 253, 150.0, 176.0), // beyaz
    (0, 255, 200, 192, 100.0, 132.0), // pembe
    (202, 255, 120, 76, 58.0, 50.0), // kopru
    (324, 255, 163, 168, 64.0, 151.0), // cift
    (489, 255, 54, 133, 28.0, 125.0), // yaya
    (545, 255, 78, 60, 39.0, 50.0), // sol_araba
];
const UFUK: f32 = 918.0; // ufuk noktasının y'si: ölçek (y - UFUK) / (y_ref - UFUK)
const CANLI_DONGU: i64 = 240_000;
const CANLI_ADIM: f32 = 3.0; // ekran px: kare başına en hızlı canlının yolu (plan 1.5; CPU için 3, yavaş evrede 250 ms'ye çıkar)
const CANLI_KARE_MIN: u64 = 100; // ms; canlı/kuş varken 10 fps yeter (yakın kayık zaten saatin altında); her kare ~3 ms + sunum yükü

#[derive(Clone, Copy, PartialEq)]
enum Yol { Kayik, Cadde, Kopru, Cift, Yaya, Park }

/// (sprite, ayna, taban başı, taban sonu, döngüde başlangıç ms, süre ms, y_ref, yol). Derinlikte sabit hız: 1/(y - UFUK) doğrusal.
const CANLI: [(usize, bool, (f32, f32), (f32, f32), i64, i64, f32, Yol); 9] = [
    (0, false, (1202.0, 1620.0), (1386.0, 1036.0), 0, 80_000, 1470.0, Yol::Kayik),     // R2 sol şerit, köprüye
    (4, false, (1590.0, 1024.0), (1215.0, 1024.0), 30_000, 10_000, 1024.0, Yol::Kopru), // köprü aracı sola
    (1, false, (1538.0, 1620.0), (1445.0, 1036.0), 40_000, 80_000, 1228.0, Yol::Kayik), // R3 uzak kayık
    (3, false, (1625.0, 1075.0), (2345.0, 1640.0), 60_000, 16_000, 1232.0, Yol::Cadde), // pembe araba
    (6, false, (560.0, 1513.0), (1000.0, 1210.0), 90_000, 45_000, 1386.0, Yol::Yaya),   // sol yaya
    (0, true, (1700.0, 1620.0), (1473.0, 1036.0), 120_000, 80_000, 1470.0, Yol::Kayik), // R1 sağ şerit, aynalı
    (5, false, (2190.0, 1430.0), (2165.0, 1640.0), 140_000, 16_000, 1520.0, Yol::Cift), // çift: y_ref başta ölçek 0.85 olsun diye
    (2, false, (1625.0, 1075.0), (2345.0, 1640.0), 170_000, 16_000, 1338.0, Yol::Cadde), // beyaz araba
    (4, true, (1215.0, 1024.0), (1590.0, 1024.0), 200_000, 10_000, 1024.0, Yol::Kopru),  // köprü aracı dönüş
];

/// Bir anlık canlı: kaynak koordinatında taban noktası, ölçek, yön (aynalı -1), opaklık.
struct Canli { r: usize, s: usize, yon: f32, x: f32, y: f32, olc: f32, opak: f32, yol: Yol }

impl Canli {
    /// Rota r'nin u (0..1) anındaki hali; t ms rotanın başından beri.
    fn yeni(r: usize, u: f32) -> Canli {
        let (s, ayna, (x0, y0), (x1, y1), _, sure, yref, yol) = CANLI[r];
        let (x, y, olc) = if yol == Yol::Kopru { (x0 + (x1 - x0) * u, y0, 1.0) } else {
            let (a, b) = (1.0 / (y0 - UFUK), 1.0 / (y1 - UFUK));
            let y = UFUK + 1.0 / (a + (b - a) * u);
            (x0 + (x1 - x0) * (y - y0) / (y1 - y0), y, (y - UFUK) / (yref - UFUK))
        };
        let rampa = |v: f32| (v / 0.1).clamp(0.0, 1.0);
        // kayık: ekranın altından girerken üst gövde görünür, yavaşça belirsin; sonda köprünün altında tamamen kırpılır.
        // cadde/çift: sonda üst gövde ekrandayken bitiyor, iki uçta da sönsün
        // kayık köprüye yaklaşınca üst kenarı köprünün altına varmadan yavaşça silinir (köprünün üstüne binmesin)
        let kopruye = |y: f32, olc: f32| { let v = ((y - CANLI_SPRITE[s].5 * olc - KOPRU_ALT) / KOPRU_SOLMA).clamp(0.0, 1.0); v * v * (3.0 - 2.0 * v) };
        let opak = match yol { Yol::Kayik => rampa(u).min(kopruye(y, olc)), Yol::Park => 1.0, _ => rampa(u).min(rampa(1.0 - u)) };
        // yürüme: yarım saniyelik adım sallantısı
        let y = if matches!(yol, Yol::Cift | Yol::Yaya) { y - 1.5 * olc * (std::f32::consts::PI * u * sure as f32 / 500.0).sin().abs() } else { y };
        Canli { r, s, yon: if ayna { -1.0 } else { 1.0 }, x, y, olc, opak, yol }
    }
    /// Kirli dikdörtgen, ekran px [x0, y0, x1, y1].
    /// far: hâle ve huzme payı (yalnız far yanarken; gündüz kutu gövde kadar).
    fn kutu(&self, f: &Foto, far: bool) -> [i32; 4] {
        let (_, _, w, h, bx, by) = CANLI_SPRITE[self.s];
        let (xa, xb) = (self.x + self.yon * (0.0 - bx) * self.olc, self.x + self.yon * (w as f32 - bx) * self.olc);
        let mut k = [xa.min(xb) - 2.0, self.y - by * self.olc - 2.0, xa.max(xb) + 2.0, self.y + (h as f32 - by) * self.olc + 2.0];
        // far hâlesi ve huzmesi gövdenin dışına taşar
        if far && !FARLAR[self.s].is_empty() { let p = FAR_HUZME * self.olc; k = [k[0] - p, k[1] - p * 0.3, k[2] + p, k[3] + p]; }
        let e = |v: f32, o: f32, m: i32| ((v * f.k - o) as i32).clamp(0, m);
        [e(k[0], f.ox, f.w), e(k[1], f.oy, f.h), (e(k[2], f.ox, f.w) + 1).min(f.w), (e(k[3], f.oy, f.h) + 1).min(f.h)]
    }
}

/// ms anında yoldaki canlılar: (rota, 0..1 ilerleme). Duvar saatinden, durumsuz.
fn canlilar(ms: i64) -> Vec<(usize, f32)> {
    // deneme: PANO_CANLI=<ms> açılışta döngüyü o ana sarar (ör. 5000: yakın kayık başta)
    static OFSET: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    let o = *OFSET.get_or_init(|| std::env::var("PANO_CANLI").ok().and_then(|v| v.parse::<i64>().ok()).map_or(0, |p| p - ms.rem_euclid(CANLI_DONGU)));
    let p = (ms + o).rem_euclid(CANLI_DONGU);
    // görünmez olanlar (köprüye varıp silinen kayık) kare istemesin
    CANLI.iter().enumerate().filter_map(|(i, c)| (c.4..c.4 + c.5).contains(&p).then(|| (i, (p - c.4) as f32 / c.5 as f32)))
        .filter(|&(i, u)| Canli::yeni(i, u).opak > 0.0).collect()
}

const KOPRU_ALT: f32 = 1040.0; // kaynak y: köprünün alt kenarı, kayığın üst kenarı buraya varınca tamamen silinmiş olur
const KOPRU_SOLMA: f32 = 40.0; // kaynak px: silinmenin başladığı mesafe
/// Sprite başına far noktaları (sprite yerel px, gece atlasının en parlak noktaları; tools gerekmez, sprite'tan ölçüldü).
const FARLAR: [&[(f32, f32)]; 8] = [&[], &[], &[(117.0, 128.0), (187.0, 125.0)], &[(86.0, 105.0), (133.0, 101.0)], &[(30.0, 44.0)], &[], &[], &[]];
const FAR_HUZME: f32 = 110.0; // sprite px: huzmenin yolda uzandığı boy
const FAR_RENK: [f32; 3] = [255.0, 232.0, 190.0];

/// Gece far ışığı (eklemeli, 0.. ağırlık): parlak öz + hâle + yolda gidiş yönüne huzme.
fn far_isik(c: &Canli, kx: f32, ky: f32) -> f32 {
    let (_, _, (x0, y0), (x1, y1), ..) = CANLI[c.r];
    let (_, _, _, _, bx, by) = CANLI_SPRITE[c.s];
    let l = (x1 - x0).hypot(y1 - y0);
    let (dx, dy) = ((x1 - x0) / l, (y1 - y0) / l);
    FARLAR[c.s].iter().map(|&(px, py)| {
        let (lx, ly) = (c.x + c.yon * (px - bx + 0.5) * c.olc, c.y + (py - by + 0.5) * c.olc);
        let (rx, ry) = ((kx - lx) / c.olc, (ky - ly) / c.olc);
        let d = rx.hypot(ry);
        let oz = (1.0 - d / 3.5).max(0.0);
        let hale = (-(d / 16.0).powi(2)).exp() * 0.6;
        let t = rx * dx + ry * dy;
        let huzme = if t > 0.0 { let s = (rx * -dy + ry * dx) / (5.0 + 0.4 * t); (-s * s).exp() * (1.0 - t / FAR_HUZME).max(0.0).powi(2) * 0.55 } else { 0.0 };
        oz + hale + huzme
    }).sum::<f32>().min(1.6) * c.opak
}

/// Kare aralığı ms: en hızlı canlının 1.5 ekran px yol aldığı süre, [33, 250]; canlı yoksa None.
fn canli_araligi(ms: i64, k: f32) -> Option<u64> {
    canlilar(ms).iter().map(|&(r, u)| {
        let du = 100.0 / CANLI[r].5 as f32; // 100 ms sonrası
        let (a, b) = (Canli::yeni(r, u), Canli::yeni(r, (u + du).min(1.0)));
        let v = ((b.x - a.x).hypot(b.y - a.y) * k * 10.0).max(0.01); // ekran px/sn
        ((CANLI_ADIM * 1000.0 / v) as u64).clamp(CANLI_KARE_MIN, 250)
    }).min()
}

/// Ekran pikselindeki canlı rengi `foto` üstüne; değişmezse None. Ters eşleme, çift doğrusal.
fn canli_piksel(f: &Foto, c: &Canli, x: i32, y: i32, foto: u32) -> Option<u32> {
    canli_renk(f, c, x, y).map(|(q, a)| karis(foto, q, a))
}

/// Canlının x, y pikselindeki rengi ve alfası (taban gerekmez: boş piksel tabanı hesaplatmasın).
fn canli_renk(f: &Foto, c: &Canli, x: i32, y: i32) -> Option<(u32, u32)> {
    let (kx, ky) = ((x as f32 + 0.5 + f.ox) / f.k, (y as f32 + 0.5 + f.oy) / f.k);
    if c.yol == Yol::Kayik && c.y < 1045.0 && ky < 1039.0 { return None; } // taban köprüye varınca altına girer; önündeyken köprünün üstüne çizilir
    let sp = f.canli.get(c.s)?;
    let (_, _, _, _, bx, by) = CANLI_SPRITE[c.s];
    let (fx, fy) = (c.yon * (kx - c.x) / c.olc + bx - 0.5, (ky - c.y) / c.olc + by - 0.5);
    let (ix, iy) = (fx.floor() as i32, fy.floor() as i32);
    if ix < 0 || iy < 0 || ix >= sp.w - 1 || iy >= sp.h - 1 { return None; }
    let (ax, ay) = (fx - ix as f32, fy - iy as f32);
    let ws = [(1.0 - ax) * (1.0 - ay), ax * (1.0 - ay), (1.0 - ax) * ay, ax * ay];
    let j = [(iy * sp.w + ix) as usize, (iy * sp.w + ix + 1) as usize, ((iy + 1) * sp.w + ix) as usize, ((iy + 1) * sp.w + ix + 1) as usize];
    let mut al: f32 = (0..4).map(|q| sp.alfa[j[q]] as f32 * ws[q]).sum::<f32>() * c.opak;
    if al < 8.0 { return None; } // JPEG alfa gürültüsü; maske yalnız azaltır, önce bakılır
    if matches!(c.yol, Yol::Cadde | Yol::Cift) { al = al * f.on.kapsam(kx, ky) as f32 / 255.0; }
    if al < 8.0 { return None; }
    let ch = |s: u32| (0..4).map(|q| (sp.renk[j[q]] >> s & 255) as f32 * ws[q]).sum::<f32>().round() as u32;
    Some((ch(16) << 16 | ch(8) << 8 | ch(0), (al as u32).min(255)))
}

/// Kuş sürüsü: vakit girince kubbenin arkasından 7 kuş, 13 sn. (kaynak x, y, ölçek, kanat pozu)
struct Kus { x: f32, y: f32, olc: f32, poz: bool, sol: f32 }
const KUS_MS: i64 = 13_000;
const KUS_DIZI: [(f32, f32); 7] = [(0.0, 0.0), (-16.0, 9.0), (15.0, 10.0), (-31.0, 17.0), (29.0, 19.0), (-6.0, 24.0), (8.0, -12.0)];

/// Kuş sürüsünün başlangıçtan beri ms'i: bir vakit girdiyse [0, KUS_MS). PANO_KUS=1: 20 sn'de bir (deneme).
fn kus_zamani(ms: i64, gun_ms: i64, vakitler: Option<[u32; 6]>) -> Option<i64> {
    if std::env::var_os("PANO_KUS").is_some() { return Some(ms.rem_euclid(20_000)).filter(|t| *t < KUS_MS); }
    // güneş (1) namaz vakti değil: atlanır
    vakitler?.iter().enumerate().filter(|&(i, _)| i != 1).map(|(_, &v)| gun_ms - v as i64 * 60_000).find(|t| (0..KUS_MS).contains(t))
}

/// Sürünün t ms anındaki kuşları (0 <= t < KUS_MS).
fn kuslar(t: i64) -> Vec<Kus> {
    let u = t as f32 / KUS_MS as f32;
    let e = u * u * (3.0 - 2.0 * u) * 0.35 + u * 0.65; // kalkışta biraz yavaş
    KUS_DIZI.iter().enumerate().map(|(j, &(dx, dy))| {
        let bas = 560.0 + j as f32 * 100.0 / 6.0; // kubbe arkasında 560..660 arasından
        let olc = 1.0 - 0.4 * u;
        let s = (u * 9.0 + j as f32).sin() * 4.0; // küçük salınım
        Kus { x: bas + (1500.0 + dx * 2.2 - bas) * e + s, y: 700.0 + (150.0 + dy * 2.2 - 700.0) * e + s * 0.5, olc,
              poz: (t / 150 + j as i64) % 2 == 0, sol: ((KUS_MS - t) as f32 / 2000.0).clamp(0.0, 1.0) }
    }).collect()
}

impl Kus {
    fn kutu(&self, f: &Foto) -> [i32; 4] {
        let r = 9.0 * self.olc;
        let e = |v: f32, o: f32, m: i32| ((v * f.k - o) as i32).clamp(0, m);
        [e(self.x - r, f.ox, f.w), e(self.y - r, f.oy, f.h), (e(self.x + r, f.ox, f.w) + 1).min(f.w), (e(self.y + r, f.oy, f.h) + 1).min(f.h)]
    }
}

/// İki çizgili V siluet; yalnız gökte (kubbe ve kulelerin arkasından çıkar).
fn kus_piksel(f: &Foto, b: &Kus, x: i32, y: i32, foto: u32, gece: f32) -> Option<u32> {
    let (kx, ky) = ((x as f32 + 0.5 + f.ox) / f.k, (y as f32 + 0.5 + f.oy) / f.k);
    let m = f.maske.kapsam(kx, ky);
    if m == 0 { return None; }
    let (px, py) = ((kx - b.x) / b.olc, (ky - b.y) / b.olc);
    let kanat = if b.poz { -3.5 } else { 2.0 };
    // gövdeden iki kanat ucuna doğru parçalara uzaklık (kaynak px, ölçeksiz)
    let d = [-7.0f32, 7.0].iter().map(|&ux| {
        let t = ((px * ux + py * kanat) / (ux * ux + kanat * kanat)).clamp(0.0, 1.0);
        (px - ux * t).hypot(py - kanat * t)
    }).fold(f32::MAX, f32::min);
    let kal = 0.9 / b.olc; // çizgi yarı kalınlığı, ekranda ~1 px'in altına düşmesin
    let g = (1.0 - (d - kal) * b.olc * f.k).clamp(0.0, 1.0);
    if g <= 0.0 { return None; }
    let (renk, al) = (karis(0x9aa3c4, 0x39404f, ((1.0 - gece) * 255.0) as u32), 0.8 - 0.3 * gece);
    Some(karis(foto, renk, (g * al * b.sol * m as f32) as u32))
}

/// Burn-in: arayüz katmanı 4 dakikada bir 2 ekran px kayar, 8 konumlu döngü. Fotoğraf yerinde kalır.
/// PANO_OLC aşama süreleri (ns): birlestir, iz, damla (cam ve yazı dahil), sun.
static ASAMA: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];
fn asama_ekle(i: usize, d: Duration) { ASAMA[i].fetch_add(d.as_nanos() as u64, std::sync::atomic::Ordering::Relaxed); }

const KAYMA: [(i32, i32); 8] = [(0, 0), (2, 0), (4, 2), (4, 4), (2, 4), (0, 4), (0, 2), (2, 2)];

/// Ekran dikdörtgeni r'yi (x0, y0, x1, y1) canvas + hazır fotoğraftan `cikis`a kurar, sonra gece efektlerini uygular.
/// kay: burn-in kayması (ekran px), sn: efektlerin saniyesi, gece: 1 - dl' (0 iken efekt yok).
/// Sonra araçlar (iz, gövde, lamba) fotoğrafın üstüne, arayüz camının altına basılır.
/// cam: canvas boyunda cam kart maskesi (boşsa yok): oradaki foto bulanık gelir, nesneler bulanığın içinde silik kalır.
fn birlestir(f: &mut Foto, c: &Canvas, dot: i32, r: [i32; 4], kay: (i32, i32), sn: u32, gece: f32, su_t: Option<f32>, araclar: &[Arac], canlilar: &[Canli], kuslar: &[Kus], cam: &[bool], camlar: &[Cam]) {
    // su dalgası: satırın aralığı ve kayması (kayma 0 ya da dalga yoksa None)
    let (fk, foy) = (f.k, f.oy);
    let su_dx = |su: &[(i32, i32)], y: i32| -> Option<(i32, i32, i32, u32)> { let t = su_t?; let (a, b) = *su.get(y as usize)?; if a >= b { return None } let (d, g) = su_dalga(y, fk, foy, t); Some((a, b, d, g)) };
    let mut satir = vec![0u32; f.w as usize];
    let w = f.w as usize;
    let cindeks = |x: i32, y: i32| (((y + kay.1) / dot).min(c.h - 1) * c.w + ((x + kay.0) / dot).min(c.w - 1)) as usize;
    let cnokta = |x: i32, y: i32| c.px[cindeks(x, y)];
    // bulanık arka plan f'den ödünç alınmaz (f.cikis yazılırken), dönüşte geri konur
    let bz = std::mem::take(&mut f.buzlu);
    let kutular: Vec<_> = camlar.iter().rev().filter(|cm| !cm.golge_yalniz).map(|cm| (cm.clip, cam_ekran(cm, dot, kay))).collect();
    let mut cc = std::mem::take(&mut f.cam_onbellek);
    let vurgu = f.vurgu.clone();
    let (fw, fh) = (f.w, f.h);
    let camda = |x: i32, y: i32| !cam.is_empty() && !bz.is_empty() && cam[cindeks(x, y)];
    // cam altındaki nesne: bulanığın içinden silik görünür
    let silik = |x: i32, y: i32, q: u32| if camda(x, y) { karis(buz(&bz, fw, fh, x, y), q, 70) } else { q };
    // buğu: nesne net tabanla çizilip aynı sisle buğulanır (taban iki kez buğulanmasın)
    let (bg8, sl) = (f.bugu8, std::mem::take(&mut f.sisli));
    let pus = |x: i32, y: i32| (bg8 > 0 && !sl.is_empty()).then(|| sis(&sl, fw, fh, x, y));
    let net = |q: u32, s: Option<u32>| s.map_or(q, |s| netle(q, s, bg8));
    let bugula = |q: u32, s: Option<u32>| s.map_or(q, |s| karis(q, s, bg8));
    for y in r[1]..r[3] {
        let cy = ((y + kay.1) / dot).min(c.h - 1);
        let crow = &c.px[(cy * c.w) as usize..((cy + 1) * c.w) as usize];
        let (o, foto) = (&mut f.cikis[y as usize * w..][..w], &f.hazir[y as usize * w..][..w]);
        let foto: &[u32] = match su_dx(&f.su, y) {
            Some((a, b, d, g)) => { satir.copy_from_slice(foto); for x in a..b { satir[x as usize] = carp(foto[(x + d).clamp(a, b - 1) as usize], g); } &satir }
            None => foto,
        };
        let foto_tam = &f.hazir[..];
        // canvas sütunu cx ekranda [cx*dot - kx, (cx+1)*dot - kx) aralığını kaplar; son sütun kenara kadar uzar
        let mut x = r[0];
        while x < r[2] {
            let cx = ((x + kay.0) / dot).min(c.w - 1);
            let son = if cx == c.w - 1 { r[2] } else { ((cx + 1) * dot - kay.0).min(r[2]) };
            let (p, a, b) = (crow[cx as usize], x as usize, son as usize);
            let buzda = !cam.is_empty() && !bz.is_empty() && cam[(cy * c.w + cx) as usize];
            match p >> 24 {
                0 => o[a..b].fill(p),
                _ if buzda => {
                    // üstteki (son çizilen) cam bu noktayı kapsıyorsa onun kırılmasıyla, yoksa bulanıkla
                    let ust = kutular.iter().copied().find(|(_, e)| (a as i32) >= e.0 && (a as i32) < e.2 && y >= e.1 && y < e.3);
                    if let Some((clip, e)) = ust {
                        let kayan = clip.is_some();
                        // kartın arka planı bir kez hesaplanır, foto değişene kadar önbellekten
                        let key = [e.0, e.1, e.2, e.3];
                        let i = match cc.iter().position(|c| c.0 == key) {
                            Some(i) => i,
                            None => {
                                // kayan (kırpılmış) kart kayarken her karede yeni kutu: kayanlardan en çok 8'i kalır, en eskisi gider
                                if kayan && cc.iter().filter(|c| c.2).count() >= 8 { if let Some(j) = cc.iter().position(|c| c.2) { cc.remove(j); } }
                                if cc.len() >= 32 { cc.remove(0); }
                                let buf = if cam_stil() == 1 { amir_kutu(foto_tam, fw, fh, e, vurgu.iter().find(|v| v.0 == key).map_or(AMIR_BUK, |v| v.2), clip.map_or((e.0, e.2), |q| (q.x * dot - kay.0, (q.x + q.w) * dot - kay.0))) } else { (e.1..e.3).flat_map(|yy| (e.0..e.2).map(move |xx| (xx, yy))).map(|(xx, yy)| sivi_cam(foto_tam, &bz, fw, fh, e, xx, yy)).collect() };
                                cc.push((key, buf, kayan));
                                cc.len() - 1
                            }
                        };
                        let (buf, kw) = (&cc[i].1, e.2 - e.0);
                        for j in a..b { o[j] = piksel(p, buf[((y - e.1) * kw + j as i32 - e.0) as usize]); }
                    } else {
                        for j in a..b { o[j] = piksel(p, buz(&bz, fw, fh, j as i32, y)); }
                    }
                }
                255 => o[a..b].copy_from_slice(&foto[a..b]),
                _ => for j in a..b { o[j] = piksel(p, foto[j]) },
            }
            x = son;
        }
    }
    // A1 neon, A2 pencere: durum yok, kazanç bölge ve saniyeden; opak arayüzün altındakiler atlanır
    let (ea, eb) = (f.efekt.partition_point(|e| (e.0 as usize) < r[1] as usize * w), f.efekt.partition_point(|e| (e.0 as usize) < r[3] as usize * w));
    for &(i, wb) in if gece > 0.0 { &f.efekt[ea..eb] } else { &[] } {
        let (x, y) = ((i as usize % w) as i32, (i as usize / w) as i32);
        if x < r[0] || x >= r[2] || y < r[1] || y >= r[3] { continue; }
        let p = cnokta(x, y);
        if p >> 24 == 0 || camda(x, y) { continue; } // cam kartın arkası bulanık kalsın
        let (b, kt) = ((wb & 255) as usize, f.kutular[(wb & 255) as usize]);
        let g = kazanc(b, sn, x - kt[0], y - kt[1], kt[3] - kt[1], f.k);
        let g = 256 + ((g - 256) as f32 * gece) as i32; // gündüze doğru söner
        if g != 256 { f.cikis[i as usize] = piksel(p, parlat(f.hazir[i as usize], g, (wb >> 8) as u32)); }
    }
    // canlılar (yerde, uçanların altında) ve kuşlar: aynı desen, taban `hazir`, opak arayüzün altı atlanır
    let far = (gece * 1.5).min(1.0);
    for a in canlilar {
        let k = a.kutu(f, far > 0.0);
        for y in k[1].max(r[1])..k[3].min(r[3]) {
            let su = su_dx(&f.su, y); // satırın dalgası bir kez
            for x in k[0].max(r[0])..k[2].min(r[2]) {
                let p = cnokta(x, y);
                if p >> 24 == 0 { continue; }
                let i = (y * f.w + x) as usize;
                let renk = canli_renk(f, a, x, y);
                // gece farı: alacakaranlıkta yanar; hâle öndeki direğin üstüne taşar (maske köşeli keser)
                let g = if far > 0.0 && !FARLAR[a.s].is_empty() {
                    let (kx, ky) = ((x as f32 + 0.5 + f.ox) / f.k, (y as f32 + 0.5 + f.oy) / f.k);
                    far_isik(a, kx, ky) * far
                } else { 0.0 };
                if renk.is_none() && g <= 0.004 { continue; }
                // taban: suda dalgalı (kayığın yarı saydam kenarında durgun leke kalmasın)
                let taban = match su { Some((sa, sb, d, g)) if x >= sa && x < sb => carp(f.hazir[(y * f.w + (x + d).clamp(sa, sb - 1)) as usize], g), _ => f.hazir[i] };
                let s = pus(x, y);
                let taban = net(taban, s);
                let mut q = renk.map_or(taban, |(q, a)| karis(taban, q, a));
                if g > 0.004 { let ch = |s: u32, c: usize| (((q >> s & 255) as f32 + FAR_RENK[c] * g).min(255.0) as u32) << s; q = ch(16, 0) | ch(8, 1) | ch(0, 2); }
                f.cikis[i] = piksel(p, silik(x, y, bugula(q, s)));
            }
        }
    }
    for b in kuslar {
        let k = b.kutu(f);
        for y in k[1].max(r[1])..k[3].min(r[3]) {
            for x in k[0].max(r[0])..k[2].min(r[2]) {
                let p = cnokta(x, y);
                if p >> 24 == 0 { continue; }
                let i = (y * f.w + x) as usize;
                if kus_piksel(f, b, x, y, f.hazir[i], gece).is_some() { let s = pus(x, y); if let Some(q) = kus_piksel(f, b, x, y, net(f.hazir[i], s), gece) { f.cikis[i] = piksel(p, silik(x, y, bugula(q, s))); } }
            }
        }
    }
    for a in araclar {
        let k = a.kutu(f, gece);
        for y in k[1].max(r[1])..k[3].min(r[3]) {
            for x in k[0].max(r[0])..k[2].min(r[2]) {
                let p = cnokta(x, y);
                if p >> 24 == 0 { continue; } // opak arayüzün altı
                let i = (y * f.w + x) as usize;
                if arac_piksel(f, a, x, y, f.hazir[i], gece).is_some() { let s = pus(x, y); if let Some(q) = arac_piksel(f, a, x, y, net(f.hazir[i], s), gece) { f.cikis[i] = piksel(p, silik(x, y, bugula(q, s))); } }
            }
        }
    }
    f.buzlu = bz;
    f.sisli = sl;
    f.cam_onbellek = cc;
}

/// M menüsü: ortada küçük kutu, seçili satır vurgulu, mevcut tema işaretli.
fn menu_kutu(c: &Canvas) -> R {
    let (w, h) = (120, 22 + 16 * TEMALAR.len() as i32 + 6);
    R { x: (c.w - w) / 2, y: (c.h - h) / 2, w, h }
}

fn menu_ciz(c: &mut Canvas, t: &mut Text, sec: usize, tema: usize) {
    let r = menu_kutu(c);
    // şimdiye kadar kaydedilen yazı ve camlar menü kutusunun içine basılmasın (dışta kalan kısımları kalır)
    if let Some(l) = &t.kayit { t.ortu = Some((r, l.len(), t.camlar.len())); }
    c.fill(r, PANEL);
    c.frame(r, CYAN);
    t.center(c, "TEMA", R { y: r.y + 4, h: 14, ..r }, 1, CYAN, PINK);
    for (i, ad) in TEMALAR.iter().enumerate() {
        let y = r.y + 22 + i as i32 * 16;
        if i == sec { c.rect(r.x + 3, y - 2, r.w - 6, 16, 0x3a1458); }
        let col = if i == sec { YELLOW } else { WHITE };
        t.draw(c, if i == tema { ">" } else { " " }, r.x + 8, y, 1, col, col);
        t.draw(c, ad, r.x + 20, y, 1, col, col);
    }
}

impl App {
    /// Temayı değiştirir ve kaydeder; piksel temaya dönünce fotoğraf belleği bırakılır.
    fn tema_sec(&mut self, tema: usize) {
        self.tema = tema;
        if tema == 0 { (self.foto, self.yazici, self.text.kayit) = (None, None, None); self.birak = true; }
        let _ = std::fs::create_dir_all(ayar_yolu().parent().unwrap());
        let _ = std::fs::write(tema_yolu(), tema.to_string());
    }

    fn basla(&mut self, i: usize, saziye: bool) {
        self.data.lock().unwrap().sehir = SEHIRLER[i].0;
        spawn_fetcher(self.data.clone(), SEHIRLER[i]);
        self.saziye = saziye.then(Saziye::default);
        self.kurulum = None;
        self.last = u32::MAX; // şaziye dosyaları hemen okunsun
    }

    fn redraw(&mut self) {
        let Some(win) = &mut self.win else { return };
        let size = win.window.inner_size();
        let (sw, sh) = (size.width as i32, size.height as i32);
        let dot = ((sw.min(sh) as f32 / DOTS_TALL).round() as i32).max(1);
        let (cw, ch) = (sw / dot, sh / dot);
        if cw <= 0 || ch <= 0 { return; }
        if (cw, ch) != (self.canvas.w, self.canvas.h) {
            self.canvas = Canvas { w: cw, h: ch, px: vec![0; (cw * ch) as usize], clip: None };
        }
        let now = Local::now();
        let gercek = self.tema == 1 && self.kurulum.is_none();
        // gerçekçi temada yazılar canvas'a değil kayda; birleştirmeden sonra ekran çözünürlüğünde basılır
        if gercek && self.yazici.is_none() { self.yazici = Some(Yazici::yukle(&self.text.font)); }
        self.text.camlar.clear();
        self.text.ortu = None;
        let mut kayit = self.text.kayit.take().unwrap_or_default();
        kayit.clear();
        self.text.kayit = gercek.then_some(kayit);
        let d = self.data.lock().unwrap();
        let (mut dl, mut code, mut kart) = (0.0, 0, R { x: 0, y: 0, w: 0, h: 0 });
        if let Some(k) = &self.kurulum { k.ciz(&mut self.canvas, &mut self.text) }
        else { (dl, code, kart) = draw(&mut self.canvas, &mut self.text, &d, self.saziye.as_ref(), now, gercek) }
        self.kart_var = kart.w > 0;
        let yazi = d.prayers.as_ref().map_or(String::new(), |ps| {
            let (ni, left) = next_prayer(&ps.mins, now.num_seconds_from_midnight());
            format!("{} {}  {} KALDI     ", UPPER[ni], hhmm(ps.mins[ni]), dur(left))
        });
        let ruzgar = d.weather.as_ref().map_or(10.0, |w| w.wind);
        let vakitler = d.prayers.as_ref().map(|p| p.mins);
        self.vakitler = vakitler; // about_to_wait kilit almadan kuş kontrolü yapsın
        // minare kandili: Perşembe akşamı ve dini günler; deneme: PANO_MINARE=1 her zaman yakar
        let minare = std::env::var("PANO_MINARE").is_ok_and(|v| v == "1")
            || minare_gecesi(now.date_naive(), now.num_seconds_from_midnight() / 60, vakitler.as_ref());
        drop(d);
        if self.kurulum.is_none() && !gercek { sahne(&mut self.canvas, &mut self.text, now.timestamp_millis() % DONGU - SAHNE, &yazi) }
        if let Some(sec) = self.menu { menu_ciz(&mut self.canvas, &mut self.text, sec, self.tema) }
        if !gercek {
            win.sun(&self.canvas.px, cw as usize, ch as usize, None);
            if std::mem::take(&mut self.birak) { bellek_birak(); }
            return;
        }
        // gerçekçi: foto ihtiyaç anında ekran boyutunda kurulur, dl' ya da hava değişince yeniden karıştırılır
        if self.foto.as_ref().is_none_or(|f| (f.w, f.h) != (sw, sh)) {
            self.foto = None; // eskisi yenisi kurulmadan bırakılsın
            self.foto = Some(Foto::yeni(sw, sh));
            self.onceki = None;
        }
        let f = self.foto.as_mut().unwrap();
        let (dly, sn) = (yumusak(dl), now.timestamp() as u32);
        // camda yağmur: buğu `hazir`a gömülü, açılıp kapanınca foto yeniden kurulur
        self.yagmur = match std::env::var("PANO_CAM").as_deref() { Ok("1") => true, Ok("0") => false, _ => matches!(code, 51..=67 | 80..=82 | 95..) };
        let b8 = if self.yagmur { (bugu() * 255.0) as u32 } else { 0 };
        if f.bugu8 != b8 { (f.bugu8, f.anahtar.0) = (b8, 255); }
        let anahtar = ((dly * ADIM as f32).round() as u8, hava_sinifi(code), gok_sinifi(code), minare);
        // tam ekran yalnız foto yeniden kurulunca ya da kayma değişince; saniyelik değişimler fark alanıyla
        let mut tam = false;
        let mut gok_kirli = false;
        // kayma birikir: rüzgâr değişince yalnız hız değişir, bulut sıçramaz (uzun uykudan sonra en çok 10 sn ilerler)
        let simdi_ms = now.timestamp_millis();
        let dt = if f.kay_ms == 0 { 0.0 } else { ((simdi_ms - f.kay_ms) as f32 / 1000.0).clamp(0.0, 10.0) };
        (f.kay, f.kay_ms) = ((f.kay + gok_hizi(ruzgar, f.k) * dt).rem_euclid(2752.0), simdi_ms);
        let kay_gok = f.kay;
        if f.anahtar != anahtar { f.kur(anahtar, kay_gok); bellek_birak(); (tam, f.gok_sn) = (true, sn); }
        // bulutlar 4 sn'de bir yeni kaymayla yeniden yazılır; kazanç 0'da hiç
        else if GOK[anahtar.2 as usize].0 > 0.0 && sn / 4 != f.gok_sn / 4 { f.gok_kur(kay_gok, false); (gok_kirli, f.gok_sn) = (true, sn); }
        let kay = KAYMA[((sn + 30) / 240 % 8) as usize]; // dakikanın ortasında: saat değişirken pano oynamasın
        let ms = now.timestamp_millis();
        let gece = 1.0 - dly;
        let araclar: Vec<Arac> = ucuslar(ms).into_iter().flatten().map(|(ro, u)| Arac::yeni(ro, u, ms)).collect();
        let canli: Vec<Canli> = canlilar(ms).into_iter().map(|(r, u)| Canli::yeni(r, u)).collect();
        let kus: Vec<Kus> = kus_zamani(ms, now.num_seconds_from_midnight() as i64 * 1000 + now.timestamp_subsec_millis() as i64, vakitler).map_or(vec![], kuslar);
        // anahtarlar: uçan araç rota no, canlı 10 + rota, kuş 100 + sıra
        let simdi: Vec<(usize, [i32; 4])> = araclar.iter().map(|a| (a.rota, a.kutu(f, gece)))
            .chain(canlilar(ms).iter().zip(&canli).map(|((r, _), c)| (10 + r, c.kutu(f, gece > 0.0))))
            .chain(kus.iter().enumerate().map(|(j, b)| (100 + j, b.kutu(f)))).collect();
        // saniye içindeki ara karelerde yalnız değişen dikdörtgenler: kart (kayma/zıplama), menü, araçların önceki ∪ şimdiki yeri
        let mut rs: Vec<[i32; 4]> = vec![];
        // önceki kareyle fark: canvas satır bantları, değişen yazılar ve camlar (gölge/hâle paylı)
        let ekran_pay = |k: R, p: i32| [((k.x - p) * dot - kay.0).max(0), ((k.y - p) * dot - kay.1).max(0), ((k.x + k.w + p) * dot - kay.0).min(sw), ((k.y + k.h + p) * dot - kay.1).min(sh)];
        // kırpılmış yazı/cam yalnız kırpma kutusunun içine çizilir: kayan kartın dışarıda kalanı komşuları kirletmesin
        let kirp = |r: [i32; 4], q: Option<R>| q.map_or(r, |q| { let q = ekran_pay(q, 0); [r[0].max(q[0]), r[1].max(q[1]), r[2].min(q[2]), r[3].min(q[3])] });
        let yazi_kutu = |t: &Yazi| (R { x: t.x, y: t.y, w: t.w, h: 16 * t.k }, if t.parilti { 2 + 3 * t.k } else { 2 + t.k });
        let bos = vec![];
        let (yazilar_simdi, camlar_simdi) = (self.text.kayit.as_ref().unwrap_or(&bos), &self.text.camlar);
        match &self.onceki {
            Some((px, ys, cs, k)) if *k == kay && px.len() == self.canvas.px.len() && !tam => {
                let cw = self.canvas.w;
                let mut bant: Option<[i32; 4]> = None;
                for y in 0..self.canvas.h {
                    let (a, b) = (&px[(y * cw) as usize..][..cw as usize], &self.canvas.px[(y * cw) as usize..][..cw as usize]);
                    let ilk = a.iter().zip(b).position(|(p, q)| p != q);
                    match (ilk, &mut bant) {
                        (Some(x0), _) => {
                            let x1 = cw as usize - a.iter().rev().zip(b.iter().rev()).position(|(p, q)| p != q).unwrap_or(0);
                            bant = Some(bant.map_or([x0 as i32, y, x1 as i32, y + 1], |o| [o[0].min(x0 as i32), o[1], o[2].max(x1 as i32), y + 1]));
                        }
                        (None, Some(o)) => { rs.push(ekran_pay(R { x: o[0], y: o[1], w: o[2] - o[0], h: o[3] - o[1] }, 1)); bant = None; }
                        _ => {}
                    }
                }
                if let Some(o) = bant { rs.push(ekran_pay(R { x: o[0], y: o[1], w: o[2] - o[0], h: o[3] - o[1] }, 1)); }
                for (yeni, eski) in [(yazilar_simdi, ys), (ys, yazilar_simdi)] {
                    for t in yeni.iter().filter(|t| !eski.contains(t)) { let (k, p) = yazi_kutu(t); rs.push(kirp(ekran_pay(k, p), t.clip)); }
                }
                for (yeni, eski) in [(camlar_simdi, cs), (cs, camlar_simdi)] {
                    for c in yeni.iter().filter(|c| !eski.contains(c)) { rs.push(kirp(ekran_pay(c.r, 6), c.clip)); }
                }
            }
            _ => tam = true,
        }
        // gece neonları saniyede bir; bulut kayması yalnız gök bandı
        if sn != f.son_sn && gece > 0.0 { rs.extend(f.kutular.iter().copied()); }
        // kısmi gok_kur yalnız kayan üst bandı (kaynak y < GOK_KAYAN) yazar
        if gok_kirli { rs.push([0, 0, sw, ((GOK_KAYAN * f.k - f.oy).ceil() as i32 + 1).clamp(0, f.gok_aralik.iter().map(|a| a.0 + 1).max().unwrap_or(sh).min(sh))]); }
        // su dalgası: her karede kanal yeniden birleştirilir (dalga duvar saatinden, durumsuz)
        // faz SU_KARE'ye yuvarlanır: daha sık kare (damla, kart) suyu yeniden çizmez, yalnız faz değişince
        // yağmurda buğunun altında dalga zor seçilir: 2.5 fps (içinden geçen iz ve damlalar da yarı sıklıkta yeniden çizilir)
        // amir camı: farenin altındaki kartın kırılması AMIR_TEPE'ye çıkar, fare ayrılınca iner; değişen kart yeniden hesaplanır
        self.vurgu_anim = false;
        if cam_stil() == 1 {
            let adim = (ms - f.vurgu_ms).clamp(0, 100) as f32 / VURGU_MS as f32;
            f.vurgu_ms = ms;
            let ust = self.fare.and_then(|(x, y)| camlar_simdi.iter().rev().map(|c| cam_ekran(c, dot, kay)).find(|e| x >= e.0 && x < e.2 && y >= e.1 && y < e.3)).map(|e| [e.0, e.1, e.2, e.3]);
            if let Some(k) = ust.filter(|k| !f.vurgu.iter().any(|v| v.0 == *k)) { f.vurgu.push((k, 0.0, AMIR_BUK)); }
            for v in f.vurgu.iter_mut() {
                v.1 = if Some(v.0) == ust { (v.1 + adim).min(1.0) } else { (v.1 - adim).max(0.0) };
                let s = v.1 * v.1 * (3.0 - 2.0 * v.1);
                let b = ((AMIR_BUK + (AMIR_TEPE - AMIR_BUK) * s) * 100.0).round() / 100.0;
                if b != v.2 {
                    v.2 = b;
                    f.cam_onbellek.retain(|c| c.0 != v.0);
                    rs.push([v.0[0].max(0), v.0[1].max(0), v.0[2].min(sw), v.0[3].min(sh)]);
                }
            }
            f.vurgu.retain(|v| v.1 > 0.0 || Some(v.0) == ust);
            self.vurgu_anim = f.vurgu.iter().any(|v| Some(v.0) != ust || v.1 < 1.0);
        }
        self.fare_yeni = false;
        let su_kare = if self.yagmur { 2 * SU_KARE } else { SU_KARE } as i64;
        let su_ms = ms.rem_euclid(3_600_000) / su_kare * su_kare;
        let su_t = (!f.su.is_empty()).then(|| su_ms as f32 / 1000.0);
        if su_t.is_some() && su_ms != f.su_ms { rs.push(f.su_kutu); f.su_ms = su_ms; }
        // camda yağmur damlaları: kutusu değişen damla (yeni, kayan, küçülen, silinen) yeniden birleşir
        let damla = if self.yagmur { damlalar(ms, sw, sh, f.k) } else { vec![] };
        let t_gun = ms.rem_euclid(86_400_000) as f32 / 1000.0;
        let yol = if self.yagmur { yollar(t_gun, sw, sh, f.k) } else { vec![] };
        if self.yagmur { rs.extend(iz_kutulari(f.iz_t, t_gun, sw, sh, f.k)); }
        f.iz_t = t_gun;
        let dk: HashMap<u32, [i32; 4]> = damla.iter().map(|d| (d.id, d.kutu(sw, sh))).collect();
        for (id, k) in &dk { match f.son_damla.get(id) { Some(o) if o == k => {} Some(o) => { rs.push(*k); rs.push(*o) } None => rs.push(*k) } }
        rs.extend(f.son_damla.iter().filter(|(id, _)| !dk.contains_key(id)).map(|(_, o)| *o));
        f.son_damla = dk;
        if tam { rs.clear(); rs.push([0, 0, sw, sh]) }
        if !tam {
            let ekran = |k: R| [(k.x * dot - kay.0).max(0), (k.y * dot - kay.1).max(0), ((k.x + k.w) * dot - kay.0).min(sw), ((k.y + k.h) * dot - kay.1).min(sh)];
            // kartın kayması ve ikon zıplaması canvas/yazı farkıyla yakalanır
            if self.menu_kirli { rs.push(ekran(kart)) }
            if self.menu_kirli { rs.push(ekran(menu_kutu(&self.canvas))) }
            for (ro, k) in &simdi {
                let k = f.son_arac.iter().find(|o| o.0 == *ro).map_or(*k, |o| [k[0].min(o.1[0]), k[1].min(o.1[1]), k[2].max(o.1[2]), k[3].max(o.1[3])]);
                rs.push(k);
            }
            // uçuşu biten aracın son yeri temizlensin
            rs.extend(f.son_arac.iter().filter(|o| !simdi.iter().any(|n| n.0 == o.0)).map(|o| o.1));
        }
        // kesişen alanlar, çevreleyen kutu iki alanın toplamından büyük değilse birleşir (zincirleme büyüyüp ekranı kaplamasın;
        // kalan örtüşme iki kez çizilir, sonuç aynı)
        rs.retain(|r| r[0] < r[2] && r[1] < r[3]);
        let alan = |r: [i32; 4]| ((r[2] - r[0]).max(0) as i64) * ((r[3] - r[1]).max(0) as i64);
        let mut i = 0;
        while i < rs.len() {
            let a = rs[i];
            if let Some(j) = (i + 1..rs.len()).find(|&j| { let b = rs[j]; a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
                && alan([a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]) <= alan(a) + alan(b) }) {
                let b = rs.swap_remove(j);
                rs[i] = [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])];
            } else { i += 1; }
        }
        // cam kart maskesi (canvas boyu): kartların arkası bulanık
        let mut cam = vec![false; (self.canvas.w * self.canvas.h) as usize];
        for cm in self.text.camlar.iter().filter(|cm| !cm.golge_yalniz) {
            let k = cm.clip.map_or(cm.r, |q| { let (x0, y0) = (cm.r.x.max(q.x), cm.r.y.max(q.y)); R { x: x0, y: y0, w: (cm.r.x + cm.r.w).min(q.x + q.w) - x0, h: (cm.r.y + cm.r.h).min(q.y + q.h) - y0 } });
            for y in k.y.max(0)..(k.y + k.h).min(self.canvas.h) {
                for x in k.x.max(0)..(k.x + k.w).min(self.canvas.w) { cam[(y * self.canvas.w + x) as usize] = true; }
            }
        }
        let olc_t = Instant::now();
        for &r in &rs {
            if r[0] >= r[2] || r[1] >= r[3] { continue; }
            let t0 = Instant::now();
            birlestir(f, &self.canvas, dot, r, kay, sn, gece, su_t, &araclar, &canli, &kus, &cam, &self.text.camlar);
            let t1 = Instant::now();
            if self.yagmur { iz_ciz(f, &self.canvas, dot, r, kay, &yol, &cam, t_gun); }
            let t2 = Instant::now();
            if self.yagmur { damla_ciz(f, &self.canvas, dot, r, kay, &damla, gece); }
            asama_ekle(0, t1 - t0); asama_ekle(1, t2 - t1); asama_ekle(2, t2.elapsed());
            let ortu = self.text.ortu.map(|(m, ny, nc)| ([m.x * dot - kay.0, m.y * dot - kay.1, (m.x + m.w) * dot - kay.0, (m.y + m.h) * dot - kay.1], ny, nc));
            camlar(f, &self.canvas, &self.text.camlar, dot, r, kay, ortu.map(|o| (o.0, o.2)));
            if let Some(l) = &self.text.kayit { balonlar(f, l, dot, r, kay, gece, su_t, ortu.map(|o| (o.0, o.1))); }
            if let (Some(y), Some(l)) = (&mut self.yazici, &self.text.kayit) { yazilar(&mut f.cikis, sw, sh, y, l, dot, r, kay, ortu.map(|o| (o.0, o.1))); }
        }
        f.son_arac = simdi;
        // saniyede bir: ekrandan giden kartların tamponları (kayan kart her karede yeni tampon bırakır)
        if sn != f.son_sn {
            let ekranda: Vec<_> = self.text.camlar.iter().map(|cm| cam_ekran(cm, dot, kay)).collect();
            if cam_supur(&mut f.cam_onbellek, &ekranda) { bellek_birak(); }
        }
        (f.son_sn, self.menu_kirli) = (sn, false);
        // sonraki karenin farkı için (tamponlar yeniden kullanılır)
        let mut o = self.onceki.take().unwrap_or_default();
        o.0.clear(); o.0.extend_from_slice(&self.canvas.px);
        o.1.clear(); o.1.extend(self.text.kayit.iter().flatten().cloned());
        o.2.clear(); o.2.extend_from_slice(&self.text.camlar);
        o.3 = kay;
        self.onceki = Some(o);
        let t = Instant::now();
        win.sun(&f.cikis, sw as usize, sh as usize, Some(&rs));
        asama_ekle(3, t.elapsed());
        // deneme: PANO_OLC=1 5 sn'de bir kare, dikdörtgen, alan ve çizim süresi (stderr)
        if std::env::var("PANO_OLC").is_ok() {
            thread_local!(static O: std::cell::Cell<(u32, usize, i64, f64, i64)> = const { std::cell::Cell::new((0, 0, 0, 0.0, 0)) });
            O.with(|o| {
                let (n, r, a, t, bas) = o.get();
                let (n, r, a, t) = (n + 1, r + rs.len(), a + rs.iter().map(|r| ((r[2] - r[0]).max(0) * (r[3] - r[1]).max(0)) as i64).sum::<i64>(), t + olc_t.elapsed().as_secs_f64());
                if ms - bas >= 5000 {
                    let yz = |i: usize| ASAMA[i].swap(0, std::sync::atomic::Ordering::Relaxed) as f64 / 5e9 * 100.0;
                    eprintln!("olc kare/sn {:.1} rect/kare {:.0} Mpx/sn {:.2} ms/kare {:.2} cizim% {:.1} | birlestir% {:.1} iz% {:.1} damla% {:.1} sun% {:.1}",
                        n as f64 / 5.0, r as f64 / n as f64, a as f64 / 5e6, t * 1e3 / n as f64, t / 5.0 * 100.0, yz(0), yz(1), yz(2), yz(3));
                    o.set((0, 0, 0, 0.0, ms));
                } else { o.set((n, r, a, t, bas)); }
            });
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.win.is_some() { return; }
        // en sağdaki monitör
        let mon = el.available_monitors().max_by_key(|m| m.position().x);
        let attrs = Window::default_attributes()
            .with_title("Dashboard")
            .with_fullscreen(Some(Fullscreen::Borderless(mon)));
        let window = Rc::new(el.create_window(attrs).unwrap());
        window.set_cursor_visible(false);
        let ctx = softbuffer::Context::new(window.clone()).unwrap();
        let surface = softbuffer::Surface::new(&ctx, window.clone()).unwrap();
        let katman = katman(&window);
        self.win = Some(Win { window, surface, _ctx: ctx, katman, yuzey: None });
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, ev: WindowEvent) {
        match ev {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                let key = &event.logical_key;
                // T/M basılı tutulunca tekrarlamasın (her T tema dosyası yazıp foto decode ediyordu); oklar tekrarlı kalır
                let harf = match key { Key::Character(s) if !event.repeat => s.to_lowercase(), _ => String::new() };
                if let Some(k) = &mut self.kurulum {
                    if *key == Key::Named(NamedKey::Escape) { return el.exit(); }
                    if let Some((i, sz)) = k.tus(key) {
                        let _ = std::fs::create_dir_all(ayar_yolu().parent().unwrap());
                        let _ = std::fs::write(ayar_yolu(), serde_json::json!({ "sehir": SEHIRLER[i].0, "saziye": sz }).to_string());
                        self.basla(i, sz);
                    }
                } else if let Some(sec) = self.menu {
                    self.menu_kirli = true;
                    match key {
                        Key::Named(NamedKey::ArrowUp) => self.menu = Some(sec.saturating_sub(1)),
                        Key::Named(NamedKey::ArrowDown) => self.menu = Some((sec + 1).min(TEMALAR.len() - 1)),
                        Key::Named(NamedKey::Enter) => { self.menu = None; self.tema_sec(sec); }
                        Key::Named(NamedKey::Escape) => self.menu = None,
                        _ if harf == "m" => self.menu = None,
                        _ => {}
                    }
                } else if *key == Key::Named(NamedKey::Escape) {
                    return el.exit();
                } else if harf == "t" {
                    self.tema_sec(1 - self.tema);
                } else if (harf == "k" || harf == "l") && self.tema == 1 {
                    let (k, t) = &mut self.text.kadran;
                    if harf == "k" { *k = (*k + 1) % KADRANLAR.len() } else { *t = (*t + 1) % TONLAR.len() }
                    let _ = std::fs::write(kadran_yolu(), format!("{k} {t}"));
                } else if harf == "m" {
                    (self.menu, self.menu_kirli) = (Some(self.tema), true);
                }
                if let Some(w) = &self.win { w.window.request_redraw() }
            }
            WindowEvent::CursorMoved { position: p, .. } => (self.fare, self.fare_yeni) = (Some((p.x as i32, p.y as i32)), true),
            WindowEvent::CursorLeft { .. } => (self.fare, self.fare_yeni) = (None, true),
            WindowEvent::RedrawRequested => if !self.ortulu { self.redraw() },
            WindowEvent::Occluded(o) => { self.ortulu = o; if !o && let Some(w) = &self.win { w.window.request_redraw() } }
            WindowEvent::Resized(_) => if let Some(w) = &self.win { w.window.request_redraw() },
            _ => {}
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        let now = Local::now();
        let s = now.num_seconds_from_midnight();
        if s != self.last {
            let ilk = std::mem::replace(&mut self.last, s) == u32::MAX;
            if ilk || s % 10 == 0 {
                let l = std::fs::read(self.saziye_path.with_file_name("claude.json")).ok().and_then(|b| serde_json::from_slice(&b).ok());
                if let Some(v) = l { let mut d = self.data.lock().unwrap(); d.kota = kota_birlestir(d.kota, parse_kota(&v)); }
            }
            if let Some(z) = &mut self.saziye {
                // şaziye dosyası: saniyede bir stat, yalnızca mtime değişince yeniden oku
                let mt = std::fs::metadata(&self.saziye_path).and_then(|m| m.modified()).ok();
                if mt != self.saziye_mtime {
                    self.saziye_mtime = mt;
                    let (b, d) = (std::mem::take(&mut z.bilgi), std::mem::take(&mut z.duygu));
                    *z = std::fs::read_to_string(&self.saziye_path).map(|s| parse_saziye(&s)).unwrap_or_default();
                    (z.bilgi, z.duygu) = (b, d);
                }
                z.yeni = mt.and_then(|m| m.elapsed().ok()).is_some_and(|e| e < Duration::from_secs(1200));
                // kart verileri (pano.txt'nin yanındaki veri/ klasöründen): dakikada bir
                if s % 60 == 0 || z.bilgi.is_null() {
                    let dir = std::fs::canonicalize(&self.saziye_path).ok().and_then(|p| p.parent().map(|d| d.to_path_buf()));
                    let oku = |f: &str| dir.as_ref().and_then(|d| std::fs::read_to_string(d.join(f)).ok()).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null);
                    (z.bilgi, z.duygu) = (oku("pano_bilgi.json"), oku("duygu.json"));
                }
            }
            if let Some(w) = &self.win { w.window.request_redraw(); }
        }
        // kartlar kayarken ~30 fps, yoksa bir sonraki saniye başına kadar uyu: CPU ~0
        // (tam saniyeye kadar uyumak kaymayı atlıyordu: kayma 11.6 sn'de başlar, uyku 11.0'dan 12.0'a gider)
        let f = now.timestamp_millis() % KART_MS;
        let bas = KART_MS - KAYMA_MS;
        let sp = now.timestamp_millis() % DONGU - SAHNE;
        let gercek = self.tema == 1 && self.kurulum.is_none();
        let ms = now.timestamp_millis();
        let kus = gercek && kus_zamani(ms, s as i64 * 1000 + now.timestamp_subsec_millis() as i64, self.vakitler).is_some();
        let ucus = gercek && ucuslar(ms).iter().any(Option::is_some);
        let kart = self.kart_var && (f >= bas || f < 1300);
        // amir camı: fare kıpırdadı ya da kartın kırılması değişiyor
        let kart = kart || (gercek && (self.fare_yeni || self.vurgu_anim));
        // canlılar yavaş: kare aralığı hıza göre (33..250 ms)
        let canli = if gercek { canli_araligi(ms, self.foto.as_ref().map_or(1.0, |f| f.k)) } else { None };
        let canli = if kus { Some(CANLI_KARE_MIN) } else { canli };
        // su dalgası: gerçekçi temada hep en çok SU_KARE aralıkla
        let canli = if gercek { Some(canli.map_or(SU_KARE, |c| c.min(SU_KARE))) } else { canli };
        let canli = if gercek && self.yagmur { canli.map(|c| c.min(DAMLA_KARE)) } else { canli };
        if kart || ucus || canli.is_some() || (self.tema == 0 && (0..SAHNE_MS).contains(&sp)) { // kayma, geliş zıplaması, uçan araç, şehir sahnesi
            // ~30 fps: kare zamanı gelmeden yeniden çizme. Eskiden her about_to_wait'te request_redraw vardı,
            // redraw da about_to_wait'i tetiklediği için animasyon pencerelerinde döngü kare sınırı olmadan dönüyordu (%85-100 CPU)
            let simdi = Instant::now();
            if simdi >= self.kare {
                if let Some(w) = &self.win { w.window.request_redraw(); }
                let d = Duration::from_millis(if kart || ucus || self.tema == 0 { 33 } else { canli.unwrap_or(33) });
                self.kare = if self.kare + d < simdi { simdi + d } else { self.kare + d };
            }
            el.set_control_flow(ControlFlow::WaitUntil(self.kare));
        } else {
            let ms = (1000 - now.timestamp_subsec_millis().min(999) as i64).min(bas - f) as u64;
            el.set_control_flow(ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(ms)));
        }
    }
}

fn main() {
    let data = Arc::new(Mutex::new(Data::default()));
    let font = fontdue::Font::from_bytes(include_bytes!("../Pixellari.ttf") as &[u8], Default::default()).unwrap();
    let mut app = App {
        data,
        text: Text::yeni(font),
        canvas: Canvas { w: 0, h: 0, px: vec![], clip: None },
        win: None,
        last: u32::MAX,
        saziye: None,
        kurulum: Some(Kurulum::default()),
        saziye_path: std::path::Path::new(&std::env::var("HOME").unwrap_or_default()).join(".config/dashboard/saziye.txt"),
        saziye_mtime: None,
        tema: std::fs::read_to_string(tema_yolu()).is_ok_and(|s| s.trim() == "1") as usize,
        menu: None,
        foto: None,
        menu_kirli: false,
        onceki: None,
        yazici: None,
        kare: Instant::now(),
        kart_var: false,
        birak: false,
        fare: None, fare_yeni: false, vurgu_anim: false,
        ortulu: false,
        vakitler: None,
        yagmur: false,
    };
    app.text.kadran = kadran_oku(&std::fs::read_to_string(kadran_yolu()).unwrap_or_default());
    if let Some((i, sz)) = std::fs::read_to_string(ayar_yolu()).ok().and_then(|s| ayar_oku(&s)) { app.basla(i, sz) }
    EventLoop::new().unwrap().run_app(&mut app).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toplanti() {
        use chrono::TimeZone;
        let l = parse_toplanti(&serde_json::json!([{"title": "Daily", "start": "10:00", "link": "https://meet.google.com/x?authuser=a"},
            {"title": "Sprint", "start": "14:00", "link": null}, {"start": "bozuk"}, {"title": "T", "start": "16:00", "link": "https://teams.microsoft.com/l/x"}]));
        assert_eq!(l.iter().map(|e| e.2).collect::<Vec<_>>(), [MEET, 0, TEAMS]);
        let l = &l[..2];
        let an = |g, h, m| Local.with_ymd_and_hms(2026, 12, g, h, m, 0).unwrap();
        assert_eq!(siradaki_toplanti(&l, an(15, 9, 50)), Some(("Daily", 10, 600, MEET))); // salı
        assert_eq!(siradaki_toplanti(&l, an(15, 10, 0)), Some(("Sprint", 240, 840, 0)));
        assert_eq!(siradaki_toplanti(&l, an(15, 8, 50)), None); // mesai dışı
        assert_eq!(siradaki_toplanti(&l, an(15, 15, 0)), None); // toplantı kalmadı
        assert_eq!(siradaki_toplanti(&l, an(13, 9, 50)), None); // pazar
        assert_eq!([10, 59, 60, 74, 75, 161, 180].map(kalan_yazi), ["10 dk", "59 dk", "~1 Saat", "~1 Saat", "~1.5 Saat", "~2.5 Saat", "~3 Saat"]);
    }
    #[test]
    fn bugu_netle_geri_alir() {
        // b en çok 191: kanal hatası 1/(1-b) ile büyür, birkaç seviyeyi geçmemeli
        for b in [64u32, 140, 191] {
            for (q, s) in [(0x102030, 0xd6dce4), (0xff8000, 0x353a52), (0x7d889e, 0x7d889e), (0xffffff, 0)] {
                let n = netle(karis(q, s, b), s, b);
                for k in [0, 8, 16] { assert!(((n >> k & 255) as i32 - (q >> k & 255) as i32).abs() <= 4, "b {b} q {q:06x} n {n:06x}"); }
            }
        }
    }

    #[test]
    fn damlalar_ekranda_ve_tekil() {
        for ms in [0, 12_345, 3_600_000, 86_399_000] {
            let ds = damlalar(ms, 2940, 1654, 1.07);
            assert!(ds.len() > 50, "az damla: {}", ds.len());
            let mut ids: Vec<u32> = ds.iter().map(|d| d.id).collect();
            ids.sort();
            ids.dedup();
            assert_eq!(ids.len(), ds.len(), "aynı id iki damlada");
            for d in &ds { let k = d.kutu(2940, 1654); assert!(k[0] <= k[2] && k[1] <= k[3] && k[2] <= 2940 && k[3] <= 1654); }
        }
    }

    #[test]
    fn prayer_logic() {
        assert_eq!(hm("06:19"), Some(379));
        assert_eq!(hm("18:07 (+03)"), Some(1087));
        let m = [379, 464, 741, 944, 1087, 1166];
        assert_eq!(next_prayer(&m, 0), (0, 379 * 60));
        assert_eq!(next_prayer(&m, 379 * 60), (1, 85 * 60)); // tam vakitte sıradakine geçer
        assert_eq!(next_prayer(&m, 1166 * 60 + 1), (0, 379 * 60 + 86400 - 1166 * 60 - 1));
        assert_eq!(ramadan_left(&m, 600 * 60).0, "İFTARA");
        assert_eq!(ramadan_left(&m, 1100 * 60), ("SAHURA", 379 * 60 + 86400 - 1100 * 60));
    }

    #[test]
    fn minare_takvimi() {
        let g = |y, m, d| chrono::NaiveDate::from_ymd_opt(y, m, d).unwrap();
        let v = [379, 464, 741, 944, 1087, 1166];
        assert!(minare_gecesi(g(2026, 12, 3), 1100, Some(&v)));  // Perşembe akşamı
        assert!(minare_gecesi(g(2026, 12, 4), 300, Some(&v)));   // Cuma sabahı
        assert!(!minare_gecesi(g(2026, 12, 4), 800, Some(&v)));  // Cuma öğleden sonra söner
        assert!(!minare_gecesi(g(2026, 12, 3), 600, Some(&v)));  // Perşembe sabahı (Çarşamba gecesi) yok
        assert!(minare_gecesi(g(2026, 12, 10), 1100, Some(&v))); // Regaib
        assert!(minare_gecesi(g(2027, 2, 21), 1100, Some(&v)));  // Ramazan Pazar gecesi
        assert!(!minare_gecesi(g(2027, 3, 14), 1100, Some(&v))); // bayramdan sonra Pazar
    }

    #[test]
    fn kartlar_birim() {
        for i in [&IKON_PARA, &IKON_KALP, &IKON_KOD, &IKON_BOCEK, &IKON_TIK] {
            assert!(i.iter().all(|r| r.chars().count() == 12 && r.chars().all(|ch| ch == '.' || pal(ch).is_some())), "{i:?}");
        }
        assert_eq!((tr_sayi(6109.92, 0), tr_sayi(50.4516, 2), tr_sayi(1234567.0, 0)), ("6.110".into(), "50,45".into(), "1.234.567".into()));
        let d = serde_json::json!({"sinyaller": {"merak": 20, "odul": 51, "denge": 40, "uzuntu": 45, "hayal_kirikligi": 61, "empati": 80}, "baskin": "empati"});
        assert_eq!(aura(&d), Some((48, "şefkatli")));
        assert_eq!(kart_zamani(0, 5), (0, 0.0));
        assert_eq!(kart_zamani(KART_MS * 6, 5).0, 1);
        assert!(kart_zamani(KART_MS - 1, 5).1 > 0.99);
    }

    #[test]
    fn kurulum() {
        assert_eq!(SEHIRLER.map(|c| c.0)[..3], ["İZMİR", "ANKARA", "İSTANBUL"]);
        let ch = |s: &str| Key::Character(s.into());
        let mut k = Kurulum::default();
        assert_eq!(k.tus(&Key::Named(NamedKey::Enter)), None); // şehir seçildi (İzmir), şaziye sorusu
        assert_eq!(k.sehir, Some(0));
        k.tus(&Key::Named(NamedKey::Backspace));
        k.tus(&ch("i")); // i -> İ: İZMİR, İSTANBUL
        k.tus(&Key::Named(NamedKey::ArrowDown));
        k.tus(&Key::Named(NamedKey::ArrowDown)); // sonda durur
        k.tus(&Key::Named(NamedKey::Enter));
        assert_eq!(k.tus(&Key::Named(NamedKey::Enter)), Some((2, false))); // şaziye varsayılan hayır
        let mut k = Kurulum::default();
        k.tus(&ch("ş"));
        k.tus(&ch("ı"));
        k.tus(&Key::Named(NamedKey::Enter));
        k.tus(&Key::Named(NamedKey::ArrowRight));
        assert_eq!(k.tus(&Key::Named(NamedKey::Enter)), Some((SEHIRLER.iter().position(|c| c.0 == "ŞIRNAK").unwrap(), true)));
        assert_eq!(ayar_oku(r#"{"sehir":"ANKARA","saziye":true}"#), Some((1, true)));
        assert_eq!(ayar_oku(r#"{"sehir":"YOK"}"#), None);
    }

    #[test]
    fn foto() {
        let f = foto_yukle(GECE_JPG, 32, 18);
        assert_eq!(f.len(), 32 * 18);
        assert!(f.iter().any(|&p| p != 0));
        // efekt kazancı: ağırlık 0 ya da kazanç 256 iken piksel değişmez
        assert_eq!((parlat(0x8a40c0, 333, 0), parlat(0x8a40c0, 256, 200)), (0x8a40c0, 0x8a40c0));
        assert_eq!(parlat(0x808080, 512, 255), 0xffffff);
    }

    #[test]
    fn disla_parcalar() {
        // örtü yoksa ya da örtüşmüyorsa kutu aynen; ortadaki örtü 4 parça bırakır, alanları toplamı = dış - iç
        assert_eq!(disla([0, 0, 10, 10], None), [[0, 0, 10, 10]]);
        assert_eq!(disla([0, 0, 10, 10], Some([20, 20, 30, 30])), [[0, 0, 10, 10]]);
        let p = disla([0, 0, 10, 10], Some([3, 3, 6, 6]));
        assert_eq!(p.iter().map(|q| (q[2] - q[0]) * (q[3] - q[1])).sum::<i32>(), 100 - 9);
        assert!(disla([0, 0, 10, 10], Some([-1, -1, 11, 11])).is_empty());
    }

    #[test]
    fn ucus() {
        // gök maskesi dosyanın tamamını tüketir; kule binada, açık gök ve bandın üstü gökte
        let m = Maske::ac(GOK_MASKE).unwrap();
        assert!(m.gok(1300, 450) && !m.gok(960, 600) && m.gok(100, 200));
        assert_eq!(sprite_ac(ARAC_GECE).iter().map(|s| (s.0, s.1)).collect::<Vec<_>>(), [(106, 36), (61, 22)]);
        assert_eq!(sprite_ac(ARAC_GUNDUZ).len(), 2);
        // plan: n%4 = 0 A, 3 A + 2.5 sn sonra B; uçuş bitince boş
        assert_eq!(ucuslar(1000), [Some((0, 1.0 / 11.0)), None]);
        assert_eq!(ucuslar(3 * UCUS_DONGU + 3000).map(|o| o.map(|u| u.0)), [Some(0), Some(1)]);
        assert_eq!(ucuslar(UCUS_DONGU - 1), [None, None]);
    }

    #[test]
    fn canli_ve_gok() {
        // assetler eksiksiz; kuleler sentezde değil ama gökte, direk A cadde önünde
        let (g, sz, on) = (Maske::ac(GOK_MASKE).unwrap(), Maske::ac(GOK_SENTEZ).unwrap(), Maske::ac(ON_MASKE).unwrap());
        assert!(g.gok(360, 600) && !sz.gok(360, 600) && sz.gok(1300, 450));
        assert!(!on.gok(1874, 1200) && on.gok(1960, 1300));
        assert_eq!(GOK_TABAN.len(), GOK_Y * 6);
        assert_eq!((gok_sinifi(0), gok_sinifi(45), gok_sinifi(61)), (0, 4, 5));
        // yakın kayık: ekranın altından büyük girer, köprüde küçülür; derinlikte sabit hız (ilk yarıda yolun çoğu)
        let (a, m, b) = (Canli::yeni(0, 0.0), Canli::yeni(0, 0.5), Canli::yeni(0, 1.0));
        assert!((a.y - 1620.0).abs() < 0.5 && a.olc > 1.2 && (b.y - 1036.0).abs() < 0.5 && b.olc < 0.25);
        assert!(m.y < 1330.0);
        assert_eq!(canlilar(4000), [(0, 0.05)]); // u=0 anında saydam: listede yok
        // kuşlar: vakitten 5 sn sonra uçuyor, 13 sn sonra bitmiş
        let v = [379, 464, 741, 944, 1087, 1166];
        assert_eq!((kus_zamani(0, 741 * 60_000 + 5000, Some(v)), kus_zamani(0, 741 * 60_000 + 13_000, Some(v))), (Some(5000), None));
        assert_eq!(kus_zamani(0, 464 * 60_000 + 5000, Some(v)), None); // güneş vakti değil
        assert_eq!((kuslar(0)[0].sol, kuslar(12_000)[0].sol), (1.0, 0.5)); // son 2 sn'de söner
    }

    #[test]
    fn kayit_genisligi() {
        // kayıt modunda draw piksel moddakiyle aynı ucu döner (yerleşim değişmesin), hiçbir piksel basmaz
        let font = || fontdue::Font::from_bytes(include_bytes!("../Pixellari.ttf") as &[u8], Default::default()).unwrap();
        let mut c = Canvas { w: 200, h: 60, px: vec![0; 200 * 60], clip: None };
        let (mut p, mut k) = (Text::yeni(font()), Text::yeni(font()));
        k.kayit = Some(vec![]);
        for (s, kk) in [("İkindi 15:38", 1), ("1:05:51", 3), ("°C ş", 2)] {
            assert_eq!(p.draw(&mut c, s, 3, 4, kk, WHITE, PINK), k.draw(&mut c, s, 3, 4, kk, WHITE, PINK));
        }
        assert_eq!(k.kayit.as_ref().unwrap().len(), 3);
        let mut c2 = Canvas { w: 200, h: 60, px: vec![0; 200 * 60], clip: None };
        k.draw(&mut c2, "AB", 0, 0, 2, WHITE, WHITE);
        assert!(c2.px.iter().all(|&p| p == 0));
        // gömülü Russo One: Türkçe harfler, derece ve euro eksiksiz
        let y = Yazici::yukle(&p.font);
        assert!("İıŞşĞğÜüÖöÇç°0123456789:'/$€%".chars().all(|ch| y.font.lookup_glyph_index(ch) != 0));
    }

    #[test]
    fn lucide() {
        // her kullanılan ikon alt kümede var ve fontdue çizgisel (içi boş) çiziyor: güneşin ortası boş, halkası dolu
        let f = fontdue::Font::from_bytes(IKON_FONT, Default::default()).unwrap();
        for s in L_HEPSI { let ch = s.chars().next().unwrap(); assert!(ikon_mu(ch) && f.lookup_glyph_index(ch) != 0, "{:x}", ch as u32); }
        let (m, b) = f.rasterize(L_GUNES.chars().next().unwrap(), 96.0);
        let (cx, cy) = (m.width / 2, m.height / 2);
        assert!(b[cy * m.width + cx] < 30, "güneşin ortası boş olmalı");
        assert!((0..m.width).any(|x| b[cy * m.width + x] > 200), "halka dolu olmalı");
    }

    #[test]
    fn amir_harita_simetrik() {
        // yarım harita + ayna, tam hesapla bit bit aynı (-0.0 == 0.0)
        for (kw, kh, r) in [(180, 114, 27.0), (181, 115, 27.0), (120, 40, 20.0), (300, 201, 18.0)] {
            let (h, n) = (amir_harita(kw, kh, r), (kw * kh) as usize);
            for i in 0..n { assert_eq!(harita_oku(&h, n, i), amir_geo(kw, kh, r, i as i32 % kw, i as i32 / kw), "{kw}x{kh} {i}"); }
        }
    }

    #[test]
    fn amir_kutu_parcali() {
        // çok çekirdekli ve yalnız görünen sütunlar: her piksel tek satırlık (tek çekirdek, küçük) hesapla aynı kurala uyar
        let (w, h) = (640, 420);
        let foto: Vec<u32> = (0..(w * h) as u32).map(|i| hash(i) & 0xffffff).collect();
        let e = (20, 10, 520, 400, 27.0);
        let tam = amir_kutu(&foto, w, h, e, 0.2, (e.0, e.2));
        let yari = amir_kutu(&foto, w, h, e, 0.2, (200, 330));
        assert!(tam.iter().all(|&p| p != 0));
        for (i, (&a, &b)) in tam.iter().zip(&yari).enumerate() {
            let x = e.0 + i as i32 % (e.2 - e.0);
            assert_eq!(b, if (200..330).contains(&x) { a } else { 0 }, "{i}");
        }
    }

    #[test]
    fn yazi_olcusu() {
        // rasterlemeden ölçülen genişlik çizilen glifinkiyle aynı
        let mut y = Yazici::yukle(&fontdue::Font::from_bytes(include_bytes!("../Pixellari.ttf") as &[u8], Default::default()).unwrap());
        for agir in [false, true] { y.agir = agir; for px in [9, 31, 57, 240] { for ch in "0189:%°İğŞ aW\u{e178}".chars() { let e = y.en(ch, px); assert_eq!(e, y.glyph(ch, px).0.advance_width); } } }
    }

    #[test]
    fn rakamlar() {
        // atlaslar `en` ile uyumlu: 11 glif, hepsi dolu, kenar sütunları boş (komşu glif taşmıyor)
        for (n, kd) in KADRANLAR.iter().enumerate() {
            let (b, k) = rakam_ac(kd, None, 200);
            assert_eq!((b.len(), k.len()), (11, 11), "kadran {n}");
            for (i, s) in b.iter().enumerate() {
                assert!(s.alfa.iter().filter(|a| **a > 200).count() > 300, "{n} {i}");
                assert!((0..s.h).all(|y| s.alfa[(y * s.w) as usize] < 128 && s.alfa[((y + 1) * s.w - 1) as usize] < 128), "{n} {i}");
            }
        }
    }

    #[test]
    fn kadran_ayari() {
        assert_eq!([kadran_oku("4"), kadran_oku("6 4\n"), kadran_oku("99 2"), kadran_oku("1 9"), kadran_oku("")], [(4, 0), (6, 4), (0, 2), (1, 0), (0, 0)]);
        assert_eq!((tonla(0xff1e4e, None), tonla(0xffffff, TONLAR[1]), tonla(0, TONLAR[1]), tonla(0xff0000, TONLAR[1])), (0xff1e4e, 0xffffff, 0, 0x50ffc3));
    }

    /// Bir kadranla saati boş zemine çizer.
    fn saat_ciz(f: &mut Foto, no: usize, s: &str, zemin: u32) -> Vec<u32> {
        let (mut c, mut t) = (Canvas { w: 600, h: 150, px: vec![0; 90_000], clip: None }, Text::yeni(fontdue::Font::from_bytes(include_bytes!("../Pixellari.ttf") as &[u8], Default::default()).unwrap()));
        (t.kayit, t.parilti, t.balon) = (Some(vec![]), true, Some((no, 0)));
        t.draw(&mut c, s, 40, 30, 7, 0, 0);
        let l = t.kayit.as_mut().unwrap();
        l[0].w = 40 * 7;
        f.cikis.fill(zemin);
        balonlar(f, l, 2, [0, 0, f.w, f.h], (0, 0), 0.0, None, None);
        f.cikis.clone()
    }

    #[test]
    fn saat_yalniz_degisen_rakam() {
        // 12:38 -> 12:39: son rakamın hücresi dışında piksel değişmez
        let mut f = Foto::yeni(1200, 300);
        for no in 0..KADRANLAR.len() {
            let (a, b) = (saat_ciz(&mut f, no, "12:38", 0x96b9d7), saat_ciz(&mut f, no, "12:39", 0x96b9d7));
            let ilk = (0..a.len()).filter(|&i| a[i] != b[i]).map(|i| i % 1200).min().unwrap();
            assert!(ilk > 400, "kadran {no}: {ilk}");
        }
    }

    #[test]
    fn kota() {
        let v = serde_json::json!({ "rate_limits": { "five_hour": { "used_percentage": 42.5, "resets_at": 10_000 } } });
        let k = parse_kota(&v);
        assert_eq!(k, [Some((42.5, 10_000)), None]);
        assert_eq!(parse_kota(&Value::Null), [None, None]);
        assert_eq!(kota_birlestir(k, [None, Some((5.0, 9))]), [Some((42.5, 10_000)), Some((5.0, 9))]);
        assert_eq!(kota_birlestir(k, [Some((30.0, 10_001)), None])[0], Some((42.5, 10_000))); // aynı pencere, bayat
        assert_eq!(kota_birlestir(k, [Some((99.0, 5_000)), None])[0], Some((42.5, 10_000))); // eski pencere
        assert_eq!(kota_birlestir(k, [Some((1.0, 28_000)), None])[0], Some((1.0, 28_000))); // yeni pencere
    }

    #[test]
    fn saziye_wrap() {
        let a = |_| 1; // her harf 1 birim
        assert_eq!(wrap("Artık daha sık buradayım", 10, 3, a), ["Artık daha", "sık", "buradayım"]);
        assert_eq!(wrap("abcdefghijkl", 5, 3, a), ["abcde", "fghij", "kl"]);
        assert_eq!(wrap("a b c d", 1, 3, a), ["a", "b", "c"]);
        assert!(wrap("", 10, 3, a).is_empty());
    }

    #[test]
    fn saziye_parse() {
        let z = parse_saziye("bozuk satır\nduygu: mutlu\nyazi:  Deploy bitti! \ncizim:\n..yY?\n\nR: G\n");
        assert_eq!((z.mood, z.text.as_str()), (1, "Deploy bitti!"));
        assert_eq!(z.art, "..YY.\n\nR..G"); // küçük harf kabul, bilinmeyen karakter boş, cizim sonrası her satır piksel
        let z = parse_saziye("duygu: bilinmeyen\ncizim:\n....\n");
        assert_eq!((z.mood, z.art.as_str(), z.text.as_str()), (0, "", ""));
        assert_eq!(parse_saziye("").mood, 0);
        assert_eq!(parse_saziye(&format!("cizim:\n{}", "W".repeat(99))).art.len(), 64);
        for f in FACES { assert!(f.lines().count() == 16 && f.lines().all(|l| l.len() == 16)); }
    }
}
