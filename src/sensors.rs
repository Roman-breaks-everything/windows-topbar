// Датчики без прав администратора: CPU, память, температура ACPI-зоны, батарея.

use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use windows_sys::core::GUID;
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::*;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::IO::DeviceIoControl;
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

// ---------- Батарея: IOCTL_BATTERY_QUERY_STATUS ----------

const GUID_DEVICE_BATTERY: GUID = GUID {
    data1: 0x72631e54, data2: 0x78a4, data3: 0x11d0,
    data4: [0xbc, 0xf7, 0x00, 0xaa, 0x00, 0xb7, 0xb3, 0x2a],
};
const IOCTL_BATTERY_QUERY_TAG: u32 = 0x0029_4040;
const IOCTL_BATTERY_QUERY_STATUS: u32 = 0x0029_404C;
const BATTERY_POWER_ON_LINE: u32 = 0x1;
const BATTERY_DISCHARGING: u32 = 0x2;
const BATTERY_CHARGING: u32 = 0x4;
const BATTERY_UNKNOWN_RATE: i32 = i32::MIN;

#[repr(C)]
#[derive(Default)]
struct BatteryWaitStatus {
    battery_tag: u32,
    timeout: u32,
    power_state: u32,
    low_capacity: u32,
    high_capacity: u32,
}

#[repr(C)]
#[derive(Default)]
struct BatteryStatus {
    power_state: u32,
    capacity: u32,
    voltage: u32,
    rate: i32, // мВт: минус — разряд, плюс — заряд
}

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
    unsafe {
        let devs = SetupDiGetClassDevsW(&GUID_DEVICE_BATTERY, null(), null_mut(), DIGCF_PRESENT | DIGCF_DEVICEINTERFACE);
        if devs as isize == INVALID_HANDLE_VALUE as isize {
            return Power::Unknown;
        }
        let result = first_battery(devs).unwrap_or(Power::Unknown);
        SetupDiDestroyDeviceInfoList(devs);
        result
    }
}

unsafe fn first_battery(devs: HDEVINFO) -> Option<Power> {
    unsafe {
        let mut ifd: SP_DEVICE_INTERFACE_DATA = zeroed();
        ifd.cbSize = size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
        if SetupDiEnumDeviceInterfaces(devs, null(), &GUID_DEVICE_BATTERY, 0, &mut ifd) == 0 {
            return None;
        }
        let mut need = 0u32;
        SetupDiGetDeviceInterfaceDetailW(devs, &ifd, null_mut(), 0, &mut need, null_mut());
        if need == 0 {
            return None;
        }
        let mut buf = vec![0u64; need as usize / 8 + 1];
        let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
        (*detail).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
        if SetupDiGetDeviceInterfaceDetailW(devs, &ifd, detail, need, null_mut(), null_mut()) == 0 {
            return None;
        }
        let path = (*detail).DevicePath.as_ptr();
        let h = CreateFileW(
            path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
            null(), OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, null_mut(),
        );
        if h == INVALID_HANDLE_VALUE {
            return None;
        }
        let res = query_status(h);
        CloseHandle(h);
        res
    }
}

unsafe fn query_status(h: HANDLE) -> Option<Power> {
    unsafe {
        let mut ret = 0u32;
        let wait = 0u32;
        let mut tag = 0u32;
        if DeviceIoControl(h, IOCTL_BATTERY_QUERY_TAG, &wait as *const _ as _, 4, &mut tag as *mut _ as _, 4, &mut ret, null_mut()) == 0
            || tag == 0
        {
            return None;
        }
        let bws = BatteryWaitStatus { battery_tag: tag, ..Default::default() };
        let mut bs = BatteryStatus::default();
        if DeviceIoControl(
            h, IOCTL_BATTERY_QUERY_STATUS,
            &bws as *const _ as _, size_of::<BatteryWaitStatus>() as u32,
            &mut bs as *mut _ as _, size_of::<BatteryStatus>() as u32,
            &mut ret, null_mut(),
        ) == 0
        {
            return None;
        }
        let watts = if bs.rate == BATTERY_UNKNOWN_RATE { None } else { Some(bs.rate.unsigned_abs() as f64 / 1000.0) };
        Some(match (bs.power_state, watts) {
            (s, Some(w)) if s & BATTERY_CHARGING != 0 && w > 0.0 => Power::Charging(w),
            (s, Some(w)) if s & BATTERY_DISCHARGING != 0 && w > 0.0 => Power::Discharging(w),
            (s, _) if s & BATTERY_POWER_ON_LINE != 0 => Power::Ac,
            _ => Power::Unknown,
        })
    }
}
