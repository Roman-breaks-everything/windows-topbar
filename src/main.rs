// topbar — верхняя панель для Windows на Win32 + GDI+.
// AppBar сверху на основном мониторе, три зоны модулей (левая, центр, правая) из конфига.
// Оформление по умолчанию повторяет штатную панель задач: половина высоты, тот же цвет и прозрачность.
// Конфиги: %APPDATA%\topbar, перечитываются на лету при сохранении.
// Левый клик по модулю — его on_click. Правый клик — меню: настройки модуля, выход.
#![windows_subsystem = "windows"]

/// Надпись на языке интерфейса: tr!("русский", "english").
macro_rules! tr {
    ($ru:literal, $en:literal) => {
        if crate::i18n::ru() { $ru } else { $en }
    };
}

/// То же с подстановками, как format!: trf!("ещё {n}", "{n} more").
macro_rules! trf {
    ($ru:literal, $en:literal $(, $a:expr)* $(,)?) => {
        if crate::i18n::ru() { format!($ru $(, $a)*) } else { format!($en $(, $a)*) }
    };
}

mod actions;
mod arrange;
mod bt;
mod config;
mod gpu;
mod i18n;
mod icons;
mod mega;
mod modules;
mod privacy;
mod sensors;
mod stats;
mod theme;
mod vdesk;
mod watch;
mod weather;
mod weather_ui;

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::{DwmEnableBlurBehindWindow, DWM_BB_BLURREGION, DWM_BB_ENABLE, DWM_BLURBEHIND};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Graphics::GdiPlus as gp;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::UI::Accessibility::HWINEVENTHOOK;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use config::{parse_color, Bar};
use modules::{Content, Module};
use theme::Taskbar;

const WM_APPBAR: u32 = WM_APP + 1;
/// Поток theme::watch: в реестре сменились тема или акцент.
const WM_THEME_CHANGED: u32 = WM_APP + 2;
const ERROR_COLOR: u32 = 0x0060_60FF; // #FF6060
/// Перечитать конфиг и тему: ставится по уведомлению, срабатывает один раз (пауза — пока редактор допишет файл).
const RELOAD_TIMER: usize = 0xFFFF;
const RELOAD_DELAY_MS: u32 = 300;
/// После WM_SETTINGCHANGE панель задач может поменять размер не сразу.
const SETTINGS_DELAY_MS: u32 = 1000;
/// Перечитать тему после уведомлений Windows. Отдельно от RELOAD_TIMER: тот перезапускается
/// на каждое уведомление о файле, а этот отсчитывается от первого уведомления в пачке.
const SETTINGS_TIMER: usize = 0xFFFA;
/// После изменения ключа темы: «Параметры» пишут несколько значений подряд, ждём, пока допишут.
const THEME_DELAY_MS: u32 = 300;
const FLASH_TIMER: usize = 0xFFFE;
const FLASH_MS: u32 = 5000;
/// Непрозрачность фона, когда в Windows включены эффекты прозрачности: с обычным размытием —
/// подобрано на глаз; с акрилом 0,8 — в покое на одном фоне с панелью задач #392915 против #3E3427,
/// во время жеста смены стола 0,7 было светлее панели задач.
const TASKBAR_OPACITY: f32 = 0.8;
const TASKBAR_OPACITY_ACRYLIC: f32 = 0.8;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Итоговое оформление: из конфига, а где не задано — от панели задач.
struct Look {
    height_dip: Option<i32>,
    bg: u32,
    fg: u32,
    alpha: u8,
    blur: bool,
    /// true — акрил (как панель задач), false — обычное размытие.
    acrylic: bool,
    /// Значение backdrop из конфига (варианты акрила, см. acrylic_parts).
    backdrop: String,
    font: String,
    font_pt: f32,
    /// Размер значков, логические пиксели.
    icon_epx: f32,
    icon_font: String,
}

/// Область на панели, по которой можно кликнуть.
struct Hit {
    x0: i32,
    x1: i32,
    module: usize,
    /// Для рабочих столов — номер точки.
    dot: Option<usize>,
}

struct App {
    bar: Bar,
    taskbar: Taskbar,
    look: Look,
    modules: Vec<Module>,
    /// Индексы модулей по зонам: левая, центр, правая.
    zones: [Vec<usize>; 3],
    errors: Vec<String>,
    /// Временное сообщение (ошибка клика), гаснет через FLASH_MS.
    flash: Option<String>,
    /// Кликабельные области по окнам панели (ключ — HWND окна).
    hits: Vec<(HWND, Vec<Hit>)>,
    /// Ширина, которую держит каждый текстовый модуль (см. paint).
    slots: Vec<i32>,
}

impl App {
    /// Толщина панели задач та же: высота панели и раскладка не меняются, хватает перекраски.
    fn thickness_same(&self, tb: &Taskbar) -> bool {
        self.taskbar.thickness == tb.thickness
    }
}

/// Как окно панели раскладывает модули.
#[derive(Clone, Copy, PartialEq)]
enum Layout {
    /// Все три зоны по ширине своего окна.
    Full,
    /// Одна панель на все окна: левая зона у левого края крайнего левого окна, правая — у правого края
    /// крайнего правого, центр — посередине основного монитора. Каждое окно рисует свой кусок.
    Span,
    /// Только фон: окно держит место сверху.
    Empty,
}

/// Окно панели на одном мониторе.
#[derive(Clone, Copy)]
struct BarWin {
    hwnd: HWND,
    /// Прямоугольник монитора, физические пиксели.
    mon: RECT,
    layout: Layout,
}

thread_local! {
    /// Окно на основном мониторе: на нём таймеры модулей, его закрытие закрывает панель.
    static MAIN: Cell<HWND> = const { Cell::new(null_mut()) };
    /// Таймер SETTINGS_TIMER уже взведён и ещё не сработал.
    static SETTINGS_PENDING: Cell<bool> = const { Cell::new(false) };
    /// Все окна панели, основное первым.
    static BARS: RefCell<Vec<BarWin>> = const { RefCell::new(Vec::new()) };
    /// Номер сообщения «TaskbarCreated»: его рассылает перезапущенный Проводник.
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
}

fn bar_of(hwnd: HWND) -> Option<BarWin> {
    BARS.with_borrow(|b| b.iter().find(|w| w.hwnd == hwnd).copied())
}

fn all_bars() -> Vec<BarWin> {
    BARS.with_borrow(|b| b.clone())
}

/// Перерисовать все окна панели.
unsafe fn invalidate_all() {
    for w in all_bars() {
        unsafe { InvalidateRect(w.hwnd, null_mut(), 0) };
    }
}

/// Мониторы: (прямоугольник, основной ли).
fn monitors() -> Vec<(RECT, bool)> {
    unsafe extern "system" fn each(hm: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        unsafe {
            let mut mi: MONITORINFO = zeroed();
            mi.cbSize = size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(hm, &mut mi) != 0 {
                (*(data as *mut Vec<(RECT, bool)>)).push((mi.rcMonitor, mi.dwFlags & MONITORINFOF_PRIMARY != 0));
            }
        }
        1
    }
    let mut v: Vec<(RECT, bool)> = Vec::new();
    unsafe { EnumDisplayMonitors(null_mut(), null(), Some(each), &mut v as *mut _ as LPARAM) };
    v
}

fn rect_eq(a: &RECT, b: &RECT) -> bool {
    (a.left, a.top, a.right, a.bottom) == (b.left, b.top, b.right, b.bottom)
}

/// Что нужно на остальных мониторах по режиму из конфига: (раскладка основного, раскладка остальных).
fn mode_layouts(mode: &str) -> (Layout, Option<Layout>) {
    match mode {
        "duplicate" => (Layout::Full, Some(Layout::Full)),
        "extend" => (Layout::Span, Some(Layout::Span)),
        "empty" => (Layout::Full, Some(Layout::Empty)),
        _ => (Layout::Full, None),
    }
}

/// Привести окна панели к режиму из конфига и текущим мониторам. Окна, которые уже стоят на нужном
/// мониторе, не пересоздаются (перезагрузка конфига не мигает), лишние закрываются, недостающие создаются.
unsafe fn sync_bars() {
    let main = MAIN.get();
    let mode = with_app(|a| a.bar.monitors.other.clone()).unwrap_or_default();
    let (main_layout, other_layout) = mode_layouts(&mode);
    let mons = monitors();
    let primary = mons.iter().find(|m| m.1).map(|m| m.0).unwrap_or(RECT {
        left: 0,
        top: 0,
        right: unsafe { GetSystemMetrics(SM_CXSCREEN) },
        bottom: unsafe { GetSystemMetrics(SM_CYSCREEN) },
    });
    let wanted: Vec<RECT> = match other_layout {
        Some(_) => mons.iter().filter(|m| !m.1).map(|m| m.0).collect(),
        None => Vec::new(),
    };
    // Основное окно — всегда на основном мониторе.
    let old = all_bars();
    let mut keep = vec![BarWin { hwnd: main, mon: primary, layout: main_layout }];
    let mut close = Vec::new();
    for w in old.iter().filter(|w| w.hwnd != main) {
        let still = wanted.iter().any(|r| rect_eq(r, &w.mon)) && !keep.iter().any(|k| rect_eq(&k.mon, &w.mon));
        match (still, other_layout) {
            (true, Some(l)) => keep.push(BarWin { layout: l, ..*w }),
            _ => close.push(w.hwnd),
        }
    }
    let missing: Vec<RECT> = wanted.into_iter().filter(|r| !keep.iter().any(|k| rect_eq(&k.mon, r))).collect();
    BARS.with_borrow_mut(|b| *b = keep);
    unsafe {
        for h in close {
            DestroyWindow(h);
        }
        for r in missing {
            let hwnd = create_bar_window();
            if hwnd.is_null() {
                continue;
            }
            BARS.with_borrow_mut(|b| b.push(BarWin { hwnd, mon: r, layout: other_layout.unwrap_or(Layout::Empty) }));
            register_bar(hwnd);
        }
        for w in all_bars() {
            appbar_place(w.hwnd);
            apply_backdrop(w.hwnd);
        }
        invalidate_all();
    }
}

/// Окно панели без места на экране: его ставит register_bar.
unsafe fn create_bar_window() -> HWND {
    unsafe {
        let class = wide("TopbarWindow");
        let title = wide("topbar");
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            class.as_ptr(), title.as_ptr(), WS_POPUP,
            0, 0, 0, 0, null_mut(), null_mut(), GetModuleHandleW(null()), null(),
        )
    }
}

/// Зарегистрировать окно как AppBar, поставить на его монитор и показать.
unsafe fn register_bar(hwnd: HWND) {
    unsafe {
        let mut abd = appbar_data(hwnd);
        abd.uCallbackMessage = WM_APPBAR;
        SHAppBarMessage(ABM_NEW, &mut abd);
        appbar_place(hwnd);
        apply_backdrop(hwnd);
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static CONFIG_FP: Cell<u64> = const { Cell::new(0) };
    static WATCH: RefCell<Option<watch::Watch>> = const { RefCell::new(None) };
    /// Календарь после клика по часам: (центр часов по x, сколько тиков прошло).
    static CALENDAR: Cell<Option<(i32, u32)>> = const { Cell::new(None) };
}

const CALENDAR_TIMER: usize = 0xFFFD;
/// Горячий угол: курсор в углу, ждём задержку.
const HOT_TIMER: usize = 0xFFFC;
/// WM_MOUSELEAVE: в windows-sys лежит в Win32_UI_Controls, который не подключён — число из WinUser.h.
const WM_MOUSELEAVE_: u32 = 0x02A3;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};

#[derive(Clone, Copy, PartialEq)]
enum Corner {
    TopLeft,
    TopRight,
}

thread_local! {
    /// Угол, в котором сейчас курсор (ждём задержку или уже сработали).
    static HOT: Cell<Option<Corner>> = const { Cell::new(None) };
    /// Действие в этом углу уже выполнено — повторно только после выхода из угла.
    static HOT_DONE: Cell<bool> = const { Cell::new(false) };
}

