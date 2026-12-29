//! Fully unattended CPU / RAM / VRAM checks without EULA-gated helpers.
//!
//! CPU and RAM are self-checking workloads implemented in Rust. VRAM uses the
//! free, zlib-licensed `memtest_vulkan.exe` CLI. All runners stop themselves
//! after the selected duration and report a clear Passed / Failed / Stopped
//! result.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use chrono::Local;

use crate::util;

const CPU_SEED: u64 = 0x9E37_79B9_7F4A_7C15;
const CPU_EXPECTED: u64 = 0x3E74_6A84_B0B8_6F03;
const CPU_ITERATIONS: usize = 1_000_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MemKind {
    #[default]
    Cpu,
    Ram,
    Vram,
}

impl MemKind {
    pub const ALL: [MemKind; 3] = [MemKind::Cpu, MemKind::Ram, MemKind::Vram];

    pub fn key(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Ram => "ram",
            Self::Vram => "vram",
        }
    }

    pub fn label_ru(self) -> &'static str {
        match self {
            Self::Cpu => "Процессор",
            Self::Ram => "Оперативная память",
            Self::Vram => "Видеопамять",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Cpu => "Многопоточная арифметическая самопроверка: миллионы операций xorshift64 и проверка эталонного результата на каждом потоке. Ищет вычислительные ошибки CPU.",
            Self::Ram => "Заполнение, чтение и инверсия шаблонов в выделенном блоке ОЗУ (до 2 ГБ). Любое несовпадение считается ошибкой памяти.",
            Self::Vram => "Свободный тест видеопамяти memtest_vulkan: запись и многократная проверка шаблонов через Vulkan. Ошибки выводятся в лог.",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MemState {
    #[default]
    NotRun,
    Running,
    Passed,
    Failed,
    Stopped,
    Error,
}

#[derive(Clone, Debug, Default)]
pub struct MemRun {
    pub kind: MemKind,
    pub state: MemState,
    pub started_at: String,
    pub finished_at: String,
    pub duration_secs: u64,
    pub elapsed_secs: f64,
    pub errors: Option<u32>,
    pub message: String,
    pub log_path: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct MemReport {
    pub runs: Vec<MemRun>,
    pub tool_path: Option<String>,
}

impl MemReport {
    pub fn latest(&self, kind: MemKind) -> Option<&MemRun> {
        self.runs.iter().rev().find(|run| run.kind == kind)
    }
}

pub struct MemMsg {
    pub run: MemRun,
}

pub struct MemSession {
    pub rx: Receiver<MemMsg>,
    stop: Arc<AtomicBool>,
    pid: Arc<AtomicU32>,
}

impl MemSession {
    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        let pid = self.pid.load(Ordering::SeqCst);
        if pid != 0 {
            let _ = util::run_capture_timeout(
                Path::new("taskkill.exe"),
                &["/PID", &pid.to_string(), "/T", "/F"],
                Duration::from_secs(6),
            );
        }
    }
}

pub fn new_run(kind: MemKind, duration_secs: u64) -> MemRun {
    MemRun {
        kind,
        state: MemState::Running,
        started_at: Local::now().format("%H:%M:%S").to_string(),
        duration_secs,
        message: match kind {
            MemKind::Cpu => "Проверка CPU выполняется…".into(),
            MemKind::Ram => "Проверка оперативной памяти выполняется…".into(),
            MemKind::Vram => "Проверка видеопамяти выполняется…".into(),
        },
        ..Default::default()
    }
}

pub fn start(
    kind: MemKind,
    duration_secs: u64,
    vram_tool: Option<&Path>,
    log_dir: &Path,
) -> Result<MemSession, String> {
    if !(5..=1800).contains(&duration_secs) {
        return Err("Длительность проверки должна быть от 5 до 1800 секунд.".into());
    }
    let (tx, rx) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let pid = Arc::new(AtomicU32::new(0));
    let run = new_run(kind, duration_secs);

    match kind {
        MemKind::Cpu => {
            let stop = stop.clone();
            thread::Builder::new()
                .name("cpu-selftest".into())
                .spawn(move || cpu_worker(run, stop, tx))
                .map_err(|error| format!("Не удалось запустить поток проверки CPU: {error}"))?;
        }
        MemKind::Ram => {
            let stop = stop.clone();
            thread::Builder::new()
                .name("ram-selftest".into())
                .spawn(move || ram_worker(run, stop, tx))
                .map_err(|error| format!("Не удалось запустить поток проверки RAM: {error}"))?;
        }
        MemKind::Vram => {
            let tool = vram_tool
                .filter(|path| path.is_file())
                .ok_or_else(|| {
                    "memtest_vulkan.exe не найден рядом с LaptopCheck.exe или в подпапке MemoryTests. Он входит в комплект.".to_string()
                })?
                .to_path_buf();
            let stop = stop.clone();
            let pid = pid.clone();
            let log_dir = log_dir.to_path_buf();
            thread::Builder::new()
                .name("vram-selftest".into())
                .spawn(move || vram_worker(run, tool, log_dir, stop, pid, tx))
                .map_err(|error| format!("Не удалось запустить поток проверки VRAM: {error}"))?;
        }
    }
    Ok(MemSession { rx, stop, pid })
}

fn xorshift64(mut value: u64) -> u64 {
    value ^= value << 13;
    value ^= value >> 7;
    value ^= value << 17;
    value
}

fn float_probe(thread_offset: u64) -> f64 {
    let mut value = 1.0_f64 + thread_offset as f64 * 1.0e-9;
    for index in 1..=120_000u64 {
        value = (value * 1.000_000_1 + (index as f64) * 1.0e-7).sin().abs() + 1.0;
        value = value.sqrt() + 0.25;
    }
    value
}

fn cpu_worker(mut run: MemRun, stop: Arc<AtomicBool>, tx: Sender<MemMsg>) {
    let started = Instant::now();
    let workers = thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(4)
        .clamp(1, 32);
    let expected_float = float_probe(0);
    let mut handles = Vec::new();
    for worker_index in 0..workers {
        let stop = stop.clone();
        let planned = Duration::from_secs(run.duration_secs);
        handles.push(thread::spawn(move || {
            let mut checks = 0u64;
            let mut errors = 0u64;
            while !stop.load(Ordering::Relaxed) && started.elapsed() < planned {
                let mut value = CPU_SEED;
                for _ in 0..CPU_ITERATIONS {
                    value = xorshift64(value);
                }
                if value != CPU_EXPECTED {
                    errors = errors.saturating_add(1);
                }
                let float_value = float_probe(0);
                if (float_value - expected_float).abs() > 1e-9 {
                    errors = errors.saturating_add(1);
                }
                checks = checks.saturating_add(1);
            }
            (checks, errors)
        }));
    }

    let mut total_checks = 0u64;
    let mut total_errors = 0u64;
    for handle in handles {
        if let Ok((checks, errors)) = handle.join() {
            total_checks = total_checks.saturating_add(checks);
            total_errors = total_errors.saturating_add(errors);
        }
    }
    run.elapsed_secs = (started.elapsed().as_secs_f64() * 10.0).round() / 10.0;
    run.finished_at = Local::now().format("%H:%M:%S").to_string();
    run.errors = Some(total_errors.min(u32::MAX as u64) as u32);
    run.state = if stop.load(Ordering::SeqCst) {
        MemState::Stopped
    } else if total_errors > 0 {
        MemState::Failed
    } else {
        MemState::Passed
    };
    run.message = match run.state {
        MemState::Passed => format!(
            "Проверка CPU завершена: ошибок арифметики не обнаружено ({total_checks} проверок в {workers} потоках за {:.0} с).",
            run.elapsed_secs
        ),
        MemState::Failed => format!(
            "Обнаружено ошибок при вычислениях CPU: {total_errors}. Это повод повторить тест и проверить охлаждение/питание."
        ),
        MemState::Stopped => "Проверка CPU остановлена пользователем.".into(),
        _ => "Проверка CPU завершена.".into(),
    };
    let _ = tx.send(MemMsg { run });
}

fn total_ram_bytes() -> Option<u64> {
    let system = sysinfo::System::new_with_specifics(
        sysinfo::RefreshKind::nothing().with_memory(sysinfo::MemoryRefreshKind::everything()),
    )
    .ok()?;
    let total = system.total_memory();
    (total > 0).then_some(total)
}

fn ram_pattern(round: u64, index: usize) -> u64 {
    let mut value = 0x9E37_79B9_7F4A_7C15u64
        ^ (round.wrapping_mul(0xD1B5_4A32_D192_ED03))
        ^ ((index as u64).wrapping_mul(0x94D0_49BB_1331_11EB));
    value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^ (value >> 31)
}

fn ram_worker(mut run: MemRun, stop: Arc<AtomicBool>, tx: Sender<MemMsg>) {
    let started = Instant::now();
    let total = total_ram_bytes().unwrap_or(0);
    let mut target_bytes = if total > 0 {
        (total / 4).min(2 * 1024 * 1024 * 1024)
    } else {
        512 * 1024 * 1024
    }
    .max(128 * 1024 * 1024);
    target_bytes -= target_bytes % 8;
    let mut words = (target_bytes / 8) as usize;
    let mut buffer: Vec<u64> = Vec::new();
    loop {
        buffer.clear();
        match buffer.try_reserve_exact(words) {
            Ok(()) => {
                buffer.resize(words, 0);
                break;
            }
            Err(_) if words > (128 * 1024 * 1024 / 8) => {
                words /= 2;
            }
            Err(error) => {
                run.elapsed_secs = (started.elapsed().as_secs_f64() * 10.0).round() / 10.0;
                run.finished_at = Local::now().format("%H:%M:%S").to_string();
                run.state = MemState::Error;
                run.message = format!(
                    "Не удалось выделить память для теста (нужно {} МБ): {error}.",
                    words * 8 / 1024 / 1024
                );
                let _ = tx.send(MemMsg { run });
                return;
            }
        }
    }
    let allocated_mb = (words * 8 / 1024 / 1024) as f64;
    let mut round = 0u64;
    let mut errors = 0u64;
    let planned = Duration::from_secs(run.duration_secs);
    while !stop.load(Ordering::Relaxed) && started.elapsed() < planned {
        for index in 0..words {
            if index & 0xFFFFF == 0 && stop.load(Ordering::Relaxed) {
                break;
            }
            buffer[index] = ram_pattern(round, index);
        }
        // Read, check and invert.
        for index in 0..words {
            if index & 0xFFFFF == 0 && stop.load(Ordering::Relaxed) {
                break;
            }
            let expected = ram_pattern(round, index);
            if buffer[index] != expected {
                errors = errors.saturating_add(1);
            }
            buffer[index] = !expected;
        }
        // Read the inverted pattern and check it too.
        for index in 0..words {
            if index & 0xFFFFF == 0 && stop.load(Ordering::Relaxed) {
                break;
            }
            let expected = !ram_pattern(round, index);
            if buffer[index] != expected {
                errors = errors.saturating_add(1);
            }
        }
        round = round.saturating_add(1);
    }
    let checksum = buffer
        .iter()
        .fold(0u64, |acc, value| acc.rotate_left(1) ^ value);
    std::hint::black_box(checksum);
    drop(buffer);

    run.elapsed_secs = (started.elapsed().as_secs_f64() * 10.0).round() / 10.0;
    run.finished_at = Local::now().format("%H:%M:%S").to_string();
    run.errors = Some(errors.min(u32::MAX as u64) as u32);
    run.state = if stop.load(Ordering::SeqCst) {
        MemState::Stopped
    } else if errors > 0 {
        MemState::Failed
    } else {
        MemState::Passed
    };
    run.message = match run.state {
        MemState::Passed => format!(
            "Проверка RAM завершена: ошибок не обнаружено. Протестировано {allocated_mb:.0} МБ, пройдено раундов: {round}, время: {:.0} с.",
            run.elapsed_secs
        ),
        MemState::Failed => format!(
            "Обнаружено ошибок памяти: {errors}. Это повод повторить тест, проверить планки/частоту/XMP и охлаждение."
        ),
        MemState::Stopped => "Проверка RAM остановлена пользователем.".into(),
        _ => "Проверка RAM завершена.".into(),
    };
    let _ = tx.send(MemMsg { run });
}

fn vram_log_result(log: &str) -> (MemState, String) {
    let lower = log.to_ascii_lowercase();
    let hardware_error = lower.contains("error found")
        || lower.contains("total errors")
        || lower.contains("errors address range");
    if hardware_error {
        return (
            MemState::Failed,
            "memtest_vulkan обнаружил ошибки видеопамяти. Подробности — в логе проверки.".into(),
        );
    }
    let init_error = lower.contains("runtime error")
        || lower.contains("early exit")
        || lower.contains("failed to load")
        || lower.contains("init or first testing failed")
        || lower.contains("lacks support")
        || lower.contains("not supported");
    if init_error {
        return (
            MemState::Error,
            "memtest_vulkan не смог запустить проверку VRAM (проблема Vulkan/драйвера). Подробности — в логе.".into(),
        );
    }
    let iterations = log
        .lines()
        .filter(|line| {
            let lower = line.to_ascii_lowercase();
            lower.contains("iteration") && lower.contains("passed")
        })
        .count();
    if lower.contains("no any errors")
        || lower.contains("standard 5-minute test passed")
        || iterations > 0
    {
        (MemState::Passed, String::new())
    } else {
        (MemState::Error, String::new())
    }
}

fn vram_worker(
    mut run: MemRun,
    tool: PathBuf,
    log_dir: PathBuf,
    stop: Arc<AtomicBool>,
    pid_slot: Arc<AtomicU32>,
    tx: Sender<MemMsg>,
) {
    let started = Instant::now();
    if let Err(error) = fs::create_dir_all(&log_dir) {
        run.state = MemState::Error;
        run.message = format!("Не удалось создать папку логов VRAM: {error}");
        run.finished_at = Local::now().format("%H:%M:%S").to_string();
        let _ = tx.send(MemMsg { run });
        return;
    }
    let stamp = Local::now().format("%Y%m%d_%H%M%S");
    let log_path = log_dir.join(format!("memtest_vulkan_{stamp}.log"));
    run.log_path = Some(log_path.display().to_string());
    let log_file = match File::create(&log_path) {
        Ok(file) => file,
        Err(error) => {
            run.state = MemState::Error;
            run.message = format!("Не удалось создать лог VRAM: {error}");
            run.finished_at = Local::now().format("%H:%M:%S").to_string();
            let _ = tx.send(MemMsg { run });
            return;
        }
    };
    let log_err = log_file.try_clone().ok();
    let mut command = Command::new(&tool);
    if let Some(parent) = tool.parent() {
        command.current_dir(parent);
    }
    command.stdin(Stdio::null()).stdout(Stdio::from(log_file));
    if let Some(file) = log_err {
        command.stderr(Stdio::from(file));
    } else {
        command.stderr(Stdio::null());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            run.state = MemState::Error;
            run.message = format!("Не удалось запустить memtest_vulkan.exe: {error}");
            run.finished_at = Local::now().format("%H:%M:%S").to_string();
            let _ = tx.send(MemMsg { run });
            return;
        }
    };
    let pid = child.id();
    pid_slot.store(pid, Ordering::SeqCst);

    let planned = Duration::from_secs(run.duration_secs);
    let mut operator_stopped = false;
    let mut timer_reached = false;
    let mut startup_timed_out = false;
    let mut test_started: Option<Instant> = None;
    let mut early_exit: Option<std::process::ExitStatus> = None;
    loop {
        if stop.load(Ordering::SeqCst) {
            operator_stopped = true;
            break;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                early_exit = Some(status);
                break;
            }
            Ok(None) => {}
            Err(_) => {}
        }
        // memtest_vulkan initializes Vulkan before its first test iteration.
        // Start the countdown from that first visible result instead of from
        // process creation: a busy or just-reset GPU driver can take several
        // seconds, and a short selected run must not end before testing begins.
        if test_started.is_none() {
            if let Ok(text) = fs::read_to_string(&log_path) {
                if vram_has_progress(&text) {
                    test_started = Some(Instant::now());
                }
            }
        }
        if let Some(progress_start) = test_started {
            if progress_start.elapsed() >= planned {
                timer_reached = true;
                break;
            }
        } else if started.elapsed() >= planned + Duration::from_secs(30) {
            startup_timed_out = true;
            break;
        }
        thread::sleep(Duration::from_millis(250));
    }
    // Stop the test and its worker before the tool enters endless mode.
    if child.try_wait().ok().flatten().is_none() {
        let _ = util::run_capture_timeout(
            Path::new("taskkill.exe"),
            &["/PID", &pid.to_string(), "/T", "/F"],
            Duration::from_secs(6),
        );
        let _ = child.kill();
        let _ = child.wait();
    }
    pid_slot.store(0, Ordering::SeqCst);
    let log_text = fs::read_to_string(&log_path).unwrap_or_default();
    let iterations = log_text
        .lines()
        .filter(|line| {
            let lower = line.to_ascii_lowercase();
            lower.contains("iteration") && lower.contains("passed")
        })
        .count();
    let (parsed_state, parsed_message) = vram_log_result(&log_text);
    run.elapsed_secs = (started.elapsed().as_secs_f64() * 10.0).round() / 10.0;
    run.finished_at = Local::now().format("%H:%M:%S").to_string();
    if parsed_state == MemState::Failed {
        run.state = MemState::Failed;
        run.message = parsed_message;
    } else if operator_stopped {
        run.state = MemState::Stopped;
        run.message = "Проверка VRAM остановлена пользователем.".into();
    } else if parsed_state == MemState::Passed && (timer_reached || iterations > 0) {
        run.state = MemState::Passed;
        run.message = format!(
            "Проверка VRAM завершена: ошибок не обнаружено за {:.0} с (итераций: {iterations}). Для стандартной проверки рекомендуется 5–6 минут.",
            run.elapsed_secs
        );
    } else if startup_timed_out {
        run.state = MemState::Error;
        run.message = format!(
            "memtest_vulkan не начал проверку за {} с после запуска. Смотрите лог проверки и драйвер Vulkan.",
            run.duration_secs + 30
        );
    } else if let Some(status) = early_exit {
        run.state = MemState::Error;
        let code = status
            .code()
            .map_or_else(|| "неизвестен".into(), |value| value.to_string());
        run.message = format!(
            "memtest_vulkan завершился до окончания проверки (код {code}) без результата. Смотрите лог проверки."
        );
    } else if parsed_state == MemState::Passed {
        run.state = MemState::Passed;
        run.message = format!("Проверка VRAM завершена без ошибок (итераций: {iterations}).");
    } else {
        run.state = MemState::Error;
        run.message =
            "memtest_vulkan не выдал распознаваемый результат. Смотрите лог проверки.".into();
    }
    let _ = tx.send(MemMsg { run });
}

