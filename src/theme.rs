// Оформление штатной панели задач: толщина, цвет, прозрачность.
// Цвет и прозрачность Windows 10 не отдаёт напрямую — выводим из настроек темы в реестре.

use std::mem::{size_of, zeroed};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_BINARY, RRF_RT_REG_DWORD};
use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowRect};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub const PERSONALIZE: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
pub const ACCENT: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent";

fn reg_dword(subkey: &str, value: &str) -> Option<u32> {
    let (k, v) = (wide(subkey), wide(value));
    let (mut data, mut size) = (0u32, 4u32);
    let r = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, k.as_ptr(), v.as_ptr(), RRF_RT_REG_DWORD, null_mut(), &mut data as *mut _ as _, &mut size)
    };
    (r == 0).then_some(data)
}

fn reg_bytes(subkey: &str, value: &str, buf: &mut [u8]) -> bool {
    let (k, v) = (wide(subkey), wide(value));
    let mut size = buf.len() as u32;
    let r = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, k.as_ptr(), v.as_ptr(), RRF_RT_REG_BINARY, null_mut(), buf.as_mut_ptr() as _, &mut size)
    };
    r == 0
}

/// Акцентный цвет Windows для элементов на панели, COLORREF.
/// AccentPalette: [0] Light3, [1] Light2, [2] Light1, [3] Accent, [4] Dark1, [5] Dark2, [6] Dark3
/// (сверено с UISettings.GetColorValue на этой машине). Как в WinUI: на тёмной теме — Light2,
/// на светлой — Dark1. Палитра и тема читаются при каждом вызове — меняются вместе с Windows,
/// в том числе при автоподборе цвета по обоям.
pub fn accent_color() -> Option<u32> {
    let mut pal = [0u8; 32];
    if !reg_bytes(ACCENT, "AccentPalette", &mut pal) {
        return None;
    }
    let light = reg_dword(PERSONALIZE, "SystemUsesLightTheme") == Some(1);
    let i = if light { 4 } else { 1 } * 4;
    Some(pal[i] as u32 | (pal[i + 1] as u32) << 8 | (pal[i + 2] as u32) << 16)
}

/// Шрифт интерфейса Windows (как в сообщениях и на панели задач): имя и размер в пунктах.
pub fn system_font() -> (String, f32) {
    use windows_sys::Win32::UI::HiDpi::SystemParametersInfoForDpi;
    use windows_sys::Win32::UI::WindowsAndMessaging::{NONCLIENTMETRICSW, SPI_GETNONCLIENTMETRICS};
    unsafe {
        let mut ncm: NONCLIENTMETRICSW = zeroed();
        ncm.cbSize = size_of::<NONCLIENTMETRICSW>() as u32;
        if SystemParametersInfoForDpi(SPI_GETNONCLIENTMETRICS, ncm.cbSize, &mut ncm as *mut _ as _, 0, 96) == 0 {
            return ("Segoe UI".into(), 9.0);
        }
        let lf = &ncm.lfMessageFont;
        let len = lf.lfFaceName.iter().position(|&c| c == 0).unwrap_or(lf.lfFaceName.len());
        let face = String::from_utf16_lossy(&lf.lfFaceName[..len]);
        // lfHeight на 96 dpi в пикселях (отрицательный — высота символа) -> пункты.
        let pt = (lf.lfHeight.unsigned_abs() as f32) * 72.0 / 96.0;
        (if face.is_empty() { "Segoe UI".into() } else { face }, if pt > 0.0 { pt } else { 9.0 })
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Taskbar {
    /// Толщина панели задач, физические пиксели.
    pub thickness: i32,
    /// Цвет фона, COLORREF (0x00BBGGRR).
    pub color: u32,
    /// Светлая тема панели — тексту нужен тёмный цвет.
    pub light: bool,
    /// Включены эффекты прозрачности.
    pub transparent: bool,
    /// Акцент для элементов панели. Здесь, чтобы смена акцента без цвета на панели задач
    /// тоже считалась изменением и панель перечитывалась.
    pub accent: Option<u32>,
}

/// Следить за ключами темы и акцента: изменилось любое значение — PostMessage(hwnd, msg).
/// «Параметры» иногда дописывают реестр уже после последнего WM_SETTINGCHANGE, и по одним этим
/// уведомлениям панель оставалась со старым цветом до следующего случайного уведомления.
pub fn watch(hwnd: isize, msg: u32) {
    std::thread::spawn(move || unsafe {
        use windows_sys::Win32::System::Registry::{RegNotifyChangeKeyValue, RegOpenKeyExW, KEY_NOTIFY, REG_NOTIFY_CHANGE_LAST_SET};
        use windows_sys::Win32::System::Threading::{CreateEventW, WaitForMultipleObjects, INFINITE};
        use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;
        let mut keys = [null_mut(); 2];
        for (k, path) in keys.iter_mut().zip([PERSONALIZE, ACCENT]) {
            if RegOpenKeyExW(HKEY_CURRENT_USER, wide(path).as_ptr(), 0, KEY_NOTIFY, k) != 0 {
                return; // без слежения панель всё равно перечитает тему по WM_SETTINGCHANGE
            }
        }
        let events = [CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()), CreateEventW(std::ptr::null(), 0, 0, std::ptr::null())];
        if events.iter().any(|e| e.is_null()) {
            return;
        }
        // Подписка разовая: после срабатывания ставится заново только на тот ключ, что сработал.
        for i in 0..2 {
            if RegNotifyChangeKeyValue(keys[i], 0, REG_NOTIFY_CHANGE_LAST_SET, events[i], 1) != 0 {
                return;
            }
        }
        loop {
            let i = WaitForMultipleObjects(2, events.as_ptr(), 0, INFINITE) as usize; // WAIT_OBJECT_0 = 0
            if i >= 2 {
                return;
            }
            if PostMessageW(hwnd as _, msg, 0, 0) == 0 {
                return; // окно закрыто
            }
            if RegNotifyChangeKeyValue(keys[i], 0, REG_NOTIFY_CHANGE_LAST_SET, events[i], 1) != 0 {
                return;
            }
        }
    });
}

pub fn taskbar() -> Taskbar {
    let thickness = unsafe {
        let h = FindWindowW(wide("Shell_TrayWnd").as_ptr(), std::ptr::null());
        let mut r: RECT = zeroed();
        if !h.is_null() && GetWindowRect(h, &mut r) != 0 {
            (r.right - r.left).min(r.bottom - r.top)
        } else {
            40
        }
    };
    let light = reg_dword(PERSONALIZE, "SystemUsesLightTheme") == Some(1);
    let accent_on_taskbar = reg_dword(PERSONALIZE, "ColorPrevalence") == Some(1);
    let transparent = reg_dword(PERSONALIZE, "EnableTransparency") != Some(0);

    let color = if accent_on_taskbar {
        // AccentPalette: 8 цветов по 4 байта (R, G, B, A); панель задач берёт тёмный оттенок.
        // Номер оттенка — по наблюдениям сообщества, на этой машине не проверено.
        let mut pal = [0u8; 32];
        if reg_bytes(ACCENT, "AccentPalette", &mut pal) {
            let i = 5 * 4;
            pal[i] as u32 | (pal[i + 1] as u32) << 8 | (pal[i + 2] as u32) << 16
        } else {
            0x0010_1010
        }
    } else if light {
        0x00EE_EEEE
    } else {
        0x0010_1010
    };
    Taskbar { thickness, color, light, transparent, accent: accent_color() }
}
