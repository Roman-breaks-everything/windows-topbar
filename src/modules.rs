// Модули панели: тип берётся из поля type в modules\<имя>.toml.

use std::mem::zeroed;

use windows_sys::Win32::Foundation::SYSTEMTIME;
use windows_sys::Win32::Globalization::GetDateFormatEx;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;

use crate::config::{parse_color, ModuleCfg};
use crate::sensors::{self, Cpu, Power, Temp};

enum Source {
    Clock,
    Cpu(Cpu),
    Temp(Temp),
    Ram,
    PageFile,
    Power,
    Desktops,
    Battery,
    Gpu(u32),
    Weather(crate::weather::Weather),
    Privacy,
    Mega(crate::mega::Mega),
    Bluetooth,
}

/// Цвет значка в Content::Glyphs: «как текст модуля» (color модуля или цвет текста панели).
pub const FG: u32 = u32::MAX;

/// privacy: одно устройство — ключ реестра, подпись, значок, цвет.
#[derive(Clone)]
pub struct PrivacyCap {
    pub key: &'static str,
    pub label: &'static str,
    pub glyph: String,
    pub color: u32,
}

/// Значок перед текстом модуля. symbol = false — шрифт значков (icon_font, по умолчанию Lucide),
/// true — Segoe UI Symbol.
#[derive(PartialEq, Clone)]
pub struct Icon {
    pub symbol: bool,
    pub glyph: String,
}

impl Icon {
    /// Шрифт — по коду символа: личная область Unicode (E000–F8FF) — шрифт значков,
    /// остальное (☀ ☁ 🌧 …) рисует Segoe UI Symbol.
    pub fn new(glyph: &str) -> Self {
        Icon { symbol: !is_pua(glyph), glyph: glyph.to_string() }
    }
}

pub fn is_pua(glyph: &str) -> bool {
    glyph.chars().next().is_some_and(|c| ('\u{E000}'..='\u{F8FF}').contains(&c))
}

/// icon = имя значка Lucide, один символ или "" — без значка.
fn parse_icon(name: &str, v: &str) -> Result<Option<Icon>, String> {
    let g = crate::icons::resolve(v).map_err(|e| format!("{name}: {e}"))?;
    Ok((!g.is_empty()).then(|| Icon::new(&g)))
}

/// Что модуль показывает сейчас.
#[derive(PartialEq, Clone)]
pub enum Content {
    Text(String),
    /// accent — акцентный цвет Windows, если color = "accent". occupied — бит i: на столе i есть окна.
    Dots { count: usize, current: usize, accent: Option<u32>, occupied: u64 },
    /// Значок батареи (Lucide) и текст рядом.
    /// low — заряд кончается, значок красный. time — расчётное время работы от батареи.
    Battery { glyph: String, low: bool, time: Option<String>, text: String },
    /// Несколько значков, у каждого свой цвет (COLORREF, FG — как текст). Пусто — модуль скрыт.
    Glyphs(Vec<(String, u32)>),
}

/// Размеры точек рабочих столов, логические пиксели.
#[derive(Clone, Copy, PartialEq)]
pub enum DotKind {
    /// Неактивные — кольца линией значков, текущий — залитая капсула.
    Outline,
    /// Всё контуром, текущий — контур акцентным цветом.
    Ring,
    /// Всё залито.
    Filled,
}

pub struct DotsStyle {
    pub kind: DotKind,
    pub dot: i32,
    pub active_width: i32,
    pub gap: i32,
    pub inactive_color: u32,
}