/// В каком углу курсор: точка (x, y) в клиентских координатах панели, угол — 2 физических пикселя.
unsafe fn corner_at(hwnd: HWND, x: i32, y: i32) -> Option<Corner> {
    let mut r: RECT = unsafe { zeroed() };
    unsafe { GetClientRect(hwnd, &mut r) };
    // При нескольких окнах углы — только внешние: левый у крайнего левого окна, правый у крайнего правого.
    // На стыке мониторов курсор не упирается, там угла нет.
    let bars = all_bars();
    let me = bars.iter().find(|w| w.hwnd == hwnd).map(|w| w.mon);
    let leftmost = me.is_none_or(|m| bars.iter().all(|w| w.mon.left >= m.left));
    let rightmost = me.is_none_or(|m| bars.iter().all(|w| w.mon.right <= m.right));
    if y > 1 {
        None
    } else if x <= 1 && leftmost {
        Some(Corner::TopLeft)
    } else if x >= r.right - 2 && rightmost {
        Some(Corner::TopRight)
    } else {
        None
    }
}

/// Курсор над панелью сдвинулся: вошёл в угол — завести таймер задержки, ушёл — сбросить.
unsafe fn hot_corner_move(hwnd: HWND, x: i32, y: i32) {
    let corner = unsafe { corner_at(hwnd, x, y) };
    if corner == HOT.get() {
        return;
    }
    unsafe { KillTimer(hwnd, HOT_TIMER) };
    HOT.set(corner);
    HOT_DONE.set(false);
    let Some(c) = corner else { return };
    let (action, delay) = with_app(|a| {
        let h = &a.bar.hot_corners;
        let act = if !h.enabled {
            String::new()
        } else if c == Corner::TopLeft {
            h.top_left.clone()
        } else {
            h.top_right.clone()
        };
        (act, h.delay)
    })
    .unwrap_or_default();
    if action.trim().is_empty() {
        return;
    }
    unsafe {
        SetTimer(hwnd, HOT_TIMER, delay.max(USER_TIMER_MINIMUM), None);
        // Чтобы узнать об уходе курсора с панели (WM_MOUSELEAVE).
        let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
        TrackMouseEvent(&mut t);
    }
}

/// Задержка вышла: курсор всё ещё в углу — выполнить действие.
unsafe fn hot_corner_fire(hwnd: HWND) {
    unsafe { KillTimer(hwnd, HOT_TIMER) };
    let Some(c) = HOT.get() else { return };
    if HOT_DONE.get() {
        return;
    }
    let mut pt: POINT = unsafe { zeroed() };
    unsafe {
        GetCursorPos(&mut pt);
        ScreenToClient(hwnd, &mut pt);
    }
    if unsafe { corner_at(hwnd, pt.x, pt.y) } != Some(c) {
        HOT.set(None);
        return;
    }
    HOT_DONE.set(true);
    let action = with_app(|a| {
        let h = &a.bar.hot_corners;
        if !h.enabled {
            String::new()
        } else if c == Corner::TopLeft {
            h.top_left.clone()
        } else {
            h.top_right.clone()
        }
    })
    .unwrap_or_default();
    match action.trim() {
        "" => {}
        "task_view" => actions::task_view(),
        cmd => {
            if let Err(e) = actions::run(hwnd, cmd) {
                with_app(|a| a.flash = Some(trf!("горячий угол: {e}", "hot corner: {e}")));
                unsafe {
                    SetTimer(hwnd, FLASH_TIMER, FLASH_MS, None);
                    invalidate_all();
                }
            }
        }
    }
}
const CALENDAR_TICK_MS: u32 = 15;
/// Сколько тиков следить за календарём: Windows может вернуть окно вниз после анимации появления.
const CALENDAR_TICKS: u32 = 100;

thread_local! {
    static BAR: Cell<HWND> = const { Cell::new(null_mut()) };
    /// Окно календаря и подписка на его события, пока он открывается.
    static CAL_HWND: Cell<HWND> = const { Cell::new(null_mut()) };
    static CAL_HOOK: Cell<HWINEVENTHOOK> = const { Cell::new(null_mut()) };
}

