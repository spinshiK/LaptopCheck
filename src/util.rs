//! Small shared helpers: WMI value access, portable tool discovery and
//! subprocess execution with a hard timeout.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use wmi::Variant;

pub type WmiRow = HashMap<String, Variant>;

/// Read a WMI property. WMI property names are case-insensitive.
pub fn wv<'a>(row: &'a WmiRow, key: &str) -> Option<&'a Variant> {
    row.get(key).or_else(|| {
        row.iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(key))
            .map(|(_, value)| value)
    })
}

pub fn vstr(value: &Variant) -> Option<String> {
    match value {
        Variant::String(text) => {
            let clean = text.trim_matches(|c: char| c == '\0' || c.is_whitespace());
            (!clean.is_empty()).then(|| clean.to_string())
        }
        Variant::Array(items) => {
            let joined = items.iter().filter_map(vstr).collect::<Vec<_>>().join(", ");
            (!joined.is_empty()).then_some(joined)
        }
        Variant::I1(v) => Some(v.to_string()),
        Variant::I2(v) => Some(v.to_string()),
        Variant::I4(v) => Some(v.to_string()),
        Variant::I8(v) => Some(v.to_string()),
        Variant::UI1(v) => Some(v.to_string()),
        Variant::UI2(v) => Some(v.to_string()),
        Variant::UI4(v) => Some(v.to_string()),
        Variant::UI8(v) => Some(v.to_string()),
        Variant::R4(v) => Some(v.to_string()),
        Variant::R8(v) => Some(v.to_string()),
        Variant::Bool(v) => Some(v.to_string()),
        _ => None,
    }
}

pub fn wstr(row: &WmiRow, key: &str) -> Option<String> {
    wv(row, key).and_then(vstr)
}

pub fn wu64(row: &WmiRow, key: &str) -> Option<u64> {
    match wv(row, key)? {
        Variant::I1(v) => Some(*v as u64),
        Variant::I2(v) => Some(*v as u64),
        Variant::I4(v) => (*v >= 0).then_some(*v as u64),
        Variant::I8(v) => (*v >= 0).then_some(*v as u64),
        Variant::UI1(v) => Some(*v as u64),
        Variant::UI2(v) => Some(*v as u64),
        Variant::UI4(v) => Some(*v as u64),
        Variant::UI8(v) => Some(*v),
        Variant::R4(v) if v.is_finite() && *v >= 0.0 => Some(*v as u64),
        Variant::R8(v) if v.is_finite() && *v >= 0.0 => Some(*v as u64),
        Variant::String(text) => text.trim().parse::<u64>().ok(),
        _ => None,
    }
}

pub fn wf64(row: &WmiRow, key: &str) -> Option<f64> {
    match wv(row, key)? {
        Variant::R4(v) => Some(*v as f64),
        Variant::R8(v) => Some(*v),
        Variant::I1(v) => Some(*v as f64),
        Variant::I2(v) => Some(*v as f64),
        Variant::I4(v) => Some(*v as f64),
        Variant::I8(v) => Some(*v as f64),
        Variant::UI1(v) => Some(*v as f64),
        Variant::UI2(v) => Some(*v as f64),
        Variant::UI4(v) => Some(*v as f64),
        Variant::UI8(v) => Some(*v as f64),
        Variant::String(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    }
}

pub fn wbool(row: &WmiRow, key: &str) -> Option<bool> {
    match wv(row, key)? {
        Variant::Bool(v) => Some(*v),
        Variant::UI1(v) => Some(*v != 0),
        Variant::UI4(v) => Some(*v != 0),
        Variant::I4(v) => Some(*v != 0),
        Variant::String(text) => match text.trim().to_ascii_lowercase().as_str() {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// Directory containing the running executable. Falls back to the current
/// directory for unusual launch contexts.
pub fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
}

fn find_in_dir(dir: &Path, names: &[&str]) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .collect();
    files.sort();
    for wanted in names {
        if let Some(found) = files
            .iter()
            .find(|path| {
                path.file_name()
                    .and_then(OsStr::to_str)
                    .is_some_and(|name| name.eq_ignore_ascii_case(wanted))
            })
            .cloned()
        {
            return Some(found);
        }
    }
    None
}

/// Resolve a helper EXE placed next to LaptopCheck.exe. A few conventional
/// subfolders are checked too, followed by PATH as a last resort.
pub fn find_tool(names: &[&str], subdirs: &[&str]) -> Option<PathBuf> {
    let base = exe_dir();
    let cwd = std::env::current_dir().unwrap_or_else(|_| base.clone());
    let mut roots = vec![base];
    if cwd != roots[0] {
        roots.push(cwd);
    }
    for root in &roots {
        if let Some(found) = find_in_dir(root, names) {
            return Some(found);
        }
        for sub in subdirs {
            if let Some(found) = find_in_dir(&root.join(sub), names) {
                return Some(found);
            }
        }
    }
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        if let Some(found) = find_in_dir(&dir, names) {
            return Some(found);
        }
    }
    None
}

/// Output of a process that was started successfully. A non-zero exit status
/// is data, not an error: smartctl, for example, returns a bit mask.
pub struct CmdOutput {
    pub status_code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl CmdOutput {
    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

/// Run a console helper without flashing a console window and kill it if it
/// hangs (a failing S.M.A.R.T. bridge can otherwise block for minutes).
pub fn run_capture_timeout(program: &Path, args: &[&str], timeout: Duration) -> Result<CmdOutput> {
    use std::os::windows::process::CommandExt;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);
    let mut child = command
        .spawn()
        .with_context(|| format!("не удалось запустить {}", program.display()))?;

    let mut out_pipe = child.stdout.take().ok_or_else(|| anyhow!("нет stdout"))?;
    let mut err_pipe = child.stderr.take().ok_or_else(|| anyhow!("нет stderr"))?;
    let out_reader = thread::spawn(move || {
        let mut data = Vec::new();
        let _ = out_pipe.read_to_end(&mut data);
        data
    });
    let err_reader = thread::spawn(move || {
        let mut data = Vec::new();
        let _ = err_pipe.read_to_end(&mut data);
        data
    });

    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if started.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_reader.join();
                    let _ = err_reader.join();
                    return Err(anyhow!(
                        "{} не ответил за {} с; процесс остановлен",
                        program.display(),
                        timeout.as_secs()
                    ));
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(anyhow!("ошибка ожидания {}: {error}", program.display()));
            }
        }
    };
    let stdout = out_reader.join().unwrap_or_default();
    let stderr = err_reader.join().unwrap_or_default();
    Ok(CmdOutput {
        status_code: status.code(),
        stdout,
        stderr,
    })
}

pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["Б", "КиБ", "МиБ", "ГиБ", "ТиБ"];
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} Б")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

pub fn format_wh(mwh: u64) -> String {
    format!("{:.1} Вт·ч", mwh as f64 / 1000.0)
}

pub fn format_opt_string(value: &Option<String>, missing: &str) -> String {
    value
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(missing)
        .to_string()
}

pub fn clean_serial(value: &Option<String>) -> Option<String> {
    let text = value.as_deref()?.trim();
    if text.is_empty()
        || text.eq_ignore_ascii_case("to be filled by o.e.m.")
        || text.eq_ignore_ascii_case("system serial number")
        || text.eq_ignore_ascii_case("default string")
        || text.eq_ignore_ascii_case("none")
    {
        None
    } else {
        Some(text.to_string())
    }
}

pub fn local_timestamp_for_file() -> String {
    chrono::Local::now().format("%Y%m%d_%H%M%S").to_string()
}

pub fn documents_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(profile) = std::env::var("USERPROFILE") {
            let candidate = PathBuf::from(profile).join("Documents");
            if candidate.is_dir() {
                return candidate;
            }
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn probe_writable_dir(dir: &Path) -> bool {
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(
        ".laptopcheck-write-test-{}.tmp",
        std::process::id()
    ));
    match fs::write(&probe, b"LaptopCheck") {
        Ok(()) => {
            let _ = fs::remove_file(probe);
            true
        }
        Err(_) => false,
    }
}

fn choose_writable_dir(candidates: &[PathBuf]) -> PathBuf {
    for dir in candidates {
        if probe_writable_dir(dir) {
            return dir.clone();
        }
    }
    std::env::temp_dir().join("LaptopCheck")
}

fn local_app_data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir())
}

/// Documents is the preferred location, but Controlled Folder Access, a
/// read-only USB stick or a locked-down profile must not prevent logging.
/// Each candidate is actually probed for writability before it is returned.
pub fn report_dir() -> PathBuf {
    choose_writable_dir(&[
        documents_dir().join("LaptopCheck"),
        exe_dir().join("LaptopCheck_reports"),
        local_app_data_dir().join("LaptopCheck").join("reports"),
        std::env::temp_dir().join("LaptopCheck").join("reports"),
    ])
}

pub fn default_report_path() -> PathBuf {
    report_dir().join(format!("LaptopCheck_{}.html", local_timestamp_for_file()))
}

pub fn default_logs_dir() -> PathBuf {
    choose_writable_dir(&[
        documents_dir().join("LaptopCheck").join("logs"),
        exe_dir().join("LaptopCheck_logs"),
        local_app_data_dir().join("LaptopCheck").join("logs"),
        std::env::temp_dir().join("LaptopCheck").join("logs"),
    ])
}

pub fn is_elevated() -> bool {
    unsafe { windows::Win32::UI::Shell::IsUserAnAdmin().as_bool() }
}

/// Ask Windows for elevation via the standard UAC prompt. The current process
/// is not modified; on success the caller can close itself.
pub fn relaunch_elevated() -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let exe = std::env::current_exe().map_err(|error| format!("current_exe: {error}"))?;
    let operation: Vec<u16> = "runas".encode_utf16().chain(std::iter::once(0)).collect();
    let file: Vec<u16> = exe
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let params: Vec<u16> = std::iter::once(0).collect();
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(operation.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR(params.as_ptr()),
            None,
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize > 32 {
        Ok(())
    } else {
        Err(format!(
            "Windows не запустила elevated-копию (ShellExecuteW = {}). Возможно, запрос UAC отклонён.",
            result.0 as isize
        ))
    }
}

/// Open an existing report or folder in the user's default associated app.
pub fn open_path(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    if !path.exists() {
        return Err(format!("Файл ещё не создан: {}", path.display()));
    }
    let operation: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
    let file: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(operation.as_ptr()),
            PCWSTR(file.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize > 32 {
        Ok(())
    } else {
        Err(format!(
            "Windows не открыла файл (ShellExecuteW = {}).",
            result.0 as isize
        ))
    }
}