pub struct Module {
    /// Имя = файл modules\<имя>.toml.
    pub name: String,
    src: Source,
    format: String,
    format_charging: String,
    format_discharging: String,
    format_ac: String,
    /// gpu: текст, пока карта спит.
    format_sleep: String,
    pub interval: u32,
    pub color: Option<u32>,
    /// color = "accent": брать акцентный цвет Windows при каждом обновлении.
    accent: bool,
    time_format: String,
    pub dots: DotsStyle,
    pub content: Content,
    pub on_click: Option<String>,
    pub icon: Option<Icon>,
    /// weather: значок по погоде, пока icon не задан в конфиге.
    auto_icon: bool,
    /// weather: вид погоды -> значок.
    weather_icons: std::collections::BTreeMap<String, String>,
    /// privacy: устройства и сколько последних приложений показывать в меню.
    pub privacy_caps: Vec<PrivacyCap>,
    pub recent: usize,
    /// mega: значок «идёт синхронизация» (без передач — один, с передачами — это icon перед процентом),
    /// значок ошибки и его цвет.
    mega_sync: String,
    mega_error: String,
    mega_error_color: u32,
    /// mega: значок перед процентом, когда только скачивается / только отправляется
    /// (идёт и то и другое — mega_sync).
    mega_download: String,
    mega_upload: String,
}

const KINDS: &str = "clock, cpu, temp, ram, pagefile, power, battery, desktops, gpu, weather, privacy, mega, bluetooth";

/// Значок батареи (имя Lucide) и «заряд кончается»: от сети — батарея с молнией внутри, иначе 4 уровня заряда.
fn battery_icon(p: u32, ac: bool, charging: bool) -> (&'static str, bool) {
    let icon = if ac || charging {
        "battery-charging"
    } else if p > 66 {
        "battery-full"
    } else if p > 33 {
        "battery-medium"
    } else if p > 10 {
        "battery-low"
    } else {
        "battery"
    };
    (icon, !ac && p <= 20)
}