/// Поставить календарь под часы панели, если он не там.
unsafe fn move_calendar(cal: HWND) {
    let Some((center, _)) = CALENDAR.get() else { return };
    let bar = BAR.get();
    unsafe {
        let (mut cr, mut br): (RECT, RECT) = (zeroed(), zeroed());
        GetWindowRect(cal, &mut cr);
        GetWindowRect(bar, &mut br);
        let w = cr.right - cr.left;
        if w < 50 {
            return; // ещё не развёрнут (скрытое окно 1×1)
        }
        let x = (center - w / 2).clamp(br.left, br.right - w);
        let y = br.bottom;
        if cr.left != x || cr.top != y {
            SetWindowPos(cal, null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
}

/// События процесса ShellExperienceHost, пока открывается календарь. Окно календаря Windows создаёт
/// заново при каждом открытии: как только оно появилось — отключаем ему анимацию появления
/// (иначе она проигрывается внизу, где Windows его открыла) и ставим под часы панели.
unsafe extern "system" fn calendar_event(_: HWINEVENTHOOK, _event: u32, hwnd: HWND, id_object: i32, _: i32, _: u32, _: u32) {
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    if id_object != 0 /* OBJID_WINDOW */ || !actions::is_calendar_window(hwnd) {
        return;
    }
    unsafe {
        if CAL_HWND.get() != hwnd {
            CAL_HWND.set(hwnd);
            let off: BOOL = 1;
            DwmSetWindowAttribute(hwnd, 3 /* DWMWA_TRANSITIONS_FORCEDISABLED */, &off as *const _ as _, 4);
        }
        move_calendar(hwnd);
    }
}

unsafe fn open_calendar(hwnd: HWND, center: i32) {
    use windows_sys::Win32::UI::Accessibility::SetWinEventHook;
    BAR.set(hwnd);
    CALENDAR.set(Some((center, 0)));
    unsafe {
        // Подписка до нажатия, на весь процесс: окна календаря ещё нет.
        if CAL_HOOK.get().is_null() {
            if let Some(pid) = actions::shell_experience_pid() {
                // EVENT_OBJECT_CREATE .. EVENT_OBJECT_UNCLOAKED.
                let hook = SetWinEventHook(0x8000, 0x8018, null_mut(), Some(calendar_event), pid, 0, 0 /* WINEVENT_OUTOFCONTEXT */);
                CAL_HOOK.set(hook);
            }
        }
        actions::calendar();
        // Таймер — запасной путь (если подписка не встала) и снятие подписки через CALENDAR_TICKS.
        SetTimer(hwnd, CALENDAR_TIMER, CALENDAR_TICK_MS, None);
    }
}

/// Тик после клика по часам: запасной перенос и снятие подписки по истечении времени.
unsafe fn place_calendar(hwnd: HWND) {
    use windows_sys::Win32::UI::Accessibility::UnhookWinEvent;
    let Some((center, ticks)) = CALENDAR.get() else {
        unsafe { KillTimer(hwnd, CALENDAR_TIMER) };
        return;
    };
    if ticks >= CALENDAR_TICKS {
        CALENDAR.set(None);
        unsafe {
            KillTimer(hwnd, CALENDAR_TIMER);
            let hook = CAL_HOOK.replace(null_mut());
            if !hook.is_null() {
                UnhookWinEvent(hook);
            }
            CAL_HWND.set(null_mut());
        }
        return;
    }
    CALENDAR.set(Some((center, ticks + 1)));
    if let Some(cal) = actions::find_calendar(false) {
        unsafe { move_calendar(cal) };
    }
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with_borrow_mut(|a| a.as_mut().map(f))
}

fn load_app() -> App {
    config::ensure_defaults();
    let mut errors = Vec::new();
    let (bar, err) = config::load_bar_lenient();
    errors.extend(err);
    let taskbar = theme::taskbar();
    let look = make_look(&bar, &taskbar, &mut errors);

    let mut modules = Vec::new();
    let mut zones: [Vec<usize>; 3] = Default::default();
    let lists = [&bar.zones.left, &bar.zones.center, &bar.zones.right];
    for (z, names) in lists.into_iter().enumerate() {
        for name in names {
            match config::load_module(name).and_then(|cfg| Module::new(name, cfg)) {
                Ok(m) => {
                    zones[z].push(modules.len());
                    modules.push(m);
                }
                Err(e) => errors.push(e),
            }
        }
    }
    App { bar, taskbar, look, modules, zones, errors, flash: None, hits: Vec::new(), slots: Vec::new() }
}

/// Оформление панели: конфиг поверх вида панели задач.
fn make_look(bar: &Bar, taskbar: &Taskbar, errors: &mut Vec<String>) -> Look {
    let mut color = |field: &str, v: &Option<String>, fallback: u32| match v {
        Some(s) => parse_color(s).unwrap_or_else(|e| {
            errors.push(format!("{field}: {e}"));
            fallback
        }),
        None => fallback,
    };
    let bg = color("background", &bar.background, taskbar.color);
    let fg = color("foreground", &bar.foreground, if taskbar.light { 0x0000_0000 } else { 0x00FF_FFFF });
    let acrylic = bar.backdrop.as_deref() != Some("blur");
    // Эффекты прозрачности Windows выключены — панель сплошная, как панель задач, даже если в конфиге
    // задан opacity: он действует только при включённой прозрачности.
    let opacity = match (taskbar.transparent, acrylic) {
        (false, _) => 1.0,
        (true, true) => bar.opacity.unwrap_or(TASKBAR_OPACITY_ACRYLIC),
        (true, false) => bar.opacity.unwrap_or(TASKBAR_OPACITY),
    };
    let (sys_face, sys_pt) = theme::system_font();
    Look {
        font: bar.font.clone().unwrap_or(sys_face),
        font_pt: bar.font_size.unwrap_or(sys_pt),
        icon_epx: bar.icon_size.unwrap_or(16.0).clamp(8.0, 64.0),
        icon_font: bar.icon_font.clone().unwrap_or_else(|| icons::LUCIDE_FAMILY.to_string()),
        height_dip: bar.height,
        bg,
        fg,
        alpha: (opacity.clamp(0.0, 1.0) * 255.0).round() as u8,
        blur: bar.blur.unwrap_or(taskbar.transparent),
        acrylic,
        backdrop: bar.backdrop.clone().unwrap_or_default(),
    }
}

// ---------- Окно, AppBar, фон ----------

unsafe fn dpi(hwnd: HWND) -> i32 {
    unsafe { GetDpiForWindow(hwnd) as i32 }
}

fn scale(v: i32, dpi: i32) -> i32 {
    v * dpi / 96
}

unsafe fn appbar_data(hwnd: HWND) -> APPBARDATA {
    unsafe {
        let mut abd: APPBARDATA = zeroed();
        abd.cbSize = size_of::<APPBARDATA>() as u32;
        abd.hWnd = hwnd;
        abd
    }
}

/// Высота панели в физических пикселях.
unsafe fn bar_height(hwnd: HWND) -> i32 {
    let d = unsafe { dpi(hwnd) };
    with_app(|a| match a.look.height_dip {
        Some(h) => scale(h, d),
        None => a.taskbar.thickness / 2,
    })
    .unwrap_or(scale(24, d))
    .max(8)
}

/// Запросить у системы место сверху своего монитора и встать в него.
unsafe fn appbar_place(hwnd: HWND) {
    unsafe {
        let h = bar_height(hwnd);
        let mut abd = appbar_data(hwnd);
        abd.uEdge = ABE_TOP;
        let mon = bar_of(hwnd).map(|w| w.mon).unwrap_or(RECT { left: 0, top: 0, right: GetSystemMetrics(SM_CXSCREEN), bottom: 0 });
        abd.rc = RECT { left: mon.left, top: mon.top, right: mon.right, bottom: mon.top + h };
        SHAppBarMessage(ABM_QUERYPOS, &mut abd);
        abd.rc.bottom = abd.rc.top + h;
        SHAppBarMessage(ABM_SETPOS, &mut abd);
        let rc = abd.rc;
        SetWindowPos(hwnd, HWND_TOPMOST, rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top, SWP_NOACTIVATE);
    }
}

#[repr(C)]
struct AccentPolicy {
    state: i32,
    flags: i32,
    gradient: u32,
    animation: i32,
}

#[repr(C)]
struct CompositionData {
    attribute: i32,
    data: *mut c_void,
    size: usize,
}

const WCA_ACCENT_POLICY: i32 = 19;
const ACCENT_DISABLED: i32 = 0;
/// Акрил: размытие + подмешивание яркости фона + шум — так выглядит панель задач Windows 10.
/// Обычное размытие (3) без шума и заметно темнее под той же заливкой.
const ACCENT_ENABLE_ACRYLICBLURBEHIND: i32 = 4;
const ACCENT_ENABLE_BLURBEHIND: i32 = 3;


/// Недокументированный SetWindowCompositionAttribute — им же размывают фон панели задач и TranslucentTB.
/// gradient — оттенок акрила, 0xAABBGGRR.
unsafe fn set_accent(hwnd: HWND, state: i32, gradient: u32) {
    unsafe { set_accent_flags(hwnd, state, 0, gradient) }
}

/// Акрил: (оттенок акрила, заливка панели, флаги accent), 0–255.
/// Весь цвет — в заливке самой панели, акрил без своего оттенка. Проверено жестом смены стола
/// на тачпаде (02.12.26): Windows на время жеста снимает акрил; с заливкой панель остаётся
/// тёмной, как панель задач. Варианты «цвет в оттенке акрила», «поровну» и «флаг 2» во время жеста
/// становились почти прозрачными.
fn acrylic_parts(_mode: &str, alpha: u8) -> (u8, u8, i32) {
    (0, alpha, 0)
}

unsafe fn set_accent_flags(hwnd: HWND, state: i32, flags: i32, gradient: u32) {
    type F = unsafe extern "system" fn(HWND, *mut CompositionData) -> BOOL;
    unsafe {
        let user32 = GetModuleHandleW(wide("user32.dll").as_ptr());
        let Some(p) = GetProcAddress(user32, c"SetWindowCompositionAttribute".as_ptr() as *const u8) else { return };
        let f: F = std::mem::transmute(p);
        let mut accent = AccentPolicy { state, flags, gradient, animation: 0 };
        let mut data = CompositionData {
            attribute: WCA_ACCENT_POLICY,
            data: &mut accent as *mut _ as *mut c_void,
            size: size_of::<AccentPolicy>(),
        };
        f(hwnd, &mut data);
    }
}

/// Прозрачность фона: с размытием — через accent, без размытия — пустой регион DwmEnableBlurBehindWindow
/// (DWM тогда учитывает альфу пикселей, но ничего не размывает).
unsafe fn apply_backdrop(hwnd: HWND) {
    let (alpha, blur, acrylic, bg, mode) =
        with_app(|a| (a.look.alpha, a.look.blur, a.look.acrylic, a.look.bg, a.look.backdrop.clone())).unwrap_or((255, false, true, 0, String::new()));
    unsafe {
        if blur && acrylic {
            // Цвет — заливкой самой панели (paint), см. acrylic_parts.
            let (tint, _, flags) = acrylic_parts(&mode, alpha);
            set_accent_flags(hwnd, ACCENT_ENABLE_ACRYLICBLURBEHIND, flags, (tint as u32) << 24 | (bg & 0x00FF_FFFF));
            let bb = DWM_BLURBEHIND { dwFlags: DWM_BB_ENABLE, fEnable: 0, hRgnBlur: null_mut(), fTransitionOnMaximized: 0 };
            DwmEnableBlurBehindWindow(hwnd, &bb);
        } else if blur {
            set_accent(hwnd, ACCENT_ENABLE_BLURBEHIND, 0);
            let bb = DWM_BLURBEHIND { dwFlags: DWM_BB_ENABLE, fEnable: 0, hRgnBlur: null_mut(), fTransitionOnMaximized: 0 };
            DwmEnableBlurBehindWindow(hwnd, &bb);
        } else {
            set_accent(hwnd, ACCENT_DISABLED, 0);
            let rgn = CreateRectRgn(0, 0, -1, -1);
            let bb = DWM_BLURBEHIND {
                dwFlags: DWM_BB_ENABLE | DWM_BB_BLURREGION,
                fEnable: (alpha < 255) as BOOL,
                hRgnBlur: rgn,
                fTransitionOnMaximized: 0,
            };
            DwmEnableBlurBehindWindow(hwnd, &bb);
            DeleteObject(rgn);
        }
    }
}

// ---------- Таймеры и перезагрузка ----------

/// Общий такт модулей: один таймер на всю панель вместо таймера на каждый модуль, чтобы процессор
/// просыпался раз за такт, а не по разу на модуль, и панель перерисовывалась один раз за такт.
/// Такт — самый короткий интервал среди модулей; модуль обновляется каждый N-й такт,
/// N = его интервал / такт (округлённо). Рабочие столы и приватность обновляются по уведомлениям
/// из реестра, в такт они входят, только если уведомления не работают.
const TICK_TIMER: usize = 0xFFFB;
/// Как часто проверять, на каких столах есть окна (модуль desktops), мс.
const OCCUPANCY_MS: u32 = 2000;

struct Tick {
    /// Для каждого модуля: каждый какой такт его обновлять; None — модуль обновляется не по такту.
    every: Vec<Option<u64>>,
    /// Сколько тактов прошло.
    count: u64,
}

thread_local! {
    static TICK: RefCell<Tick> = const { RefCell::new(Tick { every: Vec::new(), count: 0 }) };
}

/// Разложить интервалы модулей по общему такту: (такт, делитель каждого модуля).
fn tick_plan(intervals: &[Option<u32>]) -> (u32, Vec<Option<u64>>) {
    let Some(base) = intervals.iter().flatten().copied().min() else { return (0, vec![None; intervals.len()]) };
    let every = intervals
        .iter()
        .map(|ms| ms.map(|ms| ((ms as u64 + base as u64 / 2) / base as u64).max(1)))
        .collect();
    (base, every)
}

unsafe fn start_module_timers(hwnd: HWND) {
    let (desktops_ok, privacy_ok) = WATCH.with_borrow(|w| w.as_ref().map_or((false, false), |w| (w.desktops_ok, w.privacy_ok)));
    let intervals = with_app(|a| {
        a.modules
            .iter()
            .map(|m| match () {
                // Столы переключаются по уведомлению из реестра, а окна на них — только опросом:
                // открыли, закрыли или перетащили окно — реестр не меняется.
                _ if desktops_ok && m.is_desktops() => Some(OCCUPANCY_MS),
                _ if privacy_ok && m.is_privacy() => None,
                _ => Some(m.interval),
            })
            .collect::<Vec<_>>()
    })
    .unwrap_or_default();
    let (base, every) = tick_plan(&intervals);
    TICK.with_borrow_mut(|t| *t = Tick { every, count: 0 });
    unsafe { KillTimer(hwnd, TICK_TIMER) };
    if base > 0 {
        // Допуск: Windows может сдвинуть срабатывание на столько мс, чтобы совместить его с чужими
        // таймерами и не будить процессор лишний раз. Microsoft советует от 32 мс, лучше кратно 50.
        let tolerance = if base >= 1000 { 100 } else { base / 10 };
        unsafe { SetCoalescableTimer(hwnd, TICK_TIMER, base, None, tolerance) };
    }
}

/// Такт: обновить модули, чья очередь подошла, и перерисовать панель один раз, если что-то изменилось.
unsafe fn on_tick() {
    let due: Vec<usize> = TICK.with_borrow_mut(|t| {
        t.count += 1;
        let c = t.count;
        t.every.iter().enumerate().filter(|(_, e)| e.is_some_and(|e| c % e == 0)).map(|(i, _)| i).collect()
    });
    if due.is_empty() {
        return;
    }
    let changed = with_app(|a| due.iter().fold(false, |c, &i| a.modules.get_mut(i).is_some_and(|m| if stats::on() { let n = format!("m.{}", m.name); stats::time(&n, || m.update()) } else { m.update() }) | c));
    if changed == Some(true) {
        unsafe { invalidate_all() };
    }
}

/// Конфиг на диске или оформление панели задач изменились — перечитать и перестроить панель.
unsafe fn reload_if_changed(_from: HWND) {
    // Таймеры модулей живут на основном окне, откуда бы ни пришло уведомление.
    let hwnd = MAIN.get();
    let fp = config::fingerprint();
    let tb = theme::taskbar();
    if fp == CONFIG_FP.get() && with_app(|a| a.taskbar == tb) == Some(true) {
        return;
    }
    // Конфиг тот же, сменилась только тема (цвет, светлая/тёмная, акцент, прозрачность): пересчитать
    // оформление и перерисовать. Полная перезагрузка заново создаёт все модули — это секунды,
    // и панель заметно отставала от панели задач.
    if fp == CONFIG_FP.get() && with_app(|a| a.thickness_same(&tb)) == Some(true) {
        with_app(|a| {
            let mut errors = Vec::new();
            a.look = make_look(&a.bar, &tb, &mut errors);
            a.taskbar = tb;
        });
        // Без sync_bars: она ставит окна на место через SHAppBarMessage — синхронный запрос к Explorer,
        // а он во время смены темы сам занят перекраской и отвечает с задержкой в секунды.
        unsafe {
            for w in all_bars() {
                apply_backdrop(w.hwnd);
            }
            invalidate_all();
        }
        return;
    }
    CONFIG_FP.set(fp);
    unsafe { KillTimer(hwnd, TICK_TIMER) };
    let app = load_app();
    APP.with_borrow_mut(|a| *a = Some(app));
    unsafe {
        start_module_timers(hwnd);
        // Режим мониторов мог смениться: окна на остальных мониторах создаются или закрываются здесь же,
        // заодно все окна встают на место и получают новый фон.
        sync_bars();
    }
}

// ---------- Рисование (GDI+ в 32-битный буфер с альфой) ----------

/// COLORREF 0x00BBGGRR + альфа -> ARGB 0xAARRGGBB.
fn argb(color: u32, alpha: u8) -> u32 {
    (alpha as u32) << 24 | (color & 0xFF) << 16 | (color & 0xFF00) | (color >> 16 & 0xFF)
}

/// Фигуры рисует GDI+ (сглаживание, альфа), текст — обычный GDI с ClearType, как панель задач и TrafficMonitor.
/// GDI пишет буквы с нулевой альфой, поэтому текст откладывается и рисуется последним, а потом
/// пиксели с нулевой альфой (это ровно то, что нарисовал GDI) делаются непрозрачными.
struct Painter {
    g: *mut gp::GpGraphics,
    hdc: HDC,
    /// [текст, значки (icon_font, по умолчанию встроенный Lucide), значки Segoe UI Symbol,
    ///  значки вдвое меньше — вложенная часть составных значков (icons::composed)]
    fonts: [HFONT; 4],
    old_font: HGDIOBJ,
    texts: RefCell<Vec<(i32, i32, Vec<u16>, u32, usize)>>,
    /// Размер значка в пикселях — для своих значков (icons::drawn), которые рисуются чертами.
    icon_px: f32,
}

thread_local! {
    /// Размеры значков (рисунок символа по GetGlyphOutlineW) между кадрами: значки почти не меняются,
    /// а спрашивать растеризатор шрифта на каждый кадр дорого. Ключ: (шрифт, символ, высота панели;
    /// -1 — горизонталь). Сбрасывается, когда меняются шрифты или их размер (подпись не совпала).
    static GLYPHS: RefCell<(String, std::collections::HashMap<(usize, u16, i32), (i32, i32, f32)>)> =
        RefCell::new((String::new(), std::collections::HashMap::new()));
}

const FONT_TEXT: usize = 0;
/// Шрифт вложенной части составного значка: icon_font, размер — доля от значка.
const FONT_SMALL: usize = 3;
const SMALL_K: f32 = 0.5;

fn icon_font(icon: &modules::Icon) -> usize {
    if icon.symbol { 2 } else { 1 }
}

unsafe fn make_font(face: &str, em_px: f32) -> HFONT {
    unsafe {
        CreateFontW(
            -(em_px.round() as i32), 0, 0, 0, FW_NORMAL as i32, 0, 0, 0,
            DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32, (DEFAULT_PITCH | FF_DONTCARE) as u32, wide(face).as_ptr(),
        )
    }
}

impl Painter {
    unsafe fn new(g: *mut gp::GpGraphics, hdc: HDC, face: &str, em_px: f32, icon_face: &str, icon_px: f32, errors: &mut Vec<String>) -> Self {
        unsafe {
            // GDI молча подменяет неизвестный шрифт — проверяем наличие через GDI+.
            let mut family = null_mut();
            let face = if gp::GdipCreateFontFamilyFromName(wide(face).as_ptr(), null_mut(), &mut family) != 0 {
                errors.push(trf!("шрифт «{face}» не найден", "font \"{face}\" not found"));
                "Segoe UI"
            } else {
                gp::GdipDeleteFontFamily(family);
                face
            };
            let fonts = [
                make_font(face, em_px),
                make_font(icon_face, icon_px),
                make_font("Segoe UI Symbol", icon_px), // погода: дождь, снег, гроза, туман
                make_font(icon_face, icon_px * SMALL_K),
            ];
            let old_font = SelectObject(hdc, fonts[FONT_TEXT]);
            let sig = format!("{face}|{em_px}|{icon_face}|{icon_px}");
            GLYPHS.with_borrow_mut(|c| {
                if c.0 != sig {
                    *c = (sig, Default::default());
                }
            });
            Painter { g, hdc, fonts, old_font, texts: RefCell::new(Vec::new()), icon_px }
        }
    }

    /// Ширина и высота строки шрифта font, пиксели.
    unsafe fn measure_in(&self, font: usize, t: &[u16]) -> (f32, f32) {
        unsafe {
            SelectObject(self.hdc, self.fonts[font]);
            let mut sz: SIZE = zeroed();
            GetTextExtentPoint32W(self.hdc, t.as_ptr(), t.len() as i32, &mut sz);
            SelectObject(self.hdc, self.fonts[FONT_TEXT]);
            (sz.cx as f32, sz.cy as f32)
        }
    }

    /// Где у значка реальные линии: (отступ слева от точки рисования, ширина рисунка), пиксели.
    /// У значков Lucide поля по бокам разные (Bluetooth узкий, процессор широкий), поэтому промежутки
    /// между модулями считаются от рисунка, а не от ширины символа. Не значок одним символом — по ширине.
    unsafe fn ink(&self, font: usize, t: &[u16]) -> (i32, i32) {
        if t.len() == 1 && crate::icons::drawn(t[0]).is_some() {
            return (0, self.icon_px.round() as i32);
        }
        // Составной значок занимает место основного символа.
        if let Some((base, ..)) = (t.len() == 1).then(|| crate::icons::composed(t[0])).flatten() {
            return unsafe { self.ink(font, &[base]) };
        }
        if t.len() == 1 {
            if let Some(v) = GLYPHS.with_borrow(|c| c.1.get(&(font, t[0], -1)).copied()) {
                return (v.0, v.1);
            }
            let r = unsafe { self.ink_raw(font, t) };
            GLYPHS.with_borrow_mut(|c| c.1.insert((font, t[0], -1), (r.0, r.1, 0.0)));
            return r;
        }
        unsafe { self.ink_raw(font, t) }
    }

    unsafe fn ink_raw(&self, font: usize, t: &[u16]) -> (i32, i32) {
        unsafe {
            let fallback = (0, self.measure_in(font, t).0.ceil() as i32);
            if t.len() != 1 {
                return fallback;
            }
            SelectObject(self.hdc, self.fonts[font]);
            let mut gm: GLYPHMETRICS = zeroed();
            let one = FIXED { fract: 0, value: 1 };
            let mat = MAT2 { eM11: one, eM12: FIXED { fract: 0, value: 0 }, eM21: FIXED { fract: 0, value: 0 }, eM22: one };
            let r = GetGlyphOutlineW(self.hdc, t[0] as u32, GGO_METRICS, &mut gm, 0, null_mut(), &mat);
            SelectObject(self.hdc, self.fonts[FONT_TEXT]);
            if r == GDI_ERROR as u32 || gm.gmBlackBoxX == 0 {
                return fallback;
            }
            (gm.gmptGlyphOrigin.x, gm.gmBlackBoxX as i32)
        }
    }

    /// Где по высоте рисовать символ, чтобы его реальные линии встали ровно посередине панели высотой h.
    /// Строка шрифта (как раньше) ставит рисунок Lucide на 1,5 px ниже центра: у него разные поля сверху и снизу.
    /// Для текста передавать «0»: тогда по центру встают цифры. Не один символ — по высоте строки.
    unsafe fn ink_y(&self, font: usize, t: &[u16], h: i32) -> f32 {
        if t.len() == 1 && crate::icons::drawn(t[0]).is_some() {
            return ((h as f32 - self.icon_px) / 2.0).round();
        }
        if let Some((base, ..)) = (t.len() == 1).then(|| crate::icons::composed(t[0])).flatten() {
            return unsafe { self.ink_y(font, &[base], h) };
        }
        if t.len() == 1 {
            if let Some(v) = GLYPHS.with_borrow(|c| c.1.get(&(font, t[0], h)).copied()) {
                return v.2;
            }
            let y = unsafe { self.ink_y_raw(font, t, h) };
            GLYPHS.with_borrow_mut(|c| c.1.insert((font, t[0], h), (0, 0, y)));
            return y;
        }
        unsafe { self.ink_y_raw(font, t, h) }
    }

    unsafe fn ink_y_raw(&self, font: usize, t: &[u16], h: i32) -> f32 {
        unsafe {
            let cell = ((h as f32 - self.measure_in(font, t).1) / 2.0).round();
            if t.len() != 1 {
                return cell;
            }
            SelectObject(self.hdc, self.fonts[font]);
            let mut tm: TEXTMETRICW = zeroed();
            GetTextMetricsW(self.hdc, &mut tm);
            let mut gm: GLYPHMETRICS = zeroed();
            let one = FIXED { fract: 0, value: 1 };
            let mat = MAT2 { eM11: one, eM12: FIXED { fract: 0, value: 0 }, eM21: FIXED { fract: 0, value: 0 }, eM22: one };
            let r = GetGlyphOutlineW(self.hdc, t[0] as u32, GGO_METRICS, &mut gm, 0, null_mut(), &mat);
            SelectObject(self.hdc, self.fonts[FONT_TEXT]);
            if r == GDI_ERROR as u32 || gm.gmBlackBoxY == 0 {
                return cell;
            }
            // Верх рисунка внутри строки шрифта: ascent - origin.y.
            let top_in_cell = tm.tmAscent - gm.gmptGlyphOrigin.y;
            ((h - gm.gmBlackBoxY as i32) as f32 / 2.0).round() - top_in_cell as f32
        }
    }

    /// Рисунок символа по высоте внутри строки шрифта: (верх от начала строки, высота), пиксели.
    unsafe fn ink_v(&self, font: usize, c: u16) -> (i32, i32) {
        if let Some(v) = GLYPHS.with_borrow(|g| g.1.get(&(font, c, -2)).copied()) {
            return (v.0, v.1);
        }
        let r = unsafe {
            SelectObject(self.hdc, self.fonts[font]);
            let mut tm: TEXTMETRICW = zeroed();
            GetTextMetricsW(self.hdc, &mut tm);
            let mut gm: GLYPHMETRICS = zeroed();
            let one = FIXED { fract: 0, value: 1 };
            let mat = MAT2 { eM11: one, eM12: FIXED { fract: 0, value: 0 }, eM21: FIXED { fract: 0, value: 0 }, eM22: one };
            let ok = GetGlyphOutlineW(self.hdc, c as u32, GGO_METRICS, &mut gm, 0, null_mut(), &mat) != GDI_ERROR as u32;
            SelectObject(self.hdc, self.fonts[FONT_TEXT]);
            if ok { (tm.tmAscent - gm.gmptGlyphOrigin.y, gm.gmBlackBoxY as i32) } else { (0, tm.tmHeight) }
        };
        GLYPHS.with_borrow_mut(|g| g.1.insert((font, c, -2), (r.0, r.1, 0.0)));
        r
    }

    unsafe fn text(&self, t: &[u16], x: f32, y: f32, color: u32) {
        unsafe { self.text_in(FONT_TEXT, t, x, y, color) }
    }

    unsafe fn text_in(&self, font: usize, t: &[u16], x: f32, y: f32, color: u32) {
        // Свой значок — черты капсулами (GDI+), а не символ шрифта. (x, y) — левый верхний угол клетки значка.
        if let Some(lines) = (t.len() == 1).then(|| crate::icons::drawn(t[0])).flatten() {
            let k = self.icon_px / 24.0;
            for &(x0, x1, gy) in lines {
                unsafe { self.pill(x + (x0 - 1.0) * k, y + (gy - 1.0) * k, (x1 - x0 + 2.0) * k, 2.0 * k, color) };
            }
            return;
        }
        // Составной значок: основной символ как обычно, вложенный — мельче, по центру рисунка основного
        // по горизонтали и на заданной доле его высоты.
        if let Some((base, small, cy)) = (t.len() == 1).then(|| crate::icons::composed(t[0])).flatten() {
            unsafe {
                let (bl, bw) = self.ink(font, &[base]);
                let (bt, bh) = self.ink_v(font, base);
                let (sl, sw) = self.ink(FONT_SMALL, &[small]);
                let (st, sh) = self.ink_v(FONT_SMALL, small);
                let sx = x + bl as f32 + (bw - sw) as f32 / 2.0 - sl as f32;
                let sy = y + bt as f32 + bh as f32 * cy - sh as f32 / 2.0 - st as f32;
                let mut texts = self.texts.borrow_mut();
                texts.push((x.round() as i32, y.round() as i32, vec![base], color, font));
                texts.push((sx.round() as i32, sy.round() as i32, vec![small], color, FONT_SMALL));
            }
            return;
        }
        self.texts.borrow_mut().push((x.round() as i32, y.round() as i32, t.to_vec(), color, font));
    }

    /// Нарисовать отложенный текст поверх фигур.
    unsafe fn flush_text(&self) {
        unsafe {
            gp::GdipFlush(self.g, 1 /* FlushIntentionSync */);
            SetBkMode(self.hdc, TRANSPARENT as i32);
            for (x, y, t, c, f) in self.texts.borrow().iter() {
                SelectObject(self.hdc, self.fonts[*f]);
                SetTextColor(self.hdc, *c);
                TextOutW(self.hdc, *x, *y, t.as_ptr(), t.len() as i32);
            }
            SelectObject(self.hdc, self.fonts[FONT_TEXT]);
            GdiFlush();
        }
    }

    unsafe fn brush(color: u32) -> *mut gp::GpSolidFill {
        let mut b = null_mut();
        unsafe { gp::GdipCreateSolidFill(argb(color, 255), &mut b) };
        b
    }

    unsafe fn circle(&self, x: f32, y: f32, d: f32, color: u32) {
        unsafe {
            let b = Self::brush(color);
            gp::GdipFillEllipse(self.g, b as *mut gp::GpBrush, x, y, d, d);
            gp::GdipDeleteBrush(b as *mut gp::GpBrush);
        }
    }

    unsafe fn pill_path(x: f32, y: f32, w: f32, h: f32) -> *mut gp::GpPath {
        unsafe {
            let mut path = null_mut();
            gp::GdipCreatePath(gp::FillModeAlternate, &mut path);
            gp::GdipAddPathArc(path, x, y, h, h, 90.0, 180.0);
            gp::GdipAddPathArc(path, x + w - h, y, h, h, 270.0, 180.0);
            gp::GdipClosePathFigure(path);
            path
        }
    }

    unsafe fn pill(&self, x: f32, y: f32, w: f32, h: f32, color: u32) {
        unsafe {
            let path = Self::pill_path(x, y, w, h);
            let b = Self::brush(color);
            gp::GdipFillPath(self.g, b as *mut gp::GpBrush, path);
            gp::GdipDeleteBrush(b as *mut gp::GpBrush);
            gp::GdipDeletePath(path);
        }
    }

    /// Контур капсулы (при w == h — кольцо) линией толщиной stroke; линия целиком внутри w×h.
    unsafe fn pill_outline(&self, x: f32, y: f32, w: f32, h: f32, color: u32, stroke: f32) {
        unsafe {
            let s = stroke / 2.0;
            let path = Self::pill_path(x + s, y + s, w - stroke, h - stroke);
            let mut pen = null_mut();
            gp::GdipCreatePen1(argb(color, 255), stroke, 2 /* UnitPixel */, &mut pen);
            gp::GdipDrawPath(self.g, pen, path);
            gp::GdipDeletePen(pen);
            gp::GdipDeletePath(path);
        }
    }
}

impl Drop for Painter {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.hdc, self.old_font);
            for f in self.fonts {
                DeleteObject(f);
            }
        }
    }
}

