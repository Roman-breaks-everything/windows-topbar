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

/// Свои значки, которых нет в Lucide: панель рисует их сама скруглёнными чертами толщиной как у Lucide
/// (2 из 24). Черта — (x начала, x конца, y) в сетке 24×24, как у значков Lucide.
/// Символ — из личной области Unicode, которого нет во встроенном шрифте.
const DRAWN: &[(&str, char, &[(f32, f32, f32)])] = &[
    // Туман: три черты вразнобой, чтобы не путать с меню-«бургером».
    ("fog-lines", '\u{F8F0}', &[(3.0, 15.0, 6.0), (9.0, 21.0, 12.0), (4.5, 16.5, 18.0)]),
];

/// Составные значки: символ шрифта значков в полный размер и второй, уменьшенный вдвое, внутри него.
/// (имя, свой символ из личной области Unicode, основной символ, вложенный,
/// где центр вложенного по высоте рисунка основного: 0 — верх, 1 — низ).
const COMPOSED: &[(&str, char, char, char, f32)] = &[
    // Файл подкачки: лист-файл (file) с планкой памяти (memory-stick) внутри.
    ("file-memory", '\u{F8F1}', '\u{E0C0}', '\u{E445}', 0.6),
];

/// Составной значок: (основной символ, вложенный, центр вложенного по высоте 0..1).
pub fn composed(c: u16) -> Option<(u16, u16, f32)> {
    COMPOSED.iter().find(|(_, ch, ..)| *ch as u32 == c as u32).map(|(_, _, b, s, y)| (*b as u16, *s as u16, *y))
}

/// Черты своего значка, если символ — свой значок.
pub fn drawn(c: u16) -> Option<&'static [(f32, f32, f32)]> {
    DRAWN.iter().find(|(_, ch, _)| *ch as u32 == c as u32).map(|(_, _, lines)| *lines)
}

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
    if let Some((_, c, _)) = DRAWN.iter().find(|(n, _, _)| *n == name) {
        return Some(*c);
    }
    if let Some((_, c, ..)) = COMPOSED.iter().find(|(n, ..)| *n == name) {
        return Some(*c);
    }
    names().get(name).copied()
}

/// Значение из конфига -> символ: имя Lucide или один символ как есть. "" — без значка.
pub fn resolve(value: &str) -> Result<String, String> {
    if value.is_empty() || value.chars().count() == 1 {
        return Ok(value.to_string());
    }
    lucide(value).map(String::from).ok_or_else(|| trf!("значка «{value}» нет в Lucide (имена — на lucide.dev/icons)", "there is no \"{value}\" icon in Lucide (names are on lucide.dev/icons)"))
}

/// Символ по имени, которое точно есть во встроенном списке.
pub fn glyph(name: &str) -> String {
    lucide(name).map(String::from).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drawn_icon_resolves_by_name() {
        let g = resolve("fog-lines").unwrap();
        let c = g.encode_utf16().next().unwrap();
        assert_eq!(g.chars().count(), 1);
        assert_eq!(drawn(c).map(|l| l.len()), Some(3));
        // В шрифте Lucide этого символа нет — иначе вместо черт нарисовался бы его глиф.
        assert!(!LUCIDE_NAMES.lines().any(|l| l.ends_with(&format!(" {:x}", c))));
        assert!(drawn('a' as u16).is_none());
    }

    #[test]
    fn composed_icon_resolves_by_name() {
        let g = resolve("file-memory").unwrap();
        let c = g.encode_utf16().next().unwrap();
        let (base, small, _) = composed(c).expect("составной значок");
        // Части — настоящие символы Lucide, а свой символ в шрифте не занят.
        assert_eq!(lucide("file").map(|ch| ch as u16), Some(base));
        assert_eq!(lucide("memory-stick").map(|ch| ch as u16), Some(small));
        assert!(!LUCIDE_NAMES.lines().any(|l| l.ends_with(&format!(" {:x}", c))));
        assert!(drawn(c).is_none() && composed('a' as u16).is_none());
    }
}
