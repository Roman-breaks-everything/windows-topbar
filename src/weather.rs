// Погода: Open-Meteo (без ключа), запрос через WinHTTP в отдельном потоке, чтобы панель не ждала сеть.
// Модуль на своём таймере только забирает последний ответ и при необходимости запускает новый запрос.

use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows_sys::Win32::Networking::WinHttp::*;

/// Повтор после неудачного запроса (нет сети и т. п.).
const RETRY: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, PartialEq)]
pub struct Data {
    pub temp: f64,
    /// Код погоды WMO.
    pub code: u32,
    pub day: bool,
}

#[derive(Default)]
struct State {
    data: Option<Data>,
    busy: bool,
    last_try: Option<Instant>,
    ok: bool,
    /// Координаты: из конфига сразу или найденные по городу.
    coords: Option<(f64, f64)>,
    /// Город задан, но геокодер его не нашёл.
    not_found: bool,
}

pub struct Weather {
    /// Город, если координат в конфиге нет: координаты ищутся в фоне перед первым запросом погоды.
    city: Option<String>,
    fahrenheit: bool,
    refresh: Duration,
    st: Arc<Mutex<State>>,
}

/// Последний ответ: модуль пересоздаётся при каждом сохранении конфига, а погода от этого не меняется.
static LAST: Mutex<Option<(f64, f64, bool, Data, Instant)>> = Mutex::new(None);
/// Найденные по городу координаты — чтобы не спрашивать геокодер при каждом сохранении конфига.
static CITY: Mutex<Option<(String, f64, f64)>> = Mutex::new(None);

/// Что модуль показывает сейчас.
pub enum Poll {
    Data(Data),
    /// Ответа ещё нет (сеть, первый запрос).
    Pending,
    /// Город из конфига геокодер не нашёл.
    CityNotFound,
    /// Ни города, ни координат в конфиге.
    NoPlace,
}

impl Weather {
    /// coords — из конфига; если их нет, координаты ищутся по city.
    pub fn new(coords: Option<(f64, f64)>, city: Option<String>, fahrenheit: bool, refresh_min: u32) -> Self {
        let coords = coords.or_else(|| {
            let c = city.as_deref()?;
            CITY.lock().unwrap().as_ref().filter(|(n, ..)| n == c).map(|(_, la, lo)| (*la, *lo))
        });
        let mut st = State { coords, ..State::default() };
        if let (Some((lat, lon)), Some((la, lo, f, d, t))) = (coords, *LAST.lock().unwrap()) {
            if la == lat && lo == lon && f == fahrenheit {
                st = State { data: Some(d), last_try: Some(t), ok: true, ..st };
            }
        }
        Weather { city, fahrenheit, refresh: Duration::from_secs(refresh_min.max(1) as u64 * 60), st: Arc::new(Mutex::new(st)) }
    }

    /// Координаты, если уже известны (для ссылки по клику).
    pub fn coords(&self) -> Option<(f64, f64)> {
        self.st.lock().unwrap().coords
    }

    /// Последние полученные данные; если пора — в фоне запросить свежие (и сначала координаты по городу).
    pub fn poll(&self) -> Poll {
        let mut s = self.st.lock().unwrap();
        if s.not_found {
            return Poll::CityNotFound;
        }
        if s.coords.is_none() && self.city.is_none() {
            return Poll::NoPlace;
        }
        let due = s.last_try.is_none_or(|t| t.elapsed() >= if s.ok { self.refresh } else { RETRY });
        if due && !s.busy {
            s.busy = true;
            s.last_try = Some(Instant::now());
            let (st, coords, city, f) = (self.st.clone(), s.coords, self.city.clone(), self.fahrenheit);
            std::thread::spawn(move || {
                let coords = match (coords, city) {
                    (Some(c), _) => Some(c),
                    (None, Some(city)) => match geocode(&city, if crate::i18n::ru() { "ru" } else { "en" }, 1) {
                        Some(list) => match list.first() {
                            Some(p) => {
                                *CITY.lock().unwrap() = Some((city.clone(), p.lat, p.lon));
                                st.lock().unwrap().coords = Some((p.lat, p.lon));
                                Some((p.lat, p.lon))
                            }
                            None => {
                                let mut s = st.lock().unwrap();
                                s.not_found = true;
                                s.busy = false;
                                return;
                            }
                        },
                        None => None, // нет сети — повтор через RETRY
                    },
                    (None, None) => None,
                };
                let r = coords.and_then(|(lat, lon)| {
                    let r = fetch(lat, lon, f);
                    if let Some(d) = r {
                        *LAST.lock().unwrap() = Some((lat, lon, f, d, Instant::now()));
                    }
                    r
                });
                let mut s = st.lock().unwrap();
                s.busy = false;
                s.ok = r.is_some();
                if r.is_some() {
                    s.data = r;
                }
            });
        }
        s.data.map_or(Poll::Pending, Poll::Data)
    }
}

