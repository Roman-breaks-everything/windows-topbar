// Синхронизация MEGAcmd, который работает в WSL.
// Опрашивать MEGAcmd из Windows дорого: каждый вызов wsl.exe — около 140 мс. Поэтому в WSL крутится
// маленький цикл (~/.local/bin/topbar-mega-status.sh), он пишет одну строку в файл на диске C:,
// а панель только читает этот файл. Цикл панель запускает сама через скрытый wsl.exe — при старте
// и если файл давно не обновлялся (WSL перезапускали); второй экземпляр цикла сразу выходит.

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

/// Файл старше этого — цикл в WSL не работает, показывать нечего.
const STALE: Duration = Duration::from_secs(90);
/// Не чаще одного запуска wsl.exe за это время.
const RELAUNCH: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Status {
    /// Сколько передач идёт.
    pub transfers: u32,
    /// Общий процент передач, загрузка и выгрузка вместе.
    pub percent: u32,
    /// Синков на паузе, выключенных или с ошибкой.
    pub bad: u32,
    /// Синков, которые ещё сверяются.
    pub pending: u32,
    /// Из передач: сколько скачивается и сколько отправляется. Старый скрипт их не пишет — тогда 0.
    pub downloads: u32,
    pub uploads: u32,
}

pub struct Mega {
    file: PathBuf,
    /// Тот же файл, как его видит WSL: /mnt/c/...
    wsl_file: String,
    launched: Option<Instant>,
}

impl Mega {
    pub fn new() -> Self {
        let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
        let file = PathBuf::from(&local).join("topbar").join("mega.status");
        let _ = std::fs::create_dir_all(file.parent().unwrap_or(&file));
        Mega { wsl_file: to_wsl(&file.to_string_lossy()), file, launched: None }
    }

    /// Текущее состояние; None — цикл в WSL не работает или MEGAcmd не запущен.
    pub fn poll(&mut self) -> Option<Status> {
        let fresh = std::fs::metadata(&self.file)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .is_some_and(|age| age < STALE);
        if !fresh {
            self.launch();
            return None;
        }
        let text = std::fs::read_to_string(&self.file).ok()?;
        let f: Vec<u32> = text.split_whitespace().filter_map(|s| s.parse().ok()).collect();
        if f.len() < 5 || f[4] == 0 {
            return None; // строка битая или mega-cmd-server не запущен
        }
        Some(Status {
            transfers: f[0],
            percent: f[1].min(100),
            bad: f[2],
            pending: f[3],
            downloads: f.get(5).copied().unwrap_or(0),
            uploads: f.get(6).copied().unwrap_or(0),
        })
    }

    fn launch(&mut self) {
        if self.launched.is_some_and(|t| t.elapsed() < RELAUNCH) {
            return;
        }
        self.launched = Some(Instant::now());
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // $HOME раскрывает sh внутри WSL; путь к файлу — отдельным аргументом.
        let _ = std::process::Command::new("wsl.exe")
            .args(["-e", "sh", "-c", r#"exec sh "$HOME/.local/bin/topbar-mega-status.sh" "$1""#, "sh", &self.wsl_file])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
}

/// C:\Users\X\file -> /mnt/c/Users/X/file
fn to_wsl(p: &str) -> String {
    let mut c = p.chars();
    match (c.next(), c.next()) {
        (Some(d), Some(':')) => format!("/mnt/{}{}", d.to_ascii_lowercase(), c.as_str().replace('\\', "/")),
        _ => p.replace('\\', "/"),
    }
}
