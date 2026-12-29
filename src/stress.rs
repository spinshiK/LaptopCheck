//! Stress-test orchestration: launch FurMark / HeavyLoad with
//! std::process::Command, sample sensors in the background, stream rows to a
//! CSV file as we go, and look for sustained clock drops / thermal limits.

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use chrono::Local;

use crate::model::{SensorSample, StressReport, StressState};
use crate::sensors::SensorReader;
use crate::util::{default_logs_dir, local_timestamp_for_file, run_capture_timeout};

const SAMPLE_INTERVAL_S: f64 = 2.0;
const CPU_LOAD_THRESHOLD: f32 = 55.0;
const GPU_LOAD_THRESHOLD: f32 = 70.0;
const CPU_TEMP_THRESHOLD: f32 = 95.0;
const GPU_TEMP_THRESHOLD: f32 = 87.0;

/// FurMark 2 separates its GUI launcher (`FurMark_GUI.exe`) from the actual
/// renderer (`furmark.exe`). For a one-click test we launch the renderer
/// directly, which starts the load immediately and exits on `--max-time`.
/// The actual stop is still controlled by our timer.
pub fn autonomous_furmark2_command(
    tool: &Path,
    duration_secs: u64,
) -> Option<(PathBuf, Vec<String>)> {
    let parent = tool.parent()?;
    let is_furmark2 = parent.join("_fm2-gui.exe").is_file();
    if !is_furmark2 {
        return None;
    }
    let furmark = ["furmark.exe", "furmark_x64.exe"]
        .iter()
        .map(|name| parent.join(name))
        .find(|path| path.is_file())?;
    let args = vec![
        "--demo".into(),
        "furmark-gl".into(),
        "--benchmark".into(),
        "--width".into(),
        "1920".into(),
        "--height".into(),
        "1080".into(),
        "--max-time".into(),
        duration_secs.saturating_add(5).to_string(),
        "--no-score-box".into(),
        "--vsync".into(),
        "0".into(),
        "--hpgfx".into(),
        "1".into(),
    ];
    Some((furmark, args))
}

pub enum StressMsg {
    Sample(SensorSample),
    Note(String),
    Finished(StressReport),
}

pub struct StressRun {
    stop: Arc<AtomicBool>,
    pub rx: Receiver<StressMsg>,
    join: Option<JoinHandle<()>>,
}

impl StressRun {
    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    /// Called when the final message has been received, or when the app exits.
    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for StressRun {
    fn drop(&mut self) {
        // Keep the external stress tool from being orphaned on app exit.
        self.shutdown();
    }
}

/// Start the worker thread. Tool launch errors are delivered asynchronously as
/// `Finished(Failed)` so the GUI never blocks on process creation.
pub fn start(tool: &Path, duration_secs: u64) -> StressRun {
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();
    let tool = tool.to_path_buf();
    let log_path = default_logs_dir().join(format!("stress_{}.csv", local_timestamp_for_file()));
    let base = StressReport {
        state: StressState::Running,
        tool_name: tool
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| tool.display().to_string()),
        tool_path: tool.display().to_string(),
        started_at: Local::now().format("%d.%m.%Y %H:%M:%S").to_string(),
        planned_secs: duration_secs,
        log_path: Some(log_path.display().to_string()),
        ..StressReport::default()
    };
    let stop_for_worker = stop.clone();
    let tx_for_worker = tx.clone();
    match thread::Builder::new()
        .name("stress-logger".into())
        .spawn(move || {
            worker(
                tool,
                duration_secs,
                log_path,
                base,
                stop_for_worker,
                tx_for_worker,
            )
        }) {
        Ok(join) => StressRun {
            stop,
            rx,
            join: Some(join),
        },
        Err(error) => {
            let _ = tx.send(StressMsg::Finished(StressReport {
                state: StressState::Failed,
                planned_secs: duration_secs,
                message: Some(format!(
                    "Не удалось создать фоновый поток логирования: {error}"
                )),
                ..StressReport::default()
            }));
            StressRun {
                stop,
                rx,
                join: None,
            }
        }
    }
}