enum Item {
    /// icon: (символ, шрифт), igap — отступ между значком и текстом.
    Text { module: Option<usize>, icon: Option<(Vec<u16>, usize)>, igap: i32, text: Vec<u16>, color: u32 },
    /// stroke — толщина линии значков (Lucide: 2 из 24), чтобы кольца совпадали с ними.
    /// occupied — бит i: на столе i есть окна (такая точка заливается, у остальных — кольцо).
    Dots { module: usize, count: usize, current: usize, occupied: u64, dot: i32, active: i32, gap: i32, color: u32, inactive: u32, kind: modules::DotKind, stroke: f32 },
    /// Батарея: [время работы] значок [процент]. Значок из шрифта значков, при низком заряде красный.
    Battery { module: usize, lead: (Vec<u16>, usize), glyph: Vec<u16>, glyph_color: u32, text: Vec<u16>, color: u32, gap: i32 },
    /// Значки из шрифта значков подряд, у каждого свой цвет.
    Glyphs { module: usize, glyphs: Vec<(Vec<u16>, u32)>, gap: i32 },
}

const FONT_ICON: usize = 1;
/// Отступы, epx, от линий рисунка значка (см. Painter::ink): значок — текст, значки в группе.
/// ICON_GAP 6 — как было на глаз раньше, когда отступ 4 мерился от ширины символа с его полем.
const ICON_GAP: i32 = 6;
const GLYPHS_GAP: i32 = 8;

