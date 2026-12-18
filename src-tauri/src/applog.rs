//! Журнал в файл. У установленного .exe нет консоли, и без файла не узнать,
//! что пошло не так через час работы.
//!
//! Windows: %LOCALAPPDATA%\com.podpevka.app\logs\podpevka.log

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// Больше — начинаем файл заново, чтобы журнал не рос бесконечно.
const MAX_BYTES: u64 = 1024 * 1024;

static FILE: OnceLock<Mutex<File>> = OnceLock::new();

pub fn init(dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    let path = dir.join("podpevka.log");
    let too_big = std::fs::metadata(&path)
        .map(|m| m.len() > MAX_BYTES)
        .unwrap_or(false);
    let file = OpenOptions::new()
        .create(true)
        .append(!too_big)
        .write(true)
        .truncate(too_big)
        .open(&path);
    if let Ok(file) = file {
        let _ = FILE.set(Mutex::new(file));
    }
    line(&format!(
        "--- запуск, версия {} ---",
        env!("CARGO_PKG_VERSION")
    ));
}

pub fn line(msg: &str) {
    let text = format!("{} {msg}", timestamp());
    eprintln!("{text}");
    if let Some(Ok(mut f)) = FILE.get().map(|m| m.lock()) {
        let _ = writeln!(f, "{text}");
    }
}

/// «2026-12-18 14:03:27 UTC» без сторонних библиотек.
fn timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (days, rem) = (secs / 86_400, secs % 86_400);
    let (y, m, d) = civil_from_days(days as i64);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02} UTC",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Дни с 1970-01-01 → (год, месяц, день). Алгоритм Говарда Хиннанта.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

macro_rules! log {
    ($($t:tt)*) => { $crate::applog::line(&format!($($t)*)) };
}
pub(crate) use log;

#[cfg(test)]
mod tests {
    #[test]
    fn dates() {
        assert_eq!(super::civil_from_days(0), (1970, 1, 1));
        assert_eq!(super::civil_from_days(20_805), (2026, 12, 18));
        assert_eq!(super::civil_from_days(11_016), (2000, 2, 29));
    }
}
