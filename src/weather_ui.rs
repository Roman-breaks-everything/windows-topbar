// Окно «Настройки погоды»: город с подсказками, градусы, сайт прогноза по клику.
// Подсказки: после трёх букв и паузы в наборе геокодер Open-Meteo спрашивается в фоне, ответ приходит
// сообщением WM_SUGGEST. «Сохранить» пишет ключи в modules\<имя>.toml — панель перечитает его сама.

use std::cell::RefCell;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::weather::{self, Place};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Ответ геокодера: wParam — номер запроса, lParam — Box<Option<Vec<Place>>>.
const WM_SUGGEST: u32 = WM_APP + 10;
const SUGGEST_TIMER: usize = 1;
const SUGGEST_DELAY_MS: u32 = 300;
const MIN_CHARS: usize = 3;
/// Из Win32_UI_Controls, которого в зависимостях нет.
const SS_LEFT: u32 = 0x0000;
const SS_ENDELLIPSIS: u32 = 0x4000;
const EM_SETSEL: u32 = 0x00B1;

const ID_CITY: i32 = 101;
const ID_LIST: i32 = 102;
const ID_UNITS: i32 = 103;
const ID_SITE: i32 = 104;
const ID_SAVE: i32 = IDOK;
const ID_CANCEL: i32 = IDCANCEL;

struct State {
    hwnd: HWND,
    module: String,
    city: HWND,
    list: HWND,
    status: HWND,
    units: HWND,
    site: HWND,
    font: HFONT,
    /// Город и координаты из конфига на момент открытия.
    initial_city: String,
    initial_coords: Option<(f64, f64)>,
    /// Выбранное место из подсказок.
    chosen: Option<Place>,
    /// Последние подсказки (в порядке строк списка).
    places: Vec<Place>,
    /// Номер последнего запроса: ответы на старые запросы отбрасываются.
    seq: usize,
    /// Текст поля меняет само окно — EN_CHANGE не запускает поиск.
    setting_text: bool,
}

