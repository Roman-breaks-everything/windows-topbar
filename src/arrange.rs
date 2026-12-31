// Окно «Расстановка модулей»: колонки Слева / В центре / Справа / Отключённые.
// Модули перетаскиваются мышью между колонками и внутри них; порядок в колонке = порядок на панели.
// Отпустил кнопку — зоны сразу записываются в config.toml, панель перестраивается по уведомлению.
// Окно не закрывается после действия: крестик или Esc.

use std::cell::RefCell;
use std::mem::zeroed;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, VK_ESCAPE};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::config;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn titles() -> [&'static str; 4] {
    [tr!("Слева", "Left"), tr!("В центре", "Center"), tr!("Справа", "Right"), tr!("Отключённые", "Disabled")]
}
// Размеры в логических пикселях (сетка 4).
const PAD: i32 = 16;
const COL_W: i32 = 168;
const COL_GAP: i32 = 12;
const HEAD_H: i32 = 32;
const ROW_H: i32 = 32;
const ROW_GAP: i32 = 4;
const HINT_H: i32 = 28;

struct Drag {
    col: usize,
    idx: usize,
    name: String,
    /// Где курсор, клиентские координаты, и смещение захвата внутри плашки.
    x: i32,
    y: i32,
    dx: i32,
    dy: i32,
}

struct State {
    hwnd: HWND,
    cols: [Vec<String>; 4],
    drag: Option<Drag>,
    dark: bool,
    accent: u32,
    error: Option<String>,
}

thread_local! {
    static ST: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn load_cols() -> Result<[Vec<String>; 4], String> {
    let bar = config::load_bar()?;
    let off = config::disabled_modules(&bar);
    Ok([bar.zones.left, bar.zones.center, bar.zones.right, off])
}

fn scale(v: i32, dpi: u32) -> i32 {
    (v as i64 * dpi as i64 / 96) as i32
}

/// Размер клиентской области под текущие колонки, логические пиксели.
fn client_size(cols: &[Vec<String>; 4]) -> (i32, i32) {
    let rows = cols.iter().map(|c| c.len()).max().unwrap_or(0) as i32 + 1; // +1 — место, куда бросить в конец
    let w = PAD * 2 + COL_W * 4 + COL_GAP * 3;
    let h = PAD + HEAD_H + rows * (ROW_H + ROW_GAP) + HINT_H + PAD / 2;
    (w, h)
}

/// Открыть окно (или поднять уже открытое) у верхнего края экрана, под курсором.
pub unsafe fn open(owner: HWND) {
    let existing = ST.with_borrow(|s| s.as_ref().map(|s| s.hwnd));
    if let Some(h) = existing {
        unsafe { SetForegroundWindow(h) };
        return;
    }
    let cols = match load_cols() {
        Ok(c) => c,
        Err(_) => Default::default(),
    };
    let tb = crate::theme::taskbar();
    unsafe {
        let hinst = GetModuleHandleW(null());
        let class = wide("TopbarArrange");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            lpszClassName: class.as_ptr(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            ..zeroed()
        };
        RegisterClassW(&wc); // повторная регистрация вернёт ошибку — не страшно
        let title = wide(tr!("Расстановка модулей", "Arrange modules"));
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU;
        let hwnd = CreateWindowExW(0, class.as_ptr(), title.as_ptr(), style, 0, 0, 100, 100, owner, null_mut(), hinst, null());
        if hwnd.is_null() {
            return;
        }
        ST.with_borrow_mut(|s| {
            *s = Some(State { hwnd, cols, drag: None, dark: !tb.light, accent: tb.accent.unwrap_or(0x00D7_7800), error: None })
        });
        // Тёмный заголовок окна в тёмной теме (DWMWA_USE_IMMERSIVE_DARK_MODE = 20).
        let dark: i32 = (!tb.light) as i32;
        DwmSetWindowAttribute(hwnd, 20, &dark as *const _ as _, 4);
        resize(hwnd, true);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
    }
}

/// Подогнать размер окна под колонки; first — ещё и поставить под курсор у верха экрана.
unsafe fn resize(hwnd: HWND, first: bool) {
    let Some((w, h)) = ST.with_borrow(|s| s.as_ref().map(|s| client_size(&s.cols))) else { return };
    unsafe {
        let dpi = GetDpiForWindow(hwnd).max(96);
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let mut r = RECT { left: 0, top: 0, right: scale(w, dpi), bottom: scale(h, dpi) };
        windows_sys::Win32::UI::HiDpi::AdjustWindowRectExForDpi(&mut r, style, 0, 0, dpi);
        let (ww, wh) = (r.right - r.left, r.bottom - r.top);
        if first {
            let mut pt: POINT = zeroed();
            GetCursorPos(&mut pt);
            let mut wa: RECT = zeroed();
            SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut wa as *mut _ as _, 0);
            let x = (pt.x - ww / 2).clamp(wa.left, (wa.right - ww).max(wa.left));
            SetWindowPos(hwnd, null_mut(), x, wa.top + scale(8, dpi), ww, wh, SWP_NOZORDER);
        } else {
            SetWindowPos(hwnd, null_mut(), 0, 0, ww, wh, SWP_NOZORDER | SWP_NOMOVE);
        }
        InvalidateRect(hwnd, null(), 0);
    }
}