impl Module {
    pub fn new(name: &str, cfg: ModuleCfg) -> Result<Self, String> {
        let kind = cfg.kind.clone().unwrap_or_else(|| name.to_string());
        let (src, def_format, def_interval) = match kind.as_str() {
            "clock" => (Source::Clock, "%H:%M", 1000),
            "cpu" => (Source::Cpu(Cpu::default()), "CPU {usage}%", 1000),
            "temp" => (Source::Temp(Temp::new()), "{temp}°C", 2000),
            "ram" => (Source::Ram, "RAM {percent}%", 2000),
            "pagefile" => (Source::PageFile, "{percent}\u{202F}%", 2000),
            "power" => (Source::Power, "", 2000),
            "desktops" => (Source::Desktops, "", 200),
            "battery" => (Source::Battery, "{percent}%", 2000),
            "gpu" => {
                let vendor = match cfg.adapter.as_deref().unwrap_or("").to_lowercase().as_str() {
                    "nvidia" => crate::gpu::VENDOR_NVIDIA,
                    "amd" => crate::gpu::VENDOR_AMD,
                    "intel" => crate::gpu::VENDOR_INTEL,
                    other => return Err(trf!("{name}: adapter «{other}» — нужен nvidia, amd или intel", "{name}: adapter \"{other}\": use nvidia, amd or intel")),
                };
                (Source::Gpu(vendor), "GPU {load}%", 2000)
            }
            "weather" => {
                let coords = cfg.latitude.zip(cfg.longitude);
                let city = cfg.city.clone().filter(|c| !c.trim().is_empty());
                let fahrenheit = match cfg.units.as_deref().unwrap_or("celsius") {
                    "celsius" => false,
                    "fahrenheit" => true,
                    other => return Err(trf!("{name}: units «{other}» — есть celsius, fahrenheit", "{name}: units \"{other}\": available celsius, fahrenheit")),
                };
                if let Some(s) = cfg.site.as_deref() {
                    if crate::weather::site_url(s).is_none() {
                        let keys: Vec<&str> = crate::weather::SITES.iter().map(|s| s.0).collect();
                        return Err(trf!("{name}: site «{s}» — есть {}", "{name}: site \"{s}\": available {}", keys.join(", ")));
                    }
                }
                (Source::Weather(crate::weather::Weather::new(coords, city, fahrenheit, cfg.refresh.unwrap_or(15))), "{temp}°C", 5000)
            }
            "privacy" => (Source::Privacy, "", 10000),
            "mega" => (Source::Mega(crate::mega::Mega::new()), "{percent}\u{202F}%", 3000),
            "bluetooth" => (Source::Bluetooth, "", 5000),
            other => return Err(trf!("{name}: неизвестный type «{other}», есть: {KINDS}", "{name}: unknown type \"{other}\", available: {KINDS}")),
        };
        // privacy: значки и цвета по умолчанию, поверх — [icons] и [colors] из конфига.
        let mut privacy_caps = Vec::new();
        if kind == "privacy" {
            let names: Vec<&str> = crate::privacy::CAPS.iter().map(|c| c.1).collect();
            for k in cfg.icons.iter().flatten().map(|(k, _)| k).chain(cfg.colors.iter().flatten().map(|(k, _)| k)) {
                if !names.contains(&k.as_str()) {
                    return Err(trf!("{name}: неизвестное устройство «{k}», есть: {}", "{name}: unknown device \"{k}\", available: {}", names.join(", ")));
                }
            }
            for (key, cfg_name, glyph, col) in crate::privacy::CAPS {
                let label = crate::privacy::label(key);
                let glyph = cfg.icons.as_ref().and_then(|m| m.get(*cfg_name)).map_or(*glyph, |s| s.as_str());
                let glyph = crate::icons::resolve(glyph).map_err(|e| format!("{name}: {e}"))?;
                let color = match cfg.colors.as_ref().and_then(|m| m.get(*cfg_name)) {
                    Some(c) => parse_color(c).map_err(|e| format!("{name}: {e}"))?,
                    None => *col,
                };
                privacy_caps.push(PrivacyCap { key, label, glyph, color });
            }
        }
        let color = |c: &Option<String>| -> Result<Option<u32>, String> {
            c.as_deref().map(parse_color).transpose().map_err(|e| format!("{name}: {e}"))
        };
        // mega: [icons] sync / download / upload / error и [colors] error.
        let (mut mega_sync, mut mega_error, mut mega_error_color) = ("refresh-cw".to_string(), "cloud-alert".to_string(), 0x003A_45FFu32); // #FF453A
        let (mut mega_download, mut mega_upload) = ("cloud-download".to_string(), "cloud-upload".to_string());
        if kind == "mega" {
            for (k, v) in cfg.icons.iter().flatten() {
                match k.as_str() {
                    "sync" => mega_sync = v.clone(),
                    "download" => mega_download = v.clone(),
                    "upload" => mega_upload = v.clone(),
                    "error" => mega_error = v.clone(),
                    other => return Err(trf!("{name}: в [icons] нет «{other}», есть: sync, download, upload, error", "{name}: no \"{other}\" in [icons], available: sync, download, upload, error")),
                }
            }
            for (k, v) in cfg.colors.iter().flatten() {
                match k.as_str() {
                    "error" => mega_error_color = parse_color(v).map_err(|e| format!("{name}: {e}"))?,
                    other => return Err(trf!("{name}: в [colors] нет «{other}», есть: error", "{name}: no \"{other}\" in [colors], available: error")),
                }
            }
            mega_sync = crate::icons::resolve(&mega_sync).map_err(|e| format!("{name}: {e}"))?;
            mega_error = crate::icons::resolve(&mega_error).map_err(|e| format!("{name}: {e}"))?;
            mega_download = crate::icons::resolve(&mega_download).map_err(|e| format!("{name}: {e}"))?;
            mega_upload = crate::icons::resolve(&mega_upload).map_err(|e| format!("{name}: {e}"))?;
        }
        let default_icon = match kind.as_str() {
            "cpu" => "cpu",
            "temp" => "thermometer",
            "ram" => "memory-stick",
            "pagefile" => "file-memory",
            "power" => "zap",
            "gpu" => "gpu",
            "mega" => mega_sync.as_str(),
            "bluetooth" => "bluetooth",
            _ => "",
        };
        let auto_icon = kind == "weather" && cfg.icon.is_none();
        let mut weather_icons: std::collections::BTreeMap<String, String> =
            crate::weather::KINDS.iter().map(|(k, g)| (k.to_string(), g.to_string())).collect();
        for (k, g) in cfg.icons.clone().filter(|_| kind == "weather").unwrap_or_default() {
            if !weather_icons.contains_key(&k) {
                let names: Vec<&str> = crate::weather::KINDS.iter().map(|(k, _)| *k).collect();
                return Err(trf!("{name}: в [icons] нет вида «{k}», есть: {}", "{name}: no weather kind \"{k}\" in [icons], available: {}", names.join(", ")));
            }
            weather_icons.insert(k, g);
        }
        // Имена Lucide -> символы.
        for g in weather_icons.values_mut() {
            *g = crate::icons::resolve(g).map_err(|e| format!("{name}: {e}"))?;
        }
        let icon = parse_icon(name, cfg.icon.as_deref().unwrap_or(default_icon))?;
        // Клик по умолчанию: погода — Яндекс.Погода по координатам (город сайт находит сам),
        // mega — окно консоли с синками и передачами. on_click = "" — клик выключен.
        // В on_click подставляются {lat} и {lon} из конфига модуля.
        let default_click = match kind.as_str() {
            "weather" => crate::weather::site_url(cfg.site.as_deref().unwrap_or(crate::weather::default_site())),
            "mega" => Some("wsl.exe --cd ~ -e sh .local/bin/topbar-mega-info.sh"),
            "bluetooth" => Some("ms-settings:bluetooth"),
            _ => None,
        };
        let on_click = match cfg.on_click.clone() {
            Some(s) if s.trim().is_empty() => None,
            Some(s) => Some(s),
            None => default_click.map(str::to_string),
        }
        .map(|s| match (cfg.latitude, cfg.longitude) {
            (Some(lat), Some(lon)) => s.replace("{lat}", &lat.to_string()).replace("{lon}", &lon.to_string()),
            _ => s,
        });
        // Погода в °F: шаблоны из коробки пишут «°C» — подменяется; {unit} — «°C» или «°F».
        let unit = if kind == "weather" && cfg.units.as_deref() == Some("fahrenheit") { "°F" } else { "°C" };
        let accent = cfg.color.as_deref() == Some("accent");
        let main_color = if accent { None } else { color(&cfg.color)? };
        let mut m = Module {
            name: name.to_string(),
            src,
            format: cfg.format.unwrap_or_else(|| def_format.into()).replace("°C", unit).replace("{unit}", unit),
            format_charging: cfg.format_charging.unwrap_or_else(|| "CHG {watts} W".into()),
            format_discharging: cfg.format_discharging.unwrap_or_else(|| "PWR {watts} W".into()),
            format_ac: cfg.format_ac.unwrap_or_else(|| "AC".into()),
            format_sleep: cfg.format_sleep.unwrap_or_default(),
            interval: cfg.interval.unwrap_or(def_interval).max(100),
            color: main_color,
            accent,
            time_format: cfg.time_format.unwrap_or_else(|| "{h}:{mm}".into()),
            dots: DotsStyle {
                kind: match cfg.style.as_deref().unwrap_or("outline") {
                    "outline" => DotKind::Outline,
                    "ring" => DotKind::Ring,
                    "filled" => DotKind::Filled,
                    other => return Err(trf!("{name}: style «{other}» — есть outline, ring, filled", "{name}: style \"{other}\": available outline, ring, filled")),
                },
                dot: cfg.dot.unwrap_or(10).max(1),
                active_width: cfg.active_width.unwrap_or(24).max(1),
                gap: cfg.gap.unwrap_or(8).max(0),
                inactive_color: color(&cfg.inactive_color)?.unwrap_or(0x00A8_A4A0), // #A0A4A8
            },
            content: Content::Text(String::new()),
            on_click,
            icon,
            auto_icon,
            weather_icons,
            privacy_caps,
            recent: cfg.recent.unwrap_or(5).clamp(1, 20) as usize,
            mega_sync,
            mega_error,
            mega_error_color,
            mega_download,
            mega_upload,
        };
        m.update();
        Ok(m)
    }