thread_local! {
    static ST: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Окно настроек открыто — для IsDialogMessageW в главном цикле (Tab, Enter, Esc).
pub fn hwnd() -> Option<HWND> {
    ST.with_borrow(|s| s.as_ref().map(|s| s.hwnd))
}

fn scale(v: i32, dpi: u32) -> i32 {
    v * dpi as i32 / 96
}

/// Открыть окно для модуля погоды `module` (имя файла modules\<module>.toml). Уже открыто — поднять.
pub unsafe fn open(owner: HWND, module: &str) {
    unsafe {
        if let Some(h) = hwnd() {
            SetForegroundWindow(h);
            return;
        }
        let cfg = crate::config::load_module(module).unwrap_or_default();
        let hinst = GetModuleHandleW(null());
        let class = wide("TopbarWeatherSettings");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            lpszClassName: class.as_ptr(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: (COLOR_BTNFACE + 1) as usize as HBRUSH,
            ..zeroed()
        };
        RegisterClassW(&wc); // повторная регистрация вернёт ошибку — не страшно
        let title = wide(tr!("Настройки погоды", "Weather settings"));
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU;
        let hwnd = CreateWindowExW(WS_EX_CONTROLPARENT, class.as_ptr(), title.as_ptr(), style, 0, 0, 100, 100, owner, null_mut(), hinst, null());
        if hwnd.is_null() {
            return;
        }
        let dpi = GetDpiForWindow(hwnd).max(96);
        let s = |v: i32| scale(v, dpi);
        // Шрифт сообщений Windows (Segoe UI 9 пт), под DPI окна.
        let mut ncm: NONCLIENTMETRICSW = zeroed();
        ncm.cbSize = size_of::<NONCLIENTMETRICSW>() as u32;
        SystemParametersInfoW(SPI_GETNONCLIENTMETRICS, ncm.cbSize, &mut ncm as *mut _ as _, 0);
        let mut lf = ncm.lfMessageFont;
        lf.lfHeight = -(9 * dpi as i32 / 72);
        let font = CreateFontIndirectW(&lf);

        // Раскладка в логических пикселях (сетка 4): поля 16, ширина поля 360.
        let (pad, w, label_h, field_h, gap) = (16, 360, 20, 24, 12);
        let mut y = pad;
        let ctl = |class: &str, text: &str, style: u32, ex: u32, x: i32, y: i32, cw: i32, ch: i32, id: i32| -> HWND {
            let h = CreateWindowExW(
                ex,
                wide(class).as_ptr(),
                wide(text).as_ptr(),
                // WS_CLIPSIBLINGS: список подсказок лежит поверх полей ниже, и они не должны закрашивать его.
                WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS | style,
                s(x), s(y), s(cw), s(ch),
                hwnd,
                id as isize as HMENU,
                hinst,
                null(),
            );
            SendMessageW(h, WM_SETFONT, font as WPARAM, 1);
            h
        };
        ctl("STATIC", tr!("Город", "City"), 0, 0, pad, y, w, label_h, -1);
        y += label_h;
        let initial_city = cfg.city.clone().unwrap_or_default();
        let city = ctl("EDIT", &initial_city, WS_TABSTOP | ES_AUTOHSCROLL as u32, WS_EX_CLIENTEDGE, pad, y, w, field_h, ID_CITY);
        let list_y = y + field_h;
        y += field_h + 4;
        let initial_coords = cfg.latitude.zip(cfg.longitude);
        let status_text = match (initial_coords, initial_city.is_empty()) {
            (Some((la, lo)), false) => format!("{initial_city}: {la:.2}, {lo:.2}"),
            (Some((la, lo)), true) => trf!("Сейчас по координатам {la:.2}, {lo:.2}", "Now by coordinates {la:.2}, {lo:.2}"),
            (None, false) => trf!("{initial_city}: координаты найдутся при запуске", "{initial_city}: coordinates are looked up on start"),
            (None, true) => tr!("Начните вводить город — подсказки после трёх букв", "Start typing a city name: suggestions appear after three letters").to_string(),
        };
        let status = ctl("STATIC", &status_text, SS_LEFT | SS_ENDELLIPSIS, 0, pad, y, w, label_h, -1);
        y += label_h + gap;

        ctl("STATIC", tr!("Температура", "Temperature"), 0, 0, pad, y, w, label_h, -1);
        y += label_h;
        let units = ctl("COMBOBOX", "", WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32, 0, pad, y, w, 200, ID_UNITS);
        for t in [tr!("Цельсий, °C", "Celsius, °C"), tr!("Фаренгейт, °F", "Fahrenheit, °F")] {
            SendMessageW(units, CB_ADDSTRING, 0, wide(t).as_ptr() as LPARAM);
        }
        SendMessageW(units, CB_SETCURSEL, (cfg.units.as_deref() == Some("fahrenheit")) as usize, 0);
        y += field_h + gap;

        ctl("STATIC", tr!("Прогноз по клику", "Forecast on click"), 0, 0, pad, y, w, label_h, -1);
        y += label_h;
        let site = ctl("COMBOBOX", "", WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32, 0, pad, y, w, 240, ID_SITE);
        let current = cfg.site.clone().unwrap_or_else(|| weather::default_site().to_string());
        for (i, (key, ..)) in weather::SITES.iter().enumerate() {
            SendMessageW(site, CB_ADDSTRING, 0, wide(weather::site_title(i)).as_ptr() as LPARAM);
            if *key == current {
                SendMessageW(site, CB_SETCURSEL, i, 0);
            }
        }
        if cfg.on_click.is_some() {
            // Своя команда в on_click главнее сайта — сказать об этом, чтобы выбор не казался сломанным.
            y += field_h + 4;
            ctl("STATIC", tr!("В файле задан on_click — он главнее этого выбора", "on_click is set in the file and overrides this choice"), 0, 0, pad, y, w, label_h, -1);
            y += label_h + gap;
        } else {
            y += field_h + gap * 2;
        }

        let (bw, bh) = (104, 28);
        ctl("BUTTON", tr!("Сохранить", "Save"), WS_TABSTOP | BS_DEFPUSHBUTTON as u32, 0, pad + w - bw * 2 - 8, y, bw, bh, ID_SAVE);
        ctl("BUTTON", tr!("Отмена", "Cancel"), WS_TABSTOP | BS_PUSHBUTTON as u32, 0, pad + w - bw, y, bw, bh, ID_CANCEL);
        y += bh + pad;

        // Список подсказок — поверх полей ниже, поэтому создаётся последним и наверху по Z.
        let list = ctl("LISTBOX", "", WS_BORDER | WS_VSCROLL | LBS_NOTIFY as u32 | LBS_NOINTEGRALHEIGHT as u32, 0, pad, list_y, w, 6 * 20 + 4, ID_LIST);
        ShowWindow(list, SW_HIDE);
        SetWindowPos(list, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);

        // Размер окна под клиентскую область и по центру основного монитора.
        let mut r = RECT { left: 0, top: 0, right: s(pad * 2 + w), bottom: s(y) };
        AdjustWindowRectExForDpi(&mut r, style, 0, WS_EX_CONTROLPARENT, dpi);
        let (ww, wh) = (r.right - r.left, r.bottom - r.top);
        let mut work: RECT = zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut work as *mut _ as _, 0);
        SetWindowPos(hwnd, null_mut(), work.left + (work.right - work.left - ww) / 2, work.top + (work.bottom - work.top - wh) / 3, ww, wh, SWP_NOZORDER);

        ST.with_borrow_mut(|st| {
            *st = Some(State {
                hwnd,
                module: module.to_string(),
                city,
                list,
                status,
                units,
                site,
                font,
                initial_city,
                initial_coords,
                chosen: None,
                places: Vec::new(),
                seq: 0,
                setting_text: false,
            })
        });
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        SetFocus(city);
        SendMessageW(city, EM_SETSEL, 0, -1);
    }
}