/// Шаблон места под текст: цифры как «0», первое число не короче двух цифр.
/// «6 %» держит место как «00 %» — соседи не прыгают, пока число в пределах двух цифр.
fn slot_template(t: &[u16]) -> Vec<u16> {
    let is_digit = |c: u16| (b'0' as u16..=b'9' as u16).contains(&c);
    let mut out = Vec::with_capacity(t.len() + 1);
    let mut padded = false;
    let mut i = 0;
    while i < t.len() {
        if is_digit(t[i]) {
            let start = i;
            while i < t.len() && is_digit(t[i]) {
                i += 1;
            }
            let run = i - start;
            if !padded && run < 2 {
                out.extend(std::iter::repeat_n(b'0' as u16, 2 - run));
            }
            padded = true;
            out.extend(std::iter::repeat_n(b'0' as u16, run));
        } else {
            out.push(t[i]);
            i += 1;
        }
    }
    out
}

impl Item {
    /// Модуль, которому держим постоянную ширину (текстовые и батарея). Точки и группы значков
    /// меняют ширину осмысленно (столов стало меньше, устройство освободилось) — им не держим.
    fn slot_module(&self) -> Option<usize> {
        match self {
            Item::Text { module, .. } => *module,
            Item::Battery { module, .. } => Some(*module),
            _ => None,
        }
    }

    unsafe fn width(&self, p: &Painter) -> i32 {
        unsafe { self.width_as(p, false) }
    }

    /// template — ширина по шаблону места под текст (slot_template), а не по нынешнему тексту.
    unsafe fn width_as(&self, p: &Painter, template: bool) -> i32 {
        let tw = |t: &[u16], f: usize| -> i32 {
            let t = if template { slot_template(t) } else { t.to_vec() };
            unsafe { p.measure_in(f, &t).0.ceil() as i32 }
        };
        match self {
            Item::Text { icon, igap, text, .. } => {
                let icon_w = icon.as_ref().map_or(0, |(g, f)| unsafe { p.ink(*f, g).1 } + igap);
                icon_w + tw(text, FONT_TEXT)
            }
            Item::Dots { count, dot, active, gap, .. } => {
                let n = (*count).max(1) as i32;
                active + dot * (n - 1) + gap * (n - 1)
            }
            Item::Battery { lead: (time, lf), glyph, text, gap, .. } => {
                let time_w = if time.is_empty() { 0 } else { tw(time, *lf) + gap };
                let text_w = if text.is_empty() { 0 } else { gap + tw(text, FONT_TEXT) };
                time_w + (unsafe { p.ink(FONT_ICON, glyph).1 }) + text_w
            }
            Item::Glyphs { glyphs, gap, .. } => {
                let w: i32 = glyphs.iter().map(|(g, _)| unsafe { p.ink(FONT_ICON, g).1 }).sum();
                w + gap * (glyphs.len() as i32 - 1).max(0)
            }
        }
    }
}