/// Место из геокодера Open-Meteo.
#[derive(Clone, Debug)]
pub struct Place {
    pub name: String,
    /// Область или штат, может быть пустым.
    pub region: String,
    pub country: String,
    pub lat: f64,
    pub lon: f64,
}

impl Place {
    /// «Ереван, Армения»; область — только если она не повторяет название.
    pub fn label(&self) -> String {
        let mut parts = vec![self.name.as_str()];
        if !self.region.is_empty() && self.region != self.name {
            parts.push(&self.region);
        }
        if !self.country.is_empty() {
            parts.push(&self.country);
        }
        parts.join(", ")
    }
}

/// Поиск мест по началу названия: geocoding-api.open-meteo.com, без ключа. None — нет сети или ответа.
/// lang — язык названий в ответе ("ru", "en").
pub fn geocode(query: &str, lang: &str, count: u32) -> Option<Vec<Place>> {
    let q: String = query.trim().bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    let path = format!("/v1/search?name={q}&count={count}&language={lang}&format=json");
    let body = unsafe { http_get("geocoding-api.open-meteo.com", &path)? };
    parse_places(&body)
}

/// Разбор ответа геокодера. None — ответ не JSON; без поля results — пустой список (ничего не найдено).
fn parse_places(body: &str) -> Option<Vec<Place>> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    let list = v.get("results").and_then(|r| r.as_array()).cloned().unwrap_or_default();
    let s = |o: &serde_json::Value, k: &str| o.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    Some(
        list.iter()
            .filter_map(|o| {
                Some(Place {
                    name: s(o, "name"),
                    region: s(o, "admin1"),
                    country: s(o, "country"),
                    lat: o.get("latitude")?.as_f64()?,
                    lon: o.get("longitude")?.as_f64()?,
                })
            })
            .collect(),
    )
}

/// Сайты прогноза по клику: (ключ в конфиге, название по-русски, по-английски, ссылка для русского интерфейса,
/// для английского). {lat} и {lon} — координаты места. Все пять открывают прогноз именно для этих координат
/// (проверено 31.12.2026 на Ереване, Лондоне и Буэнос-Айресе); у Gismeteo и Yahoo Japan так нельзя.
pub const SITES: &[(&str, &str, &str, &str, &str)] = &[
    ("yandex", "Яндекс.Погода", "Yandex Weather", "https://yandex.ru/pogoda/?lat={lat}&lon={lon}", "https://yandex.com/weather/?lat={lat}&lon={lon}"),
    ("weather_com", "The Weather Channel (weather.com)", "The Weather Channel (weather.com)", "https://weather.com/ru-RU/weather/today/l/{lat},{lon}", "https://weather.com/weather/today/l/{lat},{lon}"),
    // AccuWeather сам выбирает язык по браузеру.
    ("accuweather", "AccuWeather", "AccuWeather", "https://www.accuweather.com/en/search-locations?query={lat},{lon}", "https://www.accuweather.com/en/search-locations?query={lat},{lon}"),
    ("windy", "Windy", "Windy", "https://www.windy.com/ru/{lat}/{lon}?{lat},{lon},10", "https://www.windy.com/{lat}/{lon}?{lat},{lon},10"),
    // Русскую версию yr.no не проверяли — открывается английская.
    ("yr", "Yr (yr.no)", "Yr (yr.no)", "https://www.yr.no/en/forecast/daily-table/{lat},{lon}", "https://www.yr.no/en/forecast/daily-table/{lat},{lon}"),
];

/// Ссылка сайта по ключу на языке интерфейса; неизвестный ключ — None.
pub fn site_url(key: &str) -> Option<&'static str> {
    SITES.iter().find(|s| s.0 == key).map(|s| if crate::i18n::ru() { s.3 } else { s.4 })
}

/// Название сайта i на языке интерфейса.
pub fn site_title(i: usize) -> &'static str {
    let s = &SITES[i];
    if crate::i18n::ru() { s.1 } else { s.2 }
}

/// Сайт по умолчанию: для русского интерфейса — Яндекс, иначе weather.com (самый посещаемый, Similarweb, 11.2026).
pub fn default_site() -> &'static str {
    if crate::i18n::ru() { "yandex" } else { "weather_com" }
}

