// Конфиги: %APPDATA%\topbar\config.toml и %APPDATA%\topbar\modules\<имя>.toml.
// Отсутствующие файлы создаются из встроенных значений по умолчанию.

use std::fs;
use std::path::PathBuf;

use serde::Deserialize;

const DEFAULTS: &[(&str, &str)] = &[
    ("config.toml", include_str!("../defaults/config.toml")),
    ("modules/clock.toml", include_str!("../defaults/modules/clock.toml")),
    ("modules/cpu.toml", include_str!("../defaults/modules/cpu.toml")),
    ("modules/temp.toml", include_str!("../defaults/modules/temp.toml")),
    ("modules/ram.toml", include_str!("../defaults/modules/ram.toml")),
    ("modules/pagefile.toml", include_str!("../defaults/modules/pagefile.toml")),
    ("modules/power.toml", include_str!("../defaults/modules/power.toml")),
    ("modules/desktops.toml", include_str!("../defaults/modules/desktops.toml")),
    ("modules/battery.toml", include_str!("../defaults/modules/battery.toml")),
    ("modules/igpu.toml", include_str!("../defaults/modules/igpu.toml")),
    ("modules/dgpu.toml", include_str!("../defaults/modules/dgpu.toml")),
    ("modules/weather.toml", include_str!("../defaults/modules/weather.toml")),
    ("modules/privacy.toml", include_str!("../defaults/modules/privacy.toml")),
    ("modules/mega.toml", include_str!("../defaults/modules/mega.toml")),
    ("modules/bluetooth.toml", include_str!("../defaults/modules/bluetooth.toml")),
];

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Zones {
    pub left: Vec<String>,
    pub center: Vec<String>,
    pub right: Vec<String>,
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Bar {
    /// Не задано — половина высоты панели задач.
    pub height: Option<i32>,
    /// Не задано — как у панели задач.
    pub background: Option<String>,
    pub foreground: Option<String>,
    /// 0.0–1.0. Не задано — как у панели задач.
    pub opacity: Option<f32>,
    /// Размытие под панелью. Не задано — как у панели задач.
    pub blur: Option<bool>,
    /// Вид размытия: "acrylic" (как панель задач, по умолчанию) или "blur" (обычное, без шума).
    pub backdrop: Option<String>,
    /// Не задано — шрифт интерфейса Windows.
    pub font: Option<String>,
    pub font_size: Option<f32>,
    /// Размер значков, логические пиксели. Microsoft советует для значков 16, 20, 24.
    pub icon_size: Option<f32>,
    /// Шрифт значков. Не задано — встроенный Lucide.
    pub icon_font: Option<String>,
    pub padding: i32,
    pub spacing: i32,
    pub zones: Zones,
    pub hot_corners: HotCorners,
    pub monitors: Monitors,
}

/// Что панель делает на остальных мониторах (основной — всегда с модулями).
#[derive(Deserialize, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct Monitors {
    /// "off" — только основной; "duplicate" — та же панель на каждом; "extend" — одна панель на все экраны
    /// (левая зона у левого края крайнего левого, правая — у правого края крайнего правого, центр — на основном);
    /// "empty" — пустая панель, только держит место сверху.
    pub other: String,
}

impl Default for Monitors {
    fn default() -> Self {
        Monitors { other: "off".into() }
    }
}

/// Режимы для остальных мониторов: значение в конфиге и подпись в меню.
pub const MONITOR_MODES: [(&str, &str); 4] = [
    ("off", "Только на основном"),
    ("duplicate", "Продублировать"),
    ("extend", "Растянуть на все экраны"),
    ("empty", "Пустая панель (держит место)"),
];

/// Горячие углы: курсор упёрся в угол экрана над панелью и простоял delay мс — действие.
/// Действие: "task_view" (представление задач, Win+Tab), "" — выключено, иначе команда как в on_click.
#[derive(Deserialize, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct HotCorners {
    /// false — все углы выключены, действия в top_left / top_right сохраняются.
    pub enabled: bool,
    pub top_left: String,
    pub top_right: String,
    pub delay: u32,
}

impl Default for HotCorners {
    fn default() -> Self {
        HotCorners { enabled: true, top_left: "task_view".into(), top_right: String::new(), delay: 200 }
    }
}

/// Записать в config.toml `key = value` внутри секции [section]: заменить строку с этим ключом
/// или добавить её сразу после заголовка секции. value — готовый литерал TOML (true, 200, "x").
pub fn set_key(section: &str, key: &str, value: &str) -> Result<(), String> {
    let p = dir().join("config.toml");
    let text = fs::read_to_string(&p).map_err(|e| format!("config.toml: {e}"))?;
    let new = with_key(&text, section, key, value)?;
    fs::write(&p, new).map_err(|e| format!("config.toml: {e}"))
}