unsafe fn paint(hwnd: HWND) {
    unsafe {
        let mut lap = stats::Lap::new();
        let mut ps: PAINTSTRUCT = zeroed();
        let wdc = BeginPaint(hwnd, &mut ps);
        let mut rc: RECT = zeroed();
        GetClientRect(hwnd, &mut rc);
        let (w, h) = (rc.right.max(1), rc.bottom.max(1));

        // 32-битный DIB сверху вниз: GDI+ пишет в него альфу, DWM её учитывает.
        let mdc = CreateCompatibleDC(wdc);
        let mut bmi: BITMAPINFO = zeroed();
        bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -h;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;
        let mut bits: *mut c_void = null_mut();
        let dib = CreateDIBSection(mdc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        let old_bmp = SelectObject(mdc, dib);

        let mut bitmap = null_mut();
        gp::GdipCreateBitmapFromScan0(w, h, w * 4, 0xE200B /* PixelFormat32bppPARGB */, bits as *mut u8, &mut bitmap);
        let mut g = null_mut();
        gp::GdipGetImageGraphicsContext(bitmap as *mut gp::GpImage, &mut g);
        gp::GdipSetSmoothingMode(g, gp::SmoothingModeAntiAlias);
        lap.mark("p1.setup");

        // Опорные точки зон в координатах окна: левый край, центр, правый край.
        let win = bar_of(hwnd);
        let layout = win.map_or(Layout::Full, |b| b.layout);
        let (ax_left, ax_center, ax_right) = match (layout, win) {
            (Layout::Span, Some(b)) => {
                let bars = all_bars();
                let left = bars.iter().map(|w| w.mon.left).min().unwrap_or(b.mon.left);
                let right = bars.iter().map(|w| w.mon.right).max().unwrap_or(b.mon.right);
                let main = bars.iter().find(|w| w.hwnd == MAIN.get()).map(|w| w.mon).unwrap_or(b.mon);
                (left - b.mon.left, (main.left + main.right) / 2 - b.mon.left, right - b.mon.left)
            }
            _ => (0, w / 2, w),
        };

        with_app(|app| {
            let d = dpi(hwnd);
            // Альфа фона не ниже 1: нулевая альфа — метка «здесь рисовал GDI» (см. Painter).
            let fill_alpha =
                if app.look.blur && app.look.acrylic { acrylic_parts(&app.look.backdrop, app.look.alpha).1 } else { app.look.alpha }.max(1);
            gp::GdipGraphicsClear(g, argb(app.look.bg, fill_alpha));

            let mut font_errors = Vec::new();
            let p = Painter::new(g, mdc, &app.look.font, app.look.font_pt * d as f32 / 72.0, &app.look.icon_font, app.look.icon_epx * d as f32 / 96.0, &mut font_errors);
            let pad = scale(app.bar.padding, d);
            let gap = scale(app.bar.spacing, d);
            // Текст — по центру цифр (чисел на панели больше всего), значки — по центру их рисунка.
            let y = p.ink_y(FONT_TEXT, &['0' as u16], h);
            lap.mark("p2.fonts");

            let item = |i: &usize| {
                let m = &app.modules[*i];
                let color = m.color.unwrap_or(app.look.fg);
                match &m.content {
                    Content::Text(t) => Item::Text {
                        module: Some(*i),
                        icon: m.icon.as_ref().map(|ic| (ic.glyph.encode_utf16().collect(), icon_font(ic))),
                        igap: scale(ICON_GAP, d),
                        text: t.encode_utf16().collect(),
                        color,
                    },
                    Content::Dots { count, current, accent, occupied } => Item::Dots {
                        module: *i,
                        count: *count,
                        current: *current,
                        occupied: *occupied,
                        dot: scale(m.dots.dot, d),
                        active: scale(m.dots.active_width, d),
                        gap: scale(m.dots.gap, d),
                        color: accent.unwrap_or(color),
                        kind: m.dots.kind,
                        stroke: (app.look.icon_epx * 2.0 / 24.0 * d as f32 / 96.0).max(1.0),
                        inactive: m.dots.inactive_color,
                    },
                    Content::Battery { glyph, low, time, text } => Item::Battery {
                        module: *i,
                        // Перед значком — оставшееся время работы от батареи.
                        lead: (time.as_deref().unwrap_or("").encode_utf16().collect(), FONT_TEXT),
                        glyph: glyph.encode_utf16().collect(),
                        glyph_color: if *low { ERROR_COLOR } else { color },
                        text: text.encode_utf16().collect(),
                        color,
                        gap: scale(ICON_GAP, d),
                    },
                    Content::Glyphs(list) => Item::Glyphs {
                        module: *i,
                        glyphs: list
                            .iter()
                            .map(|(g, c)| (g.encode_utf16().collect(), if *c == modules::FG { color } else { *c }))
                            .collect(),
                        gap: scale(GLYPHS_GAP, d),
                    },
                }
            };
            let mut zones: [Vec<Item>; 3] = [
                app.zones[0].iter().map(item).collect(),
                app.zones[1].iter().map(item).collect(),
                app.zones[2].iter().map(item).collect(),
            ];
            // Модуль с пустым текстом не занимает места (например, power с format_ac = "").
            for z in zones.iter_mut() {
                z.retain(|it| {
                    !matches!(it, Item::Text { text, .. } if text.is_empty())
                        && !matches!(it, Item::Glyphs { glyphs, .. } if glyphs.is_empty())
                });
            }
            // Сообщения — первым элементом левой зоны: сначала временное, потом ошибки конфига.
            let mut errors: Vec<&String> = app.flash.iter().chain(&app.errors).chain(&font_errors).collect();
            if !errors.is_empty() {
                let first = errors.remove(0);
                let more = if errors.is_empty() { String::new() } else { trf!(" (+{} ещё)", " (+{} more)", errors.len()) };
                zones[0].insert(0, Item::Text { module: None, icon: None, igap: 0, text:format!("⚠ {first}{more}").encode_utf16().collect(), color: ERROR_COLOR });
            }

            let mut hits = Vec::new();
            if app.slots.len() != app.modules.len() {
                app.slots = vec![0; app.modules.len()];
            }
            if layout == Layout::Empty {
                zones = Default::default();
            }
            // Сообщение об ошибке бывает длинным: левая зона не заходит на центральную (без центра — на правую),
            // лишнее у сообщения обрезается многоточием.
            let zone_total = |items: &[Item]| -> i32 {
                let ws: i32 = items
                    .iter()
                    .map(|it| {
                        let nw = it.width(&p);
                        match it.slot_module() {
                            Some(_) => nw.max(it.width_as(&p, true)),
                            None => nw,
                        }
                    })
                    .sum();
                ws + gap * (items.len().max(1) as i32 - 1)
            };
            if let Some(Item::Text { module: None, text, .. }) = zones[0].first() {
                let text = text.clone();
                let next = if !zones[1].is_empty() {
                    ax_center - zone_total(&zones[1]) / 2
                } else if !zones[2].is_empty() {
                    ax_right - pad - zone_total(&zones[2])
                } else {
                    ax_right - pad
                };
                let limit = next - gap - (ax_left + pad);
                let total = zone_total(&zones[0]);
                if total > limit {
                    let own = p.measure_in(FONT_TEXT, &text).0.ceil() as i32;
                    let room = own - (total - limit);
                    let mut t = text;
                    let fits = |t: &[u16]| {
                        let mut s = t.to_vec();
                        s.push('…' as u16);
                        p.measure_in(FONT_TEXT, &s).0.ceil() as i32 <= room
                    };
                    while t.len() > 2 && !fits(&t) {
                        t.pop();
                    }
                    t.push('…' as u16);
                    if let Some(Item::Text { text, .. }) = zones[0].first_mut() {
                        *text = t;
                    }
                }
            }
            // Центральная зона не наезжает на крайние: сдвигается от той, что в неё упёрлась; места не хватает
            // совсем — последний текст центра (обычно часы) обрезается многоточием.
            let mut center_x = None;
            if !zones[1].is_empty() {
                let lo = if zones[0].is_empty() { ax_left + pad } else { ax_left + pad + zone_total(&zones[0]) + gap };
                let hi = if zones[2].is_empty() { ax_right - pad } else { ax_right - pad - zone_total(&zones[2]) - gap };
                let room = (hi - lo).max(0);
                if zone_total(&zones[1]) > room {
                    if let Some(Item::Text { text, .. }) = zones[1].last() {
                        let mut t = text.clone();
                        loop {
                            let mut s = t.clone();
                            s.push('…' as u16);
                            if let Some(Item::Text { text, .. }) = zones[1].last_mut() {
                                *text = s;
                            }
                            if t.len() <= 1 || zone_total(&zones[1]) <= room {
                                break;
                            }
                            t.pop();
                        }
                    }
                }
                let total = zone_total(&zones[1]);
                if total > room {
                    zones[1].clear(); // не влезает даже многоточие — центр не рисуется, чем лежать поверх соседей
                } else {
                    center_x = Some((ax_center - total / 2).min(hi - total).max(lo));
                }
            }
            for (z, items) in zones.iter().enumerate() {
                // Текстовые модули держат место по шаблону (цифры как «0», не меньше двух): «5 %» -> «15 %»
                // не двигает соседей. Число вплотную к значку, запас — после модуля. Промежутки считаются
                // от линий рисунка значков (Painter::ink), а не от ширины символа с его полями.
                let natural: Vec<i32> = items.iter().map(|it| it.width(&p)).collect();
                let widths: Vec<i32> = items
                    .iter()
                    .zip(&natural)
                    .map(|(it, &nw)| match it.slot_module() {
                        Some(_) => nw.max(it.width_as(&p, true)),
                        None => nw,
                    })
                    .collect();
                let total: i32 = widths.iter().sum::<i32>() + gap * (items.len().max(1) as i32 - 1);
                let mut x = match z {
                    0 => ax_left + pad,
                    1 => center_x.unwrap_or(ax_center - total / 2),
                    _ => ax_right - pad - total,
                };
                for ((it, iw), nw) in items.iter().zip(&widths).zip(&natural) {
                    // Лишнее место — со стороны, обращённой от края: справа у левой зоны, слева у правой.
                    let spare = iw - nw;
                    let cx = x + match z {
                        0 => 0,
                        1 => spare / 2,
                        _ => spare,
                    };
                    match it {
                        Item::Text { module, icon, igap, text, color } => {
                            if let Some((g, f)) = icon {
                                // Значок у начала места модуля (по линиям рисунка), число вплотную к нему;
                                // запас под вторую цифру — после модуля.
                                let (lsb, gw) = p.ink(*f, g);
                                p.text_in(*f, g, (x - lsb) as f32, p.ink_y(*f, g, h), *color);
                                p.text(text, (x + gw + igap) as f32, y, *color);
                            } else {
                                p.text(text, cx as f32, y, *color);
                            }
                            if let Some(m) = module {
                                hits.push(Hit { x0: x - gap / 2, x1: x + iw + gap / 2, module: *m, dot: None });
                            }
                        }
                        Item::Dots { module, count, current, occupied, dot, active, gap: dgap, color, inactive, kind, stroke } => {
                            let top = (h - dot) as f32 / 2.0;
                            let mut dx = x;
                            for i in 0..*count {
                                let dw = if i == *current { *active } else { *dot };
                                let (fx, fw, fd) = (dx as f32, dw as f32, *dot as f32);
                                match (kind, i == *current) {
                                    (modules::DotKind::Ring, true) => p.pill_outline(fx, top, fw, fd, *color, *stroke),
                                    (_, true) => p.pill(fx, top, fw, fd, *color),
                                    (modules::DotKind::Filled, false) => p.circle(fx, top, fd, *inactive),
                                    // Стол с окнами — залитая точка, пустой — кольцо (как на панели Fedora).
                                    (modules::DotKind::Outline, false) if occupied >> i & 1 == 1 => p.circle(fx, top, fd, *inactive),
                                    (_, false) => p.pill_outline(fx, top, fd, fd, *inactive, *stroke),
                                }
                                hits.push(Hit { x0: dx - dgap / 2, x1: dx + dw + dgap / 2, module: *module, dot: Some(i) });
                                dx += dw + dgap;
                            }
                        }
                        Item::Battery { module, lead: (time, lf), glyph, glyph_color, text, color, gap: bgap } => {
                            // [время] значок процент — подряд от начала места модуля, запас — после модуля.
                            let mut bx = x;
                            if !time.is_empty() {
                                let (lw, _) = p.measure_in(*lf, time);
                                let ly = if *lf == FONT_TEXT { y } else { p.ink_y(*lf, time, h) };
                                p.text_in(*lf, time, bx as f32, ly, *color);
                                bx += lw.ceil() as i32 + bgap;
                            }
                            let (lsb, gw) = p.ink(FONT_ICON, glyph);
                            p.text_in(FONT_ICON, glyph, (bx - lsb) as f32, p.ink_y(FONT_ICON, glyph, h), *glyph_color);
                            if !text.is_empty() {
                                p.text(text, (bx + gw + bgap) as f32, y, *color);
                            }
                            let _ = cx;
                            hits.push(Hit { x0: x - gap / 2, x1: x + iw + gap / 2, module: *module, dot: None });
                        }
                        Item::Glyphs { module, glyphs, gap: ggap } => {
                            let mut gx = cx;
                            for (g, c) in glyphs {
                                let (lsb, gw) = p.ink(FONT_ICON, g);
                                p.text_in(FONT_ICON, g, (gx - lsb) as f32, p.ink_y(FONT_ICON, g, h), *c);
                                gx += gw + ggap;
                            }
                            hits.push(Hit { x0: x - gap / 2, x1: x + iw + gap / 2, module: *module, dot: None });
                        }
                    }
                    x += iw + gap;
                }
            }
            lap.mark("p3.layout");
            p.flush_text();
            lap.mark("p4.text");
            drop(p);
            app.hits.retain(|(hw, _)| *hw != hwnd);
            app.hits.push((hwnd, hits));
        });

        // Пиксели, которые тронул GDI (текст), получили альфу 0 — делаем их непрозрачными.
        let px = std::slice::from_raw_parts_mut(bits as *mut u32, (w * h) as usize);
        for v in px.iter_mut() {
            if *v >> 24 == 0 {
                *v |= 0xFF00_0000;
            }
        }
        lap.mark("p5.alpha");

        gp::GdipDeleteGraphics(g);
        gp::GdipDisposeImage(bitmap as *mut gp::GpImage);
        BitBlt(wdc, 0, 0, w, h, mdc, 0, 0, SRCCOPY);
        SelectObject(mdc, old_bmp);
        DeleteObject(dib);
        DeleteDC(mdc);
        EndPaint(hwnd, &ps);
        lap.mark("p6.blit");
    }
}

// ---------- Мышь ----------

fn hits_of(app: &App, hwnd: HWND) -> &[Hit] {
    app.hits.iter().find(|(h, _)| *h == hwnd).map_or(&[], |(_, v)| v.as_slice())
}

fn hit_at(app: &App, hwnd: HWND, x: i32) -> Option<&Hit> {
    hits_of(app, hwnd).iter().find(|h| x >= h.x0 && x < h.x1 && app.modules[h.module].clickable())
}

fn module_at(app: &App, hwnd: HWND, x: i32) -> Option<usize> {
    hits_of(app, hwnd).iter().find(|h| x >= h.x0 && x < h.x1).map(|h| h.module)
}

/// Показать ошибку красным на FLASH_MS.
unsafe fn flash(hwnd: HWND, msg: String) {
    with_app(|a| a.flash = Some(msg));
    unsafe {
        SetTimer(hwnd, FLASH_TIMER, FLASH_MS, None);
        invalidate_all();
    }
}

unsafe fn on_click(hwnd: HWND, x: i32) {
    // Что делать — решаем под заимствованием, выполняем после: запуск программы не должен держать состояние.
    enum Act {
        Run(String),
        Switch(isize),
        TaskView,
        BatteryMenu,
        /// Центр модуля часов по x — сюда ставим календарь.
        Calendar(i32),
        PrivacyMenu(Vec<modules::PrivacyCap>, usize),
        /// Погода без места: вместо ссылки с пустыми {lat}/{lon} — окно настроек.
        WeatherSettings(String),
    }
    let act = with_app(|app| {
        let h = hit_at(app, hwnd, x)?;
        let m = &app.modules[h.module];
        if m.is_weather() && m.on_click.as_deref().is_some_and(|c| c.contains("{lat}") || c.contains("{lon}")) {
            return Some(Act::WeatherSettings(m.name.clone()));
        }
        if let Some(cmd) = &m.on_click {
            return Some(Act::Run(cmd.clone()));
        }
        if m.is_battery() {
            return Some(Act::BatteryMenu);
        }
        if m.is_clock() {
            // Календарь ставится в экранных координатах: окно панели может стоять не на первом мониторе.
            let left = bar_of(hwnd).map_or(0, |b| b.mon.left);
            return Some(Act::Calendar(left + (h.x0 + h.x1) / 2));
        }
        if m.is_privacy() {
            return Some(Act::PrivacyMenu(m.privacy_caps.clone(), m.recent));
        }
        match (h.dot, &m.content) {
            (Some(i), Content::Dots { current, .. }) if i == *current => Some(Act::TaskView),
            (Some(i), Content::Dots { current, .. }) => Some(Act::Switch(i as isize - *current as isize)),
            _ => None,
        }
    })
    .flatten();
    match act {
        Some(Act::WeatherSettings(name)) => unsafe { weather_ui::open(hwnd, &name) },
        Some(Act::Run(cmd)) => {
            if let Err(e) = actions::run(hwnd, &cmd) {
                unsafe { flash(hwnd, e) };
            }
        }
        Some(Act::Switch(delta)) => actions::switch_desktop(delta),
        Some(Act::TaskView) => actions::task_view(),
        Some(Act::BatteryMenu) => unsafe { battery_menu(hwnd) },
        Some(Act::Calendar(center)) => unsafe { open_calendar(hwnd, center) },
        Some(Act::PrivacyMenu(caps, recent)) => unsafe { privacy_menu(hwnd, &caps, recent) },
        None => {}
    }
}

// ---------- Меню ----------

enum MenuEntry {
    Header(String),
    Item(usize, String),
    Radio(usize, String, bool),
    Separator,
    /// Раскрывающийся пункт: подпись и вложенное меню.
    Sub(String, Vec<MenuEntry>),
}

/// Меню пустого места: «Отключить» и «Настроить модуль» для модуля с индексом i.
const CMD_DISABLE_BASE: usize = 1000;
const CMD_SETUP_BASE: usize = 2000;
/// Горячие углы: включить/отключить и открыть config.toml.
const CMD_HOT_TOGGLE: usize = 7;
const CMD_HOT_SETUP: usize = 8;
const CMD_ARRANGE: usize = 9;
/// Режим других мониторов: CMD_MON_BASE + индекс в config::MONITOR_MODES.
const CMD_MON_BASE: usize = 20;
/// Отключённые модули (индекс в списке отключённых): включить в зону и настроить.
const CMD_ON_LEFT: usize = 3000;
const CMD_ON_CENTER: usize = 4000;
const CMD_ON_RIGHT: usize = 5000;
const CMD_OFF_SETUP: usize = 6000;

const CMD_EXIT: usize = 1;
const CMD_MODULE_SETTINGS: usize = 2;
/// Окно «Настройки погоды» для модуля погоды под курсором.
const CMD_WEATHER_SETTINGS: usize = 10;
const CMD_POWER_OPTIONS: usize = 3;
const CMD_MOBILITY: usize = 4;
const CMD_BATTERY_SETTINGS: usize = 5;
const CMD_PRIVACY_SETTINGS: usize = 6;
const CMD_MODE_BASE: usize = 100;

/// Показать меню под курсором, у нижнего края панели. Возвращает выбранную команду или 0.
unsafe fn fill_menu(menu: HMENU, entries: &[MenuEntry]) {
    unsafe {
        for e in entries {
            match e {
                MenuEntry::Header(t) => {
                    AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, wide(t).as_ptr());
                }
                MenuEntry::Item(id, t) => {
                    AppendMenuW(menu, MF_STRING, *id, wide(t).as_ptr());
                }
                MenuEntry::Radio(id, t, on) => {
                    AppendMenuW(menu, MF_STRING | MFT_RADIOCHECK | if *on { MF_CHECKED } else { MF_UNCHECKED }, *id, wide(t).as_ptr());
                }
                MenuEntry::Separator => {
                    AppendMenuW(menu, MF_SEPARATOR, 0, null());
                }
                MenuEntry::Sub(t, items) => {
                    // Вложенное меню уничтожается вместе с родительским (DestroyMenu рекурсивен).
                    let sub = CreatePopupMenu();
                    fill_menu(sub, items);
                    AppendMenuW(menu, MF_STRING | MF_POPUP, sub as usize, wide(t).as_ptr());
                }
            }
        }
    }
}