/// Виды погоды и значки по умолчанию (имена Lucide). Меняются в weather.toml, раздел [icons].
pub const KINDS: &[(&str, &str)] = &[
    ("clear", "sun"),               // ясно
    ("clear_night", "moon"),        // ясно ночью
    ("partly", "cloud-sun"),        // переменная облачность
    ("partly_night", "cloud-moon"), // переменная облачность ночью
    ("overcast", "cloud"),          // пасмурно
    ("fog", "fog-lines"),           // туман (свой значок: три черты вразнобой, см. icons.rs)
    ("rain", "cloud-rain"),         // дождь, морось, ливень
    ("snow", "snowflake"),          // снег (cloud-snow на панели похож на дождь)
    ("thunder", "cloud-lightning"), // гроза
];

/// Вид погоды по коду WMO.
pub fn kind(d: &Data) -> &'static str {
    match d.code {
        0 if d.day => "clear",
        0 => "clear_night",
        1 | 2 if d.day => "partly",
        1 | 2 => "partly_night",
        45 | 48 => "fog",
        51..=67 | 80..=82 => "rain",
        71..=77 | 85 | 86 => "snow",
        95..=99 => "thunder",
        _ => "overcast",
    }
}

fn fetch(lat: f64, lon: f64, fahrenheit: bool) -> Option<Data> {
    let unit = if fahrenheit { "&temperature_unit=fahrenheit" } else { "" };
    let path = format!("/v1/forecast?latitude={lat}&longitude={lon}&current=temperature_2m,weather_code,is_day{unit}");
    let body = unsafe { http_get("api.open-meteo.com", &path)? };
    parse_current(&body)
}

/// Разбор ответа прогноза. None — нет блока current или в нём нет температуры или кода погоды.
fn parse_current(body: &str) -> Option<Data> {
    // Ответ: {..., "current_units":{...}, "current":{"time":"...","interval":900,"temperature_2m":6.1,"weather_code":3,"is_day":0}}
    let start = body.find("\"current\":")?;
    let obj = &body[start..];
    let obj = &obj[..obj.find('}')?];
    Some(Data {
        temp: num(obj, "temperature_2m")?,
        code: num(obj, "weather_code")? as u32,
        day: num(obj, "is_day").unwrap_or(1.0) != 0.0,
    })
}