fn with_key(text: &str, section: &str, key: &str, value: &str) -> Result<String, String> {
    let header = format!("[{section}]");
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut out = Vec::new();
    let (mut inside, mut header_at, mut done) = (false, None, false);
    for line in text.split_inclusive('\n') {
        let t = line.trim_start();
        if t.starts_with('[') {
            inside = t.starts_with(&header);
            if inside {
                header_at = Some(out.len());
            }
        }
        let k = t.split(|c: char| c == '=' || c.is_whitespace()).next().unwrap_or("");
        if inside && !done && k == key && t.contains('=') {
            // Сохранить отступ и хвостовой комментарий.
            let indent = &line[..line.len() - t.len()];
            let comment = t.find('#').map(|i| format!("  {}", t[i..].trim_end())).unwrap_or_default();
            out.push(format!("{indent}{key} = {value}{comment}{eol}"));
            done = true;
        } else {
            out.push(line.to_string());
        }
    }
    if !done {
        match header_at {
            Some(i) => out.insert(i + 1, format!("{key} = {value}{eol}")),
            // Секции нет (конфиг старше этой настройки) — дописать её в конец.
            None => {
                if out.last().is_some_and(|l| !l.ends_with('\n')) {
                    out.push(eol.to_string());
                }
                out.push(format!("{eol}{header}{eol}{key} = {value}{eol}"));
            }
        }
    }
    Ok(out.concat())
}

impl Default for Bar {
    fn default() -> Self {
        Bar {
            height: None,
            background: None,
            foreground: None,
            opacity: None,
            blur: None,
            backdrop: None,
            font: None,
            font_size: None,
            icon_size: None,
            icon_font: None,
            padding: 12,
            spacing: 16,
            zones: Zones::default(),
            hot_corners: HotCorners::default(),
            monitors: Monitors::default(),
        }
    }
}

#[derive(Deserialize, Default, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct ModuleCfg {
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub format: Option<String>,
    pub format_charging: Option<String>,
    pub format_discharging: Option<String>,
    pub format_ac: Option<String>,
    pub interval: Option<u32>,
    pub color: Option<String>,
    /// Команда, программа или ссылка по левому клику.
    pub on_click: Option<String>,
    // battery: формат времени работы, {h} часы, {m} минуты, {mm} минуты двумя цифрами
    pub time_format: Option<String>,
    // gpu: какая карта (nvidia, amd, intel) и текст, пока она спит
    pub adapter: Option<String>,
    pub format_sleep: Option<String>,
    // desktops
    pub dot: Option<i32>,
    pub active_width: Option<i32>,
    pub gap: Option<i32>,
    pub inactive_color: Option<String>,
    /// desktops: outline (кольца + залитая капсула), ring (всё контуром), filled (всё залито)
    pub style: Option<String>,
    /// Значок перед текстом: имя встроенного, символ Segoe MDL2 Assets или "" — без значка.
    pub icon: Option<String>,
    // weather: координаты и как часто обновлять, минуты
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub refresh: Option<u32>,
    /// weather: значки по видам погоды, [icons] clear = "☀" и т. д.
    pub icons: Option<std::collections::BTreeMap<String, String>>,
    /// privacy: цвета значков устройств, [colors] microphone = "#FF9500" и т. д.
    pub colors: Option<std::collections::BTreeMap<String, String>>,
    /// privacy: сколько последних приложений показывать в меню для каждого устройства.
    pub recent: Option<u32>,
}

pub fn dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("topbar")
}

/// Создать недостающие файлы конфигурации из значений по умолчанию.
pub fn ensure_defaults() {
    let d = dir();
    let _ = fs::create_dir_all(d.join("modules"));
    for (rel, text) in DEFAULTS {
        let p = d.join(rel);
        if !p.exists() {
            let _ = fs::write(&p, text);
        }
    }
}

pub fn load_bar() -> Result<Bar, String> {
    let p = dir().join("config.toml");
    let text = fs::read_to_string(&p).map_err(|e| format!("config.toml: {e}"))?;
    toml::from_str(&text).map_err(|e| format!("config.toml: {}", first_line(&e.to_string())))
}

/// Убрать модуль из зоны: переписать в config.toml одну строку `left|center|right = [...]` секции [zones].
/// Остальной файл (комментарии, порядок) не трогается. Многострочный массив не поддерживается — ошибка.
pub fn remove_from_zone(zone: &str, name: &str) -> Result<(), String> {
    rewrite(|t| zone_without(t, zone, name))
}

