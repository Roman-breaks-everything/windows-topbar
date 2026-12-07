// Видеокарты: загрузка и температура. Каждая карта опрашивается в темпе своего модуля.
//
// Загрузка — статистика видеоядра Windows (D3DKMTQueryStatistics): время работы каждого движка карты.
// Берётся максимум по движкам, как в Диспетчере задач. Это счётчики dxgkrnl, драйвер карты не вызывается.
// Температура — D3DKMTQueryAdapterInfo(ADAPTERPERFDATA): её отдаёт драйвер, поэтому спрашиваем
// только когда карта не спит (состояние питания устройства D0), иначе можно её разбудить.

use std::cell::RefCell;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::time::Instant;

use windows_sys::core::GUID;
use windows_sys::Wdk::Graphics::Direct3D::*;
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::*;
use windows_sys::Win32::Foundation::LUID;

/// Новый опрос не чаще, чем раз в столько мс, сколько бы модулей ни спрашивало.
const MIN_REFRESH_MS: u128 = 900;

pub const VENDOR_NVIDIA: u32 = 0x10DE;
pub const VENDOR_AMD: u32 = 0x1002;
pub const VENDOR_INTEL: u32 = 0x8086;

#[derive(Clone, Copy, Default)]
pub struct GpuSample {
    pub present: bool,
    pub asleep: bool,
    pub load: Option<u32>,
    pub temp: Option<f64>,
}

struct Adapter {
    handle: u32,
    luid: LUID,
    vendor: u32,
    nodes: u32,
    /// Движки карты: (тип DXGK_ENGINE_TYPE, имя от драйвера).
    engines: Vec<(i32, String)>,
    prev_running: Vec<i64>,
    prev_time: Option<Instant>,
    sample: GpuSample,
    /// Устройство карты в списке SetupDi — ищется один раз, дальше читается только питание.
    dev: Option<SP_DEVINFO_DATA>,
    /// Хоть один модуль показывает температуру этой карты.
    want_temp: bool,
    /// Когда карту опрашивали в последний раз.
    last: Option<Instant>,
}

struct Gpus {
    adapters: Vec<Adapter>,
    /// Устройства класса «Видеоадаптеры» — для чтения состояния питания без обращения к драйверу.
    devs: HDEVINFO,
}

thread_local! {
    static GPUS: RefCell<Option<Gpus>> = const { RefCell::new(None) };
}

/// Данные карты нужного производителя. Опрашивается только эта карта и не чаще MIN_REFRESH_MS:
/// так у каждой карты свой темп — тот, что задан интервалом её модуля.
/// want_temp — модулю нужна температура; если её никто не показывает, драйвер не спрашиваем.
pub fn sample(vendor: u32, want_temp: bool) -> GpuSample {
    GPUS.with_borrow_mut(|g| {
        let gpus = g.get_or_insert_with(Gpus::open);
        let devs = gpus.devs;
        let Some(a) = gpus.adapters.iter_mut().find(|a| a.vendor == vendor) else { return GpuSample::default() };
        a.want_temp |= want_temp;
        if a.last.is_none_or(|t| t.elapsed().as_millis() >= MIN_REFRESH_MS) {
            a.refresh(devs);
            a.last = Some(Instant::now());
        }
        a.sample
    })
}

impl Gpus {
    fn open() -> Self {
        let mut adapters = Vec::new();
        unsafe {
            let mut e = D3DKMT_ENUMADAPTERS2 { NumAdapters: 0, pAdapters: null_mut() };
            if D3DKMTEnumAdapters2(&mut e) >= 0 && e.NumAdapters > 0 {
                let mut list: Vec<D3DKMT_ADAPTERINFO> = vec![zeroed(); e.NumAdapters as usize];
                e.pAdapters = list.as_mut_ptr();
                if D3DKMTEnumAdapters2(&mut e) >= 0 {
                    list.truncate(e.NumAdapters as usize);
                    for info in list {
                        let vendor = vendor_of(info.hAdapter);
                        // Microsoft Basic Render Driver и прочие программные адаптеры не нужны.
                        if ![VENDOR_NVIDIA, VENDOR_AMD, VENDOR_INTEL].contains(&vendor)
                            || adapters.iter().any(|a: &Adapter| a.vendor == vendor)
                        {
                            close(info.hAdapter);
                            continue;
                        }
                        let nodes = node_count(info.AdapterLuid);
                        let engines = (0..nodes).map(|n| node_meta(info.hAdapter, n)).collect();
                        adapters.push(Adapter {
                            handle: info.hAdapter,
                            luid: info.AdapterLuid,
                            vendor,
                            nodes,
                            engines,
                            prev_running: vec![0; nodes as usize],
                            prev_time: None,
                            sample: GpuSample { present: true, ..Default::default() },
                            dev: None,
                            want_temp: false,
                            last: None,
                        });
                    }
                }
            }
        }
        const GUID_DEVCLASS_DISPLAY: GUID = GUID::from_u128(0x4d36e968_e325_11ce_bfc1_08002be10318);
        let devs = unsafe { SetupDiGetClassDevsW(&GUID_DEVCLASS_DISPLAY, null(), null_mut(), DIGCF_PRESENT) };
        for a in &mut adapters {
            a.dev = find_device(devs, a.vendor);
        }
        Gpus { adapters, devs }
    }
}

