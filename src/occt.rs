//! OCCT integration: builds a small command-line schedule for CPU+RAM, VRAM
//! or power testing, launches the official OCCT launcher and parses the
//! auto-saved HTML report for the error counters.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use chrono::Local;
use serde_json::{json, Value};

use crate::model::{OcctKind, OcctRun, OcctState};
use crate::util;

pub struct OcctMsg {
    pub run: OcctRun,
}

/// OCCT's self-extracting launcher clears its temporary `State` folder on
/// every start, which resets the accepted EULA. Once the launcher has been
/// unpacked, we keep the extracted runtime under LocalAppData and launch
/// `OCCTGUI.exe` directly on later runs, so the accepted license survives.
fn persistent_root() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("LaptopCheck")
        .join("occt_runtime")
}

fn gui_in_occt_dir(dir: &Path) -> Option<PathBuf> {
    let gui = dir.join("Resources").join("OCCTGUI.exe");
    gui.is_file().then_some(gui)
}

/// OCCT checks for this marker next to its executable and skips the
/// "Update available" modal that would otherwise block an unattended test.
fn disable_update_prompts(root: &Path) {
    for dir in [root.join("OCCT"), root.join("OCCT").join("Resources")] {
        let _ = fs::create_dir_all(&dir);
        let _ = fs::write(dir.join("disable_update"), b"");
    }
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let source = entry.path();
        let destination = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&source, &destination)?;
        } else {
            fs::copy(&source, &destination)?;
        }
    }
    Ok(())
}

/// Copies an already accepted OCCT runtime out of `%TEMP%\OCCT` before the
/// launcher wipes it. Errors are ignored: the launcher will simply run once
/// more and show its EULA again if the migration was not possible.
fn migrate_legacy_runtime() {
    let root = persistent_root();
    let destination = root.join("OCCT");
    if gui_in_occt_dir(&destination).is_some() {
        return;
    }
    let legacy = std::env::temp_dir().join("OCCT");
    if gui_in_occt_dir(&legacy).is_some() {
        let staging = root.join("OCCT.migrating");
        let _ = fs::remove_dir_all(&staging);
        if copy_tree(&legacy, &staging).is_ok() {
            let _ = fs::remove_dir_all(&destination);
            if fs::rename(&staging, &destination).is_err() {
                let _ = fs::remove_dir_all(&staging);
            }
        } else {
            let _ = fs::remove_dir_all(&staging);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OcctSummary {
    pub errors: u32,
    pub whea_errors: Option<u32>,
}

enum WaitOutcome {
    Report(Option<OcctSummary>),
    ProcessGone,
    Timeout,
}

fn occt_process_running() -> bool {
    util::run_capture_timeout(
        Path::new("tasklist.exe"),
        &["/FI", "IMAGENAME eq OCCTGUI.exe", "/NH"],
        Duration::from_secs(5),
    )
    .ok()
    .is_some_and(|output| {
        output
            .stdout_text()
            .to_ascii_lowercase()
            .contains("occtgui.exe")
    })
}

pub fn is_running() -> bool {
    occt_process_running()
}

/// Open OCCT without a test schedule so the user can accept its EULA once.
/// Personal builds ignore/queue CLI automation until this dialog is accepted;
/// pre-warming from the OCCT tab removes the need to launch OCCT manually.
pub fn prewarm(tool: &Path) -> Result<(), String> {
    // Start from a clean OCCT instance: a window left by an earlier run may
    // be stuck on an update/EULA dialog and would swallow the scheduled test.
    let _ = stop_occt();
    thread::sleep(Duration::from_millis(600));
    migrate_legacy_runtime();
    let root = persistent_root();
    disable_update_prompts(&root);
    // Always go through the official launcher: it passes the arguments and
    // environment expected by OCCTGUI. Launching the extracted GUI directly
    // makes Personal builds exit immediately.
    let program = tool.to_path_buf();
    let mut command = Command::new(&program);
    if let Some(parent) = program.parent() {
        command.current_dir(parent);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let _ = fs::create_dir_all(&root);
    command.env("TEMP", &root).env("TMP", &root);
    disable_update_prompts(&root);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    command
        .spawn()
        .map_err(|error| format!("Не удалось открыть OCCT: {error}"))?;
    thread::spawn(|| {
        thread::sleep(Duration::from_secs(3));
        focus_occt_window();
    });
    Ok(())
}

/// Bring OCCT's EULA/start window to the front so a non-technical user sees
/// why the test has not begun yet. After Accept, `--auto-start=true` starts
/// the schedule without any further clicks.
#[cfg(windows)]
fn focus_occt_window() {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextW, IsWindowVisible, SetForegroundWindow, ShowWindow, SW_RESTORE,
    };

    unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let windows = &mut *(lparam.0 as *mut Vec<HWND>);
        if IsWindowVisible(hwnd).as_bool() {
            let mut buffer = [0u16; 256];
            let length = GetWindowTextW(hwnd, &mut buffer);
            if length > 0 {
                let title =
                    String::from_utf16_lossy(&buffer[..length as usize]).to_ascii_lowercase();
                if title.contains("occt") {
                    windows.push(hwnd);
                }
            }
        }
        BOOL(1)
    }

    let mut handles: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&mut handles as *mut _ as isize));
        for handle in handles {
            let _ = ShowWindow(handle, SW_RESTORE);
            let _ = SetForegroundWindow(handle);
        }
    }
}