/// Прямоугольник плашки модуля (колонка, строка) в физических пикселях.
fn item_rect(col: usize, row: usize, dpi: u32) -> RECT {
    let x = PAD + col as i32 * (COL_W + COL_GAP);
    let y = PAD + HEAD_H + row as i32 * (ROW_H + ROW_GAP);
    RECT { left: scale(x, dpi), top: scale(y, dpi), right: scale(x + COL_W, dpi), bottom: scale(y + ROW_H, dpi) }
}

/// Колонка под точкой (физические пиксели) — по ширине колонки с половиной промежутка.
fn col_at(x: i32, dpi: u32) -> Option<usize> {
    let lx = x * 96 / dpi as i32 - PAD + COL_GAP / 2;
    if lx < 0 {
        return None;
    }
    let c = (lx / (COL_W + COL_GAP)) as usize;
    (c < 4).then_some(c)
}

/// Куда вставить в колонке: позиция между плашками по y (физические пиксели).
fn insert_at(y: i32, len: usize, dpi: u32) -> usize {
    let ly = y * 96 / dpi as i32 - PAD - HEAD_H + ROW_H / 2;
    ((ly.max(0) / (ROW_H + ROW_GAP)) as usize).min(len)
}

/// Плашка под точкой: (колонка, строка).
fn item_at(st: &State, x: i32, y: i32, dpi: u32) -> Option<(usize, usize)> {
    let c = col_at(x, dpi)?;
    (0..st.cols[c].len()).find(|&r| {
        let rc = item_rect(c, r, dpi);
        x >= rc.left && x < rc.right && y >= rc.top && y < rc.bottom
    }).map(|r| (c, r))
}

/// Перенести модуль и записать зоны. Отключённые всегда по алфавиту.
fn apply_move(st: &mut State, from: (usize, usize), to_col: usize, to_idx: usize) {
    move_item(&mut st.cols, from, to_col, to_idx);
    st.error = config::set_zones(&st.cols[0], &st.cols[1], &st.cols[2]).err();
}

/// to_idx — место вставки «перед строкой to_idx» в колонке to_col (как его рисует линия).
fn move_item(cols: &mut [Vec<String>; 4], from: (usize, usize), to_col: usize, mut to_idx: usize) {
    let name = cols[from.0].remove(from.1);
    if to_col == from.0 && to_idx > from.1 {
        to_idx -= 1; // строка ушла выше места вставки
    }
    let to_idx = to_idx.min(cols[to_col].len());
    cols[to_col].insert(to_idx, name);
    cols[3].sort();
}

#[cfg(test)]
mod tests {
    use super::move_item;

    fn cols() -> [Vec<String>; 4] {
        let v = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        [v(&["a", "b", "c"]), v(&["clock"]), v(&["x", "y"]), v(&["m", "z"])]
    }

    #[test]
    fn down_within_column() {
        let mut c = cols();
        move_item(&mut c, (0, 0), 0, 2); // a — перед c
        assert_eq!(c[0], ["b", "a", "c"]);
        let mut c = cols();
        move_item(&mut c, (0, 0), 0, 3); // a — в конец
        assert_eq!(c[0], ["b", "c", "a"]);
    }

    #[test]
    fn up_within_column() {
        let mut c = cols();
        move_item(&mut c, (0, 2), 0, 0);
        assert_eq!(c[0], ["c", "a", "b"]);
    }

    #[test]
    fn across_columns_and_disabled_sorted() {
        let mut c = cols();
        move_item(&mut c, (2, 1), 1, 0); // y — в центр первым
        assert_eq!(c[1], ["y", "clock"]);
        assert_eq!(c[2], ["x"]);
        move_item(&mut c, (0, 1), 3, 0); // b — в отключённые, там алфавит
        assert_eq!(c[3], ["b", "m", "z"]);
        move_item(&mut c, (3, 2), 2, 9); // z — справа в конец (индекс за краем)
        assert_eq!(c[2], ["x", "z"]);
    }
}

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