fn num(obj: &str, key: &str) -> Option<f64> {
    let k = format!("\"{key}\":");
    let rest = &obj[obj.find(&k)? + k.len()..];
    let end = rest.find([',', '}']).unwrap_or(rest.len());
    rest[..end].trim().parse().ok()
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub unsafe fn http_get(host: &str, path: &str) -> Option<String> {
    unsafe {
        let session = WinHttpOpen(wide("topbar").as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null(), null(), 0);
        if session.is_null() {
            return None;
        }
        WinHttpSetTimeouts(session, 10_000, 10_000, 10_000, 10_000);
        let conn = WinHttpConnect(session, wide(host).as_ptr(), INTERNET_DEFAULT_HTTPS_PORT, 0);
        let req = if conn.is_null() {
            null_mut()
        } else {
            WinHttpOpenRequest(conn, wide("GET").as_ptr(), wide(path).as_ptr(), null(), null(), null(), WINHTTP_FLAG_SECURE)
        };
        let mut out = None;
        if !req.is_null() && WinHttpSendRequest(req, null(), 0, null(), 0, 0, 0) != 0 && WinHttpReceiveResponse(req, null_mut()) != 0 {
            let mut status = 0u32;
            let mut len = 4u32;
            WinHttpQueryHeaders(
                req,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                null(),
                &mut status as *mut u32 as _,
                &mut len,
                null_mut(),
            );
            if status == 200 {
                let mut body = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    let mut n = 0u32;
                    if WinHttpReadData(req, buf.as_mut_ptr() as _, buf.len() as u32, &mut n) == 0 {
                        body.clear();
                        break;
                    }
                    if n == 0 {
                        break;
                    }
                    body.extend_from_slice(&buf[..n as usize]);
                }
                if !body.is_empty() {
                    out = String::from_utf8(body).ok();
                }
            }
        }
        for h in [req, conn, session] {
            if !h.is_null() {
                WinHttpCloseHandle(h);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sites_have_coords_and_unique_keys() {
        let mut keys: Vec<&str> = SITES.iter().map(|s| s.0).collect();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), SITES.len(), "ключи сайтов повторяются");
        for s in SITES {
            for url in [s.3, s.4] {
                assert!(url.starts_with("https://") && url.contains("{lat}") && url.contains("{lon}"), "{}: {url}", s.0);
            }
        }
        assert!(site_url(default_site()).is_some());
        assert_eq!(SITES.len(), 5);
    }

    #[test]
    fn place_label_skips_repeated_region() {
        let p = Place { name: "Ереван".into(), region: "Ереван".into(), country: "Армения".into(), lat: 40.18, lon: 44.51 };
        assert_eq!(p.label(), "Ереван, Армения");
        let p = Place { region: "Котайк".into(), ..p };
        assert_eq!(p.label(), "Ереван, Котайк, Армения");
    }

    #[test]
    fn current_weather_parsed_and_bad_answers_ignored() {
        let ok = r#"{"latitude":51.5,"current_units":{"time":"iso8601","temperature_2m":"°C"},"current":{"time":"2026-12-31T12:00","interval":900,"temperature_2m":6.1,"weather_code":3,"is_day":0}}"#;
        let d = parse_current(ok).unwrap();
        assert_eq!((d.temp, d.code, d.day), (6.1, 3, false));
        let neg = r#"{"current":{"temperature_2m":-12.5,"weather_code":71,"is_day":1}}"#;
        assert_eq!(parse_current(neg).map(|d| (d.temp, d.code, d.day)), Some((-12.5, 71, true)));
        // is_day нет — считаем днём.
        assert!(parse_current(r#"{"current":{"temperature_2m":1,"weather_code":0}}"#).unwrap().day);
        for bad in ["", "{}", "[]", "null", "not json", "<html><body>502 Bad Gateway</body></html>", r#"{"current":{}}"#, r#"{"current":{"weather_code":3}}"#, r#"{"current":{"temperature_2m":null,"weather_code":3}}"#, r#"{"current":{"temperature_2m":5}}"#, r#"{"error":true,"reason":"Latitude must be in range"}"#] {
            assert!(parse_current(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn places_parsed_and_bad_answers_ignored() {
        let ok = r#"{"results":[{"name":"Ереван","latitude":40.18,"longitude":44.51,"country":"Армения","admin1":"Ереван"},{"name":"Yerevan Park","latitude":1.0,"longitude":2.0},{"name":"без координат"}],"generationtime_ms":0.5}"#;
        let list = parse_places(ok).unwrap();
        assert_eq!(list.len(), 2, "место без координат пропускается");
        assert_eq!(list[0].label(), "Ереван, Армения");
        assert_eq!(list[1].label(), "Yerevan Park", "без области и страны — без пустых запятых");
        // Ничего не найдено: геокодер отвечает без results.
        assert_eq!(parse_places(r#"{"generationtime_ms":0.3}"#).map(|l| l.len()), Some(0));
        assert_eq!(parse_places(r#"{"results":null}"#).map(|l| l.len()), Some(0));
        assert_eq!(parse_places("{}").map(|l| l.len()), Some(0));
        for bad in ["", "not json", "<html>502</html>"] {
            assert!(parse_places(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn every_weather_code_has_its_icon_and_night() {
        let k = |code, day| kind(&Data { temp: 0.0, code, day });
        assert_eq!((k(0, true), k(0, false)), ("clear", "clear_night"));
        for c in [1, 2] {
            assert_eq!((k(c, true), k(c, false)), ("partly", "partly_night"), "{c}");
        }
        assert_eq!(k(3, true), "overcast");
        for c in [45, 48] {
            assert_eq!(k(c, false), "fog");
        }
        for c in [51, 53, 55, 56, 57, 61, 63, 65, 66, 67, 80, 81, 82] {
            assert_eq!(k(c, true), "rain", "{c}");
        }
        for c in [71, 73, 75, 77, 85, 86] {
            assert_eq!(k(c, true), "snow", "{c}");
        }
        for c in [95, 96, 99] {
            assert_eq!(k(c, false), "thunder", "{c}");
        }
        assert_eq!(k(123, true), "overcast", "неизвестный код — пасмурно");
        // У каждого вида есть значок по умолчанию.
        for v in ["clear", "clear_night", "partly", "partly_night", "overcast", "fog", "rain", "snow", "thunder"] {
            assert!(KINDS.iter().any(|(n, _)| *n == v), "{v}");
        }
    }

    #[test]
    fn cached_answer_only_for_same_place_and_units() {
        let d = Data { temp: 20.0, code: 0, day: true };
        // Кэш общий на процесс, а соседние тесты пишут в него из фоновых запросов — ставим перед каждой проверкой.
        let has = |coords, f| {
            let mut last = LAST.lock().unwrap();
            *last = Some((10.0, 20.0, false, d, Instant::now()));
            drop(last);
            Weather::new(Some(coords), None, f, 15).st.lock().unwrap().data.is_some()
        };
        assert!(has((10.0, 20.0), false), "то же место — сразу последний ответ");
        assert!(!has((11.0, 20.0), false), "другое место — чужой ответ не показывать");
        assert!(!has((10.0, 20.0), true), "°F — ответ в °C не показывать");
        // refresh = 0 — не чаще раза в минуту.
        assert_eq!(Weather::new(None, None, false, 0).refresh, Duration::from_secs(60));
    }
}
