// Датчики без прав администратора: CPU, память, температура ACPI-зоны, батарея.

use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Performance::*;
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::GetSystemTimes;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

// ---------- CPU ----------

#[derive(Default)]
pub struct Cpu {
    prev_idle: u64,
    prev_total: u64,
}

fn ft(f: &FILETIME) -> u64 {
    (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64
}

impl Cpu {
    /// Загрузка CPU в процентах с прошлого вызова.
    pub fn sample(&mut self) -> Option<u32> {
        unsafe {
            let (mut idle, mut kernel, mut user) = (zeroed(), zeroed(), zeroed());
            if GetSystemTimes(&mut idle, &mut kernel, &mut user) == 0 {
                return None;
            }
            let idle = ft(&idle);
            let total = ft(&kernel) + ft(&user); // kernel уже включает idle
            let (di, dt) = (idle.wrapping_sub(self.prev_idle), total.wrapping_sub(self.prev_total));
            let first = self.prev_total == 0;
            self.prev_idle = idle;
            self.prev_total = total;
            if first || dt == 0 {
                return None;
            }
            Some(((dt - di.min(dt)) * 100 / dt) as u32)
        }
    }
}

// ---------- Память ----------

pub fn ram_percent() -> Option<u32> {
    unsafe {
        let mut m: MEMORYSTATUSEX = zeroed();
        m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut m) == 0 {
            return None;
        }
        Some(m.dwMemoryLoad)
    }
}

// ---------- Файл подкачки ----------

/// SYSTEM_PAGEFILE_INFORMATION: по записи на каждый файл подкачки, размеры в страницах.
#[repr(C)]
struct PageFileInfo {
    next: u32,
    total: u32,
    in_use: u32,
    peak: u32,
    name_len: u16,
    name_max: u16,
    name_buf: *const u16,
}

const SYSTEM_PAGEFILE_INFORMATION: i32 = 18;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;


/// Файлы подкачки вместе: занято и размер, байты.
pub struct PageFile {
    pub used: u64,
    pub total: u64,
}

/// Занятость файлов подкачки. Some с total = 0 — подкачка выключена; None — запрос не удался.
/// GlobalMemoryStatusEx тут не годится: его «PageFile» — общий лимит выделения (память + подкачка).
pub fn pagefile() -> Option<PageFile> {
    unsafe {
        let mut si: windows_sys::Win32::System::SystemInformation::SYSTEM_INFO = zeroed();
        windows_sys::Win32::System::SystemInformation::GetSystemInfo(&mut si);
        let page = si.dwPageSize.max(1) as u64;
        // Буфер из u64 — выравнивание под указатель в записи.
        let mut buf = vec![0u64; 128];
        loop {
            let mut ret = 0u32;
            let len = (buf.len() * 8) as u32;
            let st = windows_sys::Wdk::System::SystemInformation::NtQuerySystemInformation(SYSTEM_PAGEFILE_INFORMATION, buf.as_mut_ptr() as _, len, &mut ret);
            if st == STATUS_INFO_LENGTH_MISMATCH && buf.len() < 64 * 1024 {
                buf.resize((ret as usize / 8 + 1).max(buf.len() * 2), 0);
                continue;
            }
            if st < 0 {
                return None;
            }
            let mut r = PageFile { used: 0, total: 0 };
            if ret == 0 {
                return Some(r); // файлов подкачки нет
            }
            let base = buf.as_ptr() as *const u8;
            let mut off = 0usize;
            loop {
                let e = &*(base.add(off) as *const PageFileInfo);
                r.used += e.in_use as u64 * page;
                r.total += e.total as u64 * page;
                if e.next == 0 || off + e.next as usize >= ret as usize {
                    break;
                }
                off += e.next as usize;
            }
            return Some(r);
        }
    }
}

// ---------- Температура: счётчик Thermal Zone Information (Кельвины) ----------

pub struct Temp {
    query: isize,
    counter: isize,
    ok: bool,
}

impl Temp {
    pub fn new() -> Self {
        unsafe {
            let mut t = Temp { query: zeroed(), counter: zeroed(), ok: false };
            if PdhOpenQueryW(null(), 0, &mut t.query) != 0 {
                return t;
            }
            let path = wide("\\Thermal Zone Information(*)\\Temperature");
            if PdhAddEnglishCounterW(t.query, path.as_ptr(), 0, &mut t.counter) != 0 {
                return t;
            }
            PdhCollectQueryData(t.query);
            t.ok = true;
            t
        }
    }

    /// Максимум по всем термозонам, °C.
    pub fn sample(&mut self) -> Option<f64> {
        if !self.ok {
            return None;
        }
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            let (mut bytes, mut count) = (0u32, 0u32);
            PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut bytes, &mut count, null_mut());
            if bytes == 0 {
                return None;
            }
            let mut buf = vec![0u64; bytes as usize / 8 + 1];
            let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut bytes, &mut count, items) != 0 {
                return None;
            }
            (0..count as usize)
                .map(|i| &*items.add(i))
                .filter(|it| it.FmtValue.CStatus == 0)
                .map(|it| it.FmtValue.Anonymous.doubleValue - 273.15)
                .filter(|c| *c > 0.0 && *c < 150.0)
                .reduce(f64::max)
        }
    }
}

// ---------- Рабочие столы: реестр Explorer ----------
// Документированный IVirtualDesktopManager не умеет перечислять столы,
// поэтому читаем то же, что Explorer пишет в реестр при каждом переключении.

