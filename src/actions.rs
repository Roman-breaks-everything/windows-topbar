// Действия по клику: запуск команды и переключение рабочих столов.

use std::mem::size_of;
use std::ptr::null;

use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, VIRTUAL_KEY,
    VK_CONTROL, VK_LEFT, VK_LWIN, VK_MENU, VK_RIGHT, VK_TAB,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Разбить «программа аргументы» на две части. Программа может быть в кавычках.
fn split_command(cmd: &str) -> (String, String) {
    let cmd = cmd.trim();
    if let Some(rest) = cmd.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            return (rest[..end].to_string(), rest[end + 1..].trim().to_string());
        }
    }
    match cmd.split_once(char::is_whitespace) {
        Some((file, args)) => (file.to_string(), args.trim().to_string()),
        None => (cmd.to_string(), String::new()),
    }
}

/// Запустить программу, команду или ссылку (ms-settings:, https:// и т. п.) через оболочку.
/// Возвращает текст ошибки, если Windows не смогла запустить.
pub fn run(hwnd: HWND, cmd: &str) -> Result<(), String> {
    let (file, args) = split_command(cmd);
    let (f, a, verb) = (wide(&file), wide(&args), wide("open"));
    let r = unsafe {
        ShellExecuteW(hwnd, verb.as_ptr(), f.as_ptr(), if args.is_empty() { null() } else { a.as_ptr() }, null(), SW_SHOWNORMAL)
    };
    // ShellExecute: значение больше 32 — успех.
    if r as isize > 32 { Ok(()) } else { Err(format!("on_click «{cmd}»: не запустилось (код {})", r as isize)) }
}

fn key(vk: VIRTUAL_KEY, up: bool, extended: bool) -> INPUT {
    let mut flags = if up { KEYEVENTF_KEYUP } else { 0 };
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    }
}

/// Открыть файл программой по умолчанию; если у расширения нет программы — Блокнотом.
pub fn open_file(hwnd: HWND, path: &str) -> Result<(), String> {
    let (f, verb) = (wide(path), wide("open"));
    let r = unsafe { ShellExecuteW(hwnd, verb.as_ptr(), f.as_ptr(), null(), null(), SW_SHOWNORMAL) } as isize;
    if r > 32 {
        return Ok(());
    }
    run(hwnd, &format!("notepad.exe \"{path}\""))
}

/// Календарь панели задач — то же окно, что по клику на системные часы (Win+Alt+D).
/// Окно открывается там, где его ставит Windows: над часами в трее.
pub fn calendar() {
    const VK_D: VIRTUAL_KEY = 0x44;
    let seq = [
        key(VK_LWIN, false, true),
        key(VK_MENU, false, false),
        key(VK_D, false, false),
        key(VK_D, true, false),
        key(VK_MENU, true, false),
        key(VK_LWIN, true, true),
    ];
    unsafe { SendInput(seq.len() as u32, seq.as_ptr(), size_of::<INPUT>() as i32) };
}

/// Окно — это календарь: CoreWindow с «дат»/«Date» в заголовке.
pub fn is_calendar_window(h: HWND) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetWindowTextW};
    let mut class = [0u16; 64];
    let n = unsafe { GetClassNameW(h, class.as_mut_ptr(), class.len() as i32) };
    if String::from_utf16_lossy(&class[..n.max(0) as usize]) != "Windows.UI.Core.CoreWindow" {
        return false;
    }
    let mut title = [0u16; 128];
    let n = unsafe { GetWindowTextW(h, title.as_mut_ptr(), title.len() as i32) };
    let t = String::from_utf16_lossy(&title[..n.max(0) as usize]).to_lowercase();
    t.contains("дат") || t.contains("date")
}

/// PID процесса ShellExperienceHost (в нём живёт календарь) — по любому его окну CoreWindow.
pub fn shell_experience_pid() -> Option<u32> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetWindowThreadProcessId};
    let class = wide("Windows.UI.Core.CoreWindow");
    let mut prev: HWND = std::ptr::null_mut();
    unsafe {
        loop {
            let h = FindWindowExW(std::ptr::null_mut(), prev, class.as_ptr(), null());
            if h.is_null() {
                return None;
            }
            prev = h;
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, &mut pid);
            let ph = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if ph.is_null() {
                continue;
            }
            let mut buf = [0u16; 260];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(ph, 0, buf.as_mut_ptr(), &mut len) != 0;
            CloseHandle(ph);
            if ok && String::from_utf16_lossy(&buf[..len as usize]).to_lowercase().ends_with("shellexperiencehost.exe") {
                return Some(pid);
            }
        }
    }
}