impl Adapter {
    fn refresh(&mut self, devs: HDEVINFO) {
        let a = self;
        let now = Instant::now();
        let mut lap = crate::stats::Lap::new();
        let tag = format!("g{:04X}", a.vendor);
        {
            a.sample.asleep = a.dev.and_then(|d| power_state(devs, &d)).is_some_and(|d| d != 1);
            lap.mark(&format!("{tag}.power"));
            if a.sample.asleep {
                // Спящая карта ничего не делает: движки не опрашиваем, температуру не спрашиваем (разбудим).
                a.prev_time = None;
                a.sample.load = Some(0);
                a.sample.temp = None;
                return;
            }
            // Загрузка: максимум по движкам за время с прошлого опроса.
            let mut max_pct = 0f64;
            for n in 0..a.nodes {
                // Служебные движки драйвера (таймер, защита контента) пользовательскую нагрузку не показывают,
                // а каждый запрос стоит 0,2–0,6 мс (замер 07.12.2026 на AMD с 10 движками).
                if service_engine(&a.engines[n as usize]) {
                    continue;
                }
                let running = node_running_time(a.luid, n);
                if crate::stats::on() {
                    let (t, name) = &a.engines[n as usize];
                    lap.mark(&format!("{tag}.n{n:02} t{t} {name}"));
                }
                if let (Some(t0), Some(r)) = (a.prev_time, running) {
                    let dt = now.duration_since(t0).as_nanos() as f64 / 100.0; // единицы по 100 нс
                    let dr = (r - a.prev_running[n as usize]).max(0) as f64;
                    if dt > 0.0 {
                        max_pct = max_pct.max(dr / dt * 100.0);
                    }
                }
                if let Some(r) = running {
                    a.prev_running[n as usize] = r;
                }
            }
            lap.mark(&format!("{tag}.nodes{}", a.nodes));
            let first = a.prev_time.is_none();
            a.prev_time = Some(now);
            a.sample.load = if first { None } else { Some(max_pct.round().min(100.0) as u32) };

            a.sample.temp = if a.want_temp { temperature(a.handle) } else { None };
            lap.mark(&format!("{tag}.temp"));
        }
    }
}

fn vendor_of(handle: u32) -> u32 {
    unsafe {
        let mut ids: D3DKMT_QUERY_DEVICE_IDS = zeroed();
        let mut q = D3DKMT_QUERYADAPTERINFO {
            hAdapter: handle,
            Type: KMTQAITYPE_PHYSICALADAPTERDEVICEIDS,
            pPrivateDriverData: &mut ids as *mut _ as _,
            PrivateDriverDataSize: size_of::<D3DKMT_QUERY_DEVICE_IDS>() as u32,
        };
        if D3DKMTQueryAdapterInfo(&mut q) >= 0 { ids.DeviceIds.VendorID } else { 0 }
    }
}

fn close(handle: u32) {
    let c = D3DKMT_CLOSEADAPTER { hAdapter: handle };
    unsafe { D3DKMTCloseAdapter(&c) };
}

fn node_count(luid: LUID) -> u32 {
    unsafe {
        let mut q: D3DKMT_QUERYSTATISTICS = zeroed();
        q.Type = D3DKMT_QUERYSTATISTICS_ADAPTER;
        q.AdapterLuid = luid;
        if D3DKMTQueryStatistics(&q) >= 0 { q.QueryResult.AdapterInformation.NodeCount } else { 0 }
    }
}

/// Служебный движок: тип «Other» и имя драйвера «Timer …» или «Security …».
fn service_engine((kind, name): &(i32, String)) -> bool {
    *kind == DXGK_ENGINE_TYPE_OTHER && (name.starts_with("Timer") || name.starts_with("Security"))
}

