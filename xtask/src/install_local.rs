//! Number and install a local build without touching the workspace version.

use std::env;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use chrono::{Local, NaiveDate};

pub fn run(root: &Path, args: &[&str]) -> Result<(), String> {
    const USAGE: &str = "usage: cargo xtask install-local";
    if matches!(args, ["-h" | "--help"]) {
        println!("{USAGE}");
        return Ok(());
    }
    if !args.is_empty() {
        return Err(USAGE.into());
    }

    let mut command = match env::consts::OS {
        "windows" => {
            let path = env::var_os("PATH").unwrap_or_default();
            let pwsh = env::split_paths(&path)
                .map(|dir| dir.join("pwsh.exe"))
                .find(|candidate| candidate.is_file())
                .ok_or("PowerShell 7 (pwsh.exe) was not found on PATH. Open PowerShell 7 or add its directory to PATH.")?;
            let mut command = Command::new(pwsh);
            command.args(["-NoProfile", "-File"]).arg(root.join("packaging/windows/install-local.ps1"));
            command
        }
        "linux" => {
            let mut command = Command::new("bash");
            command.arg(root.join("packaging/linux/install-local.sh"));
            command
        }
        _ => return Err("install-local requires Windows or Linux".into()),
    };
    let version = crate::version::read(include_str!("../../Cargo.toml"))?;
    crate::version::validate(&version)?;
    let state = data_dir()?.join("photocraft").join("local-build");
    let (lock, number) = reserve(&state)?;
    let date = Local::now().date_naive();
    let label = build_label(date, number);
    let target = crate::metadata()?
        .get("target_directory")
        .and_then(serde_json::Value::as_str)
        .map(PathBuf::from)
        .ok_or("cargo metadata has no target directory")?
        .join("install-local");
    let dist = target.join("packages").join(number.to_string());
    println!("PhotoCraft {version} · {label}");
    command
        .current_dir(root)
        .env("PHOTOCRAFT_VERSION", version)
        .env("PHOTOCRAFT_BUILD_DATE", date.format("%Y-%m-%d").to_string())
        .env("PHOTOCRAFT_LOCAL_BUILD", label)
        .env_remove("PHOTOCRAFT_OVERRIDE_VERSION")
        .env_remove("PHOTOCRAFT_BUILD_SHA")
        .env("CARGO_TARGET_DIR", target.join("build"))
        .env("DIST", &dist);
    let result = crate::run(command, "local PhotoCraft build and installation");
    drop(lock);
    result.map_err(|e| if dist.exists() { format!("{e}. Build artifacts: {}", dist.display()) } else { e })
}

fn data_dir() -> Result<PathBuf, String> {
    let absolute = |name| env::var_os(name).map(PathBuf::from).filter(|path| path.is_absolute());
    if cfg!(windows) {
        absolute("LOCALAPPDATA").ok_or_else(|| "LOCALAPPDATA is missing or is not absolute".into())
    } else {
        absolute("XDG_DATA_HOME")
            .or_else(|| absolute("HOME").map(|home| home.join(".local/share")))
            .ok_or_else(|| "set XDG_DATA_HOME or HOME to an absolute path".into())
    }
}

fn build_label(date: NaiveDate, number: u64) -> String {
    format!("{} Build {number}", date.format("%d.%m.%Y"))
}

fn reserve(dir: &Path) -> Result<(File, u64), String> {
    let failure = |e| format!("local build counter at {}: {e}", dir.display());
    fs::create_dir_all(dir).map_err(failure)?;
    let lock = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(dir.join("counter.lock")).map_err(failure)?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Err("another PhotoCraft local build is already running for this account".into()),
        Err(TryLockError::Error(e)) => return Err(failure(e)),
    }
    let counter = dir.join("counter");
    let previous = match File::open(&counter) {
        Ok(file) => {
            let mut value = String::new();
            file.take(22).read_to_string(&mut value).map_err(failure)?;
            value
                .strip_suffix('\n')
                .filter(|digits| digits.bytes().all(|digit| digit.is_ascii_digit()))
                .and_then(|digits| digits.parse::<u64>().ok())
                .filter(|n| *n > 0)
                .ok_or_else(|| format!("invalid local build counter at {}", counter.display()))?
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => 0,
        Err(e) => return Err(failure(e)),
    };
    let number = previous.checked_add(1).ok_or("local build counter exhausted")?;
    let temp = dir.join("counter.tmp");
    match fs::remove_file(&temp) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(failure(e)),
    }
    let mut file = File::create_new(&temp).map_err(failure)?;
    writeln!(file, "{number}").and_then(|()| file.sync_all()).map_err(failure)?;
    drop(file);
    fs::rename(&temp, &counter).map_err(failure)?;
    #[cfg(unix)]
    File::open(dir).and_then(|dir| dir.sync_all()).map_err(failure)?;
    Ok((lock, number))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counter_persists_and_serializes_reservations() {
        let dir = tempfile::tempdir().unwrap();
        let (lock, number) = reserve(dir.path()).unwrap();
        assert_eq!(number, 1);
        assert!(reserve(dir.path()).unwrap_err().contains("already running"));
        drop(lock);
        assert_eq!(reserve(dir.path()).unwrap().1, 2);
        assert_eq!(reserve(dir.path()).unwrap().1, 3);
    }

    #[test]
    fn corrupt_or_exhausted_counter_is_never_reset() {
        let dir = tempfile::tempdir().unwrap();
        for invalid in ["", "bogus\n", "0\n", "18446744073709551615\n", "1\njunk"] {
            let path = dir.path().join("counter");
            fs::write(&path, invalid).unwrap();
            assert!(reserve(dir.path()).is_err());
            assert_eq!(fs::read_to_string(path).unwrap(), invalid);
        }
    }

    #[test]
    fn local_build_label_uses_day_month_year_and_decimal_number() {
        let date = NaiveDate::from_ymd_opt(2026, 11, 19).unwrap();
        assert_eq!(build_label(date, 12), "19.11.2026 Build 12");
    }
}