#[cfg(not(windows))]
fn focus_occt_window() {}

pub fn duration_hhmmss(seconds: u64) -> String {
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        (seconds % 3600) / 60,
        seconds % 60
    )
}

fn cpu_occt_test(seconds: u64) -> Value {
    json!({
        "Duration": duration_hhmmss(seconds),
        "Version": "800",
        "IsInfinite": false,
        "TestType": "CpuOcct",
        "CpuOcctConfig": {
            "DataSet": "Large",
            "OcctInstructionSet": "Auto",
            "LoadType": "Variable",
            "Mode": "Normal",
            "Threads": "Auto",
            "FixedThreadCount": 24,
            "StartAtCycle": 1,
            "AdvancedThreadConfig": {
                "AdvancedThreadType": "CycleAllCores",
                "CycleActiveCoreInterval": 1,
                "CycleActiveCoreIntervalUnit": "Minutes",
                "CoreConfigs": [{ "CoreNumber": 0, "State": 2 }],
                "NumThreadsPerGroup": 2
            }
        }
    })
}

fn memory_test(seconds: u64) -> Value {
    json!({
        "Duration": duration_hhmmss(seconds),
        "Version": "800",
        "IsInfinite": false,
        "TestType": "Memtest",
        "MemoryConfig": {
            "MemoryInPercent": 80,
            "MemoryMemUnit": "Percent",
            "Threads": "Auto",
            "FixedThreadCount": 24,
            "InstructionSet": "Auto"
        }
    })
}

fn vram_test(seconds: u64) -> Value {
    json!({
        "Duration": duration_hhmmss(seconds),
        "Version": "800",
        "IsInfinite": false,
        "TestType": "Vram",
        "VramConfig": {
            "GpuIndexes": [0],
            "TestAllGpus": false,
            "GpuIndex": 0,
            "MemoryInMiB": 0,
            "MemoryInPercent": 80,
            "MemoryMemUnit": "Percent",
            "Priority": "Normal"
        }
    })
}

fn power_test(seconds: u64) -> Value {
    json!({
        "Duration": duration_hhmmss(seconds),
        "Version": "800",
        "IsInfinite": false,
        "TestType": "PowerSupply",
        "PowerSupplyConfig": {
            "CpuOcctInstructionSet": "Auto",
            "GpuIndexes": [0]
        }
    })
}

/// OCCT reads a JSON array of scheduled tests. CPU+RAM is two consecutive
/// tests; the UI tells the user that the duration is per stage.
pub fn schedule_json(kind: OcctKind, duration_secs: u64) -> Result<String, String> {
    if !(60..=3600).contains(&duration_secs) {
        return Err("Длительность OCCT должна быть от 1 до 60 минут.".into());
    }
    let tests: Vec<Value> = match kind {
        OcctKind::CpuRam => vec![cpu_occt_test(duration_secs), memory_test(duration_secs)],
        OcctKind::Vram => vec![vram_test(duration_secs)],
        OcctKind::Power => vec![power_test(duration_secs)],
    };
    serde_json::to_string_pretty(&tests)
        .map_err(|error| format!("Не удалось сформировать расписание OCCT: {error}"))
}

fn strip_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    html_escape::decode_html_entities(&out).into_owned()
}

fn number_before(text: &str, end: usize) -> Option<u32> {
    let bytes = text.as_bytes();
    let mut stop = end.min(bytes.len());
    while stop > 0 && bytes[stop - 1].is_ascii_whitespace() {
        stop -= 1;
    }
    let mut start = stop;
    while start > 0 && bytes[start - 1].is_ascii_digit() {
        start -= 1;
    }
    if start == stop {
        return None;
    }
    text[start..stop].parse().ok()
}