/// Включить модуль: дописать его в конец зоны (если его там ещё нет).
pub fn add_to_zone(zone: &str, name: &str) -> Result<(), String> {
    rewrite(|t| {
        edit_zone(t, zone, |v| {
            if !v.iter().any(|s| s == name) {
                v.push(name.to_string());
            }
        })
    })
}

/// Записать все три зоны разом (окно расстановки). Модуль, которого нет ни в одной, — отключён.
pub fn set_zones(left: &[String], center: &[String], right: &[String]) -> Result<(), String> {
    rewrite(|t| {
        let t = edit_zone(t, "left", |v| *v = left.to_vec())?;
        let t = edit_zone(&t, "center", |v| *v = center.to_vec())?;
        edit_zone(&t, "right", |v| *v = right.to_vec())
    })
}

/// Модули, у которых есть файл modules\<имя>.toml, но которых нет ни в одной зоне, — по алфавиту.
pub fn disabled_modules(bar: &Bar) -> Vec<String> {
    let used: Vec<&String> = bar.zones.left.iter().chain(&bar.zones.center).chain(&bar.zones.right).collect();
    let mut v: Vec<String> = fs::read_dir(dir().join("modules"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if !p.extension().is_some_and(|x| x == "toml") {
                return None;
            }
            Some(p.file_stem()?.to_string_lossy().into_owned())
        })
        .filter(|n| !used.contains(&n))
        .collect();
    v.sort();
    v
}

fn rewrite(f: impl FnOnce(&str) -> Result<String, String>) -> Result<(), String> {
    let p = dir().join("config.toml");
    let text = fs::read_to_string(&p).map_err(|e| format!("config.toml: {e}"))?;
    let new = f(&text)?;
    fs::write(&p, new).map_err(|e| format!("config.toml: {e}"))
}

fn zone_without(text: &str, zone: &str, name: &str) -> Result<String, String> {
    edit_zone(text, zone, |v| v.retain(|s| s != name))
}