unsafe fn show_menu(hwnd: HWND, entries: &[MenuEntry]) -> usize {
    unsafe {
        let menu = CreatePopupMenu();
        fill_menu(menu, entries);
        let mut pt: POINT = zeroed();
        GetCursorPos(&mut pt);
        let mut wr: RECT = zeroed();
        GetWindowRect(hwnd, &mut wr);
        // Без SetForegroundWindow меню не закрывается кликом мимо.
        SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_LEFTALIGN | TPM_TOPALIGN, pt.x, wr.bottom, 0, hwnd, null());
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        cmd.max(0) as usize
    }
}

fn battery_status_line() -> String {
    let b = sensors::battery_info();
    if !b.present {
        return tr!("Батарея не найдена", "Battery not found").into();
    }
    let p = b.percent.map_or("–".to_string(), |p| format!("{p}%"));
    let state = if b.charging {
        tr!("заряжается", "charging").to_string()
    } else if b.ac {
        tr!("от сети", "plugged in").to_string()
    } else if let Some(s) = b.seconds_left {
        trf!("осталось {} ч {:02} мин", "{} h {:02} min left", s / 3600, s % 3600 / 60)
    } else {
        tr!("от батареи", "on battery").to_string()
    };
    let saver = if b.saver { tr!(", экономия заряда", ", battery saver") } else { "" };
    format!("{p} — {state}{saver}")
}

/// Клик по модулю privacy: по каждому устройству — последние приложения, которые им пользовались.
unsafe fn privacy_menu(hwnd: HWND, caps: &[modules::PrivacyCap], recent: usize) {
    let mut entries = Vec::new();
    for (n, c) in caps.iter().enumerate() {
        if n > 0 {
            entries.push(MenuEntry::Separator);
        }
        entries.push(MenuEntry::Header(c.label.to_string()));
        let list = privacy::usages(c.key);
        if list.is_empty() {
            entries.push(MenuEntry::Header(tr!("    никто не пользовался", "    not used").into()));
        }
        for u in list.iter().take(recent) {
            let mark = if u.active() { "● " } else { "" };
            entries.push(MenuEntry::Header(format!("    {mark}{} — {}", u.app, privacy::when(u))));
        }
    }
    entries.push(MenuEntry::Separator);
    entries.push(MenuEntry::Item(CMD_PRIVACY_SETTINGS, tr!("Параметры конфиденциальности", "Privacy settings").into()));
    if unsafe { show_menu(hwnd, &entries) } == CMD_PRIVACY_SETTINGS {
        if let Err(e) = actions::run(hwnd, "ms-settings:privacy-microphone") {
            unsafe { flash(hwnd, e) };
        }
    }
}

/// Левый клик по батарее: заряд и режимы питания, как во всплывающем окне батареи в трее.
unsafe fn battery_menu(hwnd: HWND) {
    let current = actions::current_mode();
    let mut entries = vec![MenuEntry::Header(battery_status_line()), MenuEntry::Separator];
    match current {
        Some(cur) => {
            for (i, guid) in actions::MODES.iter().enumerate() {
                entries.push(MenuEntry::Radio(CMD_MODE_BASE + i, actions::mode_title(i).to_string(), *guid == cur));
            }
        }
        None => entries.push(MenuEntry::Header(tr!("Режимы питания недоступны", "Power modes are unavailable").into())),
    }
    entries.push(MenuEntry::Separator);
    entries.push(MenuEntry::Item(CMD_BATTERY_SETTINGS, tr!("Параметры батареи", "Battery settings").into()));
    let cmd = unsafe { show_menu(hwnd, &entries) };
    let r = match cmd {
        CMD_BATTERY_SETTINGS => actions::run(hwnd, "ms-settings:batterysaver"),
        c if (CMD_MODE_BASE..CMD_MODE_BASE + actions::MODES.len()).contains(&c) => actions::set_mode(actions::MODES[c - CMD_MODE_BASE]),
        _ => Ok(()),
    };
    if let Err(e) = r {
        unsafe { flash(hwnd, e) };
    }
}

/// Правый клик: настройки модуля под курсором (и пункты батареи из трея), выход.
/// Правый клик по пустому месту: модули по зонам, у каждого «Отключить» и «Настроить модуль».
unsafe fn modules_menu(hwnd: HWND) {
    let zones: [(&str, &str); 3] = [("left", tr!("Слева", "Left")), ("center", tr!("В центре", "Center")), ("right", tr!("Справа", "Right"))];
    // (индекс модуля, имя, ключ зоны) — по порядку зон и модулей в них.
    let list = with_app(|a| {
        let mut v = Vec::new();
        for (z, idx) in a.zones.iter().enumerate() {
            for &i in idx {
                v.push((i, a.modules[i].name.clone(), zones[z].0));
            }
        }
        v
    })
    .unwrap_or_default();
    let mut entries = Vec::new();
    for (z, (key, title)) in zones.iter().enumerate() {
        if z > 0 {
            entries.push(MenuEntry::Separator);
        }
        entries.push(MenuEntry::Header(title.to_string()));
        let mut any = false;
        for (i, name, _) in list.iter().filter(|m| m.2 == *key) {
            any = true;
            entries.push(MenuEntry::Sub(
                name.clone(),
                vec![MenuEntry::Item(CMD_DISABLE_BASE + i, tr!("Отключить", "Disable").into()), MenuEntry::Item(CMD_SETUP_BASE + i, tr!("Настроить модуль", "Configure module").into())],
            ));
        }
        if !any {
            entries.push(MenuEntry::Header(tr!("  пусто", "  empty").into()));
        }
    }
    // Отключённые: файл модуля есть, в зонах его нет. Один раскрывающийся пункт, чтобы меню не росло.
    let off = with_app(|a| config::disabled_modules(&a.bar)).unwrap_or_default();
    entries.push(MenuEntry::Separator);
    if off.is_empty() {
        entries.push(MenuEntry::Header(tr!("Отключённых нет", "No disabled modules").into()));
    } else {
        entries.push(MenuEntry::Sub(
            trf!("Отключённые ({})", "Disabled ({})", off.len()),
            off.iter()
                .enumerate()
                .map(|(i, name)| {
                    MenuEntry::Sub(
                        name.clone(),
                        vec![
                            MenuEntry::Item(CMD_ON_LEFT + i, tr!("Включить слева", "Enable on the left").into()),
                            MenuEntry::Item(CMD_ON_CENTER + i, tr!("Включить в центре", "Enable in the center").into()),
                            MenuEntry::Item(CMD_ON_RIGHT + i, tr!("Включить справа", "Enable on the right").into()),
                            MenuEntry::Separator,
                            MenuEntry::Item(CMD_OFF_SETUP + i, tr!("Настроить модуль", "Configure module").into()),
                        ],
                    )
                })
                .collect(),
        ));
    }
    // Настройки самой панели, не модули: живут в config.toml.
    let hot_on = with_app(|a| a.bar.hot_corners.enabled).unwrap_or(true);
    entries.push(MenuEntry::Separator);
    entries.push(MenuEntry::Header(tr!("Панель", "Bar").into()));
    entries.push(MenuEntry::Sub(
        tr!("горячие углы", "hot corners").into(),
        vec![
            MenuEntry::Item(CMD_HOT_TOGGLE, if hot_on { tr!("Отключить", "Disable") } else { tr!("Включить", "Enable") }.into()),
            MenuEntry::Item(CMD_HOT_SETUP, tr!("Настроить", "Configure").into()),
        ],
    ));
    let mon_mode = with_app(|a| a.bar.monitors.other.clone()).unwrap_or_default();
    let n_mon = monitors().len();
    let mut mon_items = vec![MenuEntry::Header(if n_mon > 1 { trf!("Мониторов подключено: {n_mon}", "Monitors connected: {n_mon}") } else { tr!("Подключён один монитор", "One monitor connected").into() })];
    mon_items.extend(
        config::MONITOR_MODES.iter().enumerate().map(|(i, key)| MenuEntry::Radio(CMD_MON_BASE + i, config::monitor_mode_title(i).to_string(), *key == mon_mode)),
    );
    entries.push(MenuEntry::Sub(tr!("другие мониторы", "other monitors").into(), mon_items));
    entries.push(MenuEntry::Item(CMD_ARRANGE, tr!("Расставить модули…", "Arrange modules…").into()));
    entries.push(MenuEntry::Separator);
    entries.push(MenuEntry::Item(CMD_EXIT, tr!("Выход", "Exit").into()));
    let cmd = unsafe { show_menu(hwnd, &entries) };
    let find = |base: usize| list.iter().find(|m| cmd >= base && cmd - base == m.0 && cmd < base + 1000);
    let r = if cmd == CMD_EXIT {
        unsafe { DestroyWindow(MAIN.get()) };
        Ok(())
    } else if (CMD_MON_BASE..CMD_MON_BASE + config::MONITOR_MODES.len()).contains(&cmd) {
        // Конфиг перечитается сам, окна на мониторах перестроит sync_bars.
        config::set_key("monitors", "other", &format!("\"{}\"", config::MONITOR_MODES[cmd - CMD_MON_BASE]))
    } else if cmd == CMD_HOT_TOGGLE {
        // Конфиг перечитается сам по уведомлению об изменении файла.
        config::set_key("hot_corners", "enabled", if hot_on { "false" } else { "true" })
    } else if cmd == CMD_ARRANGE {
        unsafe { arrange::open(hwnd) };
        Ok(())
    } else if cmd == CMD_HOT_SETUP {
        actions::open_file(hwnd, &config::dir().join("config.toml").to_string_lossy())
    } else if (CMD_ON_LEFT..CMD_OFF_SETUP + 1000).contains(&cmd) && off.get(cmd % 1000).is_some() {
        let name = &off[cmd % 1000];
        match cmd / 1000 * 1000 {
            CMD_ON_LEFT => config::add_to_zone("left", name),
            CMD_ON_CENTER => config::add_to_zone("center", name),
            CMD_ON_RIGHT => config::add_to_zone("right", name),
            _ => actions::open_file(hwnd, &config::dir().join("modules").join(format!("{name}.toml")).to_string_lossy()),
        }
    } else if let Some((_, name, zone)) = find(CMD_DISABLE_BASE) {
        // Конфиг перечитается сам по уведомлению об изменении файла.
        config::remove_from_zone(zone, name)
    } else if let Some((_, name, _)) = find(CMD_SETUP_BASE) {
        let path = config::dir().join("modules").join(format!("{name}.toml"));
        actions::open_file(hwnd, &path.to_string_lossy())
    } else {
        Ok(())
    };
    if let Err(e) = r {
        unsafe { flash(hwnd, e) };
    }
}