unsafe fn paint(hwnd: HWND) {
    unsafe {
        let mut ps: PAINTSTRUCT = zeroed();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut rc: RECT = zeroed();
        GetClientRect(hwnd, &mut rc);
        let (w, h) = (rc.right, rc.bottom);
        // Двойная буферизация — без мерцания при перетаскивании.
        let mem = CreateCompatibleDC(hdc);
        let bmp = CreateCompatibleBitmap(hdc, w.max(1), h.max(1));
        let old_bmp = SelectObject(mem, bmp);
        let dpi = GetDpiForWindow(hwnd).max(96);
        ST.with_borrow(|s| {
            let Some(st) = s.as_ref() else { return };
            let (bg, card, border, text, dim) = if st.dark {
                (rgb(0x20, 0x20, 0x20), rgb(0x2D, 0x2D, 0x2D), rgb(0x3A, 0x3A, 0x3A), rgb(0xFF, 0xFF, 0xFF), rgb(0xA0, 0xA0, 0xA0))
            } else {
                (rgb(0xF3, 0xF3, 0xF3), rgb(0xFF, 0xFF, 0xFF), rgb(0xDC, 0xDC, 0xDC), rgb(0x1A, 0x1A, 0x1A), rgb(0x60, 0x60, 0x60))
            };
            let brush = CreateSolidBrush(bg);
            FillRect(mem, &rc, brush);
            DeleteObject(brush);
            let face = wide("Segoe UI");
            let font = CreateFontW(-scale(14, dpi), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
            let bold = CreateFontW(-scale(13, dpi), 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
            let old_font = SelectObject(mem, font);
            SetBkMode(mem, TRANSPARENT as _);
            let radius = scale(8, dpi);
            let card_brush = CreateSolidBrush(card);
            let pen = CreatePen(PS_SOLID, 1, border);
            let old_brush = SelectObject(mem, card_brush);
            let old_pen = SelectObject(mem, pen);
            for c in 0..4 {
                // Заголовок колонки.
                SelectObject(mem, bold);
                SetTextColor(mem, dim);
                let x = scale(PAD + c as i32 * (COL_W + COL_GAP), dpi);
                let mut hr = RECT { left: x + scale(4, dpi), top: scale(PAD, dpi), right: x + scale(COL_W, dpi), bottom: scale(PAD + HEAD_H - 8, dpi) };
                let t = wide(titles()[c]);
                DrawTextW(mem, t.as_ptr(), -1, &mut hr, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
                SelectObject(mem, font);
                // Плашки модулей; перетаскиваемая рисуется пустой рамкой на старом месте.
                for (r, name) in st.cols[c].iter().enumerate() {
                    let mut ir = item_rect(c, r, dpi);
                    let dragged = st.drag.as_ref().is_some_and(|d| d.col == c && d.idx == r);
                    if dragged {
                        SelectObject(mem, GetStockObject(NULL_BRUSH));
                    }
                    RoundRect(mem, ir.left, ir.top, ir.right, ir.bottom, radius, radius);
                    if dragged {
                        SelectObject(mem, card_brush);
                        continue;
                    }
                    SetTextColor(mem, text);
                    ir.left += scale(12, dpi);
                    let t = wide(name);
                    DrawTextW(mem, t.as_ptr(), -1, &mut ir, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
                }
            }
            // Перетаскивание: линия места вставки акцентом и плашка под курсором.
            if let Some(d) = &st.drag {
                if let Some(c) = col_at(d.x, dpi) {
                    let i = insert_at(d.y, st.cols[c].len(), dpi);
                    let ir = item_rect(c, i, dpi);
                    let y = ir.top - scale(ROW_GAP, dpi) / 2 - scale(1, dpi);
                    let line = CreateSolidBrush(st.accent);
                    let lr = RECT { left: ir.left, top: y, right: ir.right, bottom: y + scale(3, dpi) };
                    FillRect(mem, &lr, line);
                    DeleteObject(line);
                }
                let (gw, gh) = (scale(COL_W, dpi), scale(ROW_H, dpi));
                let (gx, gy) = (d.x - d.dx, d.y - d.dy);
                let accent_pen = CreatePen(PS_SOLID, scale(2, dpi), st.accent);
                let prev = SelectObject(mem, accent_pen);
                RoundRect(mem, gx, gy, gx + gw, gy + gh, radius, radius);
                SelectObject(mem, prev);
                DeleteObject(accent_pen);
                SetTextColor(mem, text);
                let mut gr = RECT { left: gx + scale(12, dpi), top: gy, right: gx + gw, bottom: gy + gh };
                let t = wide(&d.name);
                DrawTextW(mem, t.as_ptr(), -1, &mut gr, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
            }
            // Подсказка или ошибка записи внизу.
            let (hint, color) = match &st.error {
                Some(e) => (e.clone(), rgb(0xFF, 0x60, 0x60)),
                None => (tr!("Перетащи модуль мышью. Порядок сохраняется сразу. Esc — закрыть.", "Drag a module with the mouse. The order is saved right away. Esc closes the window.").to_string(), dim),
            };
            SetTextColor(mem, color);
            let mut hr = RECT { left: scale(PAD, dpi), top: h - scale(HINT_H, dpi), right: w - scale(PAD, dpi), bottom: h - scale(PAD / 2, dpi) };
            let t = wide(&hint);
            DrawTextW(mem, t.as_ptr(), -1, &mut hr, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
            SelectObject(mem, old_brush);
            SelectObject(mem, old_pen);
            SelectObject(mem, old_font);
            DeleteObject(card_brush);
            DeleteObject(pen);
            DeleteObject(font);
            DeleteObject(bold);
        });
        BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old_bmp);
        DeleteObject(bmp);
        DeleteDC(mem);
        EndPaint(hwnd, &ps);
    }
}

fn xy(lp: LPARAM) -> (i32, i32) {
    ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let dpi = GetDpiForWindow(hwnd).max(96);
        match msg {
            WM_PAINT => {
                paint(hwnd);
                0
            }
            WM_ERASEBKGND => 1,
            WM_LBUTTONDOWN => {
                let (x, y) = xy(lp);
                let started = ST.with_borrow_mut(|s| {
                    let st = s.as_mut()?;
                    let (c, r) = item_at(st, x, y, dpi)?;
                    let rc = item_rect(c, r, dpi);
                    st.drag = Some(Drag { col: c, idx: r, name: st.cols[c][r].clone(), x, y, dx: x - rc.left, dy: y - rc.top });
                    Some(())
                });
                if started.is_some() {
                    SetCapture(hwnd);
                    InvalidateRect(hwnd, null(), 0);
                }
                0
            }
            WM_MOUSEMOVE => {
                let (x, y) = xy(lp);
                let moved = ST.with_borrow_mut(|s| {
                    let d = s.as_mut()?.drag.as_mut()?;
                    (d.x, d.y) = (x, y);
                    Some(())
                });
                if moved.is_some() {
                    InvalidateRect(hwnd, null(), 0);
                }
                0
            }
            WM_LBUTTONUP => {
                let (x, y) = xy(lp);
                let dropped = ST.with_borrow_mut(|s| {
                    let st = s.as_mut()?;
                    let d = st.drag.take()?;
                    if let Some(c) = col_at(x, dpi) {
                        let i = insert_at(y, st.cols[c].len(), dpi);
                        let same = c == d.col && (i == d.idx || i == d.idx + 1);
                        if !same {
                            apply_move(st, (d.col, d.idx), c, i);
                        }
                    }
                    Some(())
                });
                ReleaseCapture();
                if dropped.is_some() {
                    resize(hwnd, false);
                }
                0
            }
            WM_CAPTURECHANGED => {
                // Захват отобрали (Alt+Tab и т. п.) — перетаскивание отменяется.
                let had = ST.with_borrow_mut(|s| s.as_mut().and_then(|st| st.drag.take()).is_some());
                if had {
                    InvalidateRect(hwnd, null(), 0);
                }
                0
            }
            WM_ACTIVATE => {
                // Окно снова активно — перечитать зоны: конфиг могли поменять руками.
                if (wp & 0xFFFF) as u32 != WA_INACTIVE {
                    let fresh = load_cols();
                    ST.with_borrow_mut(|s| {
                        if let (Some(st), Ok(cols)) = (s.as_mut(), fresh) {
                            if st.drag.is_none() {
                                st.cols = cols;
                            }
                        }
                    });
                    resize(hwnd, false);
                }
                0
            }
            WM_KEYDOWN if wp == VK_ESCAPE as usize => {
                DestroyWindow(hwnd);
                0
            }
            WM_SETCURSOR => {
                let mut pt: POINT = zeroed();
                GetCursorPos(&mut pt);
                ScreenToClient(hwnd, &mut pt);
                let over = ST.with_borrow(|s| s.as_ref().is_some_and(|st| st.drag.is_some() || item_at(st, pt.x, pt.y, dpi).is_some()));
                if over && (lp & 0xFFFF) as u32 == HTCLIENT {
                    SetCursor(LoadCursorW(null_mut(), IDC_SIZEALL));
                    return 1;
                }
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_DPICHANGED => {
                resize(hwnd, false);
                0
            }
            WM_DESTROY => {
                ST.with_borrow_mut(|s| *s = None);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}
