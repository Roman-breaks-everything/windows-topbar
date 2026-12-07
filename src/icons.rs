// Значки: шрифт Lucide (lucide.dev, лицензия ISC — assets/LUCIDE-LICENSE.txt) встроен в exe
// и регистрируется только для этого процесса, в систему ничего не ставится.
// В конфигах значок задаётся именем Lucide («cloud-rain») или одним символом любого шрифта.

use std::collections::HashMap;
use std::sync::OnceLock;

const LUCIDE_TTF: &[u8] = include_bytes!("../assets/lucide.ttf");
const LUCIDE_NAMES: &str = include_str!("../assets/lucide-names.txt");

/// Имя семейства встроенного шрифта (icon_font по умолчанию).
pub const LUCIDE_FAMILY: &str = "lucide";

/// Старые короткие имена из прежних версий конфигов.
const ALIASES: &[(&str, &str)] = &[("temp", "thermometer"), ("ram", "memory-stick"), ("bolt", "zap")];

/// Сделать встроенный шрифт доступным GDI в этом процессе.
pub fn register_font() {
    use windows_sys::Win32::Graphics::Gdi::AddFontMemResourceEx;
    let mut n = 0u32;
    unsafe { AddFontMemResourceEx(LUCIDE_TTF.as_ptr() as _, LUCIDE_TTF.len() as u32, std::ptr::null(), &mut n) };
}

fn names() -> &'static HashMap<&'static str, char> {
    static MAP: OnceLock<HashMap<&'static str, char>> = OnceLock::new();
    MAP.get_or_init(|| {
        LUCIDE_NAMES
            .lines()
            .filter_map(|l| {
                let (n, c) = l.split_once(' ')?;
                Some((n, char::from_u32(u32::from_str_radix(c, 16).ok()?)?))
            })
            .collect()
    })
}

/// Символ значка Lucide по имени.
pub fn lucide(name: &str) -> Option<char> {
    let name = ALIASES.iter().find(|(a, _)| *a == name).map_or(name, |(_, n)| n);
    names().get(name).copied()
}

/// Значение из конфига -> символ: имя Lucide или один символ как есть. "" — без значка.
pub fn resolve(value: &str) -> Result<String, String> {
    if value.is_empty() || value.chars().count() == 1 {
        return Ok(value.to_string());
    }
    lucide(value).map(String::from).ok_or_else(|| format!("значка «{value}» нет в Lucide (имена — на lucide.dev/icons)"))
}

/// Символ по имени, которое точно есть во встроенном списке.
pub fn glyph(name: &str) -> String {
    lucide(name).map(String::from).unwrap_or_default()
}
