// Кто пользуется микрофоном, камерой и геопозицией. Тот же журнал, по которому Windows
// показывает значок микрофона в трее: HKCU\...\CapabilityAccessManager\ConsentStore\<устройство>.
// У каждого приложения там LastUsedTimeStart и LastUsedTimeStop; Stop = 0 — пользуется прямо сейчас.

use std::mem::size_of;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows_sys::Win32::Storage::FileSystem::FileTimeToLocalFileTime;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::Time::FileTimeToSystemTime;

pub const STORE: &str = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore";

/// (ключ в реестре, имя в конфиге, значок Lucide, цвет COLORREF); подпись в меню — label().
pub const CAPS: &[(&str, &str, &str, u32)] = &[
    ("microphone", "microphone", "mic", 0x0000_95FF), // #FF9500 оранжевый
    ("webcam", "camera", "webcam", 0x0059_C734),      // #34C759 зелёный
    ("location", "location", "map-pin", 0x00FF_840A), // #0A84FF синий
];

/// Подпись устройства в меню по ключу в реестре.
pub fn label(key: &str) -> &'static str {
    match key {
        "microphone" => tr!("Микрофон", "Microphone"),
        "webcam" => tr!("Камера", "Camera"),
        _ => tr!("Геопозиция", "Location"),
    }
}

pub struct Usage {
    pub app: String,
    pub start: u64,
    /// 0 — пользуется сейчас (или приложение упало, не записав конец).
    pub stop: u64,
    /// Файл программы в нижнем регистре, «firefox.exe»; у приложений из Магазина пусто.
    exe: String,
    active: bool,
}

impl Usage {
    pub fn active(&self) -> bool {
        self.active
    }
}

/// Имена exe всех запущенных процессов, в нижнем регистре.
fn running_exes() -> std::collections::HashSet<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
    let mut set = std::collections::HashSet::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return set;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut e);
        while ok != 0 {
            let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            set.insert(String::from_utf16_lossy(&e.szExeFile[..n]).to_lowercase());
            ok = Process32NextW(snap, &mut e);
        }
        CloseHandle(snap);
    }
    set
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Все приложения, которые пользовались устройством: сначала текущие, потом по времени, без повторов.
pub fn usages(cap: &str) -> Vec<Usage> {
    let mut out: Vec<Usage> = Vec::new();
    let base = format!(r"{STORE}\{cap}");
    read_children(&base, &mut out);
    read_children(&format!(r"{base}\NonPackaged"), &mut out);
    // Запись без времени конца бывает и от упавшей программы (у тебя DiscordPTB с 2024 года):
    // считаем «сейчас», только если такой процесс запущен.
    if out.iter().any(|u| u.stop == 0) {
        let running = running_exes();
        for u in &mut out {
            u.active = u.stop == 0 && (u.exe.is_empty() || running.contains(&u.exe));
        }
    }
    out.sort_by_key(|u| std::cmp::Reverse((u.active(), u.stop.max(u.start))));
    // Одно приложение в нескольких версиях (Discord\app-1.0.9268 и app-1.0.9269) — оставляем свежую запись.
    let mut seen = std::collections::HashSet::new();
    out.retain(|u| seen.insert(u.app.to_lowercase()));
    out
}

fn read_children(path: &str, out: &mut Vec<Usage>) {
    unsafe {
        let mut key: HKEY = null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, wide(path).as_ptr(), 0, KEY_READ, &mut key) != 0 {
            return;
        }
        let mut i = 0;
        loop {
            let mut name = [0u16; 512];
            let mut len = name.len() as u32;
            if RegEnumKeyExW(key, i, name.as_mut_ptr(), &mut len, null_mut(), null_mut(), null_mut(), null_mut()) != 0 {
                break;
            }
            i += 1;
            let sub = String::from_utf16_lossy(&name[..len as usize]);
            if sub == "NonPackaged" {
                continue;
            }
            let start = qword(key, &sub, "LastUsedTimeStart").unwrap_or(0);
            let stop = qword(key, &sub, "LastUsedTimeStop").unwrap_or(0);
            if start != 0 {
                let exe = if sub.contains('#') { sub.rsplit('#').next().unwrap_or("").to_lowercase() } else { String::new() };
                out.push(Usage { app: app_name(&sub), start, stop, exe, active: false });
            }
        }
        RegCloseKey(key);
    }
}

fn qword(key: HKEY, sub: &str, value: &str) -> Option<u64> {
    let mut v = 0u64;
    let mut size = 8u32;
    let r = unsafe {
        RegGetValueW(key, wide(sub).as_ptr(), wide(value).as_ptr(), RRF_RT_QWORD, null_mut(), &mut v as *mut u64 as _, &mut size)
    };
    (r == 0).then_some(v)
}

/// «C:#Program Files#Mozilla Firefox#firefox.exe» -> «firefox»; «91750D7E.Slack_8she8kybcnzg4» -> «Slack».
fn app_name(key: &str) -> String {
    if key.contains('#') {
        let file = key.rsplit('#').next().unwrap_or(key);
        return file.strip_suffix(".exe").or_else(|| file.strip_suffix(".EXE")).unwrap_or(file).to_string();
    }
    let family = key.split('_').next().unwrap_or(key);
    family.rsplit('.').next().unwrap_or(family).to_string()
}

/// «сейчас», «13:50» (сегодня), «28.11 01:49» (этот год) или «15.03.24».
pub fn when(u: &Usage) -> String {
    if u.active() {
        return tr!("сейчас", "now").into();
    }
    let t = u.stop.max(u.start);
    unsafe {
        let ft = FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 };
        let mut local = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let mut st: SYSTEMTIME = std::mem::zeroed();
        if FileTimeToLocalFileTime(&ft, &mut local) == 0 || FileTimeToSystemTime(&local, &mut st) == 0 {
            return String::new();
        }
        let mut now: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut now);
        if (st.wYear, st.wMonth, st.wDay) == (now.wYear, now.wMonth, now.wDay) {
            format!("{:02}:{:02}", st.wHour, st.wMinute)
        } else if st.wYear == now.wYear {
            format!("{:02}.{:02} {:02}:{:02}", st.wDay, st.wMonth, st.wHour, st.wMinute)
        } else {
            format!("{:02}.{:02}.{:02}", st.wDay, st.wMonth, st.wYear % 100)
        }
    }
}
