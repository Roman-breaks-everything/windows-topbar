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
}

pub struct Weather {
    lat: f64,
    lon: f64,
    refresh: Duration,
    st: Arc<Mutex<State>>,
}

/// Последний ответ: модуль пересоздаётся при каждом сохранении конфига, а погода от этого не меняется.
static LAST: Mutex<Option<(f64, f64, Data, Instant)>> = Mutex::new(None);

impl Weather {
    pub fn new(lat: f64, lon: f64, refresh_min: u32) -> Self {
        let mut st = State::default();
        if let Some((la, lo, d, t)) = *LAST.lock().unwrap() {
            if la == lat && lo == lon {
                st = State { data: Some(d), busy: false, last_try: Some(t), ok: true };
            }
        }
        Weather { lat, lon, refresh: Duration::from_secs(refresh_min.max(1) as u64 * 60), st: Arc::new(Mutex::new(st)) }
    }

    /// Последние полученные данные; если пора — в фоне запросить свежие.
    pub fn poll(&self) -> Option<Data> {
        let mut s = self.st.lock().unwrap();
        let due = s.last_try.is_none_or(|t| t.elapsed() >= if s.ok { self.refresh } else { RETRY });
        if due && !s.busy {
            s.busy = true;
            s.last_try = Some(Instant::now());
            let (st, lat, lon) = (self.st.clone(), self.lat, self.lon);
            std::thread::spawn(move || {
                let r = fetch(lat, lon);
                if let Some(d) = r {
                    *LAST.lock().unwrap() = Some((lat, lon, d, Instant::now()));
                }
                let mut s = st.lock().unwrap();
                s.busy = false;
                s.ok = r.is_some();
                if r.is_some() {
                    s.data = r;
                }
            });
        }
        s.data
    }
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

fn fetch(lat: f64, lon: f64) -> Option<Data> {
    let path = format!("/v1/forecast?latitude={lat}&longitude={lon}&current=temperature_2m,weather_code,is_day");
    let body = unsafe { http_get("api.open-meteo.com", &path)? };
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

unsafe fn http_get(host: &str, path: &str) -> Option<String> {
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