    /// Модуль реагирует на клик: своя команда или встроенное переключение столов.
    pub fn clickable(&self) -> bool {
        self.on_click.is_some() || matches!(self.src, Source::Desktops | Source::Battery | Source::Clock | Source::Privacy)
    }

    pub fn is_privacy(&self) -> bool {
        matches!(self.src, Source::Privacy)
    }

    pub fn is_clock(&self) -> bool {
        matches!(self.src, Source::Clock)
    }

    pub fn is_desktops(&self) -> bool {
        matches!(self.src, Source::Desktops)
    }

    pub fn is_weather(&self) -> bool {
        matches!(self.src, Source::Weather(_))
    }

    pub fn is_battery(&self) -> bool {
        matches!(self.src, Source::Battery)
    }

    /// Обновить значение. true — если изменилось и надо перерисовать.
    pub fn update(&mut self) -> bool {
        const NA: &str = "–";
        let new = match &mut self.src {
            Source::Clock => Content::Text(clock(&self.format)),
            Source::Cpu(c) => match c.sample() {
                Some(v) => Content::Text(self.format.replace("{usage}", &v.to_string())),
                None if self.content == Content::Text(String::new()) => Content::Text(self.format.replace("{usage}", NA)),
                None => return false, // первый замер ещё без дельты — оставить прошлое значение
            },
            Source::Temp(t) => {
                let v = t.sample().map_or(NA.to_string(), |v| format!("{v:.0}"));
                Content::Text(self.format.replace("{temp}", &v))
            }
            Source::Ram => {
                let v = sensors::ram_percent().map_or(NA.to_string(), |v| v.to_string());
                Content::Text(self.format.replace("{percent}", &v))
            }
            // Файл подкачки: {percent} — занято, %; {used} и {total} — ГБ. Подкачка выключена — модуль скрыт.
            Source::PageFile => Content::Text(match sensors::pagefile() {
                Some(p) if p.total == 0 => String::new(),
                Some(p) => {
                    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
                    self.format
                        .replace("{percent}", &(p.used * 100 / p.total).to_string())
                        .replace("{used}", &decimal(p.used as f64 / GB))
                        .replace("{total}", &decimal(p.total as f64 / GB))
                }
                None => self.format.replace("{percent}", NA).replace("{used}", NA).replace("{total}", NA),
            }),
            Source::Power => Content::Text(match sensors::power() {
                Power::Discharging(w) => self.format_discharging.replace("{watts}", &decimal(w)),
                Power::Charging(w) => self.format_charging.replace("{watts}", &decimal(w)),
                Power::Ac => self.format_ac.clone(),
                Power::Unknown => self.format_discharging.replace("{watts}", NA),
            }),
            Source::Desktops => {
                let (count, current) = sensors::desktops();
                let accent = if self.accent { crate::theme::accent_color() } else { None };
                let occupied = crate::vdesk::occupied(&sensors::desktop_ids());
                Content::Dots { count, current, accent, occupied }
            }
            Source::Gpu(vendor) => {
                let g = crate::gpu::sample(*vendor, self.format.contains("{temp}"));
                Content::Text(if !g.present {
                    String::new() // такой карты нет — модуль не занимает места
                } else if g.asleep {
                    self.format_sleep.clone() // пусто — модуль скрыт, пока карта спит
                } else {
                    let load = g.load.map_or(NA.to_string(), |v| v.to_string());
                    let temp = g.temp.map_or(NA.to_string(), |v| format!("{v:.0}"));
                    self.format.replace("{load}", &load).replace("{temp}", &temp)
                })
            }
            Source::Privacy => Content::Glyphs(
                self.privacy_caps
                    .iter()
                    .filter(|c| crate::privacy::usages(c.key).iter().any(|u| u.active()))
                    .map(|c| (c.glyph.clone(), c.color))
                    .collect(),
            ),
            // Ошибка или пауза — красное облако; идёт передача — значок и процент;
            // синк сверяется без передач — только значок; всё синхронизировано — модуль скрыт.
            // Значок перед процентом — направление: только скачивание, только отправка или оба сразу.
            Source::Mega(m) => match m.poll() {
                Some(s) if s.bad > 0 => Content::Glyphs(vec![(self.mega_error.clone(), self.mega_error_color)]),
                Some(s) if s.transfers > 0 => {
                    let glyph = match (s.downloads > 0, s.uploads > 0) {
                        (true, false) => &self.mega_download,
                        (false, true) => &self.mega_upload,
                        _ => &self.mega_sync,
                    };
                    let icon = Some(Icon::new(glyph));
                    if icon != self.icon {
                        self.icon = icon;
                        self.content = Content::Text(String::new()); // значок сменился — перерисовать
                    }
                    Content::Text(self.format.replace("{percent}", &s.percent.to_string()))
                }
                Some(s) if s.pending > 0 => Content::Glyphs(vec![(self.mega_sync.clone(), FG)]),
                _ => Content::Text(String::new()),
            },
            // Что-то подключено по Bluetooth — значок; ничего — модуль скрыт.
            Source::Bluetooth => match (&self.icon, crate::bt::connected().is_empty()) {
                (Some(ic), false) => Content::Glyphs(vec![(ic.glyph.clone(), FG)]),
                _ => Content::Text(String::new()),
            },
            Source::Weather(w) => 'w: {
                // Координаты нашлись по городу — подставить их в ссылку по клику.
                if self.on_click.as_deref().is_some_and(|c| c.contains("{lat}")) {
                    if let Some((lat, lon)) = w.coords() {
                        self.on_click = self.on_click.take().map(|c| c.replace("{lat}", &lat.to_string()).replace("{lon}", &lon.to_string()));
                    }
                }
                let d = match w.poll() {
                    crate::weather::Poll::Data(d) => Some(d),
                    crate::weather::Poll::Pending => None,
                    crate::weather::Poll::CityNotFound => break 'w Content::Text(trf!("{}: город не найден", "{}: city not found", self.name)),
                    // Места в шаблоне нет: оно у каждого своё. Модуль на месте, правый клик по нему — настройки.
                    crate::weather::Poll::NoPlace => {
                        break 'w Content::Text(tr!("Погода: укажите город — правый клик", "Weather: set the city, right-click").to_string())
                    }
                };
                if self.auto_icon {
                    let icon = d
                        .map(|d| self.weather_icons[crate::weather::kind(&d)].clone())
                        .filter(|g| !g.is_empty())
                        .map(|glyph| Icon::new(&glyph));
                    if icon != self.icon {
                        self.icon = icon;
                        self.content = Content::Text(String::new()); // значок сменился — перерисовать
                    }
                }
                let t = d.map_or(NA.to_string(), |d| {
                    let t = d.temp.round();
                    format!("{:.0}", if t == 0.0 { 0.0 } else { t }) // без «-0»
                });
                Content::Text(self.format.replace("{temp}", &t))
            }
            Source::Battery => {
                let b = sensors::battery_info();
                let v = b.percent.map_or(NA.to_string(), |p| p.to_string());
                // Время показываем только от батареи; пока Windows его считает (сразу после отключения), его нет.
                let time = (!b.ac).then_some(b.seconds_left).flatten().map(|s| {
                    let (h, m) = (s / 3600, s % 3600 / 60);
                    self.time_format.replace("{h}", &h.to_string()).replace("{mm}", &format!("{m:02}")).replace("{m}", &m.to_string())
                });
                let (icon, low) = battery_icon(b.percent.unwrap_or(0).min(100) as u32, b.ac, b.charging);
                Content::Battery {
                    glyph: crate::icons::glyph(icon),
                    low,
                    time,
                    text: self.format.replace("{percent}", &v),
                }
            }
        };
        if new == self.content {
            return false;
        }
        self.content = new;
        true
    }
}

