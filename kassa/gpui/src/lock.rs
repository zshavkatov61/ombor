//! Одна касса на одну папку данных (часть 3). У окна на Tauri это плагин single-instance; здесь
//! замок ОС на файле `kassa.lock` в папке данных (LockFileEx на Windows, flock на macOS и Linux).
//! ОС снимает замок, когда процесс закрывается, даже аварийно: «залипнуть» он не может.
//! Вторая копия на той же папке базу не открывает и показывает «Касса уже открыта».

use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

/// Держит замок, пока живёт (до выхода из программы).
#[derive(Debug)]
pub struct Lock(#[allow(dead_code)] File);

#[derive(Debug, PartialEq)]
pub enum Problem {
    /// Папку уже открыла другая копия кассы.
    Busy,
    /// Папку или файл замка не открыть (права, диск).
    Failed(String),
}

pub const FILE: &str = "kassa.lock";

/// Берёт замок папки. wait: сколько ждать, если его держит другая копия (новая версия после
/// обновления ждёт, пока закроется прежняя), иначе сразу Busy.
pub fn acquire(dir: &Path, wait: Duration) -> Result<Lock, Problem> {
    std::fs::create_dir_all(dir).map_err(|e| Problem::Failed(format!("папка {}: {e}", dir.display())))?;
    let path = dir.join(FILE);
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| Problem::Failed(format!("{}: {e}", path.display())))?;
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => break,
            Err(TryLockError::WouldBlock) if started.elapsed() < wait => std::thread::sleep(Duration::from_millis(200)),
            Err(TryLockError::WouldBlock) => return Err(Problem::Busy),
            Err(TryLockError::Error(e)) => return Err(Problem::Failed(format!("{}: {e}", path.display()))),
        }
    }
    // Для того, кто разбирается: какой процесс держит папку.
    let _ = file.set_len(0);
    let _ = write!(file, "{}", std::process::id());
    let _ = file.flush();
    Ok(Lock(file))
}

#[cfg(test)]
mod tests {
    use super::{Problem, acquire};
    use std::time::{Duration, Instant};

    #[test]
    fn a_second_copy_on_the_same_folder_is_refused_until_the_first_closes() {
        let dir = std::env::temp_dir().join(format!("kassa-gpui-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = acquire(&dir, Duration::ZERO).unwrap();
        assert_eq!(acquire(&dir, Duration::ZERO).unwrap_err(), Problem::Busy);
        let started = Instant::now();
        assert_eq!(acquire(&dir, Duration::from_millis(500)).unwrap_err(), Problem::Busy);
        assert!(started.elapsed() >= Duration::from_millis(500));
        // Другая папка — другая касса.
        let other = acquire(&dir.join("other"), Duration::ZERO).unwrap();
        // Первая закрывается, пока вторая ждёт: замок переходит ко второй.
        let waiting = {
            let dir = dir.clone();
            std::thread::spawn(move || acquire(&dir, Duration::from_secs(10)).map(|_| ()))
        };
        std::thread::sleep(Duration::from_millis(300));
        drop(first);
        assert_eq!(waiting.join().unwrap(), Ok(()));
        assert_eq!(std::fs::read_to_string(dir.join(super::FILE)).unwrap(), std::process::id().to_string());
        drop(other);
        let _ = std::fs::remove_dir_all(dir);
    }
}