/// Переписать в [zones] одну строку `zone = [...]`: f меняет список имён.
fn edit_zone(text: &str, zone: &str, f: impl FnOnce(&mut Vec<String>)) -> Result<String, String> {
    let mut f = Some(f);
    let mut in_zones = false;
    let mut done = false;
    let mut out = Vec::new();
    for line in text.split_inclusive('\n') {
        let t = line.trim_start();
        if t.starts_with('[') {
            in_zones = t.starts_with("[zones]");
        }
        let key = t.split(|c: char| c == '=' || c.is_whitespace()).next().unwrap_or("");
        if in_zones && !done && key == zone && t.contains('=') {
            let (Some(a), Some(b)) = (line.find('['), line.rfind(']')) else {
                return Err(format!("config.toml: строка {zone} не в одну строку — поправь вручную"));
            };
            let mut items: Vec<String> = line[a + 1..b]
                .split(',')
                .map(|s| s.trim().trim_matches('"').to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if let Some(f) = f.take() {
                f(&mut items);
            }
            let list = items.iter().map(|s| format!("\"{s}\"")).collect::<Vec<_>>().join(", ");
            out.push(format!("{}{}{}", &line[..a + 1], list, &line[b..]));
            done = true;
        } else {
            out.push(line.to_string());
        }
    }
    if !done {
        return Err(format!("config.toml: в [zones] нет строки {zone}"));
    }
    Ok(out.concat())
}

#[cfg(test)]
mod tests {
    use super::zone_without;

    const CFG: &str = "# right = [\"x\"] в комментарии\r\npadding = 12\r\n\r\n[zones]\r\nleft = [\"desktops\", \"weather\"]\r\ncenter = [\"clock\"]\r\nright = [\"mega\", \"bluetooth\", \"cpu\"]  # хвост\r\n\r\n[hot_corners]\r\ntop_left = \"task_view\"\r\n";

    #[test]
    fn removes_only_target_in_zone() {
        let r = zone_without(CFG, "right", "bluetooth").unwrap();
        assert!(r.contains("right = [\"mega\", \"cpu\"]  # хвост\r\n"), "{r}");
        assert!(r.contains("# right = [\"x\"] в комментарии"));
        assert!(r.contains("left = [\"desktops\", \"weather\"]"));
        assert_eq!(r.len(), CFG.len() - "\"bluetooth\", ".len());
        // Таблица и parse по-прежнему корректны.
        let bar: super::Bar = toml::from_str(&r).unwrap();
        assert_eq!(bar.zones.right, vec!["mega", "cpu"]);
        assert_eq!(bar.hot_corners.top_left, "task_view");
    }

    #[test]
    fn last_item_leaves_empty_list() {
        let r = zone_without(CFG, "center", "clock").unwrap();
        let bar: super::Bar = toml::from_str(&r).unwrap();
        assert!(bar.zones.center.is_empty());
    }

    #[test]
    fn set_key_inserts_then_replaces() {
        let on = super::with_key(CFG, "hot_corners", "enabled", "false").unwrap();
        let bar: super::Bar = toml::from_str(&on).unwrap();
        assert!(!bar.hot_corners.enabled);
        assert_eq!(bar.hot_corners.top_left, "task_view");
        let back = super::with_key(&on, "hot_corners", "enabled", "true").unwrap();
        let bar: super::Bar = toml::from_str(&back).unwrap();
        assert!(bar.hot_corners.enabled);
        assert_eq!(back.matches("enabled").count(), 1, "{back}");
    }

    #[test]
    fn set_key_adds_missing_section() {
        let r = super::with_key(CFG, "monitors", "other", "\"extend\"").unwrap();
        let bar: super::Bar = toml::from_str(&r).unwrap();
        assert_eq!(bar.monitors.other, "extend");
        assert_eq!(bar.hot_corners.top_left, "task_view");
        assert!(r.starts_with(CFG), "{r}");
        let again = super::with_key(&r, "monitors", "other", "\"off\"").unwrap();
        assert_eq!(again.matches("[monitors]").count(), 1, "{again}");
        let bar: super::Bar = toml::from_str(&again).unwrap();
        assert_eq!(bar.monitors.other, "off");
        // Без секции в конфиге — значение по умолчанию.
        let bar: super::Bar = toml::from_str(CFG).unwrap();
        assert_eq!(bar.monitors.other, "off");
    }

    #[test]
    fn add_appends_once() {
        let r = super::edit_zone(CFG, "left", |v| v.push("bluetooth".into())).unwrap();
        let bar: super::Bar = toml::from_str(&r).unwrap();
        assert_eq!(bar.zones.left, vec!["desktops", "weather", "bluetooth"]);
        let empty = zone_without(CFG, "center", "clock").unwrap();
        let r = super::edit_zone(&empty, "center", |v| v.push("clock".into())).unwrap();
        assert!(r.contains("center = [\"clock\"]\r\n"), "{r}");
    }

    #[test]
    fn missing_zone_line_is_error() {
        assert!(zone_without("[zones]\nleft = []\n", "right", "x").is_err());
    }
}

pub fn load_module(name: &str) -> Result<ModuleCfg, String> {
    let p = dir().join("modules").join(format!("{name}.toml"));
    let text = fs::read_to_string(&p).map_err(|_| format!("modules\\{name}.toml не найден"))?;
    toml::from_str(&text).map_err(|e| format!("modules\\{name}.toml: {}", first_line(&e.to_string())))
}

/// Отпечаток всех .toml в папке конфига: имя, размер, время изменения.
/// Меняется — значит, конфиг сохранили и пора перечитать.
pub fn fingerprint() -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let d = dir();
    for sub in [d.clone(), d.join("modules")] {
        let Ok(rd) = fs::read_dir(&sub) else { continue };
        let mut entries: Vec<_> = rd
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "toml"))
            .filter_map(|e| Some((e.path(), e.metadata().ok()?)))
            .map(|(p, m)| (p, m.len(), m.modified().ok()))
            .collect();
        entries.sort();
        entries.hash(&mut h);
    }
    h.finish()
}

fn first_line(s: &str) -> String {
    // toml печатает ошибку с фрагментом файла; на панель идёт суть.
    let mut lines = s.lines().filter(|l| !l.trim().is_empty());
    let head = lines.next().unwrap_or("").trim().to_string();
    let detail = s.lines().rev().find(|l| !l.trim().is_empty() && !l.contains('|')).map(|l| l.trim().to_string());
    match detail {
        Some(d) if d != head => format!("{head} {d}"),
        _ => head,
    }
}

/// "#RRGGBB" -> COLORREF (0x00BBGGRR).
pub fn parse_color(s: &str) -> Result<u32, String> {
    let h = s.strip_prefix('#').unwrap_or(s);
    if h.len() != 6 {
        return Err(format!("цвет «{s}»: нужен вид #RRGGBB"));
    }
    let v = u32::from_str_radix(h, 16).map_err(|_| format!("цвет «{s}»: нужен вид #RRGGBB"))?;
    let (r, g, b) = (v >> 16 & 0xFF, v >> 8 & 0xFF, v & 0xFF);
    Ok(r | g << 8 | b << 16)
}