fn worker(
    tool: PathBuf,
    duration_secs: u64,
    log_path: PathBuf,
    mut report: StressReport,
    stop: Arc<AtomicBool>,
    tx: Sender<StressMsg>,
) {
    let autonomous = autonomous_furmark2_command(&tool, duration_secs);
    let (program, args) = match &autonomous {
        Some((program, args)) => (program.clone(), args.clone()),
        None => (tool.clone(), Vec::new()),
    };
    if let Some((program, _)) = &autonomous {
        report.tool_path = program.display().to_string();
        if let Some(name) = program.file_name() {
            report.tool_name = name.to_string_lossy().into_owned();
        }
    }
    let parent = program.parent().map(Path::to_path_buf);
    let mut command = Command::new(&program);
    command.args(&args);
    if let Some(parent) = parent {
        command.current_dir(parent);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            report.state = StressState::Failed;
            report.log_path = None;
            report.message = Some(format!(
                "Не удалось запустить «{}»: {error}. Убедитесь, что FurMark/HeavyLoad лежит рядом с LaptopCheck.exe или выберите EXE вручную.",
                tool.display()
            ));
            let _ = tx.send(StressMsg::Finished(report));
            return;
        }
    };
    let pid = child.id();
    let launch_note = if autonomous.is_some() {
        format!(
            "FurMark 2 запущен в автоматическом режиме: нагрузка стартует сама, окно и процесс закроются по таймеру (PID {pid})."
        )
    } else {
        format!(
            "Запущен {} (PID {pid}). Если инструмент открыл окно, нажмите в нём кнопку старта теста (например, GO в FurMark).",
            report.tool_name
        )
    };
    let _ = tx.send(StressMsg::Note(launch_note));

    let mut log = match create_log(&log_path) {
        Ok(file) => Some(file),
        Err(error) => {
            let _ = tx.send(StressMsg::Note(format!(
                "CSV-лог не создан ({}): {error}. Отсчёты останутся в памяти и попадут в HTML-отчёт.",
                log_path.display()
            )));
            report.log_path = None;
            None
        }
    };

    let mut reader = SensorReader::new();
    report.sensor_sources = reader.notes();
    for note in reader.notes() {
        let _ = tx.send(StressMsg::Note(note));
    }

    let mut system = match sysinfo::System::new() {
        Ok(system) => Some(system),
        Err(error) => {
            let _ = tx.send(StressMsg::Note(format!(
                "sysinfo не смог инициализировать загрузку CPU: {error}. Загрузка CPU в логе будет пустой."
            )));
            None
        }
    };
    if let Some(system) = system.as_mut() {
        system.refresh_cpu_usage();
    }
    let started = Instant::now();
    let warmup = warmup_secs(duration_secs);
    let mut next_sample = 1.0_f64;
    let mut exit_status: Option<std::process::ExitStatus> = None;
    let mut operator_stopped = false;
    let mut timer_completed = false;
    let planned = Duration::from_secs(duration_secs);

    loop {
        if stop.load(Ordering::SeqCst) {
            operator_stopped = true;
            break;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                // A self-closing FurMark can finish a fraction of a second
                // before our timer; do not label a full run as incomplete.
                if started.elapsed() + Duration::from_secs(2) >= planned {
                    timer_completed = true;
                }
                exit_status = Some(status);
                break;
            }
            Ok(None) => {}
            Err(error) => {
                let _ = tx.send(StressMsg::Note(format!(
                    "Ошибка опроса процесса {}: {error}",
                    report.tool_name
                )));
            }
        }
        let elapsed = started.elapsed();
        if elapsed >= planned {
            timer_completed = true;
            break;
        }
        let elapsed_s = elapsed.as_secs_f64();
        if elapsed_s >= next_sample {
            if let Some(system) = system.as_mut() {
                system.refresh_cpu_usage();
            }
            let reading = reader.read();
            let cpu_usage = system.as_ref().and_then(|system| {
                let value = system.global_cpu_usage();
                value.is_finite().then_some(value.clamp(0.0, 100.0))
            });
            let sample = SensorSample {
                local_time: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
                elapsed_s: (elapsed_s * 10.0).round() / 10.0,
                cpu_usage_pct: cpu_usage,
                cpu_clock_mhz: reading.cpu_clock_mhz,
                cpu_temp_c: reading.cpu_temp_c,
                cpu_power_w: reading.cpu_power_w,
                gpu_usage_pct: reading.gpu_usage_pct,
                gpu_clock_mhz: reading.gpu_clock_mhz,
                gpu_temp_c: reading.gpu_temp_c,
                gpu_power_w: reading.gpu_power_w,
                throttle_signs: Vec::new(),
            };
            report.samples.push(sample);
            refresh_analysis(&mut report, warmup);
            // SensorReader learns about unavailable ACPI/GPU providers while
            // sampling. Surface those notes live and keep them in the report.
            let latest_notes = reader.notes();
            if latest_notes != report.sensor_sources {
                for note in &latest_notes {
                    if report.sensor_sources.contains(note) {
                        continue;
                    }
                    let _ = tx.send(StressMsg::Note(note.clone()));
                }
                report.sensor_sources = latest_notes;
            }
            if let Some(latest) = report.samples.last() {
                write_csv_row(log.as_mut(), latest);
                let _ = tx.send(StressMsg::Sample(latest.clone()));
            }
            while next_sample <= elapsed_s {
                next_sample += SAMPLE_INTERVAL_S;
            }
        }
        thread::sleep(Duration::from_millis(100));
    }

    let mut termination = String::new();
    if exit_status.is_none() {
        // The loop reached the time limit or the operator pressed Stop.
        terminate_process_tree(&mut child, pid);
        termination = format!("Процесс {} остановлен утилитой.", report.tool_name);
    } else if let Some(status) = exit_status {
        termination = format!(
            "{} завершился самостоятельно (код {}).",
            report.tool_name,
            status
                .code()
                .map_or_else(|| "неизвестен".into(), |c| c.to_string())
        );
    }

    report.elapsed_secs = (started.elapsed().as_secs_f64() * 10.0).round() / 10.0;
    report.state = if timer_completed {
        StressState::Completed
    } else {
        StressState::Stopped
    };
    refresh_analysis(&mut report, warmup);
    let mut message_parts = Vec::new();
    if operator_stopped {
        message_parts.push("Остановлено оператором.".to_string());
    } else if timer_completed {
        message_parts.push(format!(
            "Плановая длительность {duration_secs} с достигнута."
        ));
    }
    if !termination.is_empty() {
        message_parts.push(termination);
    }
    if report.samples.is_empty() {
        message_parts.push("Не получено ни одного отсчёта телеметрии.".to_string());
    }
    report.message = Some(message_parts.join(" "));

    if let Some(file) = log.as_mut() {
        let _ = file.flush();
    }
    let _ = tx.send(StressMsg::Finished(report));
}