/// Тип и имя движка карты (Диспетчер задач показывает эти имена: 3D, Copy, Video Decode...).
fn node_meta(handle: u32, node: u32) -> (i32, String) {
    unsafe {
        let mut m: D3DKMT_NODEMETADATA = zeroed();
        m.NodeOrdinalAndAdapterIndex = node;
        let mut q = D3DKMT_QUERYADAPTERINFO {
            hAdapter: handle,
            Type: KMTQAITYPE_NODEMETADATA,
            pPrivateDriverData: &mut m as *mut _ as _,
            PrivateDriverDataSize: size_of::<D3DKMT_NODEMETADATA>() as u32,
        };
        if D3DKMTQueryAdapterInfo(&mut q) < 0 {
            return (-1, String::new());
        }
        let name = m.NodeData.FriendlyName; // копия: структура упакована, ссылка на поле нельзя
        let len = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        let kind = m.NodeData.EngineType;
        (kind, String::from_utf16_lossy(&name[..len]))
    }
}

fn node_running_time(luid: LUID, node: u32) -> Option<i64> {
    unsafe {
        let mut q: D3DKMT_QUERYSTATISTICS = zeroed();
        q.Type = D3DKMT_QUERYSTATISTICS_NODE;
        q.AdapterLuid = luid;
        q.Anonymous.QueryNode.NodeId = node;
        (D3DKMTQueryStatistics(&q) >= 0).then(|| q.QueryResult.NodeInformation.GlobalInformation.RunningTime)
    }
}

/// Температура от драйвера, °C. Драйвер отдаёт десятые доли градуса; 0 — не поддерживает.
fn temperature(handle: u32) -> Option<f64> {
    unsafe {
        let mut perf: D3DKMT_ADAPTER_PERFDATA = zeroed();
        let mut q = D3DKMT_QUERYADAPTERINFO {
            hAdapter: handle,
            Type: KMTQAITYPE_ADAPTERPERFDATA,
            pPrivateDriverData: &mut perf as *mut _ as _,
            PrivateDriverDataSize: size_of::<D3DKMT_ADAPTER_PERFDATA>() as u32,
        };
        (D3DKMTQueryAdapterInfo(&mut q) >= 0 && perf.Temperature > 0).then(|| perf.Temperature as f64 / 10.0)
    }
}

/// Найти в диспетчере устройств видеокарту производителя (по VEN_xxxx в Hardware ID).
fn find_device(devs: HDEVINFO, vendor: u32) -> Option<SP_DEVINFO_DATA> {
    if devs == -1 || devs == 0 {
        return None;
    }
    let needle = format!("VEN_{vendor:04X}");
    unsafe {
        let mut i = 0;
        loop {
            let mut d: SP_DEVINFO_DATA = zeroed();
            d.cbSize = size_of::<SP_DEVINFO_DATA>() as u32;
            if SetupDiEnumDeviceInfo(devs, i, &mut d) == 0 {
                return None;
            }
            i += 1;
            let mut hw = [0u16; 512];
            if SetupDiGetDeviceRegistryPropertyW(devs, &d, SPDRP_HARDWAREID, null_mut(), hw.as_mut_ptr() as _, (hw.len() * 2) as u32, null_mut()) == 0 {
                continue;
            }
            if String::from_utf16_lossy(&hw).to_uppercase().contains(&needle) {
                return Some(d);
            }
        }
    }
}

/// Текущее состояние питания карты (1 = D0, работает; 4 = D3, спит).
/// Читается из диспетчера устройств, к драйверу карты не обращается.
fn power_state(devs: HDEVINFO, d: &SP_DEVINFO_DATA) -> Option<i32> {
    let mut pd = [0u8; 64];
    let ok = unsafe {
        SetupDiGetDeviceRegistryPropertyW(devs, d, SPDRP_DEVICE_POWER_DATA, null_mut(), pd.as_mut_ptr(), pd.len() as u32, null_mut())
    };
    // CM_POWER_DATA: PD_Size (u32), PD_MostRecentPowerState (i32), ...
    (ok != 0).then(|| i32::from_le_bytes([pd[4], pd[5], pd[6], pd[7]]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_engines_are_timer_and_security_only() {
        assert!(service_engine(&(DXGK_ENGINE_TYPE_OTHER, "Timer 0".into())));
        assert!(service_engine(&(DXGK_ENGINE_TYPE_OTHER, "Security 1".into())));
        assert!(!service_engine(&(DXGK_ENGINE_TYPE_OTHER, "Video Decode 1".into())));
        assert!(!service_engine(&(DXGK_ENGINE_TYPE_OTHER, "Compute 0".into())));
        assert!(!service_engine(&(DXGK_ENGINE_TYPE_3D, "Timer".into())));
    }
}
