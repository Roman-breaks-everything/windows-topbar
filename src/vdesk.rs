// На каких рабочих столах есть окна — для точек модуля desktops (стол с окнами — залитая точка).
//
// Окна отбираются как в Alt+Tab: видимые, с заголовком, не служебные (WS_EX_TOOLWINDOW), без владельца
// (или с WS_EX_APPWINDOW), не спрятанные самим приложением (фоновые UWP-окна). На каком столе окно,
// говорит IVirtualDesktopManager::GetWindowDesktopId (документированный интерфейс Windows 10).
//
// Вопрос к Проводнику стоит ~0,15 мс на окно, перебор всех окон — ~0,3 мс (замер 08.12.2026, 425 окон,
// 12 подходящих). Поэтому ответ запоминается по окну: спрашиваем только про новые окна, а раз в
// FULL_REFRESH — про все заново (так ловятся окна, перетащенные на другой стол).

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::time::{Duration, Instant};

use windows_sys::core::{GUID, HRESULT};
use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmGetWindowAttribute;
use windows_sys::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindow, GetWindowLongW, InternalGetWindowText, IsWindowVisible, GWL_EXSTYLE, GW_OWNER, WS_EX_APPWINDOW,
    WS_EX_TOOLWINDOW,
};

const FULL_REFRESH: Duration = Duration::from_secs(30);
const CLSID_VIRTUAL_DESKTOP_MANAGER: GUID = GUID::from_u128(0xaa509086_5ca9_4c25_8f95_589d3c07b48a);
const IID_IVIRTUAL_DESKTOP_MANAGER: GUID = GUID::from_u128(0xa5cd92ff_29be_454c_8d04_d82879fb3f1b);
const DWMWA_CLOAKED: u32 = 14;
const DWM_CLOAKED_APP: u32 = 1;

#[repr(C)]
struct Vtbl {
    query_interface: usize,
    add_ref: usize,
    release: usize,
    is_window_on_current_virtual_desktop: usize,
    get_window_desktop_id: unsafe extern "system" fn(*mut c_void, HWND, *mut GUID) -> HRESULT,
    move_window_to_desktop: usize,
}

struct State {
    mgr: *mut c_void,
    /// Окно -> стол (сырые 16 байт GUID, как в реестре); None — Проводник стола не знает.
    cache: HashMap<isize, Option<[u8; 16]>>,
    full: Instant,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Битовая маска: бит i — на столе ids[i] есть окно. 0 — не удалось узнать (тогда точки как раньше).
pub fn occupied(ids: &[[u8; 16]]) -> u64 {
    STATE.with_borrow_mut(|s| {
        if s.is_none() {
            // COM в потоке включается не сразу после старта — при неудаче пробуем в следующий раз.
            let mut mgr: *mut c_void = std::ptr::null_mut();
            let hr = unsafe {
                CoCreateInstance(&CLSID_VIRTUAL_DESKTOP_MANAGER, std::ptr::null_mut(), CLSCTX_ALL, &IID_IVIRTUAL_DESKTOP_MANAGER, &mut mgr)
            };
            if hr < 0 || mgr.is_null() {
                return 0;
            }
            *s = Some(State { mgr, cache: HashMap::new(), full: Instant::now() });
        }
        let st = s.as_mut().unwrap();
        if st.full.elapsed() >= FULL_REFRESH {
            st.cache.clear();
            st.full = Instant::now();
        }
        let windows = app_windows();
        st.cache.retain(|h, _| windows.contains(h));
        let mut mask = 0u64;
        for h in windows {
            let mgr = st.mgr;
            let desk = *st.cache.entry(h).or_insert_with(|| unsafe { desktop_of(mgr, h as HWND) });
            if let Some(i) = desk.and_then(|d| ids.iter().position(|id| *id == d)).filter(|&i| i < 64) {
                mask |= 1 << i;
            }
        }
        mask
    })
}

unsafe fn desktop_of(mgr: *mut c_void, h: HWND) -> Option<[u8; 16]> {
    unsafe {
        let vtbl = *(mgr as *const *const Vtbl);
        let mut id: GUID = std::mem::zeroed();
        if ((*vtbl).get_window_desktop_id)(mgr, h, &mut id) < 0 {
            return None;
        }
        let raw: [u8; 16] = std::mem::transmute(id);
        (raw != [0; 16]).then_some(raw) // нулевой GUID — окно на всех столах или стол не известен
    }
}

/// Окна, которые видно в Alt+Tab.
fn app_windows() -> Vec<isize> {
    unsafe extern "system" fn each(h: HWND, data: LPARAM) -> BOOL {
        unsafe {
            // InternalGetWindowText не шлёт окну сообщений (GetWindowTextLength шлёт и зависнет на зависшей программе).
            let mut title = [0u16; 2];
            if IsWindowVisible(h) == 0 || InternalGetWindowText(h, title.as_mut_ptr(), 2) == 0 {
                return 1;
            }
            let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
            if ex & WS_EX_TOOLWINDOW != 0 || (!GetWindow(h, GW_OWNER).is_null() && ex & WS_EX_APPWINDOW == 0) {
                return 1;
            }
            let mut cloaked = 0u32;
            DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as _, 4);
            if cloaked & DWM_CLOAKED_APP != 0 {
                return 1; // спрятано самим приложением — например, свёрнутое в фон UWP-окно
            }
            (*(data as *mut Vec<isize>)).push(h as isize);
        }
        1
    }
    let mut v: Vec<isize> = Vec::new();
    unsafe { EnumWindows(Some(each), &mut v as *mut _ as LPARAM) };
    v
}