fn vram_has_progress(log: &str) -> bool {
    let lower = log.to_ascii_lowercase();
    lower.lines().any(|line| {
        line.contains("iteration")
            || line.contains("error found")
            || line.contains("total errors")
            || line.contains("early exit")
            || line.contains("no any errors")
            || line.contains("testing passed")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_reference_state_matches_known_constant() {
        let mut value = CPU_SEED;
        for _ in 0..CPU_ITERATIONS {
            value = xorshift64(value);
        }
        assert_eq!(value, CPU_EXPECTED);
    }

    #[test]
    fn ram_pattern_is_address_dependent_and_round_dependent() {
        assert_ne!(ram_pattern(0, 0), ram_pattern(0, 1));
        assert_ne!(ram_pattern(0, 0), ram_pattern(1, 0));
        assert_eq!(ram_pattern(7, 12345), ram_pattern(7, 12345));
    }

    #[test]
    fn vram_log_classifies_pass_errors_and_init_failures() {
        let pass = "1 iteration. Passed 0.1 seconds\nStandard 5-minute test PASSed!\nmemtest_vulkan: no any errors, testing PASSed.";
        assert_eq!(vram_log_result(pass).0, MemState::Passed);
        let error = "Error found. Mode NEXT_RE_READ, total errors 0x3C7EC3 out of 0x3C000000";
        assert_eq!(vram_log_result(error).0, MemState::Failed);
        let init = "memtest_vulkan: early exit during init: The library failed to load";
        assert_eq!(vram_log_result(init).0, MemState::Error);
        assert_eq!(vram_log_result("").0, MemState::Error);
        assert!(!vram_has_progress(
            "https://github.com/GpuZelenograd/memtest_vulkan\n1: Bus=0x03 DevId=0x7550 16GB"
        ));
        assert!(vram_has_progress("1 iteration. Passed 0.1 seconds"));
        assert!(vram_has_progress("Error found. total errors 0x1"));
    }

    #[test]
    #[ignore = "manual live check: runs 5s CPU, 5s RAM and 8s VRAM"]
    fn live_cpu_ram_vram_checks_complete_automatically() {
        let log_dir = std::env::temp_dir().join("laptopcheck_memcheck_test");
        let cpu = start(MemKind::Cpu, 5, None, &log_dir).expect("start CPU");
        let cpu_run = cpu
            .rx
            .recv_timeout(Duration::from_secs(20))
            .expect("CPU result")
            .run;
        assert_eq!(cpu_run.state, MemState::Passed, "{}", cpu_run.message);

        let ram = start(MemKind::Ram, 5, None, &log_dir).expect("start RAM");
        let ram_run = ram
            .rx
            .recv_timeout(Duration::from_secs(30))
            .expect("RAM result")
            .run;
        assert_eq!(ram_run.state, MemState::Passed, "{}", ram_run.message);

        let tool = std::env::current_dir()
            .unwrap()
            .join("../.tools/downloads/memtest_vulkan-v0.5.0.exe");
        let vram = start(MemKind::Vram, 8, Some(&tool), &log_dir).expect("start VRAM");
        let vram_run = vram
            .rx
            .recv_timeout(Duration::from_secs(40))
            .expect("VRAM result")
            .run;
        assert_eq!(vram_run.state, MemState::Passed, "{}", vram_run.message);
    }
}
