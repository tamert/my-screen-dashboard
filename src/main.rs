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

const CITY: &str = "İZMİR";
const PRAYER_URL: &str = "https://api.aladhan.com/v1/timingsByCity?city=Izmir&country=Turkey&method=13";
const PIYASA_URL: &str = "https://finans.truncgil.com/v4/today.json";
const WEATHER_URL: &str = "https://api.open-meteo.com/v1/forecast?latitude=38.42&longitude=27.14&current=temperature_2m,weather_code,wind_speed_10m,is_day&hourly=temperature_2m&forecast_days=1&timezone=auto";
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
    prayers: Option<Prayers>,
    weather: Option<Weather>,
    piyasa: Option<[(f64, f64); 3]>, // gram altın, dolar, euro: (satış, günlük değişim %)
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

fn spawn_fetcher(data: Arc<Mutex<Data>>) {
    thread::spawn(move || loop {
        let p = get(PRAYER_URL).as_ref().and_then(parse_prayers);
        let w = get(WEATHER_URL).as_ref().and_then(parse_weather);
        let m = get(PIYASA_URL).as_ref().and_then(parse_piyasa);
        let ok = p.is_some() && w.is_some();
        {
            let mut d = data.lock().unwrap();
            if p.is_some() { d.prayers = p; }
            if w.is_some() { d.weather = w; }
            if m.is_some() { d.piyasa = m; }
        }
        // ponytail: gece yarısından sonra en geç 30 dk dünün vakitleri görünür
        thread::sleep(Duration::from_secs(if ok { 1800 } else { 60 }));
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

fn dur(s: u32) -> String {
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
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

#[derive(Clone, Copy)]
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

struct Text { font: fontdue::Font, cache: HashMap<char, (fontdue::Metrics, Vec<u8>)> }

impl Text {
    fn glyph(&mut self, ch: char) -> &(fontdue::Metrics, Vec<u8>) {
        let f = &self.font;
        self.cache.entry(ch).or_insert_with(|| f.rasterize(ch, PX))
    }
    fn adv(&mut self, ch: char) -> i32 { self.glyph(ch).0.advance_width.round() as i32 }
    fn width(&mut self, s: &str, k: i32) -> i32 { s.chars().map(|c| self.adv(c)).sum::<i32>() * k }
    fn fit(&mut self, s: &str, w: i32, h: i32) -> i32 { (w / self.width(s, 1).max(1)).min(h / 16).max(1) }

    /// `y` büyük harf üst hizası; renk üstten alta geçişli; k>=2 ise gölgeli.
    fn draw(&mut self, c: &mut Canvas, s: &str, x: i32, y: i32, k: i32, top: u32, bot: u32) -> i32 {
        let passes: &[(i32, bool)] = if k >= 2 { &[((k / 3).max(1), true), (0, false)] } else { &[(0, false)] };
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
                            if shadow { color = mix(color, 0, 0.75); }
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
        self.draw(c, s, r.x + (r.w - w) / 2, r.y + (r.h - CAP * k) / 2, k, top, bot);
    }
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

const KART_MS: i64 = 8000; // kart başına süre
const KAYMA_MS: i64 = 600; // sondaki kayma animasyonu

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

/// Kart içeriği: ikon, başlık, büyük değer, alt satırlar (metin, ok).
/// ok: 0 yok; 1/-1 yukarı yeşil / aşağı kırmızı (piyasa); 2/-2 yukarı kırmızı / aşağı yeşil (hata); 9 kırmızı yazı (kritik).
struct Kart { ikon: &'static [&'static str; 12], baslik: &'static str, buyuk: String, alt: Vec<(String, i8)>, cubuk: Vec<(f32, u32)> }

fn kart_listesi(d: &Data, z: &Saziye) -> Vec<Kart> {
    let mut l = vec![];
    if let Some(p) = &d.piyasa {
        let yon = |c: f64| if c > 0.05 { 1 } else if c < -0.05 { -1 } else { 0 };
        l.push(Kart { ikon: &IKON_PARA, baslik: "PİYASA", buyuk: String::new(), cubuk: vec![], alt: vec![
            (format!("Altın {}", tr_sayi(p[0].0, 0)), yon(p[0].1)),
            (format!("$ {}", tr_sayi(p[1].0, 2)), yon(p[1].1)),
            (format!("€ {}", tr_sayi(p[2].0, 2)), yon(p[2].1)),
        ] });
    }
    if let Some((a, ad)) = aura(&z.duygu) {
        let s = &z.duygu["sinyaller"];
        let cubuk = [("merak", CYAN), ("odul", YELLOW), ("denge", 0x2ee87a), ("empati", PINK), ("uzuntu", 0x3a8bff), ("hayal_kirikligi", 0xff3b5c)]
            .iter().map(|(k, col)| (s[*k].as_f64().unwrap_or(0.0) as f32 / 100.0, *col)).collect();
        l.push(Kart { ikon: &IKON_KALP, baslik: "AURA", buyuk: a.to_string(), cubuk, alt: vec![(ad.into(), 0)] });
    }
    let b = &z.bilgi;
    if let Some(n) = b["commit"]["adet"].as_i64() {
        l.push(Kart { ikon: &IKON_KOD, baslik: "DÜN", buyuk: n.to_string(), cubuk: vec![],
            alt: vec![("commit".into(), 0), (format!("{} projede", b["commit"]["proje"].as_i64().unwrap_or(0)), 0)] });
    }
    if let (Some(n), Some(o)) = (b["loki"]["son"].as_i64(), b["loki"]["ort"].as_i64()) {
        let yon = if n as f64 > o as f64 * 1.1 { 2 } else if (n as f64) < o as f64 * 0.9 { -2 } else { 0 };
        let mut alt = vec![("hata".into(), 0), (format!("ort {o}"), yon)];
        if let Some(k) = b["loki"]["critical"].as_i64().filter(|&k| k > 0) { alt.push((format!("{k} kritik"), 9)); }
        l.push(Kart { ikon: &IKON_BOCEK, baslik: "LOKİ", buyuk: n.to_string(), cubuk: vec![], alt });
    }
    if let Some(n) = b["clickup"]["biten"].as_i64() {
        l.push(Kart { ikon: &IKON_TIK, baslik: "BU HAFTA", buyuk: n.to_string(), cubuk: vec![],
            alt: vec![("iş bitti".into(), 0), (format!("{} açık", b["clickup"]["acik"].as_i64().unwrap_or(0)), 0)] });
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

fn ikon(c: &mut Canvas, rows: &[&str; 12], x: i32, y: i32, k: i32, gece: bool) {
    for (yy, row) in rows.iter().enumerate() {
        for (xx, ch) in row.chars().enumerate() {
            // gece kalp mora döner
            let ch = if gece && ch == 'P' && rows[1] == IKON_KALP[1] { 'M' } else { ch };
            if let Some(col) = pal(ch) { c.rect(x + xx as i32 * k, y + yy as i32 * k, k, k, col); }
        }
    }
}

/// Kartları çizer; gösterilecek kart yoksa false (Şaziye'nin yüzü çizilir).
fn kartlar(c: &mut Canvas, t: &mut Text, d: &Data, z: &Saziye, s: R, now: DateTime<Local>, dl: f32) -> bool {
    let l = kart_listesi(d, z);
    if l.is_empty() { return false; }
    let gun = dl > 0.6;
    let (i, kay) = kart_zamani(now.timestamp_millis(), l.len());
    let off = (kay * (s.w + 4) as f32) as i32;
    c.clip = Some(s);
    for (j, dx) in [(i, -off), ((i + 1) % l.len(), s.w + 4 - off)] {
        if dx >= s.w + 4 { continue; }
        kart(c, t, &l[j], R { x: s.x + dx, ..s }, gun, now);
    }
    c.clip = None;
    // sayfa noktaları
    let y = s.y + s.h - 7;
    let x0 = s.x + (s.w - (l.len() as i32 * 6 - 2)) / 2;
    for j in 0..l.len() {
        let col = if j == (if kay > 0.5 { (i + 1) % l.len() } else { i }) { if gun { 0xc0503a } else { PINK } } else if gun { 0xe8c8b0 } else { 0x4a3a7a };
        c.rect(x0 + j as i32 * 6, y, 4, 4, col);
    }
    true
}

fn kart(c: &mut Canvas, t: &mut Text, k: &Kart, r: R, gun: bool, now: DateTime<Local>) {
    // zemin: köşeleri kırpık kart, gündüz krem, gece mor
    let (bg, kenar) = if gun { (0xfff6e8, 0xf4c49c) } else { (0x1d1248, 0x5a3a9a) };
    c.rect(r.x + 1, r.y, r.w - 2, r.h - 12, bg);
    c.rect(r.x, r.y + 1, r.w, r.h - 14, bg);
    c.rect(r.x + 1, r.y, r.w - 2, 1, kenar);
    c.rect(r.x + 1, r.y + r.h - 13, r.w - 2, 1, kenar);
    c.rect(r.x, r.y + 1, 1, r.h - 14, kenar);
    c.rect(r.x + r.w - 1, r.y + 1, 1, r.h - 14, kenar);
    let (yazi, soluk, ust, alt) = if gun { (0x14204a, 0x9a7a6a, 0xc0503a, 0x8a2a1e) } else { (WHITE, 0x9fb4ff, CYAN, PINK) };
    let ik = ((r.w - 8) / 12).min(3);
    // içerik bloğu kartta dikey ortalı
    let kb = if k.buyuk.is_empty() { 0 } else { ((r.w - 6) / t.width(&k.buyuk, 1).max(1)).clamp(1, 3) };
    let blok = 12 * ik + 6 + 16 + if kb > 0 { CAP * kb + 6 } else { 0 } + if k.cubuk.is_empty() { 0 } else { 24 } + 14 * k.alt.len() as i32;
    let iy = r.y + ((r.h - 13 - blok) / 2).max(6);
    let ix = r.x + (r.w - 12 * ik) / 2;
    // ikon zıplar: kart başına bir kez yumuşak bir hop
    let hop = (((now.timestamp_millis() % KART_MS) as f32 / 400.0).min(std::f32::consts::PI)).sin();
    ikon(c, k.ikon, ix, iy - (hop * 3.0) as i32, ik, !gun);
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
        t.center(c, &k.buyuk, R { y, h: CAP * kb, ..r }, kb, ust, alt);
        y += CAP * kb + 6;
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
    for (metin, yon) in &k.alt {
        let (kirmizi, yesil) = if gun { (0xc0283c, 0x1f8a3a) } else { (0xff3b5c, 0x2ee87a) };
        let ok = matches!(yon, 1 | -1 | 2 | -2);
        let renk = if *yon == 9 { kirmizi } else { yazi };
        let w = t.width(metin, 1) + if ok { 7 } else { 0 };
        let end = t.draw(c, metin, r.x + (r.w - w) / 2, y, 1, renk, renk);
        if ok {
            // ok: yukarı/aşağı üçgen; yeşil iyi, kırmızı kötü
            let up = *yon > 0;
            let col = if matches!(yon, 1 | -2) { yesil } else { kirmizi };
            let (ax, ay) = (end + 2, y + 3);
            for row in 0..3 {
                let yy = if up { ay + row } else { ay + 2 - row };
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
            for (dx, dy) in [(0, -1), (0, 1), (-1, 0), (1, 0)] {
                c.rect(sx + dx * 7 * u - u / 2, sy + dy * 7 * u - u / 2, u + 1, u + 1, 0xffa62b);
            }
            for (dx, dy) in [(-1, -1), (1, -1), (-1, 1), (1, 1)] {
                c.rect(sx + dx * 5 * u - u / 2, sy + dy * 5 * u - u / 2, u + 1, u + 1, 0xffa62b);
            }
            c.circle(sx, sy, 5 * u, 0xffa62b);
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

fn draw(c: &mut Canvas, t: &mut Text, d: &Data, z: &Saziye, now: DateTime<Local>) {
    c.px.fill(PANEL);
    let full = R { x: 0, y: 0, w: c.w, h: c.h };
    // yatay: üstte namaz | şaziye | hava, altta saat | tarih. Dikey: hepsi alt alta.
    let (pr, sz, we, cl, dt) = if c.w >= c.h {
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
    let mut secs = now.num_seconds_from_midnight();
    // deneme: PANO_DENE="kod,dakika" havayı ve saati sabitler (ör. "3,720" = kapalı, 12:00)
    let dene = std::env::var("PANO_DENE").ok().and_then(|v| { let (a, b) = v.split_once(',')?; Some((a.parse::<i64>().ok()?, b.parse::<u32>().ok()?)) });
    if let Some((_, m)) = dene { secs = m * 60 + secs % 60; }

    // --- gökyüzü: namaz, şaziye ve hava alanlarının ortak zemini ---
    // gündüzlük: güneş..akşam vakti arası 1, 40 dk'lık geçişle; vakit yoksa havanın is_day'i
    let code = dene.map_or(d.weather.as_ref().map_or(0, |w| w.code), |(k, _)| k);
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
    // gökteki yazılar gündüz koyulaşır; geçişte karışık ton bulanık kalıyordu, gök yeterince açılınca tek seferde döner
    let ink = |night: u32, day: u32| if dl > 0.6 { day } else { night };
    let mh = pr.h * 30 / 100;
    let mr = R { y: pr.y + pr.h - mh, h: mh, ..pr };
    city(c, mr, secs, dl);
    mosque(c, mr, dl);

    // --- şaziye alanı: Şaziye son 20 dk'da yazdıysa onun çizimi/yazısı, yoksa kayan kartlar ---
    let s = sz.inset(4);
    if !(z.yeni && (!z.text.is_empty() || !z.art.is_empty())) && kartlar(c, t, d, z, s, now, dl) {
    } else {
    // yazı kelime sınırından en fazla 3 satıra bölünür, matris kalan yüksekliğe sığar
    let lines = wrap(&z.text, s.w, 3, |ch| t.adv(ch));
    let th = if lines.is_empty() { 0 } else { 2 + 14 * lines.len() as i32 };
    matrix(c, if z.art.is_empty() { FACES[z.mood] } else { &z.art }, R { h: s.h - th, ..s });
    for (i, l) in lines.iter().enumerate() {
        t.center(c, l, R { y: s.y + s.h - th + 2 + 14 * i as i32, h: 14, ..s }, 1, ink(WHITE, 0x14204a), ink(PINK, 0x14204a));
    }
    }

    // --- namaz alanı ---
    let p = pr.inset(4);
    let head = R { h: 14, ..p };
    if let Some(ps) = &d.prayers {
        let (ni, left) = next_prayer(&ps.mins, secs);
        let x = t.draw(c, CITY, head.x, head.y, 1, ink(0xffb347, 0xa8321e), ink(PINK, 0x8a2a1e));
        t.draw(c, &format!("  {}: {}", UPPER[ni], hhmm(ps.mins[ni])), x, head.y, 1, ink(CYAN, 0x0a4a6e), ink(CYAN, 0x0a4a6e));

        let rh = ((p.h - 18) / 12).clamp(13, 16);
        let tw = NAMES.iter().map(|n| t.width(n, 1)).max().unwrap_or(0) + t.width("00:00", 1) + 16;
        let tbl = R { x: p.x, y: p.y + 18, w: tw.min(p.w), h: rh * 6 };
        let past = ps.mins.map(|m| m * 60 <= secs);
        // tablo: tek çerçeveli kart, silik ayraçlar, sıradaki vakit vurgulu
        let card = R { h: rh * 6 + 1, ..tbl };
        c.fill(card, 0x08081c);
        for i in 1..6 { c.rect(tbl.x, tbl.y + i * rh, tbl.w, 1, 0x1c1e40); }
        c.fill(R { y: tbl.y + ni as i32 * rh, h: rh + 1, ..tbl }, ink(0x3a1458, 0xf5a24c));
        c.frame(card, FRAME);
        c.rect(tbl.x, tbl.y + ni as i32 * rh, 2, rh + 1, ink(PINK, 0xc8461c));
        for i in 0..6 {
            let (nc, tc) = if i == ni { (ink(PINK, 0x3a1a10), ink(YELLOW, 0x3a1a10)) } else if past[i] { (DIM, DIM) } else { (WHITE, CYAN) };
            let ty = tbl.y + i as i32 * rh + (rh + 1 - CAP) / 2;
            t.draw(c, NAMES[i], tbl.x + 5, ty, 1, nc, nc);
            let tm = hhmm(ps.mins[i]);
            let tw = t.width(&tm, 1);
            t.draw(c, &tm, tbl.x + tbl.w - tw - 4, ty, 1, tc, tc);
        }

        // geri sayım
        let cr = R { x: tbl.x + tbl.w + 6, y: tbl.y, w: p.x + p.w - tbl.x - tbl.w - 6, h: tbl.h * 70 / 100 };
        let label = format!("{} KALAN", TO[ni]);
        let label = if t.width(&label, 1) > cr.w { TO[ni].to_string() } else { label };
        t.center(c, &label, R { h: 12, ..cr }, 1, ink(WHITE, 0x14204a), ink(0xc0c8ff, 0x2a3f80));
        let cd = dur(left);
        let k = t.fit("0:00:00", cr.w, cr.h - 16);
        let w = t.width(&cd, k);
        t.draw(c, &cd, cr.x + (cr.w - w) / 2, cr.y + 16, k, ink(0x1980a9, 0xc0503a), ink(0xf38b94, 0x8a2a1e));
        if ps.ramadan {
            let (lbl, l) = ramadan_left(&ps.mins, secs);
            t.center(c, &format!("{lbl} {}", dur(l)), R { y: cr.y + 18 + CAP * k, h: 12, ..cr }, 1, ink(YELLOW, 0x7a4a00), ink(YELLOW, 0x7a4a00));
        }
    } else {
        t.draw(c, &format!("{CITY}  VAKİTLER YÜKLENİYOR"), head.x, head.y, 1, ink(CYAN, 0x0a4a6e), ink(CYAN, 0x0a4a6e));
    }

    // --- hava alanı ---
    let q = we.inset(4);
    if let Some(w) = &d.weather {
        let s = (q.h * 52 / 100).min(q.w * 42 / 100);
        icon(c, R { x: q.x, y: q.y, w: s, h: s }, w.code, w.day, sky_col(q.y + s / 2));
        // ikonun sağı: şehir, altında sıcaklık
        let temp = format!("{}°C", w.temp.round() as i64);
        let tr = R { x: q.x + s, y: q.y, w: q.w - s, h: s };
        let k = t.fit(&temp, tr.w - 4, (tr.h - 16) * 16 / 12);
        let ty = tr.y + (tr.h - 16 - CAP * k) / 2;
        t.center(c, CITY, R { y: ty, h: CAP, ..tr }, 1, ink(CYAN, 0x0a4a6e), ink(0x3aa8ff, 0x14306e));
        t.center(c, &temp, R { y: ty + 16, h: CAP * k, ..tr }, k, ink(WHITE, 0x14204a), ink(0xb8c8ff, 0x2a3f80));

        let rest = R { y: q.y + s + 3, h: q.h - s - 3, ..q };
        t.draw(c, desc(w.code), rest.x, rest.y, 1, ink(0x9cff57, 0x1f5a10), ink(YELLOW, 0x5a4a00));
        let by = rest.y + 15;
        t.draw(c, &format!("Rüzgar {} km/s", w.wind.round() as i64), rest.x, by, 1, ink(0x9fb4ff, 0x23306e), ink(0x9fb4ff, 0x23306e));
        // altta 14 nokta saat etiketlerine
        let bars = R { y: by + 16, h: rest.y + rest.h - by - 16 - 14, ..rest };
        if !w.hourly.is_empty() && bars.h > 2 {
            let (lo, hi) = w.hourly.iter().fold((f64::MAX, f64::MIN), |(a, b), &v| (a.min(v), b.max(v)));
            let n = w.hourly.len() as i32;
            let bw = bars.w / n;
            // günün en düşük/en yüksek derecesi, hava satırının sağında (sığarsa)
            let mm = format!("{}°/{}°", lo.round() as i64, hi.round() as i64);
            let mx = rest.x + rest.w - t.width(&mm, 1);
            if mx > rest.x + t.width(desc(w.code), 1) + 8 {
                t.draw(c, &mm, mx, rest.y, 1, ink(0x9fb4ff, 0x23306e), ink(0x9fb4ff, 0x23306e));
            }
            for h in [0, 6, 12, 18] {
                if h < n {
                    let l = format!("{h:02}");
                    let lw = t.width(&l, 1);
                    t.draw(c, &l, bars.x + h * bw + (bw - 1 - lw) / 2, bars.y + bars.h + 2, 1, ink(0x7f8fd8, 0x4a5a8e), ink(0x7f8fd8, 0x4a5a8e));
                }
            }
            for (i, &v) in w.hourly.iter().enumerate() {
                let f = if hi > lo { ((v - lo) / (hi - lo)) as f32 } else { 0.5 };
                let bh = 2 + (f * (bars.h - 2) as f32) as i32;
                let col = if i as u32 == now.hour() { ink(PINK, 0xf0704a) } else { ink(mix(0x2ee87a, CYAN, f), mix(0x7cc8d4, 0x3aa8bc, f)) };
                c.rect(bars.x + i as i32 * bw, bars.y + bars.h - bh, (bw - 1).max(1), bh, col);
            }
        }
    } else {
        t.center(c, "HAVA YÜKLENİYOR", q, 1, ink(CYAN, 0x0a4a6e), ink(CYAN, 0x0a4a6e));
    }

    // --- saat: rakamlar sabit genişlikte, saniye değişince titremesin ---
    let time = format!("{:02}:{:02}:{:02}", now.hour(), now.minute(), now.second());
    let (dw, colw) = (t.adv('0'), t.adv(':'));
    let unit = 6 * dw + 2 * colw;
    let r = cl.inset(5);
    let k = ((r.w) / unit).min(r.h / CAP).max(1);
    let mut x = r.x + (r.w - unit * k) / 2;
    let y = r.y + (r.h - CAP * k) / 2;
    for ch in time.chars() {
        let cell = if ch == ':' { colw } else { dw } * k;
        let w = t.width(&ch.to_string(), k);
        t.draw(c, &ch.to_string(), x + (cell - w) / 2, y, k, 0xff7aa8, 0xff1e4e);
        x += cell;
    }

    // --- tarih ---
    let r = dt.inset(5);
    let wd = now.weekday().num_days_from_monday() as usize;
    let date = format!("{} {} {}", now.day(), MONTHS[now.month0() as usize], now.year());
    let line = format!("{date} {}", DAYS[wd]);
    let (top, bot) = r.split_v(55);
    let bot = R { x: dt.x + 3, w: dt.w - 7, ..bot }; // gün şeridi alanın tüm genişliğini kullanır
    if t.width(&line, 1) <= top.w {
        let k = t.fit(&line, top.w, top.h * 16 / 12);
        t.center(c, &line, top, k, 0xff6ad5, 0xa64dff);
    } else {
        // dar alanda gün adı alt satıra
        let (a, b) = top.split_v(50);
        t.center(c, &date, a, 1, 0xff6ad5, 0xa64dff);
        t.center(c, DAYS[wd], b, 1, 0xff6ad5, 0xa64dff);
    }
    let cw = bot.w / 7;
    // dar ekranda 3 harf sığmazsa 2 harf
    let names = if t.width("ÇAR", 1) <= cw - 3 { DAYS_SHORT.map(|d| d.to_string()) } else { DAYS_TINY.map(|d| d.to_string()) };
    let k = t.fit(&names[2], cw - 3, (bot.h - 4) * 16 / 12);
    let chh = (CAP * k + 6).min(bot.h - 4);
    for (i, name) in names.iter().enumerate() {
        // bitişik hücreler 1 noktalık çizgiyi paylaşır
        let cell = R { x: bot.x + (bot.w - 7 * cw) / 2 + i as i32 * cw, y: bot.y + (bot.h - chh) / 2, w: cw + 1, h: chh };
        if i == wd {
            c.fill(cell, 0xd04dff);
            t.center(c, name, cell, k, WHITE, WHITE);
        } else {
            c.frame(cell, 0x6a3aa0);
            t.center(c, name, cell, k, 0xc49bff, 0xc49bff);
        }
    }
}

/// softbuffer katmanını GPU'da en-yakın-komşu ile ekrana gerdirir: küçük tampon gönderilir, CPU ~0.
fn gpu_upscale(window: &Window) {
    use objc2::{msg_send, rc::Retained, runtime::AnyObject};
    use objc2_quartz_core::{CALayer, kCAFilterNearest, kCAGravityResize};
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(h) = window.window_handle() else { return };
    let RawWindowHandle::AppKit(h) = h.as_raw() else { return };
    unsafe {
        let view = h.ns_view.as_ptr() as *mut AnyObject;
        let root: Option<Retained<CALayer>> = msg_send![view, layer];
        let Some(root) = root else { return };
        let subs: *mut AnyObject = msg_send![&*root, sublayers];
        if subs.is_null() { return; }
        let layer: Option<Retained<CALayer>> = msg_send![subs, lastObject];
        if let Some(l) = layer {
            l.setContentsGravity(kCAGravityResize);
            l.setMagnificationFilter(kCAFilterNearest);
        }
    }
}

// ---------- pencere ----------

struct Win {
    window: Rc<Window>,
    surface: softbuffer::Surface<Rc<Window>, Rc<Window>>,
    _ctx: softbuffer::Context<Rc<Window>>,
}

struct App {
    data: Arc<Mutex<Data>>,
    text: Text,
    canvas: Canvas,
    win: Option<Win>,
    last: u32,
    saziye: Saziye,
    saziye_path: std::path::PathBuf,
    saziye_mtime: Option<std::time::SystemTime>,
}

// ---------- şehir sahnesi: ekranda kalıcı iz olmasın diye dakikada bir pano sağa kayar, şehir gelir ----------

const DONGU: i64 = 120_000; // sahne 2 dakikada bir gelir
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

impl App {
    fn redraw(&mut self) {
        let Some(win) = &mut self.win else { return };
        let size = win.window.inner_size();
        let (sw, sh) = (size.width as i32, size.height as i32);
        let dot = ((sw.min(sh) as f32 / DOTS_TALL).round() as i32).max(1);
        let (cw, ch) = (sw / dot, sh / dot);
        let (Some(nw), Some(nh)) = (NonZeroU32::new(cw as u32), NonZeroU32::new(ch as u32)) else { return };
        if (cw, ch) != (self.canvas.w, self.canvas.h) {
            self.canvas = Canvas { w: cw, h: ch, px: vec![0; (cw * ch) as usize], clip: None };
        }
        let now = Local::now();
        let d = self.data.lock().unwrap();
        draw(&mut self.canvas, &mut self.text, &d, &self.saziye, now);
        let yazi = d.prayers.as_ref().map_or(String::new(), |ps| {
            let (ni, left) = next_prayer(&ps.mins, now.num_seconds_from_midnight());
            format!("{} {}  {} KALDI     ", UPPER[ni], hhmm(ps.mins[ni]), dur(left))
        });
        drop(d);
        sahne(&mut self.canvas, &mut self.text, now.timestamp_millis() % DONGU - SAHNE, &yazi);
        win.surface.resize(nw, nh).unwrap();
        let mut buf = win.surface.buffer_mut().unwrap();
        buf.copy_from_slice(&self.canvas.px);
        buf.present().unwrap();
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
        gpu_upscale(&window);
        self.win = Some(Win { window, surface, _ctx: ctx });
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, ev: WindowEvent) {
        match ev {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed && event.logical_key == Key::Named(NamedKey::Escape) => el.exit(),
            WindowEvent::RedrawRequested => self.redraw(),
            WindowEvent::Resized(_) => if let Some(w) = &self.win { w.window.request_redraw() },
            _ => {}
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        let now = Local::now();
        let s = now.num_seconds_from_midnight();
        if s != self.last {
            self.last = s;
            // şaziye dosyası: saniyede bir stat, yalnızca mtime değişince yeniden oku
            let mt = std::fs::metadata(&self.saziye_path).and_then(|m| m.modified()).ok();
            if mt != self.saziye_mtime {
                self.saziye_mtime = mt;
                let (b, d) = (std::mem::take(&mut self.saziye.bilgi), std::mem::take(&mut self.saziye.duygu));
                self.saziye = std::fs::read_to_string(&self.saziye_path).map(|s| parse_saziye(&s)).unwrap_or_default();
                (self.saziye.bilgi, self.saziye.duygu) = (b, d);
            }
            self.saziye.yeni = mt.and_then(|m| m.elapsed().ok()).is_some_and(|e| e < Duration::from_secs(1200));
            // kart verileri (pano.txt'nin yanındaki veri/ klasöründen): dakikada bir
            if s % 60 == 0 || self.saziye.bilgi.is_null() {
                let dir = std::fs::canonicalize(&self.saziye_path).ok().and_then(|p| p.parent().map(|d| d.to_path_buf()));
                let oku = |f: &str| dir.as_ref().and_then(|d| std::fs::read_to_string(d.join(f)).ok()).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null);
                (self.saziye.bilgi, self.saziye.duygu) = (oku("pano_bilgi.json"), oku("duygu.json"));
            }
            if let Some(w) = &self.win { w.window.request_redraw(); }
        }
        // kartlar kayarken ~30 fps, yoksa bir sonraki saniye başına kadar uyu: CPU ~0
        // (tam saniyeye kadar uyumak kaymayı atlıyordu: kayma 7.4 sn'de başlar, uyku 7.0'dan 8.0'a gider)
        let f = now.timestamp_millis() % KART_MS;
        let bas = KART_MS - KAYMA_MS;
        let sp = now.timestamp_millis() % DONGU - SAHNE;
        let ms = if f >= bas || f < 1300 || (0..SAHNE_MS).contains(&sp) { // kayma, geliş zıplaması, şehir sahnesi
            if let Some(w) = &self.win { w.window.request_redraw(); }
            33
        } else {
            (1000 - now.timestamp_subsec_millis().min(999) as i64).min(bas - f) as u64
        };
        el.set_control_flow(ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(ms)));
    }
}

fn main() {
    let data = Arc::new(Mutex::new(Data::default()));
    spawn_fetcher(data.clone());
    let font = fontdue::Font::from_bytes(include_bytes!("../Pixellari.ttf") as &[u8], Default::default()).unwrap();
    let mut app = App {
        data,
        text: Text { font, cache: HashMap::new() },
        canvas: Canvas { w: 0, h: 0, px: vec![], clip: None },
        win: None,
        last: u32::MAX,
        saziye: Saziye::default(),
        saziye_path: std::path::Path::new(&std::env::var("HOME").unwrap_or_default()).join(".config/dashboard/saziye.txt"),
        saziye_mtime: None,
    };
    EventLoop::new().unwrap().run_app(&mut app).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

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
