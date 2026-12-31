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
    if r as isize > 32 { Ok(()) } else { Err(trf!("on_click «{cmd}»: не запустилось (код {})", "on_click \"{cmd}\": failed to start (code {})", r as isize)) }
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

pub const MODES: [u128; 3] = [0x961cc777_2547_4f9d_8174_7d86181b8a7a, 0, 0xded574b5_45a0_4f42_8737_46345c09c238];

/// Подпись режима из MODES в меню батареи — как у ползунка в трее.
pub fn mode_title(i: usize) -> &'static str {
    match i {
        0 => tr!("Лучшее время работы", "Best battery life"),
        1 => tr!("Высокая производительность", "Better performance"),
        _ => tr!("Максимальная производительность", "Best performance"),
    }
}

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
        let Some(p) = powrprof("PowerSetActiveOverlayScheme") else { return Err(tr!("режимы питания недоступны", "power modes are unavailable").into()) };
        let f: F = std::mem::transmute(p);
        let g = GUID::from_u128(mode);
        match f(&g) {
            0 => Ok(()),
            e => Err(trf!("режим питания не переключился (код {e}); ползунок работает только при схеме «Сбалансированная»", "power mode did not switch (code {e}); the slider works only with the \"Balanced\" plan")),
        }
    }
}

/// Переключиться прямо на стол id (сырые 16 байт GUID из реестра) через внутренний интерфейс Проводника
/// IVirtualDesktopManagerInternal — так переключают VirtualDesktopAccessor и подобные программы.
/// Интерфейс не документирован, его GUID и порядок методов — для Windows 10 сборок 19041–19045
/// (проверено 08.12.2026 на 19045: переход 6–9 мс, без промежуточных столов). На другой сборке
/// QueryService не найдёт такой интерфейс и вернёт ошибку — тогда false, и переход идёт по шагам.
unsafe fn switch_direct(id: &[u8; 16]) -> bool {
    use std::ffi::c_void;
    use windows_sys::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
    const CLSID_IMMERSIVE_SHELL: GUID = GUID::from_u128(0xC2F03A33_21F5_47FA_B4BB_156362A2F239);
    const IID_SERVICE_PROVIDER: GUID = GUID::from_u128(0x6D5140C1_7436_11CE_8034_00AA006009FA);
    const SID_VDM_INTERNAL: GUID = GUID::from_u128(0xC5E0CDCA_7B6E_41B2_9FC4_D93975CC467B);
    const IID_VDM_INTERNAL_19041: GUID = GUID::from_u128(0xF31574D6_B682_4CDC_BD56_1827860ABEC6);
    type Release = unsafe extern "system" fn(*mut c_void) -> u32;
    type QueryService = unsafe extern "system" fn(*mut c_void, *const GUID, *const GUID, *mut *mut c_void) -> i32;
    type SwitchDesktop = unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32;
    type FindDesktop = unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32;
    // Метод номер i в таблице методов COM-объекта.
    unsafe fn method(obj: *mut c_void, i: usize) -> usize {
        unsafe { *(*(obj as *const *const usize)).add(i) }
    }
    unsafe {
        let release = |obj: *mut c_void| {
            let f: Release = std::mem::transmute(method(obj, 2));
            f(obj);
        };
        let mut shell: *mut c_void = std::ptr::null_mut();
        if CoCreateInstance(&CLSID_IMMERSIVE_SHELL, std::ptr::null_mut(), CLSCTX_ALL, &IID_SERVICE_PROVIDER, &mut shell) < 0 || shell.is_null() {
            return false;
        }
        let mut mgr: *mut c_void = std::ptr::null_mut();
        let qs: QueryService = std::mem::transmute(method(shell, 3));
        let ok = qs(shell, &SID_VDM_INTERNAL, &IID_VDM_INTERNAL_19041, &mut mgr) >= 0 && !mgr.is_null();
        release(shell);
        if !ok {
            return false;
        }
        // Таблица методов (после трёх методов IUnknown): 3 GetCount, 4 MoveViewToDesktop, 5 CanViewMoveDesktops,
        // 6 GetCurrentDesktop, 7 GetDesktops, 8 GetAdjacentDesktop, 9 SwitchDesktop, 10 CreateDesktopW,
        // 11 RemoveDesktop, 12 FindDesktop.
        let guid: GUID = std::mem::transmute(*id);
        let mut desk: *mut c_void = std::ptr::null_mut();
        let find: FindDesktop = std::mem::transmute(method(mgr, 12));
        let mut done = false;
        if find(mgr, &guid, &mut desk) >= 0 && !desk.is_null() {
            let switch: SwitchDesktop = std::mem::transmute(method(mgr, 9));
            done = switch(mgr, desk) >= 0;
            release(desk);
        }
        release(mgr);
        done
    }
}

/// Идёт переход по столам — новые клики по точкам не принимаются.
static SWITCHING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Переключиться на стол со сдвигом delta (минус — влево). Сначала сразу на нужный стол (switch_direct),
/// а если Windows не дала — через Ctrl+Win+стрелки, как это делает пользователь с клавиатуры.
/// Пошаговый переход мелькает всеми промежуточными столами, поэтому он только запасной.
///
/// По шагам — по одному: нажать, дождаться, пока Windows сменит стол (видно в реестре), чуть подождать.
/// Все нажатия одной пачкой не доходят: с 1-го стола на пустой 4-й переход останавливался на 2-м
/// или 3-м (3 из 3 попыток), по шагам — доходил 3 из 3, шаг 40–70 мс (проверка 08.12.2026).
/// Идёт в отдельном потоке, чтобы панель не замирала на время перехода.
pub fn switch_desktop(delta: isize) {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};
    if delta == 0 || SWITCHING.load(Ordering::Acquire) {
        return;
    }
    // Сразу на нужный стол, одной анимацией; не вышло — по шагам (ниже).
    let (count, start) = crate::sensors::desktops();
    let target = (start as isize + delta).clamp(0, count as isize - 1) as usize;
    if let Some(id) = crate::sensors::desktop_ids().get(target) {
        if unsafe { switch_direct(id) } {
            return;
        }
    }
    if SWITCHING.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(move || {
        let (count, start) = crate::sensors::desktops();
        let target = (start as isize + delta).clamp(0, count as isize - 1) as usize;
        // Шагов не больше, чем столов: если Windows куда-то не пускает, не крутимся бесконечно.
        for _ in 0..count {
            let from = crate::sensors::desktops().1;
            if from == target {
                break;
            }
            let arrow = if target < from { VK_LEFT } else { VK_RIGHT };
            let seq = [
                key(VK_CONTROL, false, false),
                key(VK_LWIN, false, true),
                key(arrow, false, true),
                key(arrow, true, true),
                key(VK_LWIN, true, true),
                key(VK_CONTROL, true, false),
            ];
            unsafe { SendInput(seq.len() as u32, seq.as_ptr(), size_of::<INPUT>() as i32) };
            let t = Instant::now();
            while crate::sensors::desktops().1 == from && t.elapsed() < Duration::from_millis(1500) {
                std::thread::sleep(Duration::from_millis(20));
            }
            std::thread::sleep(Duration::from_millis(120));
        }
        SWITCHING.store(false, Ordering::Release);
    });
}