pub const VD_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\VirtualDesktops";

fn reg_binary(subkey: &str, value: &str) -> Option<Vec<u8>> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_BINARY};
    let (k, v) = (wide(subkey), wide(value));
    unsafe {
        let mut size = 0u32;
        if RegGetValueW(HKEY_CURRENT_USER, k.as_ptr(), v.as_ptr(), RRF_RT_REG_BINARY, null_mut(), null_mut(), &mut size) != 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        if RegGetValueW(HKEY_CURRENT_USER, k.as_ptr(), v.as_ptr(), RRF_RT_REG_BINARY, null_mut(), buf.as_mut_ptr() as _, &mut size) != 0 {
            return None;
        }
        buf.truncate(size as usize);
        Some(buf)
    }
}

/// Ключ с текущим рабочим столом этого сеанса входа.
pub fn session_vd_key() -> String {
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    let mut sid = 0u32;
    unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut sid) };
    format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\SessionInfo\{sid}\VirtualDesktops")
}

/// Столы по порядку: сырые 16 байт GUID, как в реестре. Пусто — второй стол ни разу не создавали.
pub fn desktop_ids() -> Vec<[u8; 16]> {
    reg_binary(VD_KEY, "VirtualDesktopIDs")
        .map(|v| v.chunks_exact(16).map(|c| c.try_into().unwrap()).collect())
        .unwrap_or_default()
}

/// (число столов, индекс текущего).
pub fn desktops() -> (usize, usize) {
    let Some(ids) = reg_binary(VD_KEY, "VirtualDesktopIDs").filter(|v| v.len() >= 16) else {
        return (1, 0); // второй стол ни разу не создавали — ключа нет
    };
    let session_key = session_vd_key();
    let current = reg_binary(&session_key, "CurrentVirtualDesktop").or_else(|| reg_binary(VD_KEY, "CurrentVirtualDesktop"));
    let idx = current
        .filter(|c| c.len() >= 16)
        .and_then(|c| ids.chunks_exact(16).position(|id| id == &c[..16]))
        .unwrap_or(0);
    (ids.len() / 16, idx)
}

// ---------- Батарея: заряд и состояние (GetSystemPowerStatus) ----------

pub struct BatteryInfo {
    pub present: bool,
    pub percent: Option<u8>,
    pub ac: bool,
    pub charging: bool,
    /// Включена экономия заряда.
    pub saver: bool,
    pub seconds_left: Option<u32>,
}

pub fn battery_info() -> BatteryInfo {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    let mut s: SYSTEM_POWER_STATUS = unsafe { zeroed() };
    if unsafe { GetSystemPowerStatus(&mut s) } == 0 {
        return BatteryInfo { present: false, percent: None, ac: false, charging: false, saver: false, seconds_left: None };
    }
    BatteryInfo {
        present: s.BatteryFlag & 128 == 0 && s.BatteryFlag != 255,
        percent: (s.BatteryLifePercent <= 100).then_some(s.BatteryLifePercent),
        ac: s.ACLineStatus == 1,
        charging: s.BatteryFlag & 8 != 0,
        saver: s.SystemStatusFlag == 1,
        seconds_left: (s.BatteryLifeTime != u32::MAX).then_some(s.BatteryLifeTime),
    }
}

// ---------- Батарея: расход из кэша Windows ----------
//
// Раньше расход брался запросом к драйверу батареи (IOCTL_BATTERY_QUERY_STATUS). Драйвер спрашивает
// прошивку, если его данные старше ~1 с, и на этом ноутбуке запрос ждал её 84 мс — панель всё это время
// стояла. CallNtPowerInformation(SystemBatteryState) отдаёт то, что Windows уже сама прочитала
// (так же показывает батарея в трее): ответ за ~0,1 мс, к прошивке не ходит. Минус — на батарее
// значение обновляется раз в 8–25 с (замер 07.12.2026).

pub enum Power {
    /// От батареи, расход системы в ваттах.
    Discharging(f64),
    /// Заряжается, мощность заряда в ваттах.
    Charging(f64),
    /// От сети, батарея не заряжается (полная).
    Ac,
    Unknown,
}

pub fn power() -> Power {
    use windows_sys::Win32::System::Power::{CallNtPowerInformation, SystemBatteryState, SYSTEM_BATTERY_STATE};
    let mut s: SYSTEM_BATTERY_STATE = unsafe { zeroed() };
    let rc = unsafe {
        CallNtPowerInformation(SystemBatteryState, null(), 0, &mut s as *mut _ as _, size_of::<SYSTEM_BATTERY_STATE>() as u32)
    };
    if rc != 0 || s.BatteryPresent == 0 {
        return Power::Unknown;
    }
    // Rate — мВт со знаком (минус — разряд); 0x80000000 — неизвестно.
    let rate = s.Rate as i32;
    let watts = (rate != i32::MIN && rate != 0).then(|| rate.unsigned_abs() as f64 / 1000.0);
    match watts {
        Some(w) if s.Charging != 0 => Power::Charging(w),
        Some(w) if s.Discharging != 0 => Power::Discharging(w),
        _ if s.AcOnLine != 0 => Power::Ac,
        _ => Power::Unknown,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn pagefile_used_not_above_total() {
        let p = super::pagefile().expect("NtQuerySystemInformation(SystemPageFileInformation)");
        eprintln!("pagefile: used {} MB of {} MB", p.used >> 20, p.total >> 20);
        assert!(p.used <= p.total, "used {} > total {}", p.used, p.total);
    }
}
