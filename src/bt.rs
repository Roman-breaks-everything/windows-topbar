// Bluetooth: сколько устройств сейчас подключено — классических (наушники) и Bluetooth LE (мыши, клавиатуры).
// Классический BluetoothFindFirstDevice не видит устройства LE, поэтому читаем признак подключения
// у узлов устройств BTHENUM\DEV_… и BTHLE\DEV_… — тот же, что показывает «Параметры → Устройства».

use std::ptr::{null, null_mut};

use windows_sys::core::GUID;
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::*;
use windows_sys::Win32::Devices::Properties::{DEVPROPKEY, DEVPROPTYPE, DEVPROP_TYPE_BOOLEAN};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// {83DA6326-97A6-4088-9453-A1923F573B29} 15 — устройство подключено (DEVPKEY_Device_IsConnected у узлов Bluetooth).
const IS_CONNECTED: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x83da6326_97a6_4088_9453_a1923f573b29),
    pid: 15,
};

/// Адреса (MAC) подключённых устройств, без повторов.
pub fn connected() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for enumerator in ["BTHENUM", "BTHLE"] {
        let e = wide(enumerator);
        let devs = unsafe { SetupDiGetClassDevsW(null(), e.as_ptr(), null_mut(), DIGCF_ALLCLASSES | DIGCF_PRESENT) };
        if devs == 0 || devs == -1 {
            continue;
        }
        for i in 0.. {
            let mut d: SP_DEVINFO_DATA = unsafe { std::mem::zeroed() };
            d.cbSize = size_of::<SP_DEVINFO_DATA>() as u32;
            if unsafe { SetupDiEnumDeviceInfo(devs, i, &mut d) } == 0 {
                break;
            }
            let mut id = [0u16; 260];
            if unsafe { SetupDiGetDeviceInstanceIdW(devs, &d, id.as_mut_ptr(), id.len() as u32, null_mut()) } == 0 {
                continue;
            }
            let len = id.iter().position(|&c| c == 0).unwrap_or(id.len());
            let id = String::from_utf16_lossy(&id[..len]).to_uppercase();
            // Само устройство — узел «…\DEV_<адрес>\…»; узлы служб (BTHENUM\{GUID}…) пропускаем.
            let Some(rest) = id.split_once("\\DEV_").map(|(_, r)| r) else { continue };
            let addr: String = rest.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
            let (mut ty, mut val): (DEVPROPTYPE, u8) = (0, 0);
            let ok = unsafe {
                SetupDiGetDevicePropertyW(devs, &d, &IS_CONNECTED, &mut ty, &mut val, 1, null_mut(), 0)
            };
            if ok != 0 && ty == DEVPROP_TYPE_BOOLEAN && val != 0 && !out.contains(&addr) {
                out.push(addr);
            }
        }
        unsafe { SetupDiDestroyDeviceInfoList(devs) };
    }
    out
}