use windows_sys::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, SetFocus, VK_RETURN};

fn text_of(h: HWND) -> String {
    unsafe {
        let n = GetWindowTextLengthW(h);
        let mut buf = vec![0u16; n as usize + 1];
        let got = GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32);
        String::from_utf16_lossy(&buf[..got.max(0) as usize])
    }
}

unsafe fn set_status(text: &str) {
    if let Some(h) = ST.with_borrow(|s| s.as_ref().map(|s| s.status)) {
        unsafe { SetWindowTextW(h, wide(text).as_ptr()) };
    }
}

/// Текст поля города поменялся: сбросить выбор и через паузу спросить подсказки.
unsafe fn on_city_changed(hwnd: HWND) {
    let Some((city, list, setting)) = ST.with_borrow(|s| s.as_ref().map(|s| (s.city, s.list, s.setting_text))) else { return };
    if setting {
        return;
    }
    ST.with_borrow_mut(|s| {
        if let Some(s) = s.as_mut() {
            s.chosen = None;
        }
    });
    unsafe {
        KillTimer(hwnd, SUGGEST_TIMER);
        if text_of(city).trim().chars().count() >= MIN_CHARS {
            SetTimer(hwnd, SUGGEST_TIMER, SUGGEST_DELAY_MS, None);
        } else {
            ShowWindow(list, SW_HIDE);
        }
    }
}

/// Пауза в наборе кончилась — спросить геокодер в фоне.
unsafe fn start_suggest(hwnd: HWND) {
    let Some((city, seq)) = ST.with_borrow_mut(|s| {
        s.as_mut().map(|s| {
            s.seq += 1;
            (s.city, s.seq)
        })
    }) else {
        return;
    };
    let q = text_of(city);
    unsafe { set_status(tr!("Ищу…", "Searching…")) };
    let target = hwnd as isize;
    let lang = if crate::i18n::ru() { "ru" } else { "en" };
    std::thread::spawn(move || {
        let r: Box<Option<Vec<Place>>> = Box::new(weather::geocode(&q, lang, 6));
        let p = Box::into_raw(r);
        // Окно успели закрыть — ответ никому не нужен, память освободить здесь.
        if unsafe { PostMessageW(target as HWND, WM_SUGGEST, seq, p as LPARAM) } == 0 {
            drop(unsafe { Box::from_raw(p) });
        }
    });
}

unsafe fn show_suggestions(seq: usize, r: Option<Vec<Place>>) {
    let Some((list, cur)) = ST.with_borrow(|s| s.as_ref().map(|s| (s.list, s.seq))) else { return };
    if seq != cur {
        return; // пока ждали, текст уже поменяли
    }
    unsafe {
        SendMessageW(list, LB_RESETCONTENT, 0, 0);
        match r {
            None => {
                ShowWindow(list, SW_HIDE);
                set_status(tr!("Нет связи с геокодером — проверьте интернет", "No connection to the geocoder: check the internet"));
            }
            Some(places) if places.is_empty() => {
                ShowWindow(list, SW_HIDE);
                set_status(tr!("Ничего не найдено", "Nothing found"));
            }
            Some(places) => {
                for p in &places {
                    SendMessageW(list, LB_ADDSTRING, 0, wide(&p.label()).as_ptr() as LPARAM);
                }
                ShowWindow(list, SW_SHOWNOACTIVATE);
                set_status(tr!("Выберите город из списка", "Pick a city from the list"));
                ST.with_borrow_mut(|s| {
                    if let Some(s) = s.as_mut() {
                        s.places = places;
                    }
                });
            }
        }
    }
}