unsafe fn context_menu(hwnd: HWND, x: i32) {
    let target = with_app(|a| module_at(a, hwnd, x).map(|i| (a.modules[i].name.clone(), a.modules[i].is_battery(), a.modules[i].is_weather()))).flatten();
    if target.is_none() {
        return unsafe { modules_menu(hwnd) };
    }
    let mut entries = Vec::new();
    if let Some((name, battery, weather)) = &target {
        if *weather {
            entries.push(MenuEntry::Item(CMD_WEATHER_SETTINGS, tr!("Настройки погоды…", "Weather settings…").into()));
        }
        entries.push(MenuEntry::Item(CMD_MODULE_SETTINGS, trf!("Настройки модуля «{name}»", "Module settings: {name}")));
        if *battery {
            entries.push(MenuEntry::Item(CMD_POWER_OPTIONS, tr!("Электропитание", "Power Options").into()));
            entries.push(MenuEntry::Item(CMD_MOBILITY, tr!("Центр мобильности Windows", "Windows Mobility Center").into()));
        }
        entries.push(MenuEntry::Separator);
    }
    entries.push(MenuEntry::Item(CMD_EXIT, tr!("Выход", "Exit").into()));
    let cmd = unsafe { show_menu(hwnd, &entries) };
    let r = match cmd {
        CMD_EXIT => {
            unsafe { DestroyWindow(MAIN.get()) };
            Ok(())
        }
        CMD_WEATHER_SETTINGS => {
            let name = target.as_ref().map(|t| t.0.clone()).unwrap_or_default();
            unsafe { weather_ui::open(hwnd, &name) };
            Ok(())
        }
        CMD_MODULE_SETTINGS => {
            let name = target.map(|t| t.0).unwrap_or_default();
            let path = config::dir().join("modules").join(format!("{name}.toml"));
            actions::open_file(hwnd, &path.to_string_lossy())
        }
        CMD_POWER_OPTIONS => actions::run(hwnd, "control.exe powercfg.cpl"),
        CMD_MOBILITY => actions::run(hwnd, "mblctr.exe"),
        _ => Ok(()),
    };
    if let Err(e) = r {
        unsafe { flash(hwnd, e) };
    }
}

unsafe fn cursor_x(hwnd: HWND) -> i32 {
    unsafe {
        let mut pt: POINT = zeroed();
        GetCursorPos(&mut pt);
        ScreenToClient(hwnd, &mut pt);
        pt.x
    }
}

// ---------- Оконная процедура ----------

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    stats::wndproc(msg);
    unsafe {
        // Проводник перезапустился (упал, сменили тему и т. п.) и забыл все AppBar —
        // регистрируем окно заново, иначе место сверху не резервируется.
        if msg != 0 && msg == TASKBAR_CREATED.get() {
            register_bar(hwnd);
            invalidate_all();
            return 0;
        }
        match msg {
            // AppBar, место и фон окну ставит register_bar после создания.
            WM_CREATE => 0,
            WM_TIMER if wp == RELOAD_TIMER => {
                KillTimer(hwnd, RELOAD_TIMER);
                reload_if_changed(hwnd);
                0
            }
            // Сменились тема, акцент, размер панели задач и т. п. Сообщение приходит каждому окну —
            // перечитывает основное. «Параметры» шлют такие уведомления пачкой по нескольку секунд:
            // если перезапускать ожидание на каждое, панель перекрашивается только когда пачка кончится
            // (замер — 5–6 с). Поэтому ждём SETTINGS_DELAY_MS от первого уведомления; что придёт после
            // перечитывания, взведёт таймер снова.
            WM_SETTINGCHANGE | WM_SYSCOLORCHANGE | WM_DWMCOLORIZATIONCOLORCHANGED => {
                if !SETTINGS_PENDING.replace(true) {
                    SetTimer(MAIN.get(), SETTINGS_TIMER, SETTINGS_DELAY_MS, None);
                }
                0
            }
            // Сменились значения темы или акцента в реестре — перечитать через THEME_DELAY_MS
            // после последнего изменения (запись идёт короткой серией).
            WM_THEME_CHANGED => {
                SETTINGS_PENDING.set(true);
                SetTimer(MAIN.get(), SETTINGS_TIMER, THEME_DELAY_MS, None);
                0
            }
            WM_TIMER if wp == SETTINGS_TIMER => {
                KillTimer(hwnd, SETTINGS_TIMER);
                SETTINGS_PENDING.set(false);
                reload_if_changed(hwnd);
                0
            }
            WM_TIMER if wp == CALENDAR_TIMER => {
                place_calendar(hwnd);
                0
            }
            WM_TIMER if wp == HOT_TIMER => {
                hot_corner_fire(hwnd);
                0
            }
            WM_MOUSEMOVE => {
                let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
                hot_corner_move(hwnd, x, y);
                0
            }
            WM_MOUSELEAVE_ => {
                KillTimer(hwnd, HOT_TIMER);
                HOT.set(None);
                HOT_DONE.set(false);
                0
            }
            WM_TIMER if wp == FLASH_TIMER => {
                KillTimer(hwnd, FLASH_TIMER);
                with_app(|a| a.flash = None);
                invalidate_all();
                0
            }
            WM_TIMER if wp == TICK_TIMER => {
                stats::time("tick", || on_tick());
                0
            }
            WM_PAINT => {
                stats::time("paint", || paint(hwnd));
                0
            }
            WM_ERASEBKGND => 1,
            WM_APPBAR => {
                match wp as u32 {
                    ABN_POSCHANGED => appbar_place(hwnd),
                    ABN_FULLSCREENAPP => {
                        // Полноэкранное окно на мониторе — уходим вниз по z-порядку, потом возвращаемся.
                        let after = if lp != 0 { HWND_BOTTOM } else { HWND_TOPMOST };
                        SetWindowPos(hwnd, after, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                    }
                    _ => {}
                }
                0
            }
            WM_DPICHANGED => {
                appbar_place(hwnd);
                invalidate_all();
                0
            }
            // Подключили, отключили или передвинули монитор: окна по мониторам заново (только основное,
            // сообщение приходит всем окнам).
            WM_DISPLAYCHANGE => {
                if hwnd == MAIN.get() {
                    sync_bars();
                }
                0
            }
            WM_SETCURSOR => {
                let x = cursor_x(hwnd);
                let hand = with_app(|a| hit_at(a, hwnd, x).is_some()) == Some(true);
                SetCursor(LoadCursorW(null_mut(), if hand { IDC_HAND } else { IDC_ARROW }));
                1
            }
            WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
            WM_LBUTTONUP => {
                let x = (lp & 0xFFFF) as i16 as i32;
                on_click(hwnd, x);
                0
            }
            WM_RBUTTONUP => {
                let x = (lp & 0xFFFF) as i16 as i32;
                context_menu(hwnd, x);
                0
            }
            WM_DESTROY => {
                let mut abd = appbar_data(hwnd);
                SHAppBarMessage(ABM_REMOVE, &mut abd);
                with_app(|a| a.hits.retain(|(h, _)| *h != hwnd));
                if hwnd == MAIN.get() {
                    // Закрылось основное — закрываем окна на остальных мониторах и выходим.
                    let others: Vec<HWND> = all_bars().iter().map(|w| w.hwnd).filter(|h| *h != hwnd).collect();
                    BARS.with_borrow_mut(|b| b.clear());
                    for h in others {
                        DestroyWindow(h);
                    }
                    PostQuitMessage(0);
                } else {
                    BARS.with_borrow_mut(|b| b.retain(|w| w.hwnd != hwnd));
                }
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

fn main() {
    let app = load_app();
    CONFIG_FP.set(config::fingerprint());
    APP.with_borrow_mut(|a| *a = Some(app));
    WATCH.with_borrow_mut(|w| *w = Some(watch::Watch::new(&config::dir())));
    unsafe {
        // ShellExecute (on_click) по документации требует COM в потоке.
        windows_sys::Win32::System::Com::CoInitializeEx(null(), windows_sys::Win32::System::Com::COINIT_APARTMENTTHREADED as u32);
        let mut token = 0usize;
        let input = gp::GdiplusStartupInput { GdiplusVersion: 1, ..zeroed() };
        gp::GdiplusStartup(&mut token, &input, null_mut());
        icons::register_font();
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let hinst = GetModuleHandleW(null());
        let class = wide("TopbarWindow");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            lpszClassName: class.as_ptr(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            ..zeroed()
        };
        RegisterClassW(&wc);
        TASKBAR_CREATED.set(RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()));
        let hwnd = create_bar_window();
        if hwnd.is_null() {
            return;
        }
        MAIN.set(hwnd);
        theme::watch(hwnd as isize, WM_THEME_CHANGED);
        // Основное окно сначала встаёт на основной монитор, потом sync_bars добавляет остальные.
        let primary = monitors().into_iter().find(|m| m.1).map(|m| m.0).unwrap_or(RECT { left: 0, top: 0, right: GetSystemMetrics(SM_CXSCREEN), bottom: 0 });
        BARS.with_borrow_mut(|b| b.push(BarWin { hwnd, mon: primary, layout: Layout::Full }));
        register_bar(hwnd);
        start_module_timers(hwnd);
        sync_bars();

        // Цикл сообщений, который заодно ждёт уведомлений об изменениях (см. watch.rs).
        let handles = WATCH.with_borrow(|w| w.as_ref().map(|w| w.handles.clone()).unwrap_or_default());
        let mut msg: MSG = zeroed();
        loop {
            let r = MsgWaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, windows_sys::Win32::System::Threading::INFINITE, QS_ALLINPUT);
            let i = r.wrapping_sub(WAIT_OBJECT_0) as usize;
            if i < handles.len() {
                let fired = WATCH.with_borrow(|w| w.as_ref().and_then(|w| w.fired(i)));
                if stats::on() {
                    stats::wake(true);
                    stats::fired(match fired {
                        Some(watch::Kind::Config) => "config",
                        Some(watch::Kind::Desktops) => "desktops",
                        Some(watch::Kind::Theme) => "theme",
                        Some(watch::Kind::Privacy) => "privacy",
                        None => "?",
                    });
                }
                match fired {
                    Some(kind @ (watch::Kind::Desktops | watch::Kind::Privacy)) => {
                        let pick = |m: &Module| if kind == watch::Kind::Desktops { m.is_desktops() } else { m.is_privacy() };
                        let changed = with_app(|a| a.modules.iter_mut().filter(|m| pick(m)).fold(false, |c, m| m.update() | c));
                        if changed == Some(true) {
                            invalidate_all();
                        }
                    }
                    Some(_) => {
                        SetTimer(hwnd, RELOAD_TIMER, RELOAD_DELAY_MS, None);
                    }
                    None => {}
                }
                continue;
            }
            let mut had = false;
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                had = true;
                stats::posted(msg.message);
                if msg.message == WM_QUIT {
                    return;
                }
                // Окно настроек погоды: Tab, Enter и Esc между его полями.
                if let Some(dlg) = weather_ui::hwnd() {
                    if IsDialogMessageW(dlg, &msg) != 0 {
                        continue;
                    }
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            stats::wake(had);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::tick_plan;

    #[test]
    fn tick_plan_uses_shortest_interval() {
        // часы 1 с, CPU 1 с, температура 2 с, MEGA 3 с, погода 5 с, рабочие столы — по уведомлениям
        let (base, every) = tick_plan(&[Some(1000), Some(1000), Some(2000), Some(3000), Some(5000), None]);
        assert_eq!(base, 1000);
        assert_eq!(every, vec![Some(1), Some(1), Some(2), Some(3), Some(5), None]);
    }

    #[test]
    fn tick_plan_rounds_and_never_zero() {
        let (base, every) = tick_plan(&[Some(200), Some(1000), Some(250), Some(290)]);
        assert_eq!(base, 200);
        assert_eq!(every, vec![Some(1), Some(5), Some(1), Some(1)]);
    }

    #[test]
    fn tick_plan_without_timed_modules() {
        let (base, every) = tick_plan(&[None, None]);
        assert_eq!(base, 0);
        assert_eq!(every, vec![None, None]);
    }
}
