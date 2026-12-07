// Уведомления Windows вместо опроса по таймеру: панель спит, пока не изменится
// папка конфигов, ключ рабочих столов или оформление в реестре.

use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::Threading::CreateEventW;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Config,
    Desktops,
    Theme,
    Privacy,
}

enum Src {
    Dir,
    /// Ключ и следить ли за подключами.
    Key(HKEY, bool),
}

pub struct Watch {
    /// Ожидаемые объекты — для MsgWaitForMultipleObjects.
    pub handles: Vec<HANDLE>,
    items: Vec<(Kind, Src)>,
    /// Ключи рабочих столов найдены — модулю desktops опрос не нужен.
    pub desktops_ok: bool,
    /// Журнал доступа к микрофону, камере и геопозиции под наблюдением.
    pub privacy_ok: bool,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

impl Watch {
    pub fn new(config_dir: &std::path::Path) -> Self {
        let mut w = Watch { handles: Vec::new(), items: Vec::new(), desktops_ok: false, privacy_ok: false };
        unsafe {
            let dir = wide(&config_dir.to_string_lossy());
            let h = FindFirstChangeNotificationW(
                dir.as_ptr(),
                1, // с подпапкой modules
                FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_SIZE,
            );
            if h != INVALID_HANDLE_VALUE && !h.is_null() {
                w.handles.push(h);
                w.items.push((Kind::Config, Src::Dir));
            }
        }
        // Список столов и текущий стол этого сеанса.
        let a = w.add_key(Kind::Desktops, crate::sensors::VD_KEY);
        let b = w.add_key(Kind::Desktops, &crate::sensors::session_vd_key());
        w.desktops_ok = a && b;
        w.add_key(Kind::Theme, crate::theme::PERSONALIZE);
        w.add_key(Kind::Theme, crate::theme::ACCENT);
        // Приложения пишут время начала и конца в подключи — следим за всем деревом.
        w.privacy_ok = crate::privacy::CAPS
            .iter()
            .map(|c| w.add_key_tree(Kind::Privacy, &format!(r"{}\{}", crate::privacy::STORE, c.0), true))
            .fold(true, |a, b| a & b);
        w
    }

    fn add_key(&mut self, kind: Kind, path: &str) -> bool {
        self.add_key_tree(kind, path, false)
    }

    fn add_key_tree(&mut self, kind: Kind, path: &str, tree: bool) -> bool {
        unsafe {
            let mut key: HKEY = null_mut();
            if RegOpenKeyExW(HKEY_CURRENT_USER, wide(path).as_ptr(), 0, KEY_NOTIFY, &mut key) != 0 {
                return false;
            }
            let ev = CreateEventW(null(), 0, 0, null());
            if ev.is_null() {
                RegCloseKey(key);
                return false;
            }
            if !arm_key(key, ev, tree) {
                CloseHandle(ev);
                RegCloseKey(key);
                return false;
            }
            self.handles.push(ev);
            self.items.push((kind, Src::Key(key, tree)));
            true
        }
    }

    /// Сработал объект номер i: подписаться заново и сказать, что изменилось.
    pub fn fired(&self, i: usize) -> Option<Kind> {
        let (kind, src) = self.items.get(i)?;
        unsafe {
            match src {
                Src::Dir => {
                    FindNextChangeNotification(self.handles[i]);
                }
                Src::Key(k, tree) => {
                    arm_key(*k, self.handles[i], *tree);
                }
            }
        }
        Some(*kind)
    }
}

/// Уведомление из реестра одноразовое — после каждого срабатывания ставим заново.
unsafe fn arm_key(key: HKEY, ev: HANDLE, tree: bool) -> bool {
    unsafe { RegNotifyChangeKeyValue(key, tree as i32, REG_NOTIFY_CHANGE_LAST_SET | REG_NOTIFY_THREAD_AGNOSTIC, ev, 1) == 0 }
}
