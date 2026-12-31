// Язык надписей: русский, если интерфейс Windows русский, иначе английский.
// Для проверки без смены языка Windows: переменная окружения TOPBAR_LANG=ru или TOPBAR_LANG=en.
// Строки в коде — парами через tr!("русский", "english") и trf!("…{x}…", "…{x}…") в main.rs.

use std::sync::OnceLock;

/// LANG_RUSSIAN — основной язык в младших 10 битах LANGID.
const LANG_RUSSIAN: u16 = 0x19;

fn detect() -> bool {
    match std::env::var("TOPBAR_LANG").ok().as_deref().map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("ru") => return true,
        Some("en") => return false,
        _ => {}
    }
    let lang = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
    lang & 0x3FF == LANG_RUSSIAN
}

/// Русские надписи?
pub fn ru() -> bool {
    static RU: OnceLock<bool> = OnceLock::new();
    *RU.get_or_init(detect)
}

/// Язык названий дней и месяцев в часах. Обычно — региональные настройки Windows (None);
/// если язык задан через TOPBAR_LANG, дата пишется на нём же, чтобы проверка была цельной.
pub fn date_locale() -> Option<&'static [u16]> {
    static LOC: OnceLock<Option<Vec<u16>>> = OnceLock::new();
    LOC.get_or_init(|| {
        std::env::var("TOPBAR_LANG").ok()?;
        let name = if ru() { "ru-RU" } else { "en-US" };
        Some(name.encode_utf16().chain(std::iter::once(0)).collect())
    })
    .as_deref()
}

#[cfg(test)]
mod tests {
    #[test]
    fn macros_pick_one_language() {
        let x = 3;
        let s = trf!("ещё {x}", "{x} more");
        assert!(s == "ещё 3" || s == "3 more");
        let t = tr!("Выход", "Exit");
        assert_eq!(super::ru(), t == "Выход");
    }
}
