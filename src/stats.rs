// Счётчик пробуждений для поиска лишней работы. Включается переменной окружения TOPBAR_STATS=1
// (без неё ничего не считает). Раз в минуту дописывает строку в %LOCALAPPDATA%\topbar\stats.log:
// сколько раз проснулся цикл сообщений, какие уведомления сработали, какие сообщения дошли до окон
// (отправленные из других потоков сообщения Windows вызывает внутри PeekMessage, они видны только тут).

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::io::Write;
use std::time::Instant;

thread_local! {
    static ON: Cell<bool> = Cell::new(std::env::var_os("TOPBAR_STATS").is_some_and(|v| v != "0"));
    static S: RefCell<Stats> = RefCell::new(Stats::default());
}

#[derive(Default)]
struct Stats {
    since: Option<Instant>,
    /// Возвраты из MsgWaitForMultipleObjects.
    wakes: u64,
    /// Из них — без единого сообщения в очереди (разбудило входящее отправленное сообщение или ничего).
    empty: u64,
    /// Сработавшие уведомления: вид -> сколько раз.
    fired: BTreeMap<String, u64>,
    /// Сообщения из очереди (posted): код -> сколько.
    posted: BTreeMap<u32, u64>,
    /// Все вызовы оконной процедуры: код -> сколько.
    wndproc: BTreeMap<u32, u64>,
    /// Время работы: имя -> (сколько раз, сумма мкс, максимум мкс).
    timed: BTreeMap<String, (u64, u64, u64)>,
}

pub fn on() -> bool {
    ON.get()
}

pub fn wake(had_messages: bool) {
    if !on() {
        return;
    }
    S.with_borrow_mut(|s| {
        s.wakes += 1;
        if !had_messages {
            s.empty += 1;
        }
    });
    flush_if_due();
}

pub fn fired(kind: &str) {
    if on() {
        S.with_borrow_mut(|s| *s.fired.entry(kind.to_string()).or_default() += 1);
    }
}

pub fn posted(msg: u32) {
    if on() {
        S.with_borrow_mut(|s| *s.posted.entry(msg).or_default() += 1);
    }
}

/// Выполнить f и, если счётчик включён, записать, сколько это заняло.
pub fn time<T>(name: &str, f: impl FnOnce() -> T) -> T {
    if !on() {
        return f();
    }
    let t = Instant::now();
    let r = f();
    let us = t.elapsed().as_micros() as u64;
    S.with_borrow_mut(|s| {
        let e = s.timed.entry(name.to_string()).or_default();
        e.0 += 1;
        e.1 += us;
        e.2 = e.2.max(us);
    });
    r
}

/// Замер этапов подряд: mark(имя) записывает время с прошлой отметки (или с создания).
pub struct Lap(Option<Instant>);

impl Lap {
    pub fn new() -> Self {
        Lap(on().then(Instant::now))
    }

    pub fn mark(&mut self, name: &str) {
        let Some(t) = self.0 else { return };
        let us = t.elapsed().as_micros() as u64;
        S.with_borrow_mut(|s| {
            let e = s.timed.entry(name.to_string()).or_default();
            e.0 += 1;
            e.1 += us;
            e.2 = e.2.max(us);
        });
        self.0 = Some(Instant::now());
    }
}

pub fn wndproc(msg: u32) {
    if on() {
        S.with_borrow_mut(|s| *s.wndproc.entry(msg).or_default() += 1);
    }
}

fn flush_if_due() {
    let line = S.with_borrow_mut(|s| {
        let since = *s.since.get_or_insert_with(Instant::now);
        let secs = since.elapsed().as_secs_f64();
        if secs < 60.0 {
            return None;
        }
        let fmt = |m: &BTreeMap<u32, u64>| {
            let mut v: Vec<_> = m.iter().collect();
            v.sort_by(|a, b| b.1.cmp(a.1));
            v.iter().map(|(k, n)| format!("0x{k:04X}={n}")).collect::<Vec<_>>().join(" ")
        };
        let fired = s.fired.iter().map(|(k, n)| format!("{k}={n}")).collect::<Vec<_>>().join(" ");
        let timed = s
            .timed
            .iter()
            .map(|(k, (n, sum, max))| format!("{k} {n}x avg {}us max {max}us total {:.1}ms", sum / (*n).max(1), *sum as f64 / 1000.0))
            .collect::<Vec<_>>()
            .join(", ");
        let line = format!(
            "{} secs={secs:.0} wakes={} ({:.1}/s) empty={} | time: {timed} | fired: {fired} | posted: {} | wndproc: {}\n",
            stamp(),
            s.wakes,
            s.wakes as f64 / secs,
            s.empty,
            fmt(&s.posted),
            fmt(&s.wndproc),
        );
        *s = Stats { since: Some(Instant::now()), ..Default::default() };
        Some(line)
    });
    if let Some(line) = line {
        let dir = std::path::PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_default()).join("topbar");
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("stats.log")) {
            let _ = f.write_all(line.as_bytes());
        }
    }
}

fn stamp() -> String {
    let mut t = unsafe { std::mem::zeroed::<windows_sys::Win32::Foundation::SYSTEMTIME>() };
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
    format!("{:02}.{:02} {:02}:{:02}:{:02}", t.wDay, t.wMonth, t.wHour, t.wMinute, t.wSecond)
}