fn clock(fmt: &str) -> String {
    let mut t: SYSTEMTIME = unsafe { zeroed() };
    unsafe { GetLocalTime(&mut t) };
    fmt.replace("%H", &format!("{:02}", t.wHour))
        .replace("%M", &format!("{:02}", t.wMinute))
        .replace("%S", &format!("{:02}", t.wSecond))
        .replace("%d", &format!("{:02}", t.wDay))
        .replace("%m", &format!("{:02}", t.wMonth))
        .replace("%Y", &t.wYear.to_string())
        .replace("%a", &weekday_short(&t))
}

/// Короткое название дня недели на языке системы (ru-RU: «Пн»).
fn weekday_short(t: &SYSTEMTIME) -> String {
    let fmt: Vec<u16> = "ddd\0".encode_utf16().collect();
    let mut buf = [0u16; 32];
    let n = unsafe {
        GetDateFormatEx(crate::i18n::date_locale().map_or(std::ptr::null(), |l| l.as_ptr()), 0, t, fmt.as_ptr(), buf.as_mut_ptr(), buf.len() as i32, std::ptr::null())
    };
    if n <= 1 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize - 1])
}

/// Число с одним знаком после запятой и десятичным разделителем из настроек Windows («7,9» в русской).
fn decimal(v: f64) -> String {
    use windows_sys::Win32::Globalization::{GetLocaleInfoEx, LOCALE_SDECIMAL};
    let mut buf = [0u16; 8];
    let n = unsafe { GetLocaleInfoEx(std::ptr::null(), LOCALE_SDECIMAL, buf.as_mut_ptr(), buf.len() as i32) };
    let sep = if n > 1 { String::from_utf16_lossy(&buf[..n as usize - 1]) } else { ".".into() };
    format!("{v:.1}").replace('.', &sep)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(toml_text: &str) -> ModuleCfg {
        toml::from_str(toml_text).expect("файл модуля в тесте")
    }

    #[test]
    fn battery_icon_on_both_sides_of_each_band() {
        // 4 уровня: 0–10, 11–33, 34–66, 67–100; красный — 20 и ниже.
        for (p, icon) in [(0, "battery"), (10, "battery"), (11, "battery-low"), (33, "battery-low"), (34, "battery-medium"), (66, "battery-medium"), (67, "battery-full"), (100, "battery-full")] {
            assert_eq!(battery_icon(p, false, false).0, icon, "{p}%");
        }
        assert!(battery_icon(20, false, false).1, "20% — красный");
        assert!(!battery_icon(21, false, false).1, "21% — обычный");
        assert!(battery_icon(0, false, false).1);
        // От сети — молния и никогда не красный, даже на низком заряде.
        assert_eq!(battery_icon(5, true, false), ("battery-charging", false));
        assert_eq!(battery_icon(100, true, false), ("battery-charging", false));
        // Заряжается (бывает и без флага ac) — молния.
        assert_eq!(battery_icon(50, false, true).0, "battery-charging");
    }

    fn no_place() -> Content {
        Content::Text(tr!("Погода: укажите город — правый клик", "Weather: set the city, right-click").to_string())
    }

    #[test]
    fn weather_with_one_coordinate_asks_for_place() {
        for text in ["type = \"weather\"\nlatitude = 40.18", "type = \"weather\"\nlongitude = 44.51", "type = \"weather\"", "type = \"weather\"\ncity = \"  \""] {
            let m = Module::new("weather", cfg(text)).expect(text);
            assert!(m.content == no_place(), "{text}");
            assert!(m.is_weather());
        }
    }

    #[test]
    fn weather_rejects_unknown_units_and_site() {
        assert!(Module::new("weather", cfg("type = \"weather\"\nunits = \"kelvin\"")).is_err());
        assert!(Module::new("weather", cfg("type = \"weather\"\nsite = \"gismeteo\"")).is_err());
        assert!(Module::new("weather", cfg("type = \"weather\"\nsite = \"windy\"\nunits = \"fahrenheit\"")).is_ok());
    }

    #[test]
    fn weather_click_site_and_own_command() {
        let m = Module::new("w", cfg("type = \"weather\"\nlatitude = 51.5\nlongitude = -0.12\nsite = \"windy\"")).unwrap();
        let url = m.on_click.as_deref().unwrap();
        assert!(url.contains("windy.com") && url.contains("51.5") && url.contains("-0.12") && !url.contains("{lat}"), "{url}");
        // on_click главнее site.
        let m = Module::new("w", cfg("type = \"weather\"\nlatitude = 51.5\nlongitude = -0.12\nsite = \"windy\"\non_click = \"https://example.com\"")).unwrap();
        assert_eq!(m.on_click.as_deref(), Some("https://example.com"));
        // on_click = "" — клик выключен.
        let m = Module::new("w", cfg("type = \"weather\"\nlatitude = 51.5\nlongitude = -0.12\non_click = \"\"")).unwrap();
        assert_eq!(m.on_click, None);
    }

    #[test]
    fn weather_fahrenheit_replaces_unit_in_format() {
        let m = Module::new("w", cfg("type = \"weather\"\nlatitude = 51.5\nlongitude = -0.12\nunits = \"fahrenheit\"")).unwrap();
        assert_eq!(m.format, "{temp}°F");
        let m = Module::new("w", cfg("type = \"weather\"\nlatitude = 51.5\nlongitude = -0.12\nformat = \"{temp}{unit}\"")).unwrap();
        assert_eq!(m.format, "{temp}°C");
    }

    #[test]
    fn two_modules_of_one_type_keep_own_settings() {
        let a = Module::new("igpu", cfg("type = \"gpu\"\nadapter = \"amd\"\nformat = \"iGPU {load}%\"")).unwrap();
        let b = Module::new("dgpu", cfg("type = \"gpu\"\nadapter = \"nvidia\"\nformat = \"dGPU {load}%\"\nformat_sleep = \"zz\"")).unwrap();
        assert_eq!((a.name.as_str(), a.format.as_str(), a.format_sleep.as_str()), ("igpu", "iGPU {load}%", ""));
        assert_eq!((b.name.as_str(), b.format.as_str(), b.format_sleep.as_str()), ("dgpu", "dGPU {load}%", "zz"));
        assert!(matches!(a.src, Source::Gpu(v) if v == crate::gpu::VENDOR_AMD));
        assert!(matches!(b.src, Source::Gpu(v) if v == crate::gpu::VENDOR_NVIDIA));
    }

    #[test]
    fn numbers_on_the_edges_are_clamped() {
        let m = Module::new("p", cfg("type = \"privacy\"\nrecent = 0")).unwrap();
        assert_eq!(m.recent, 1);
        let m = Module::new("p", cfg("type = \"privacy\"\nrecent = 50")).unwrap();
        assert_eq!(m.recent, 20);
        let m = Module::new("c", cfg("type = \"clock\"\ninterval = 0")).unwrap();
        assert_eq!(m.interval, 100, "интервал 0 не должен будить панель без остановки");
        let m = Module::new("d", cfg("type = \"desktops\"\ndot = 0\nactive_width = 0\ngap = 0")).unwrap();
        assert_eq!((m.dots.dot, m.dots.active_width, m.dots.gap), (1, 1, 0));
        // Отрицательное и строка вместо числа — ошибка разбора файла, а не паника.
        assert!(toml::from_str::<ModuleCfg>("interval = -1").is_err());
        assert!(toml::from_str::<ModuleCfg>("interval = \"abc\"").is_err());
        assert!(toml::from_str::<ModuleCfg>("interval = 99999999999").is_err());
    }
}