/// Parses the counters that OCCT puts into its auto-saved report:
/// "N errors detected", "No errors detected" and "N WHEA errors detected".
/// We use the maximum count rather than summing duplicates: reports can show
/// the same summary in more than one place; any positive count still means a
/// failed run.
pub fn parse_report(html: &str) -> Option<OcctSummary> {
    let text = strip_tags(html).to_ascii_lowercase();
    let needle = "errors detected";
    let mut general_max = 0u32;
    let mut general_found = false;
    let mut whea_max = 0u32;
    let mut whea_found = false;
    let mut search = 0usize;
    while let Some(relative) = text[search..].find(needle) {
        let pos = search + relative;
        let before = text[..pos].trim_end();
        if let Some(without_whea) = before.strip_suffix("whea") {
            if let Some(number) = number_before(&text, without_whea.len()) {
                whea_max = whea_max.max(number);
                whea_found = true;
            }
        } else if let Some(number) = number_before(&text, pos) {
            general_max = general_max.max(number);
            general_found = true;
        }
        search = pos + needle.len();
    }
    if !general_found && text.contains("no errors detected") {
        general_found = true;
        general_max = 0;
    }
    if general_found {
        Some(OcctSummary {
            errors: general_max,
            whea_errors: whea_found.then_some(whea_max),
        })
    } else {
        None
    }
}

pub fn new_run(kind: OcctKind, duration_secs: u64) -> OcctRun {
    OcctRun {
        kind,
        state: OcctState::Running,
        started_at: Local::now().format("%H:%M:%S").to_string(),
        duration_secs,
        message: format!(
            "OCCT запущен. {}",
            match kind {
                OcctKind::CpuRam => "Сначала CPU:OCCT, затем тест памяти — по указанной длительности на каждый этап.",
                OcctKind::Vram => "Тест видеопамяти выполняется в окне OCCT.",
                OcctKind::Power => "Тест питания нагружает CPU и GPU одновременно; следите за температурами.",
            }
        ),
        ..OcctRun::default()
    }
}

/// Starts OCCT with `--test`. OCCT's launcher is a self-extracting stub; the
/// actual OCCTGUI process is detached. We therefore wait for the report file
/// instead of relying on the launcher's exit code.
pub fn start(
    kind: OcctKind,
    duration_secs: u64,
    tool: &Path,
    report_path: &Path,
    schedule_path: &Path,
) -> Result<Receiver<OcctMsg>, String> {
    let schedule = schedule_json(kind, duration_secs)?;
    if let Some(parent) = schedule_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("Не удалось создать папку для расписания OCCT: {error}"))?;
    }
    fs::write(schedule_path, schedule.as_bytes())
        .map_err(|error| format!("Не удалось записать расписание OCCT: {error}"))?;
    let _ = fs::remove_file(report_path);

    let args = vec![
        format!("--schedule={}", schedule_path.display()),
        "--auto-start=true".to_string(),
        "--auto-close=true".to_string(),
        "--auto-save-report=true".to_string(),
        format!("--report-file={}", report_path.display()),
        "--overwrite-report-file=true".to_string(),
        "--language=en-US".to_string(),
    ];
    migrate_legacy_runtime();
    let root = persistent_root();
    // Always go through the official launcher: it sets up the runtime and
    // forwards the command line to the extracted GUI. TEMP/TMP point at our
    // persistent folder so the unpacked runtime and State live there.
    let program = tool.to_path_buf();
    let mut command = Command::new(&program);
    if let Some(parent) = program.parent() {
        command.current_dir(parent);
    }
    command
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Keep OCCT's unpacked State folder across runs. The launcher extracts to
    // `%TEMP%\OCCT`, so pointing TEMP at our persistent root keeps both the
    // launcher and the directly started OCCTGUI on the same State directory.
    let _ = fs::create_dir_all(&root);
    command.env("TEMP", &root).env("TMP", &root);
    disable_update_prompts(&root);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW for the tiny launcher
    }
    command
        .spawn()
        .map_err(|error| format!("Не удалось запустить OCCT: {error}"))?;

    let (tx, rx) = mpsc::channel();
    let report_path = report_path.to_path_buf();
    let timeout = Duration::from_secs(
        duration_secs.saturating_mul(if kind == OcctKind::CpuRam { 2 } else { 1 }) + 420,
    );
    thread::spawn(move || {
        let started = Instant::now();
        let mut run = new_run(kind, duration_secs);
        let mut focused_early = false;
        let mut focused_late = false;
        let mut missing_ticks = 0u32;
        let mut last_process_check = Instant::now();
        let outcome = loop {
            if let Ok(html) = fs::read_to_string(&report_path) {
                if !html.trim().is_empty() {
                    break WaitOutcome::Report(parse_report(&html));
                }
            }
            let elapsed = started.elapsed();
            if !focused_early && elapsed >= Duration::from_secs(4) {
                focus_occt_window();
                focused_early = true;
            }
            if !focused_late && elapsed >= Duration::from_secs(12) {
                focus_occt_window();
                focused_late = true;
            }
            // If OCCT exited without writing a report (e.g. the EULA dialog
            // was closed or the CLI was rejected), finish quickly instead of
            // showing "running" for many minutes while nothing is happening.
            if elapsed >= Duration::from_secs(10)
                && last_process_check.elapsed() >= Duration::from_secs(3)
            {
                last_process_check = Instant::now();
                if occt_process_running() {
                    missing_ticks = 0;
                } else {
                    missing_ticks += 1;
                    if missing_ticks >= 2 {
                        break WaitOutcome::ProcessGone;
                    }
                }
            }
            if elapsed > timeout {
                break WaitOutcome::Timeout;
            }
            thread::sleep(Duration::from_millis(800));
        };
        run.finished_at = Local::now().format("%H:%M:%S").to_string();
        match outcome {
            WaitOutcome::Report(Some(parsed)) => {
                run.error_count = Some(parsed.errors);
                run.whea_error_count = parsed.whea_errors;
                let positive = parsed.errors > 0 || parsed.whea_errors.unwrap_or(0) > 0;
                run.state = if positive {
                    OcctState::Failed
                } else {
                    OcctState::Passed
                };
                run.message = if positive {
                    format!(
                        "OCCT обнаружил ошибки: {} (WHEA: {}). Это серьёзный повод проверить стабильность и охлаждение.",
                        parsed.errors,
                        parsed.whea_errors.unwrap_or(0)
                    )
                } else {
                    "OCCT завершил тест: ошибок не обнаружено.".to_string()
                };
            }
            WaitOutcome::Report(None) => {
                run.state = OcctState::UnknownResult;
                run.message = "Отчёт OCCT сохранён, но итог «errors detected» в нём не распознан. Откройте отчёт OCCT и проверьте результат вручную.".into();
            }
            WaitOutcome::ProcessGone => {
                run.state = OcctState::UnknownResult;
                run.message = "OCCT закрылся, не создав отчёт: скорее всего, окно лицензии осталось непринятым или тест не стартовал. Нажмите «Запустить снова»; в открывшемся окне OCCT примите лицензию (Accept) — после этого тест пойдёт и закроется сам.".into();
            }
            WaitOutcome::Timeout => {
                run.state = OcctState::UnknownResult;
                run.message = "Отчёт OCCT не появился за отведённое время. Проверьте окно OCCT: возможно, оно ждёт принятия EULA или ручного Start. Остановите тест и повторите.".into();
            }
        }
        run.report_path = Some(report_path.display().to_string());
        let _ = tx.send(OcctMsg { run });
    });
    Ok(rx)
}