/// Строка i списка подсказок выбрана.
unsafe fn choose(i: usize) {
    let Some((city, list, place)) = ST.with_borrow(|s| s.as_ref().and_then(|s| Some((s.city, s.list, s.places.get(i)?.clone())))) else { return };
    unsafe {
        ST.with_borrow_mut(|s| {
            if let Some(s) = s.as_mut() {
                s.setting_text = true;
            }
        });
        SetWindowTextW(city, wide(&place.name).as_ptr());
        let len = place.name.encode_utf16().count();
        SendMessageW(city, EM_SETSEL, len, len as isize);
        ST.with_borrow_mut(|s| {
            if let Some(s) = s.as_mut() {
                s.setting_text = false;
                s.chosen = Some(place.clone());
            }
        });
        ShowWindow(list, SW_HIDE);
        set_status(&format!("{} — {:.2}, {:.2}", place.label(), place.lat, place.lon));
        SetFocus(city);
    }
}

/// «Сохранить»: город — только выбранный из подсказок (или прежний без изменений), остальное — как выбрано.
unsafe fn save(hwnd: HWND) {
    let Some((module, city_h, units_h, site_h, chosen, places, initial_city, initial_coords)) =
        ST.with_borrow(|s| s.as_ref().map(|s| (s.module.clone(), s.city, s.units, s.site, s.chosen.clone(), s.places.clone(), s.initial_city.clone(), s.initial_coords)))
    else {
        return;
    };
    let typed = text_of(city_h).trim().to_string();
    let mut keys: Vec<(&str, String)> = Vec::new();
    let place = chosen.or_else(|| {
        // Набрали, но не выбрали: если подсказки для этого текста уже есть — первая из них.
        (typed != initial_city && !typed.is_empty()).then(|| places.first().cloned()).flatten()
    });
    match place {
        Some(p) => {
            keys.push(("city", toml_str(&p.name)));
            keys.push(("latitude", format!("{:.4}", p.lat)));
            keys.push(("longitude", format!("{:.4}", p.lon)));
        }
        None if typed == initial_city && (initial_coords.is_some() || !typed.is_empty()) => {} // город не меняли
        None => {
            unsafe { set_status(tr!("Выберите город из списка подсказок", "Pick a city from the suggestions")) };
            return;
        }
    }
    let unit = unsafe { SendMessageW(units_h, CB_GETCURSEL, 0, 0) };
    keys.push(("units", toml_str(if unit == 1 { "fahrenheit" } else { "celsius" })));
    let i = unsafe { SendMessageW(site_h, CB_GETCURSEL, 0, 0) };
    if let Some((key, ..)) = weather::SITES.get(i.max(0) as usize) {
        keys.push(("site", toml_str(key)));
    }
    match crate::config::set_module_keys(&module, &keys) {
        Ok(()) => unsafe {
            DestroyWindow(hwnd);
        },
        Err(e) => unsafe { set_status(&e) },
    }
}

/// Строка TOML в кавычках.
fn toml_str(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_COMMAND => {
                let (id, code) = ((wp & 0xFFFF) as i32, ((wp >> 16) & 0xFFFF) as u32);
                match (id, code) {
                    (ID_CITY, EN_CHANGE) => on_city_changed(hwnd),
                    (ID_LIST, LBN_SELCHANGE) | (ID_LIST, LBN_DBLCLK) => {
                        let list = ST.with_borrow(|s| s.as_ref().map(|s| s.list)).unwrap_or(null_mut());
                        let i = SendMessageW(list, LB_GETCURSEL, 0, 0);
                        if i >= 0 {
                            choose(i as usize);
                        }
                    }
                    (ID_SAVE, _) => {
                        // Enter в поле города при открытом списке — выбрать первую подсказку, а не сохранять.
                        // Кнопка «Сохранить» при открытом списке — выбрать первую и сохранить.
                        let (list, chosen) = ST.with_borrow(|s| s.as_ref().map(|s| (s.list, s.chosen.is_some()))).unwrap_or((null_mut(), true));
                        let enter = GetKeyState(VK_RETURN as i32) < 0;
                        if !chosen && IsWindowVisible(list) != 0 {
                            choose(0);
                            if !enter {
                                save(hwnd);
                            }
                        } else {
                            save(hwnd);
                        }
                    }
                    (ID_CANCEL, _) => {
                        DestroyWindow(hwnd);
                    }
                    _ => {}
                }
                0
            }
            WM_TIMER if wp == SUGGEST_TIMER => {
                KillTimer(hwnd, SUGGEST_TIMER);
                start_suggest(hwnd);
                0
            }
            WM_SUGGEST => {
                let r = Box::from_raw(lp as *mut Option<Vec<Place>>);
                show_suggestions(wp, *r);
                0
            }
            WM_CLOSE => {
                DestroyWindow(hwnd);
                0
            }
            WM_DESTROY => {
                if let Some(s) = ST.with_borrow_mut(|s| s.take()) {
                    DeleteObject(s.font);
                }
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}