fn create_log(path: &Path) -> std::io::Result<BufWriter<File>> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file = File::create(path)?;
    let mut writer = BufWriter::new(file);
    writeln!(
        writer,
        "local_time,elapsed_s,cpu_usage_pct,cpu_clock_mhz,cpu_temp_c,cpu_power_w,gpu_usage_pct,gpu_clock_mhz,gpu_temp_c,gpu_power_w,throttle_signs"
    )?;
    writer.flush()?;
    Ok(writer)
}

fn csv_escape(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

fn number(value: Option<f32>) -> String {
    value.map_or_else(String::new, |v| format!("{v:.2}"))
}

fn write_csv_row(writer: Option<&mut BufWriter<File>>, sample: &SensorSample) {
    let Some(writer) = writer else {
        return;
    };
    let row = format!(
        "{},{:.1},{},{},{},{},{},{},{},{},{}",
        csv_escape(&sample.local_time),
        sample.elapsed_s,
        number(sample.cpu_usage_pct),
        number(sample.cpu_clock_mhz),
        number(sample.cpu_temp_c),
        number(sample.cpu_power_w),
        number(sample.gpu_usage_pct),
        number(sample.gpu_clock_mhz),
        number(sample.gpu_temp_c),
        number(sample.gpu_power_w),
        csv_escape(&sample.throttle_signs.join("; ")),
    );
    let _ = writeln!(writer, "{row}");
    let _ = writer.flush();
}

fn terminate_process_tree(child: &mut Child, pid: u32) {
    // FurMark/HeavyLoad can spawn a second process. taskkill /T makes sure no
    // load generator keeps running after the timer expires.
    let pid_text = pid.to_string();
    let _ = run_capture_timeout(
        Path::new("taskkill.exe"),
        &["/PID", &pid_text, "/T", "/F"],
        Duration::from_secs(8),
    );
    let _ = child.kill();
    let _ = child.wait();
}

pub fn warmup_secs(planned_secs: u64) -> f64 {
    (planned_secs as f64 * 0.15)
        .clamp(12.0, 30.0)
        .min(planned_secs as f64 / 3.0)
}

fn max_option(iter: impl Iterator<Item = Option<f32>>) -> Option<f32> {
    iter.flatten().filter(|v| v.is_finite()).reduce(f32::max)
}

fn avg_option(values: &[Option<f32>]) -> Option<f32> {
    let finite: Vec<f32> = values
        .iter()
        .flatten()
        .copied()
        .filter(|v| v.is_finite())
        .collect();
    (!finite.is_empty()).then(|| finite.iter().sum::<f32>() / finite.len() as f32)
}

/// Recompute peaks, averages and sustained throttling signs over all samples.
/// Detection deliberately needs several consecutive samples after warm-up so a
/// single frequency dip during a boost transition is not labelled throttling.
pub fn refresh_analysis(report: &mut StressReport, warmup_s: f64) {
    for sample in &mut report.samples {
        sample.throttle_signs.clear();
    }
    let first_loaded = report
        .samples
        .iter()
        .position(|sample| sample.elapsed_s >= warmup_s)
        .unwrap_or(0);
    let considered = &report.samples[first_loaded..];

    let cpu_peak = max_option(considered.iter().map(|s| s.cpu_clock_mhz));
    let gpu_peak = max_option(considered.iter().map(|s| s.gpu_clock_mhz));
    report.max_cpu_temp_c = max_option(considered.iter().map(|s| s.cpu_temp_c));
    report.max_gpu_temp_c = max_option(considered.iter().map(|s| s.gpu_temp_c));
    report.max_cpu_clock_mhz = cpu_peak;
    report.max_gpu_clock_mhz = gpu_peak;
    report.avg_cpu_usage_pct = avg_option(
        &considered
            .iter()
            .map(|s| s.cpu_usage_pct)
            .collect::<Vec<_>>(),
    );
    report.avg_gpu_usage_pct = avg_option(
        &considered
            .iter()
            .map(|s| s.gpu_usage_pct)
            .collect::<Vec<_>>(),
    );

    let mut cpu_low_run = 0usize;
    let mut gpu_low_run = 0usize;
    let mut cpu_hot_run = 0usize;
    let mut gpu_hot_run = 0usize;
    let mut cpu_low_count = 0usize;
    let mut gpu_low_count = 0usize;
    let mut cpu_hot_count = 0usize;
    let mut gpu_hot_count = 0usize;

    for sample in &mut report.samples {
        if sample.elapsed_s < warmup_s {
            continue;
        }
        let cpu_load = sample.cpu_usage_pct.unwrap_or(0.0);
        let gpu_load = sample.gpu_usage_pct.unwrap_or(0.0);

        let cpu_low_now = cpu_load >= CPU_LOAD_THRESHOLD
            && cpu_peak.is_some_and(|peak| peak > 100.0)
            && sample
                .cpu_clock_mhz
                .zip(cpu_peak)
                .is_some_and(|(clock, peak)| clock <= peak * 0.80);
        cpu_low_run = if cpu_low_now { cpu_low_run + 1 } else { 0 };
        if cpu_low_run >= 3 {
            cpu_low_count += 1;
            sample
                .throttle_signs
                .push("CPU: частота ≤ 80% от пиковой при нагрузке ≥ 55%".into());
        }

        let gpu_low_now = gpu_load >= GPU_LOAD_THRESHOLD
            && gpu_peak.is_some_and(|peak| peak > 100.0)
            && sample
                .gpu_clock_mhz
                .zip(gpu_peak)
                .is_some_and(|(clock, peak)| clock <= peak * 0.80);
        gpu_low_run = if gpu_low_now { gpu_low_run + 1 } else { 0 };
        if gpu_low_run >= 3 {
            gpu_low_count += 1;
            sample
                .throttle_signs
                .push("GPU: частота ≤ 80% от пиковой при нагрузке ≥ 70%".into());
        }

        let cpu_hot_now =
            cpu_load >= 40.0 && sample.cpu_temp_c.is_some_and(|t| t >= CPU_TEMP_THRESHOLD);
        cpu_hot_run = if cpu_hot_now { cpu_hot_run + 1 } else { 0 };
        if cpu_hot_run >= 2 {
            cpu_hot_count += 1;
            sample.throttle_signs.push(format!(
                "CPU: температура ≥ {CPU_TEMP_THRESHOLD:.0} °C под нагрузкой"
            ));
        }

        let gpu_hot_now =
            gpu_load >= 60.0 && sample.gpu_temp_c.is_some_and(|t| t >= GPU_TEMP_THRESHOLD);
        gpu_hot_run = if gpu_hot_now { gpu_hot_run + 1 } else { 0 };
        if gpu_hot_run >= 2 {
            gpu_hot_count += 1;
            sample.throttle_signs.push(format!(
                "GPU: температура ≥ {GPU_TEMP_THRESHOLD:.0} °C под нагрузкой"
            ));
        }
    }

    let mut notes = Vec::new();
    if cpu_low_count > 0 {
        notes.push(format!(
            "CPU: частота опускалась до ≤ 80% от пиковой {:.0} МГц при загрузке ≥ 55% (отсчётов: {cpu_low_count}).",
            cpu_peak.unwrap_or(0.0)
        ));
    }
    if gpu_low_count > 0 {
        notes.push(format!(
            "GPU: частота опускалась до ≤ 80% от пиковой {:.0} МГц при загрузке ≥ 70% (отсчётов: {gpu_low_count}).",
            gpu_peak.unwrap_or(0.0)
        ));
    }
    if cpu_hot_count > 0 {
        notes.push(format!(
            "CPU: температура ≥ {CPU_TEMP_THRESHOLD:.0} °C под нагрузкой (отсчётов: {cpu_hot_count}, максимум {:.1} °C).",
            report.max_cpu_temp_c.unwrap_or(0.0)
        ));
    }
    if gpu_hot_count > 0 {
        notes.push(format!(
            "GPU: температура ≥ {GPU_TEMP_THRESHOLD:.0} °C под нагрузкой (отсчётов: {gpu_hot_count}, максимум {:.1} °C).",
            report.max_gpu_temp_c.unwrap_or(0.0)
        ));
    }
    report.throttle_detected = !notes.is_empty();
    report.throttle_notes = notes;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(elapsed: f64, load: f32, clock: f32, temp: f32) -> SensorSample {
        SensorSample {
            elapsed_s: elapsed,
            cpu_usage_pct: Some(load),
            cpu_clock_mhz: Some(clock),
            cpu_temp_c: Some(temp),
            ..SensorSample::default()
        }
    }

    #[test]
    fn detects_sustained_cpu_clock_drop_only_after_warmup() {
        let mut report = StressReport::default();
        report.samples = vec![
            sample(0.0, 99.0, 3000.0, 70.0),
            sample(5.0, 99.0, 3000.0, 75.0),
            // Warm-up ends at 20 s; 4000 becomes the peak.
            sample(25.0, 99.0, 4000.0, 80.0),
            sample(27.0, 99.0, 2900.0, 90.0),
            sample(29.0, 99.0, 2800.0, 93.0),
            sample(31.0, 99.0, 2700.0, 96.0),
            sample(33.0, 99.0, 2600.0, 97.0),
        ];
        refresh_analysis(&mut report, 20.0);
        assert!(report.throttle_detected);
        assert_eq!(report.max_cpu_clock_mhz, Some(4000.0));
        assert!(report.samples[3].throttle_signs.is_empty());
        assert!(!report.samples[5].throttle_signs.is_empty());
        assert!(report.throttle_notes.iter().any(|n| n.contains("CPU")));
    }

    #[test]
    fn one_short_dip_is_not_throttling() {
        let mut report = StressReport::default();
        report.samples = vec![
            sample(0.0, 99.0, 3000.0, 70.0),
            sample(25.0, 99.0, 4000.0, 80.0),
            sample(27.0, 99.0, 2500.0, 85.0),
            sample(29.0, 99.0, 3900.0, 85.0),
            sample(31.0, 99.0, 3900.0, 85.0),
        ];
        refresh_analysis(&mut report, 20.0);
        assert!(!report.throttle_detected);
    }

    #[test]
    fn idle_drop_is_not_throttling() {
        let mut report = StressReport::default();
        report.samples = vec![
            sample(0.0, 99.0, 3000.0, 70.0),
            sample(25.0, 99.0, 4000.0, 80.0),
            sample(27.0, 10.0, 1000.0, 70.0),
            sample(29.0, 10.0, 1000.0, 70.0),
            sample(31.0, 10.0, 1000.0, 70.0),
        ];
        refresh_analysis(&mut report, 20.0);
        assert!(!report.throttle_detected);
    }

    #[test]
    fn warmup_is_bounded() {
        assert_eq!(warmup_secs(30), 10.0);
        assert_eq!(warmup_secs(300), 30.0);
    }

    #[test]
    fn furmark2_uses_autonomous_renderer_command() {
        let dir =
            std::env::temp_dir().join(format!("laptopcheck_furmark_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("_fm2-gui.exe"), b"").unwrap();
        fs::write(dir.join("furmark.exe"), b"").unwrap();
        let gui = dir.join("FurMark_GUI.exe");
        let (program, args) = autonomous_furmark2_command(&gui, 180).expect("FurMark 2 plan");
        assert_eq!(program, dir.join("furmark.exe"));
        assert!(args.contains(&"--demo".to_string()));
        assert!(args.contains(&"--benchmark".to_string()));
        let max_time = args
            .iter()
            .position(|arg| arg == "--max-time")
            .and_then(|index| args.get(index + 1))
            .cloned();
        assert_eq!(max_time.as_deref(), Some("185"));
        assert!(args.contains(&"--no-score-box".to_string()));

        let old_tool = dir.join("FurMark_GUI_old.exe");
        fs::remove_file(dir.join("_fm2-gui.exe")).unwrap();
        assert!(autonomous_furmark2_command(&old_tool, 180).is_none());
        let _ = fs::remove_dir_all(&dir);
    }
}