/// Stops only OCCT's test worker. Our own process and the user's other apps
/// are not affected.
pub fn stop_occt() -> Result<(), String> {
    let mut command = Command::new("taskkill");
    command.args(["/F", "/IM", "OCCTGUI.exe", "/T"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let status = command
        .status()
        .map_err(|error| format!("Не удалось остановить OCCT: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("taskkill не нашёл процесс OCCTGUI.exe (возможно, он уже завершён).".into())
    }
}

pub fn open_report(path: &Path) -> Result<(), String> {
    util::open_path(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_has_expected_test_types() {
        let cpu = schedule_json(OcctKind::CpuRam, 300).unwrap();
        assert!(cpu.contains("\"TestType\": \"CpuOcct\""));
        assert!(cpu.contains("\"TestType\": \"Memtest\""));
        assert!(cpu.contains("\"Duration\": \"00:05:00\""));
        let vram = schedule_json(OcctKind::Vram, 60).unwrap();
        assert!(vram.contains("\"TestType\": \"Vram\""));
        assert!(vram.contains("\"MemoryInPercent\": 80"));
        let power = schedule_json(OcctKind::Power, 600).unwrap();
        assert!(power.contains("\"TestType\": \"PowerSupply\""));
        assert!(serde_json::from_str::<Value>(&power).is_ok());
        assert!(schedule_json(OcctKind::CpuRam, 59).is_err());
    }

    #[test]
    fn parses_occt_errors_counters() {
        let pass = "<html><body><h2>No errors detected</h2></body></html>";
        assert_eq!(
            parse_report(pass),
            Some(OcctSummary {
                errors: 0,
                whea_errors: None
            })
        );
        let fail = "<h2>12 errors detected</h2><span>0 WHEA errors detected</span>";
        assert_eq!(
            parse_report(fail),
            Some(OcctSummary {
                errors: 12,
                whea_errors: Some(0)
            })
        );
        let whea = "<h2>0 errors detected</h2><p>3 WHEA errors detected</p>";
        assert_eq!(
            parse_report(whea),
            Some(OcctSummary {
                errors: 0,
                whea_errors: Some(3)
            })
        );
        assert_eq!(parse_report("<h1>Report</h1>"), None);
    }
}