/// Найти окно календаря панели задач: CoreWindow процесса ShellExperienceHost
/// с «дат»/«Date» в заголовке («Информация о дате и времени»).
/// Окно живёт и когда календарь закрыт — тогда DWM его скрывает (cloaked); allow_hidden находит и такое.
pub fn find_calendar(allow_hidden: bool) -> Option<HWND> {
    use windows_sys::Win32::Foundation::{CloseHandle, RECT};
    use windows_sys::Win32::Graphics::Dwm::DwmGetWindowAttribute;
    use windows_sys::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId};
    let class = wide("Windows.UI.Core.CoreWindow");
    let mut prev: HWND = std::ptr::null_mut();
    unsafe {
        loop {
            let h = FindWindowExW(std::ptr::null_mut(), prev, class.as_ptr(), null());
            if h.is_null() {
                return None;
            }
            prev = h;
            let mut title = [0u16; 128];
            let n = GetWindowTextW(h, title.as_mut_ptr(), title.len() as i32);
            let t = String::from_utf16_lossy(&title[..n.max(0) as usize]).to_lowercase();
            if !(t.contains("дат") || t.contains("date")) {
                continue;
            }
            let mut cloaked = 0u32;
            DwmGetWindowAttribute(h, 14 /* DWMWA_CLOAKED */, &mut cloaked as *mut _ as _, 4);
            if cloaked != 0 && !allow_hidden {
                continue;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, &mut pid);
            let ph = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if ph.is_null() {
                continue;
            }
            let mut buf = [0u16; 260];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(ph, 0, buf.as_mut_ptr(), &mut len) != 0;
            CloseHandle(ph);
            let exe = String::from_utf16_lossy(&buf[..len as usize]).to_lowercase();
            let mut r: RECT = std::mem::zeroed();
            GetWindowRect(h, &mut r);
            if ok && exe.ends_with("shellexperiencehost.exe") && (allow_hidden || r.bottom - r.top > 100) {
                return Some(h);
            }
        }
    }
}

/// Представление задач (Win+Tab).
pub fn task_view() {
    let seq = [key(VK_LWIN, false, true), key(VK_TAB, false, false), key(VK_TAB, true, false), key(VK_LWIN, true, true)];
    unsafe { SendInput(seq.len() as u32, seq.as_ptr(), size_of::<INPUT>() as i32) };
}

// ---------- Режимы питания (ползунок батареи в трее) ----------
// PowerGetEffectiveOverlayScheme / PowerSetActiveOverlayScheme из powrprof.dll — то же, что двигает ползунок.
// Ползунок работает только при схеме «Сбалансированная».

pub const MODES: [(&str, u128); 3] = [
    ("Лучшее время работы", 0x961cc777_2547_4f9d_8174_7d86181b8a7a),
    ("Высокая производительность", 0),
    ("Максимальная производительность", 0xded574b5_45a0_4f42_8737_46345c09c238),
];

fn guid_to_u128(g: &GUID) -> u128 {
    (g.data1 as u128) << 96 | (g.data2 as u128) << 80 | (g.data3 as u128) << 64 | u64::from_be_bytes(g.data4) as u128
}

unsafe fn powrprof(name: &str) -> Option<unsafe extern "system" fn() -> isize> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    unsafe {
        let lib = LoadLibraryW(wide("powrprof.dll").as_ptr());
        if lib.is_null() {
            return None;
        }
        let cname = std::ffi::CString::new(name).ok()?;
        GetProcAddress(lib, cname.as_ptr() as *const u8)
    }
}

/// Текущий режим ползунка (u128 GUID), None — функции нет или ошибка.
pub fn current_mode() -> Option<u128> {
    type F = unsafe extern "system" fn(*mut GUID) -> u32;
    unsafe {
        let f: F = std::mem::transmute(powrprof("PowerGetEffectiveOverlayScheme")?);
        let mut g: GUID = std::mem::zeroed();
        (f(&mut g) == 0).then(|| guid_to_u128(&g))
    }
}

pub fn set_mode(mode: u128) -> Result<(), String> {
    type F = unsafe extern "system" fn(*const GUID) -> u32;
    unsafe {
        let Some(p) = powrprof("PowerSetActiveOverlayScheme") else { return Err("режимы питания недоступны".into()) };
        let f: F = std::mem::transmute(p);
        let g = GUID::from_u128(mode);
        match f(&g) {
            0 => Ok(()),
            e => Err(format!("режим питания не переключился (код {e}); ползунок работает только при схеме «Сбалансированная»")),
        }
    }
}

/// Переключиться на стол со сдвигом delta (минус — влево) через Ctrl+Win+стрелки,
/// как это делает пользователь с клавиатуры.
pub fn switch_desktop(delta: isize) {
    if delta == 0 {
        return;
    }
    let arrow = if delta < 0 { VK_LEFT } else { VK_RIGHT };
    let mut seq = vec![key(VK_CONTROL, false, false), key(VK_LWIN, false, true)];
    for _ in 0..delta.unsigned_abs() {
        seq.push(key(arrow, false, true));
        seq.push(key(arrow, true, true));
    }
    seq.push(key(VK_LWIN, true, true));
    seq.push(key(VK_CONTROL, true, false));
    unsafe { SendInput(seq.len() as u32, seq.as_ptr(), size_of::<INPUT>() as i32) };
}
