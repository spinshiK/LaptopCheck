//! eframe/egui application: state machine, background channel polling and all
//! tabs. Blocking work always happens on worker threads; the UI thread only
//! polls channels, paints, and reacts to clicks.

use std::collections::HashSet;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

use chrono::Local;
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Frame, Layout, Margin, RichText,
    ScrollArea, Sense, Stroke, StrokeKind, TextureOptions,
};

use crate::model::*;
use crate::report::{self, ReportExtras};
use crate::stress::{self, StressMsg, StressRun};
use crate::usb;
use crate::usb::{UsbChange, UsbDevice, UsbEvent, UsbMonitor, UsbMsg};
use crate::util::{self, format_bytes, format_wh};
use crate::{audio, camera, keyboard, memcheck, occt, performance, scan};

const BG: Color32 = Color32::from_rgb(12, 20, 27);
const SIDEBAR: Color32 = Color32::from_rgb(8, 16, 23);
const PANEL: Color32 = Color32::from_rgb(15, 26, 35);
const CARD: Color32 = Color32::from_rgb(20, 33, 44);
const CARD_HI: Color32 = Color32::from_rgb(25, 43, 56);
const BORDER: Color32 = Color32::from_rgb(43, 63, 78);
const TEXT: Color32 = Color32::from_rgb(237, 243, 243);
const TEXT_DIM: Color32 = Color32::from_rgb(188, 207, 212);
const MUTED: Color32 = Color32::from_rgb(126, 150, 161);
const ACCENT: Color32 = Color32::from_rgb(86, 216, 190);
const ACCENT_DARK: Color32 = Color32::from_rgb(18, 82, 78);
const OK: Color32 = Color32::from_rgb(87, 211, 155);
const INFO: Color32 = Color32::from_rgb(122, 185, 255);
const WARN: Color32 = Color32::from_rgb(243, 188, 104);
const CRIT: Color32 = Color32::from_rgb(255, 132, 114);
const UNKNOWN: Color32 = Color32::from_rgb(151, 168, 184);

const SCREEN_COLORS: [(&str, Color32); 6] = [
    ("Красный (R)", Color32::from_rgb(255, 0, 0)),
    ("Зелёный (G)", Color32::from_rgb(0, 255, 0)),
    ("Синий (B)", Color32::from_rgb(0, 0, 255)),
    ("Белый", Color32::from_rgb(255, 255, 255)),
    ("Чёрный", Color32::from_rgb(0, 0, 0)),
    ("Серый 128", Color32::from_rgb(128, 128, 128)),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Summary,
    Performance,
    Hardware,
    Storage,
    Issues,
    Tests,
    Stress,
    Occt,
}

impl Tab {
    const ALL: [Tab; 8] = [
        Tab::Summary,
        Tab::Performance,
        Tab::Hardware,
        Tab::Storage,
        Tab::Issues,
        Tab::Tests,
        Tab::Stress,
        Tab::Occt,
    ];
    fn label(self) -> &'static str {
        match self {
            Tab::Summary => "Сводка",
            Tab::Performance => "Производительность",
            Tab::Hardware => "Железо",
            Tab::Storage => "Диски и батарея",
            Tab::Issues => "Скрытые ошибки",
            Tab::Tests => "Тесты",
            Tab::Stress => "Стресс-тест",
            Tab::Occt => "CPU и память",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Tab::Summary => "Итог и рекомендации",
            Tab::Performance => "Игры, работа, творчество",
            Tab::Hardware => "Процессор, память, GPU",
            Tab::Storage => "SMART, диски, батарея",
            Tab::Issues => "Журналы Windows и BitLocker",
            Tab::Tests => "Экран, ввод, USB, звук",
            Tab::Stress => "FurMark и температуры",
            Tab::Occt => "Автономные тесты без EULA",
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Tab::Summary => "Коротко: что хорошо, что требует внимания и что делать дальше",
            Tab::Performance => "Ориентировочный FPS в играх и для каких задач подходит компьютер",
            Tab::Hardware => "Процессор, оперативная память, видеоадаптеры и мониторы",
            Tab::Storage => "Состояние накопителей, S.M.A.R.T. и батареи",
            Tab::Issues => "События Windows за 30 дней и статус BitLocker",
            Tab::Tests => "Проверьте экран, клавиатуру, USB-порты, звук и камеру",
            Tab::Stress => "Температуры, частоты и троттлинг под нагрузкой FurMark",
            Tab::Occt => "Встроенные проверки CPU/RAM и VRAM через memtest_vulkan — сами стартуют и завершаются",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TestTab {
    Screen,
    Keyboard,
    Usb,
    AudioCamera,
}

impl TestTab {
    const ALL: [TestTab; 4] = [
        TestTab::Screen,
        TestTab::Keyboard,
        TestTab::Usb,
        TestTab::AudioCamera,
    ];
    fn label(self) -> &'static str {
        match self {
            TestTab::Screen => "Экран",
            TestTab::Keyboard => "Клавиатура",
            TestTab::Usb => "USB-порты",
            TestTab::AudioCamera => "Камера и звук",
        }
    }
}

#[derive(Clone, Copy)]
enum StatusKind {
    Info,
    Ok,
    Error,
}

struct StatusMessage {
    kind: StatusKind,
    text: String,
}

struct ScreenTest {
    active: bool,
    index: usize,
    visited: [bool; 6],
    hint_until: f64,
}

impl Default for ScreenTest {
    fn default() -> Self {
        Self {
            active: false,
            index: 0,
            visited: [false; 6],
            hint_until: 0.0,
        }
    }
}

pub struct DiagApp {
    tab: Tab,
    test_tab: TestTab,
    diag: Diagnostics,
    scan_rx: Option<Receiver<scan::ScanMsg>>,
    scan_progress: String,
    scanning: bool,
    elevated: bool,

    device_kind: DeviceKind,
    device_kind_user_set: bool,

    screen: ScreenTest,
    keyboard_pressed: HashSet<u16>,
    keyboard_visited: HashSet<u16>,
    manual: ManualResults,

    usb: Option<UsbMonitor>,
    usb_devices: Vec<UsbDevice>,
    usb_events: Vec<UsbEvent>,
    usb_error: Option<String>,
    usb_started_at: String,

    audio_rx: Option<Receiver<Result<audio::AudioOutcome, String>>>,
    audio_busy: bool,

    camera: Option<camera::CameraSession>,
    camera_texture: Option<egui::TextureHandle>,
    camera_frame: Option<camera::CameraFrame>,
    camera_log: Vec<String>,

    stress_report: StressReport,
    stress_run: Option<StressRun>,
    stress_duration_secs: u64,
    stress_tool_override: Option<PathBuf>,
    stress_notes: Vec<String>,
    lhm_child: Option<Child>,

    occt_report: OcctReport,
    occt_rx: Option<Receiver<occt::OcctMsg>>,
    occt_duration_secs: u64,
    occt_notes: Vec<String>,
    occt_prewarm_requested: bool,

    mem_report: memcheck::MemReport,
    mem_session: Option<memcheck::MemSession>,
    mem_duration_secs: u64,
    mem_notes: Vec<String>,

    forecast_resolution: performance::Resolution,
    forecast_quality: performance::Quality,

    #[cfg(feature = "selftest")]
    selftest_started: bool,
    #[cfg(feature = "selftest")]
    selftest_occt_requested: bool,
    #[cfg(feature = "selftest")]
    selftest_mem_step: u8,

    status: Option<StatusMessage>,
}

impl DiagApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        apply_theme(&cc.egui_ctx);
        let mut app = Self {
            tab: Tab::Summary,
            test_tab: TestTab::Screen,
            diag: Diagnostics::default(),
            scan_rx: None,
            scan_progress: String::new(),
            scanning: false,
            elevated: util::is_elevated(),
            device_kind: DeviceKind::Laptop,
            device_kind_user_set: false,
            screen: ScreenTest::default(),
            keyboard_pressed: HashSet::new(),
            keyboard_visited: HashSet::new(),
            manual: ManualResults::default(),
            usb: None,
            usb_devices: Vec::new(),
            usb_events: Vec::new(),
            usb_error: None,
            usb_started_at: Local::now().format("%H:%M:%S").to_string(),
            audio_rx: None,
            audio_busy: false,
            camera: None,
            camera_texture: None,
            camera_frame: None,
            camera_log: Vec::new(),
            stress_report: StressReport::default(),
            stress_run: None,
            stress_duration_secs: 300,
            stress_tool_override: None,
            stress_notes: Vec::new(),
            lhm_child: None,
            occt_report: OcctReport::default(),
            occt_rx: None,
            occt_duration_secs: 300,
            occt_notes: Vec::new(),
            occt_prewarm_requested: false,

            mem_report: memcheck::MemReport::default(),
            mem_session: None,
            mem_duration_secs: 60,
            mem_notes: Vec::new(),
            forecast_resolution: performance::Resolution::FullHd,
            forecast_quality: performance::Quality::High,
            #[cfg(feature = "selftest")]
            selftest_started: false,
            #[cfg(feature = "selftest")]
            selftest_occt_requested: false,
            #[cfg(feature = "selftest")]
            selftest_mem_step: 0,
            status: None,
        };
        app.manual.keyboard.total_count = keyboard::unique_vkeys().len();
        #[cfg(feature = "selftest")]
        if let Ok(spec) = std::fs::read_to_string(util::exe_dir().join("selftest-ui.txt")) {
            for token in spec.split_whitespace() {
                match token {
                    "laptop" => {
                        app.device_kind = DeviceKind::Laptop;
                        app.device_kind_user_set = true;
                        app.stress_duration_secs = DeviceKind::Laptop.default_stress_secs();
                        app.mem_duration_secs = DeviceKind::Laptop.default_mem_secs();
                    }
                    "desktop" => {
                        app.device_kind = DeviceKind::Desktop;
                        app.device_kind_user_set = true;
                        app.stress_duration_secs = DeviceKind::Desktop.default_stress_secs();
                        app.mem_duration_secs = DeviceKind::Desktop.default_mem_secs();
                    }
                    "storage" => app.tab = Tab::Storage,
                    "stress" => app.tab = Tab::Stress,
                    "memory" => app.tab = Tab::Occt,
                    "tests" => app.tab = Tab::Tests,
                    _ => {}
                }
            }
        }
        app.start_scan();
        app.usb = Some(usb::start());
        app
    }

    fn extras(&self) -> ReportExtras<'_> {
        ReportExtras {
            manual: &self.manual,
            stress: &self.stress_report,
            mem: &self.mem_report,
            device: self.device_kind,
            usb_devices: &self.usb_devices,
            usb_events: &self.usb_events,
            usb_error: self.usb_error.as_deref(),
            usb_started_at: &self.usb_started_at,
        }
    }

    fn start_scan(&mut self) {
        if self.scanning {
            return;
        }
        self.scanning = true;
        self.scan_progress = "Запуск сбора данных…".into();
        self.scan_rx = Some(scan::start());
        self.status = Some(StatusMessage {
            kind: StatusKind::Info,
            text: "Идёт сбор диагностики в фоне. Интерактивные тесты уже можно открыть.".into(),
        });
    }

    fn set_status(&mut self, kind: StatusKind, text: impl Into<String>) {
        self.status = Some(StatusMessage {
            kind,
            text: text.into(),
        });
    }

    fn select_device_kind(&mut self, kind: DeviceKind) {
        if self.device_kind_user_set && self.device_kind == kind {
            return;
        }
        self.device_kind = kind;
        self.device_kind_user_set = true;
        let idle = self.stress_run.is_none() && self.mem_session.is_none();
        if idle {
            self.stress_duration_secs = kind.default_stress_secs();
            self.mem_duration_secs = kind.default_mem_secs();
        }
        self.set_status(
            StatusKind::Info,
            if idle {
                format!(
                    "Тип устройства: {}. Длительности обновлены: стресс-тест {} мин, CPU/RAM/VRAM — {} мин.",
                    kind.label_ru(),
                    kind.default_stress_secs() / 60,
                    kind.default_mem_secs() / 60
                )
            } else {
                format!(
                    "Тип устройства: {}. Текущий тест не прерывается — длительности можно изменить после его завершения.",
                    kind.label_ru()
                )
            },
        );
    }

    fn device_plan(&self) -> (&'static str, [(&'static str, &'static str); 6]) {
        if self.device_kind == DeviceKind::Desktop {
            (
                "Как проверить б/у компьютер за 10–15 минут",
                [
                    ("0–1 мин", "Запустите LaptopCheck с флешки. Дождитесь автосканирования (WMI, журналы, SMART, питание). При возможности запустите от администратора."),
                    ("1–3 мин", "Сводка — Железо — Скрытые ошибки: сверьте модель/серийники с корпусом и BIOS, изучите TDR/Kernel-Power 41/WHEA."),
                    ("3–6 мин", "Тесты: полноэкранные цвета (битые пиксели), каждая клавиша, USB-флешка в каждом порту, звук (колонки/наушники). Камера — только если есть."),
                    ("6–11 мин", "Стресс-тест: выберите 5 минут и нажмите «Запустить стресс-тест» — FurMark сам начнёт нагрузку и закроется по таймеру. Затем вкладка «CPU и память»: проверьте CPU, RAM и VRAM."),
                    ("11–13 мин", "Проверьте блок питания под нагрузкой (не должно быть выключений), температуры CPU/GPU, шум вентиляторов и нагрев корпуса; вернитесь в «Сводку»."),
                    ("13–15 мин", "Сохраните HTML-отчёт на флешку. Помните: отчёт — снимок состояния, а не гарантия отсутствия скрытых дефектов."),
                ],
            )
        } else {
            (
                "Как проверить б/у ноутбук за 10–15 минут",
                [
                    ("0–1 мин", "Запустите LaptopCheck с флешки. Дождитесь автосканирования (WMI, журналы, SMART, батарея). При возможности запустите от администратора."),
                    ("1–3 мин", "Сводка — Железо — Скрытые ошибки: сверьте модель/серийники с корпусом и BIOS, изучите TDR/Kernel-Power 41/WHEA."),
                    ("3–6 мин", "Тесты: полноэкранные цвета (битые пиксели), каждая клавиша, USB-флешка в каждом порту, камера и звук (наушники/динамики)."),
                    ("6–11 мин", "Стресс-тест: выберите 3–5 минут и нажмите «Запустить стресс-тест» — FurMark сам начнёт нагрузку и закроется по таймеру. Затем вкладка «CPU и память»: проверьте CPU, RAM и VRAM."),
                    ("11–13 мин", "Проверьте батарею под нагрузкой, блок питания, петли, вентилятор, Wi-Fi/Bluetooth и вернитесь в «Сводку»."),
                    ("13–15 мин", "Сохраните HTML-отчёт на флешку. Помните: отчёт — снимок состояния, а не гарантия отсутствия скрытых дефектов."),
                ],
            )
        }
    }

    fn tab_label_for_device(&self, tab: Tab) -> &'static str {
        if self.device_kind == DeviceKind::Desktop && tab == Tab::Storage {
            "Диски и питание"
        } else {
            tab.label()
        }
    }

    fn tab_hint_for_device(&self, tab: Tab) -> &'static str {
        if self.device_kind == DeviceKind::Desktop && tab == Tab::Storage {
            "SMART, диски, питание"
        } else {
            tab.hint()
        }
    }

    fn tab_subtitle_for_device(&self, tab: Tab) -> &'static str {
        if self.device_kind == DeviceKind::Desktop {
            match tab {
                Tab::Storage => "Состояние накопителей, S.M.A.R.T. и питание",
                Tab::Tests => "Проверьте экран, клавиатуру, USB-порты и звук; камера — по желанию",
                _ => tab.subtitle(),
            }
        } else {
            tab.subtitle()
        }
    }

    fn relative_now() -> String {
        Local::now().format("%H:%M:%S").to_string()
    }

    fn poll_background(&mut self, ctx: &egui::Context) {
        let mut wake_after: Option<Duration> = None;
        let mut wake = |duration: Duration| {
            wake_after = Some(wake_after.map_or(duration, |old: Duration| old.min(duration)));
        };

        // Automatic scan
        if self.scan_rx.is_some() {
            let mut finished: Option<Diagnostics> = None;
            let mut progress: Vec<String> = Vec::new();
            let mut disconnected = false;
            if let Some(rx) = &self.scan_rx {
                loop {
                    match rx.try_recv() {
                        Ok(scan::ScanMsg::Progress(text)) => progress.push(text),
                        Ok(scan::ScanMsg::Finished(diag)) => {
                            finished = Some(diag);
                            break;
                        }
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => {
                            disconnected = true;
                            break;
                        }
                    }
                }
            }
            if let Some(text) = progress.last() {
                self.scan_progress = text.clone();
            }
            if let Some(diag) = finished {
                if !self.device_kind_user_set {
                    let detected = DeviceKind::detect(&diag);
                    if self.diag.scanned_at.is_none() || detected != self.device_kind {
                        self.stress_duration_secs = detected.default_stress_secs();
                        self.mem_duration_secs = detected.default_mem_secs();
                    }
                    self.device_kind = detected;
                }
                self.diag = diag;
                self.scan_rx = None;
                self.scanning = false;
                self.set_status(
                    StatusKind::Ok,
                    format!(
                        "Диагностика обновлена за {:.1} с.",
                        self.diag.elapsed_ms as f64 / 1000.0
                    ),
                );
            } else if disconnected {
                self.scan_rx = None;
                self.scanning = false;
                self.set_status(StatusKind::Error, "Фоновый сбор диагностики неожиданно завершился. Нажмите «Обновить диагностику» ещё раз.");
            } else {
                wake(Duration::from_millis(100));
            }
        }

        // USB monitor
        if self.usb.is_some() {
            let mut updates: Vec<(Vec<UsbDevice>, Vec<UsbEvent>)> = Vec::new();
            let mut errors: Vec<String> = Vec::new();
            if let Some(monitor) = &self.usb {
                loop {
                    match monitor.rx.try_recv() {
                        Ok(UsbMsg::Update { devices, events }) => updates.push((devices, events)),
                        Ok(UsbMsg::Error(error)) => errors.push(error),
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => {
                            errors.push("Фоновый монитор USB завершился.".into());
                            break;
                        }
                    }
                }
            }
            for (devices, events) in updates {
                self.usb_devices = devices;
                self.usb_error = None;
                if !events.is_empty() {
                    let mut merged = events;
                    merged.append(&mut self.usb_events);
                    merged.truncate(300);
                    self.usb_events = merged;
                }
            }
            if let Some(error) = errors.last() {
                self.usb_error = Some(error.clone());
            }
        }

        // Audio test thread
        if let Some(rx) = &self.audio_rx {
            match rx.try_recv() {
                Ok(outcome) => {
                    self.audio_rx = None;
                    self.audio_busy = false;
                    self.finish_audio(outcome);
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.audio_rx = None;
                    self.audio_busy = false;
                    self.finish_audio(Err("Поток аудиотеста завершился без результата.".into()));
                }
            }
        }

        // Camera worker
        let mut camera_error: Option<String> = None;
        let mut camera_frames = 0usize;
        if let Some(session) = &self.camera {
            loop {
                match session.rx.try_recv() {
                    Ok(camera::CameraMsg::Info(info)) => {
                        self.camera_log.push(info);
                        self.camera_log.truncate(8);
                    }
                    Ok(camera::CameraMsg::Frame(frame)) => {
                        camera_frames += 1;
                        let image =
                            egui::ColorImage::from_rgb([frame.width, frame.height], &frame.rgb);
                        if let Some(texture) = &mut self.camera_texture {
                            texture.set(image, TextureOptions::LINEAR);
                        } else {
                            self.camera_texture = Some(ctx.load_texture(
                                "laptopcheck-camera-preview",
                                image,
                                TextureOptions::LINEAR,
                            ));
                        }
                        let frames = self.manual.camera.frames.saturating_add(1);
                        self.manual.camera.last_ok = Some(true);
                        self.manual.camera.width = Some(frame.width as u32);
                        self.manual.camera.height = Some(frame.height as u32);
                        self.manual.camera.frames = frames;
                        self.manual.camera.last_message = format!(
                            "Кадр {}×{} получен; всего кадров в сеансе: {frames}.",
                            frame.width, frame.height
                        );
                        self.manual.camera.last_at = Some(Self::relative_now());
                        self.manual.camera.snapshot_jpeg = None;
                        self.camera_frame = Some(frame);
                    }
                    Ok(camera::CameraMsg::Error(error)) => {
                        camera_error = Some(error);
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        camera_error = Some("Поток камеры завершился.".into());
                        break;
                    }
                }
            }
        }
        if let Some(error) = camera_error {
            self.manual.camera.last_ok = Some(false);
            self.manual.camera.last_message = error;
            self.manual.camera.last_at = Some(Self::relative_now());
            if let Some(mut session) = self.camera.take() {
                session.stop();
            }
        } else if self.camera.is_some() {
            wake(Duration::from_millis(33));
        }
        let _ = camera_frames;

        // Stress worker
        let mut stress_msgs: Vec<StressMsg> = Vec::new();
        let mut stress_disconnected = false;
        if let Some(run) = &self.stress_run {
            loop {
                match run.rx.try_recv() {
                    Ok(message) => stress_msgs.push(message),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        stress_disconnected = true;
                        break;
                    }
                }
            }
        }
        let mut stress_finished = false;
        for message in stress_msgs {
            match message {
                StressMsg::Sample(sample) => {
                    self.stress_report.samples.push(sample);
                    let warmup = stress::warmup_secs(self.stress_report.planned_secs);
                    stress::refresh_analysis(&mut self.stress_report, warmup);
                }
                StressMsg::Note(note) => {
                    self.stress_notes.push(note);
                    if self.stress_notes.len() > 80 {
                        let cutoff = self.stress_notes.len() - 80;
                        self.stress_notes.drain(0..cutoff);
                    }
                }
                StressMsg::Finished(report) => {
                    self.stress_report = report;
                    stress_finished = true;
                }
            }
        }
        if stress_finished {
            if let Some(mut run) = self.stress_run.take() {
                run.shutdown();
            }
            let state_text = match self.stress_report.state {
                StressState::Completed => "Стресс-тест завершён по таймеру.",
                StressState::Stopped => "Стресс-тест остановлен.",
                StressState::Failed => "Стресс-тест не запустился.",
                _ => "Стресс-тест завершён.",
            };
            let kind = if self.stress_report.state == StressState::Failed {
                StatusKind::Error
            } else {
                StatusKind::Ok
            };
            self.set_status(kind, state_text);
        } else if stress_disconnected {
            let message = "Фоновый поток стресс-теста завершился без итогового сообщения. Проверьте, не был ли внешний инструмент или процесс закрыт аварийно, и повторите тест.";
            self.stress_report.state = StressState::Failed;
            self.stress_report.message = Some(message.into());
            if let Some(mut run) = self.stress_run.take() {
                run.shutdown();
            }
            self.set_status(StatusKind::Error, message);
        } else if self.stress_run.is_some() {
            wake(Duration::from_millis(100));
        }

        // OCCT worker: a detached OCCT GUI is checked via its saved report.
        if let Some(receiver) = &self.occt_rx {
            match receiver.try_recv() {
                Ok(message) => {
                    self.occt_rx = None;
                    let run = message.run;
                    self.occt_report.runs.retain(|old| old.kind != run.kind);
                    let state = run.state;
                    let kind = run.kind;
                    let message = run.message.clone();
                    self.occt_report.runs.push(run);
                    match state {
                        OcctState::Passed => self.set_status(
                            StatusKind::Ok,
                            format!("OCCT · {}: ошибок не найдено.", kind.label_ru()),
                        ),
                        OcctState::Failed => self.set_status(
                            StatusKind::Error,
                            format!(
                                "OCCT · {}: обнаружены ошибки — смотрите отчёт.",
                                kind.label_ru()
                            ),
                        ),
                        _ => self.set_status(
                            StatusKind::Info,
                            format!("OCCT · {}: {}", kind.label_ru(), message),
                        ),
                    }
                }
                Err(TryRecvError::Empty) => {
                    wake(Duration::from_millis(600));
                }
                Err(TryRecvError::Disconnected) => {
                    self.occt_rx = None;
                    self.occt_notes
                        .push("Фоновое ожидание отчёта OCCT завершилось без результата.".into());
                }
            }
        }

        // Built-in CPU/RAM stress checks and memtest_vulkan VRAM worker.
        if let Some(session) = &self.mem_session {
            match session.rx.try_recv() {
                Ok(message) => {
                    self.mem_session = None;
                    let run = message.run;
                    let state = run.state;
                    let kind = run.kind;
                    let text = run.message.clone();
                    self.mem_report.runs.retain(|old| old.kind != kind);
                    self.mem_report.runs.push(run);
                    match state {
                        memcheck::MemState::Passed => self.set_status(
                            StatusKind::Ok,
                            format!("{}: проверка завершена без ошибок.", kind.label_ru()),
                        ),
                        memcheck::MemState::Failed => self.set_status(
                            StatusKind::Error,
                            format!(
                                "{}: обнаружены ошибки — смотрите результат.",
                                kind.label_ru()
                            ),
                        ),
                        _ => self
                            .set_status(StatusKind::Info, format!("{}: {}", kind.label_ru(), text)),
                    }
                }
                Err(TryRecvError::Empty) => {
                    wake(Duration::from_millis(400));
                }
                Err(TryRecvError::Disconnected) => {
                    self.mem_session = None;
                    self.mem_notes
                        .push("Фоновая проверка завершилась без результата.".into());
                }
            }
        }

        if let Some(duration) = wake_after {
            ctx.request_repaint_after(duration);
        }

        #[cfg(feature = "selftest")]
        if !self.selftest_started
            && !self.scanning
            && self.diag.scanned_at.is_some()
            && util::exe_dir().join("selftest.flag").is_file()
        {
            self.selftest_started = true;
            self.stress_duration_secs = 30;
            self.tab = Tab::Stress;
            self.start_stress_test();
        }

        #[cfg(feature = "selftest")]
        if self.selftest_started
            && self.stress_run.is_none()
            && self.stress_report.state == StressState::Completed
            && !self.selftest_occt_requested
        {
            self.selftest_occt_requested = true;
            self.mem_duration_secs = 5;
            self.tab = Tab::Occt;
            self.selftest_mem_step = 1;
            self.start_mem_test(memcheck::MemKind::Cpu, ctx);
        }

        #[cfg(feature = "selftest")]
        if self.selftest_started && self.mem_session.is_none() {
            match self.selftest_mem_step {
                1 if self.memcheck_done(memcheck::MemKind::Cpu) => {
                    self.selftest_mem_step = 2;
                    self.start_mem_test(memcheck::MemKind::Ram, ctx);
                }
                2 if self.memcheck_done(memcheck::MemKind::Ram) => {
                    self.selftest_mem_step = 3;
                    self.start_mem_test(memcheck::MemKind::Vram, ctx);
                }
                3 if self.memcheck_done(memcheck::MemKind::Vram) => {
                    self.selftest_mem_step = 4;
                }
                _ => {}
            }
        }
    }

    #[cfg(feature = "selftest")]
    fn memcheck_done(&self, kind: memcheck::MemKind) -> bool {
        self.mem_report.latest(kind).is_some_and(|run| {
            matches!(
                run.state,
                memcheck::MemState::Passed
                    | memcheck::MemState::Failed
                    | memcheck::MemState::Stopped
                    | memcheck::MemState::Error
            )
        })
    }

    fn finish_audio(&mut self, outcome: Result<audio::AudioOutcome, String>) {
        self.audio_busy = false;
        self.manual.audio.last_at = Some(Self::relative_now());
        match outcome {
            Ok(result) => {
                self.manual.audio.last_ok = Some(true);
                self.manual.audio.device = Some(result.device.clone());
                self.manual.audio.last_message = format!(
                    "Сигнал воспроизведён через «{}» (~{:.2} с): 440 Гц, затем слева 660 Гц, справа 880 Гц. Оцените звук на слух.",
                    result.device, result.seconds
                );
                self.set_status(
                    StatusKind::Ok,
                    "Аудиосигнал отправлен на устройство вывода по умолчанию.",
                );
            }
            Err(error) => {
                self.manual.audio.last_ok = Some(false);
                self.manual.audio.last_message = error.clone();
                self.set_status(StatusKind::Error, format!("Аудиотест: {error}"));
            }
        }
    }

    fn start_audio(&mut self) {
        if self.audio_busy {
            return;
        }
        self.audio_busy = true;
        self.manual.audio.attempts = self.manual.audio.attempts.saturating_add(1);
        self.manual.audio.last_ok = None;
        self.manual.audio.last_message = "Воспроизведение тестового сигнала…".into();
        self.manual.audio.last_at = Some(Self::relative_now());
        let (tx, rx) = mpsc::channel();
        self.audio_rx = Some(rx);
        let spawn = std::thread::Builder::new()
            .name("audio-test".into())
            .spawn(move || {
                let _ = tx.send(audio::play_test());
            });
        if let Err(error) = spawn {
            self.audio_rx = None;
            self.audio_busy = false;
            self.manual.audio.last_ok = Some(false);
            self.manual.audio.last_message =
                format!("Не удалось создать поток аудиотеста: {error}");
        }
    }

    fn stop_camera(&mut self) {
        if let Some(mut session) = self.camera.take() {
            session.stop();
        }
    }

    fn toggle_camera(&mut self) {
        if self.camera.is_some() {
            self.stop_camera();
            self.manual.camera.last_message = "Захват камеры остановлен оператором.".into();
            return;
        }
        self.camera_log.clear();
        self.camera_log
            .push("Открываю камеру 0 через nokhwa / Media Foundation…".into());
        self.manual.camera.last_ok = None;
        self.manual.camera.last_message = "Открываю камеру…".into();
        self.manual.camera.frames = 0;
        self.manual.camera.width = None;
        self.manual.camera.height = None;
        self.manual.camera.last_at = Some(Self::relative_now());
        self.manual.camera.snapshot_jpeg = None;
        self.camera_frame = None;
        self.camera = Some(camera::start(0));
    }

    fn refresh_camera_snapshot(&mut self) {
        if self.manual.camera.snapshot_jpeg.is_some() {
            return;
        }
        if let Some(frame) = &self.camera_frame {
            if let Some(jpeg) =
                camera::encode_snapshot_jpeg(&frame.rgb, frame.width, frame.height, 800)
            {
                self.manual.camera.snapshot_jpeg = Some(jpeg);
            }
        }
    }

    fn save_report_dialog(&mut self) {
        self.refresh_camera_snapshot();
        let default = util::default_report_path();
        let file_name = default
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "LaptopCheck_report.html".into());
        let mut dialog = rfd::FileDialog::new()
            .set_title("Сохранить HTML-отчёт LaptopCheck")
            .add_filter("HTML-отчёт", &["html"])
            .set_file_name(file_name);
        if let Some(parent) = default.parent() {
            dialog = dialog.set_directory(parent);
        }
        let Some(path) = dialog.save_file() else {
            return;
        };
        let path = if path.extension().is_none() {
            path.with_extension("html")
        } else {
            path
        };
        let extras = self.extras();
        match report::save(&self.diag, &extras, &path) {
            Ok(()) => {
                self.set_status(
                    StatusKind::Ok,
                    format!("HTML-отчёт сохранён: {}", path.display()),
                );
            }
            Err(error) => self.set_status(StatusKind::Error, error),
        }
    }

    fn lhm_tool() -> Option<PathBuf> {
        util::find_tool(
            &["LibreHardwareMonitor.exe", "OpenHardwareMonitor.exe"],
            &["LibreHardwareMonitor", "OpenHardwareMonitor"],
        )
    }

    /// Start the adjacent LibreHardwareMonitor so its WMI sensor namespace is
    /// available to the stress logger. LHM requires elevation, so from a
    /// non-elevated instance we return a clear instruction instead of
    /// attempting a hidden elevation or fail-closed UAC prompt.
    fn ensure_lhm_running(&mut self) -> Result<bool, String> {
        let Some(tool) = Self::lhm_tool() else {
            return Ok(false);
        };
        if let Some(child) = &mut self.lhm_child {
            match child.try_wait() {
                Ok(None) => return Ok(true),
                Ok(Some(_)) | Err(_) => self.lhm_child = None,
            }
        }
        if !self.elevated {
            return Err(
                "LibreHardwareMonitor требует прав администратора. Нажмите «Запустить от администратора» вверху, затем повторите."
                    .into(),
            );
        }
        // A stale OpenHardwareMonitor/LibreHardwareMonitor from a previous
        // run (especially the WMI-less 0.9.5+) can hold the single-instance
        // slot and leave us with an empty namespace. Start clean with the
        // bundled 0.9.4 WMI build.
        for image in ["LibreHardwareMonitor.exe", "OpenHardwareMonitor.exe"] {
            let _ = util::run_capture_timeout(
                std::path::Path::new("taskkill.exe"),
                &["/F", "/T", "/IM", image],
                Duration::from_secs(6),
            );
        }
        let mut command = Command::new(&tool);
        if let Some(parent) = tool.parent() {
            command.current_dir(parent);
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        match command.spawn() {
            Ok(child) => {
                self.lhm_child = Some(child);
                self.set_status(
                    StatusKind::Info,
                    "LibreHardwareMonitor запущен. Его WMI-датчики обычно появляются через несколько секунд.",
                );
                Ok(true)
            }
            Err(error) => Err(format!(
                "Не удалось запустить «{}»: {error}",
                tool.display()
            )),
        }
    }

    fn start_stress_test(&mut self) {
        if self.stress_run.is_some() {
            return;
        }
        let tool = self.stress_tool_override.clone().or_else(|| {
            util::find_tool(
                &[
                    "FurMark_GUI.exe",
                    "FurMark.exe",
                    "FurMark2.exe",
                    "HeavyLoad.exe",
                    "HeavyLoad_x64.exe",
                ],
                &["FurMark", "FurMark2", "HeavyLoad", "Geeks3D"],
            )
        });
        let Some(tool) = tool else {
            self.stress_report = StressReport {
                state: StressState::Failed,
                planned_secs: self.stress_duration_secs,
                message: Some(
                    "Рядом с LaptopCheck.exe не найден FurMark_GUI.exe / FurMark.exe / HeavyLoad.exe. Положите портативный инструмент в папку утилиты (или в подпапку FurMark / HeavyLoad) либо выберите EXE вручную. Для FurMark 2 выбирайте FurMark_GUI.exe, а не консольный furmark.exe."
                        .into(),
                ),
                ..StressReport::default()
            };
            self.set_status(StatusKind::Error, "FurMark / HeavyLoad не найден.");
            return;
        };
        if !tool.is_file() {
            self.set_status(
                StatusKind::Error,
                format!("Файл не найден: {}", tool.display()),
            );
            return;
        }
        self.stress_notes.clear();
        match self.ensure_lhm_running() {
            Ok(true) => self.stress_notes.push(
                "LibreHardwareMonitor запущен/уже работает — WMI-датчики температур и частот опрашиваются автоматически."
                    .into(),
            ),
            Ok(false) => {}
            Err(error) => self
                .stress_notes
                .push(format!("LibreHardwareMonitor не запущен: {error}")),
        }
        let duration = self.stress_duration_secs;
        let autonomous = stress::autonomous_furmark2_command(&tool, duration).is_some();
        let started = stress::start(&tool, duration);
        self.stress_report = StressReport {
            state: StressState::Running,
            tool_name: tool
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            tool_path: tool.display().to_string(),
            started_at: Local::now().format("%d.%m.%Y %H:%M:%S").to_string(),
            planned_secs: duration,
            ..StressReport::default()
        };
        self.stress_run = Some(started);
        self.set_status(
            StatusKind::Info,
            if autonomous {
                "Стресс-тест запускается автоматически: FurMark сам начнёт нагрузку и закроется по таймеру."
            } else {
                "Стресс-тест запущен. Если инструмент открыл окно, нажмите в нём GO / Start; журнал пишется в фоне."
            },
        );
    }

    fn stop_stress_test(&mut self) {
        if let Some(run) = &self.stress_run {
            run.request_stop();
            self.set_status(
                StatusKind::Info,
                "Останавливаю стресс-тест и внешний процесс…",
            );
        }
    }

    fn refresh_keyboard_summary(&mut self) {
        self.manual.keyboard.pressed_count = self.keyboard_visited.len();
        self.manual.keyboard.total_count = keyboard::unique_vkeys().len();
        self.manual.keyboard.visited_labels = keyboard::visited_labels(&self.keyboard_visited);
    }

    fn reset_keyboard_test(&mut self) {
        self.keyboard_pressed.clear();
        self.keyboard_visited.clear();
        self.manual.keyboard.visited_labels.clear();
        self.manual.keyboard.pressed_count = 0;
        self.manual.keyboard.last_at = None;
    }

    fn enter_screen_test(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|input| input.time);
        self.screen = ScreenTest {
            active: true,
            index: 0,
            visited: [false; 6],
            hint_until: now + 2.2,
        };
        self.manual.screen.colors_seen.clear();
        self.manual.screen.completed = false;
        self.manual.screen.last_at = Some(Self::relative_now());
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(true));
        ctx.request_repaint();
    }

    fn leave_screen_test(&mut self, ctx: &egui::Context, completed: bool) {
        self.screen.active = false;
        self.manual.screen.colors_seen = SCREEN_COLORS
            .iter()
            .enumerate()
            .filter(|(index, _)| self.screen.visited[*index])
            .map(|(_, (name, _))| (*name).to_string())
            .collect();
        self.manual.screen.completed = completed || self.screen.visited.iter().all(|v| *v);
        self.manual.screen.last_at = Some(Self::relative_now());
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
        ctx.request_repaint();
    }
}

impl Drop for DiagApp {
    fn drop(&mut self) {
        self.stop_camera();
        if let Some(mut child) = self.lhm_child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(mut run) = self.stress_run.take() {
            run.shutdown();
        }
    }
}

fn apply_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = PANEL;
    visuals.faint_bg_color = CARD;
    visuals.extreme_bg_color = Color32::from_rgb(8, 13, 18);
    visuals.override_text_color = Some(TEXT);
    visuals.hyperlink_color = ACCENT;
    visuals.selection.bg_fill = ACCENT_DARK;
    visuals.selection.stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(24, 39, 52);
    visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(24, 39, 52);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(8);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(31, 55, 67);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(31, 55, 67);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(8);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT_DARK);
    visuals.widgets.active.bg_fill = ACCENT_DARK;
    visuals.widgets.active.weak_bg_fill = ACCENT_DARK;
    visuals.widgets.active.corner_radius = CornerRadius::same(8);
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.set_visuals(visuals);
    ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.spacing.item_spacing = egui::vec2(9.0, 7.0);
        style.spacing.button_padding = egui::vec2(12.0, 7.0);
        style
            .text_styles
            .insert(egui::TextStyle::Body, FontId::proportional(15.0));
        style
            .text_styles
            .insert(egui::TextStyle::Button, FontId::proportional(14.0));
        style
            .text_styles
            .insert(egui::TextStyle::Small, FontId::proportional(12.0));
        style
            .text_styles
            .insert(egui::TextStyle::Heading, FontId::proportional(25.0));
    });
}

impl eframe::App for DiagApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_background(&ctx);
        if self.screen.active {
            self.screen_test_ui(ui);
            return;
        }

        let findings = report::build_findings(&self.diag, &self.extras());
        self.sidebar_ui(ui, &ctx, findings.len());
        self.top_bar_v2(ui, &ctx);
        self.status_bar_ui(ui);
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(BG)
                    .inner_margin(Margin::symmetric(22, 14)),
            )
            .show(ui, |ui| {
                ScrollArea::vertical()
                    .id_salt(("lc_scroll", self.tab.label()))
                    .auto_shrink([false, false])
                    .show(ui, |ui| match self.tab {
                        Tab::Summary => self.summary_ui_v2(ui, &ctx, &findings),
                        Tab::Performance => self.performance_ui(ui),
                        Tab::Hardware => self.hardware_ui(ui, &ctx),
                        Tab::Storage => self.storage_ui(ui),
                        Tab::Issues => self.issues_ui(ui),
                        Tab::Tests => self.tests_ui(ui, &ctx),
                        Tab::Stress => self.stress_ui(ui, &ctx),
                        Tab::Occt => self.memory_ui(ui, &ctx),
                    });
            });
    }
}

impl DiagApp {
    fn top_bar_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        egui::Panel::top("lc_top")
            .frame(
                Frame::new()
                    .fill(Color32::from_rgb(11, 36, 47))
                    .inner_margin(Margin::symmetric(16, 10)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("LaptopCheck").size(25.0).strong().color(Color32::WHITE));
                    ui.add_space(4.0);
                    ui.label(RichText::new("портативная диагностика компьютера").size(12.5).color(Color32::from_rgb(181, 211, 222)));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let save = egui::Button::new(
                            RichText::new("Сохранить HTML-отчёт").strong().color(Color32::from_rgb(8, 28, 32)),
                        )
                        .fill(ACCENT)
                        .stroke(Stroke::new(1.0, Color32::from_rgb(130, 240, 226)));
                        if ui
                            .add(save)
                            .on_hover_text("Сохранить автономный HTML-файл со всеми данными и результатами тестов")
                            .clicked()
                        {
                            self.save_report_dialog();
                        }
                        if self.scanning {
                            ui.spinner();
                            ui.label(RichText::new("Сканирование…").color(TEXT_DIM));
                        } else if ui.button("Обновить диагностику").clicked() {
                            self.start_scan();
                        }
                        if !self.elevated {
                            if ui
                                .button("Запустить от администратора")
                                .on_hover_text("SMART, температуры и BitLocker могут требовать прав администратора. Откроется запрос UAC.")
                                .clicked()
                            {
                                match util::relaunch_elevated() {
                                    Ok(()) => {
                                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                                    }
                                    Err(error) => {
                                        self.set_status(StatusKind::Error, error);
                                    }
                                }
                            }
                        }
                    });
                });
            });
    }

    fn tab_bar_ui(&mut self, ui: &mut egui::Ui, _ctx: &egui::Context) {
        egui::Panel::top("lc_tabs")
            .frame(
                Frame::new()
                    .fill(PANEL)
                    .inner_margin(Margin::symmetric(14, 5)),
            )
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for tab in Tab::ALL {
                        let selected = self.tab == tab;
                        let text = RichText::new(tab.label())
                            .size(14.5)
                            .strong()
                            .color(if selected { Color32::WHITE } else { TEXT_DIM });
                        let button = egui::Button::new(text)
                            .fill(if selected {
                                ACCENT_DARK
                            } else {
                                Color32::TRANSPARENT
                            })
                            .stroke(if selected {
                                Stroke::new(1.0, ACCENT)
                            } else {
                                Stroke::NONE
                            });
                        if ui.add(button).clicked() && self.tab != tab {
                            self.tab = tab;
                            if tab != Tab::Tests {
                                self.stop_camera();
                            }
                            self.keyboard_pressed.clear();
                        }
                    }
                });
            });
    }

    fn status_bar_ui(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("lc_status")
            .frame(
                Frame::new()
                    .fill(Color32::from_rgb(16, 22, 30))
                    .inner_margin(Margin::symmetric(14, 5)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if let Some(status) = &self.status {
                        let color = match status.kind {
                            StatusKind::Info => INFO,
                            StatusKind::Ok => OK,
                            StatusKind::Error => CRIT,
                        };
                        let prefix = match status.kind {
                            StatusKind::Info => "i  ",
                            StatusKind::Ok => "OK  ",
                            StatusKind::Error => "!  ",
                        };
                        ui.label(
                            RichText::new(format!("{prefix}{}", status.text))
                                .size(12.5)
                                .color(color),
                        );
                    } else {
                        ui.label(
                            RichText::new(
                                "Локальная офлайн-диагностика. Данные не отправляются в сеть.",
                            )
                            .size(12.5)
                            .color(MUTED),
                        );
                    }
                });
            });
    }
}

fn brand_mark(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(36.0, 36.0), Sense::hover());
    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(10),
        ACCENT,
        Stroke::NONE,
        StrokeKind::Inside,
    );
    let center = rect.center();
    let points = [
        egui::pos2(rect.left() + 8.0, center.y + 0.0),
        egui::pos2(rect.left() + 13.0, center.y + 6.0),
        egui::pos2(rect.left() + 19.0, center.y - 7.0),
        egui::pos2(rect.left() + 28.0, center.y + 1.0),
    ];
    for pair in points.windows(2) {
        painter.line_segment(
            [pair[0], pair[1]],
            Stroke::new(2.4, Color32::from_rgb(8, 28, 31)),
        );
    }
}

fn severity_color(severity: Severity) -> Color32 {
    match severity {
        Severity::Ok => OK,
        Severity::Info => INFO,
        Severity::Warn => WARN,
        Severity::Critical => CRIT,
        Severity::Unknown => UNKNOWN,
    }
}

fn badge_ui(ui: &mut egui::Ui, severity: Severity) {
    Frame::new()
        .fill(severity_color(severity))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(
                RichText::new(severity.label_ru())
                    .size(10.5)
                    .strong()
                    .color(Color32::from_rgb(9, 19, 25)),
            );
        });
}

fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add(ui)
        })
        .inner
}

fn notice(ui: &mut egui::Ui, color: Color32, text: &str) {
    Frame::new()
        .fill(CARD_HI)
        .stroke(Stroke::new(1.0, color))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.add(egui::Label::new(RichText::new(text).size(13.5).color(TEXT)).wrap());
        });
}

fn hint(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(12.5).color(MUTED)).wrap());
}

fn shorten(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn kv_grid(ui: &mut egui::Ui, id: &str, rows: &[(&str, String)]) {
    egui::Grid::new(id)
        .num_columns(2)
        .spacing([18.0, 5.0])
        .show(ui, |ui| {
            for (key, value) in rows {
                ui.label(RichText::new(*key).size(12.5).color(MUTED));
                ui.add(egui::Label::new(RichText::new(value).size(13.5).color(TEXT)).wrap());
                ui.end_row();
            }
        });
}

fn finding_ui(ui: &mut egui::Ui, finding: &Finding) {
    let color = severity_color(finding.severity);
    Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, color))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                badge_ui(ui, finding.severity);
                ui.label(
                    RichText::new(&finding.title)
                        .size(14.5)
                        .strong()
                        .color(TEXT),
                );
            });
            if !finding.detail.is_empty() {
                ui.add(
                    egui::Label::new(RichText::new(&finding.detail).size(13.0).color(TEXT_DIM))
                        .wrap(),
                );
            }
        });
}

fn assessment_group_ui(
    ui: &mut egui::Ui,
    title: &str,
    color: Color32,
    items: &[String],
    empty_text: &str,
) {
    ui.label(RichText::new(title).size(14.0).strong().color(color));
    if items.is_empty() {
        if !empty_text.is_empty() {
            hint(ui, empty_text);
        }
    } else {
        for item in items {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("-").color(color));
                ui.add(egui::Label::new(RichText::new(item).size(13.2).color(TEXT_DIM)).wrap());
            });
        }
    }
    ui.add_space(4.0);
}

fn assessment_card_v2(
    ui: &mut egui::Ui,
    title: &str,
    color: Color32,
    items: &[String],
    empty_text: &str,
) {
    Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new(title).size(14.5).strong().color(color));
            ui.add_space(3.0);
            if items.is_empty() {
                hint(ui, empty_text);
            } else {
                for item in items {
                    ui.horizontal_wrapped(|ui| {
                        let (rect, _) =
                            ui.allocate_exact_size(egui::vec2(5.0, 5.0), Sense::hover());
                        ui.painter().circle_filled(rect.center(), 2.0, color);
                        ui.add(
                            egui::Label::new(RichText::new(item).size(13.2).color(TEXT_DIM)).wrap(),
                        );
                    });
                }
            }
        });
}

fn fps_color(rating: performance::FpsRating) -> Color32 {
    match rating {
        performance::FpsRating::Great | performance::FpsRating::Comfortable => OK,
        performance::FpsRating::Playable => WARN,
        performance::FpsRating::Low => CRIT,
    }
}

fn advice_color(advice: performance::Advice) -> Color32 {
    match advice {
        performance::Advice::Excellent | performance::Advice::Good => OK,
        performance::Advice::Limited => WARN,
        performance::Advice::Poor => CRIT,
        performance::Advice::Unknown => UNKNOWN,
    }
}

fn choice_button(ui: &mut egui::Ui, text: &str, selected: bool) -> bool {
    ui.add(
        egui::Button::new(RichText::new(text).size(12.5).strong().color(if selected {
            Color32::WHITE
        } else {
            TEXT_DIM
        }))
        .fill(if selected { ACCENT_DARK } else { CARD_HI })
        .stroke(Stroke::new(1.0, if selected { ACCENT } else { BORDER })),
    )
    .clicked()
}

fn forecast_task_card(ui: &mut egui::Ui, task: &performance::TaskAssessment) {
    let color = advice_color(task.advice);
    Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(13))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(task.title).size(14.2).strong().color(TEXT));
                Frame::new()
                    .fill(CARD_HI)
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(6, 2))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(task.advice.label_ru())
                                .size(10.8)
                                .strong()
                                .color(color),
                        );
                    });
            });
            ui.add_space(2.0);
            ui.add(egui::Label::new(RichText::new(&task.detail).size(12.8).color(TEXT_DIM)).wrap());
        });
}

fn stat_tile(ui: &mut egui::Ui, title: &str, value: &str, small: &str, color: Color32, width: f32) {
    Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.set_min_width(width);
                ui.set_max_width(width);
                ui.set_min_height(62.0);
                ui.label(
                    RichText::new(title.to_uppercase())
                        .size(10.5)
                        .strong()
                        .color(MUTED),
                );
                ui.add(
                    egui::Label::new(RichText::new(value).size(16.0).strong().color(color))
                        .truncate(),
                );
                ui.add(egui::Label::new(RichText::new(small).size(12.0).color(TEXT_DIM)).wrap());
            });
        });
}

impl DiagApp {
    fn summary_tiles_ui(&self, ui: &mut egui::Ui) {
        let hw = &self.diag.hardware;
        let cpu_value = hw
            .cpus
            .first()
            .map(|c| shorten(&c.name, 34))
            .unwrap_or_else(|| "не определён".into());
        let cpu_small = hw.cpus.first().map_or_else(
            || "WMI не вернул процессор".into(),
            |c| {
                format!(
                    "{} ядер / {} потоков · до {} МГц",
                    c.cores.map_or_else(|| "?".into(), |v| v.to_string()),
                    c.logical.map_or_else(|| "?".into(), |v| v.to_string()),
                    c.max_clock_mhz
                        .map_or_else(|| "?".into(), |v| v.to_string())
                )
            },
        );
        let ram_value = hw
            .total_ram_bytes
            .map(format_bytes)
            .unwrap_or_else(|| "не определена".into());
        let ram_small = if hw.memory.is_empty() {
            "модули не описаны WMI".into()
        } else {
            let types: Vec<String> = hw.memory.iter().map(|m| m.memory_type.clone()).collect();
            format!(
                "{} модул(ь/я/ей): {}",
                hw.memory.len(),
                shorten(&types.join(", "), 36)
            )
        };
        let gpu_value = if hw.video.is_empty() {
            "не определено".into()
        } else {
            shorten(
                &hw.video
                    .iter()
                    .map(|g| g.name.as_str())
                    .collect::<Vec<_>>()
                    .join(" + "),
                38,
            )
        };
        let gpu_small = hw
            .video
            .iter()
            .find_map(|g| match (g.current_width, g.current_height) {
                (Some(w), Some(h)) => Some(format!(
                    "{w}×{h} @ {}",
                    g.refresh_hz
                        .map_or_else(|| "?".into(), |hz| format!("{hz:.0} Гц"))
                )),
                _ => None,
            })
            .unwrap_or_else(|| "режим экрана не сообщён".into());
        let (battery_label, battery_value, battery_small, battery_color) =
            if self.device_kind == DeviceKind::Desktop {
                (
                    "Питание".into(),
                    "от сети".into(),
                    "батарея не проверяется для стационарного ПК".into(),
                    ACCENT,
                )
            } else {
                let (value, small, color) = match self.diag.battery.batteries.first() {
                    Some(b) => match (b.health_pct, b.wear_pct) {
                        (Some(health), Some(wear)) => (
                            format!("{health:.0}% ёмкости"),
                            format!(
                                "износ {wear:.0}% · циклов: {}",
                                b.cycle_count
                                    .map_or_else(|| "н/д".into(), |v| v.to_string())
                            ),
                            if wear >= 40.0 {
                                CRIT
                            } else if wear >= 25.0 {
                                WARN
                            } else {
                                OK
                            },
                        ),
                        _ => (
                            "износ не рассчитан".into(),
                            "прошивка не отдала Design/Full Capacity".into(),
                            UNKNOWN,
                        ),
                    },
                    None => (
                        "не обнаружена".into(),
                        "ACPI-батарея не найдена".into(),
                        UNKNOWN,
                    ),
                };
                ("Батарея".into(), value, small, color)
            };
        let storage = &self.diag.storage;
        let smart_value = if storage.smartctl_path.is_none() {
            "нет smartctl.exe".to_string()
        } else if storage.devices.is_empty() {
            "нет данных SMART".to_string()
        } else {
            let passed = storage
                .devices
                .iter()
                .filter(|d| d.health_passed == Some(true))
                .count();
            let failed = storage
                .devices
                .iter()
                .filter(|d| d.health_passed == Some(false))
                .count();
            format!(
                "{} устр. · PASSED {passed} · FAILED {failed}",
                storage.devices.len()
            )
        };
        let smart_color = if storage
            .devices
            .iter()
            .any(|d| d.health_passed == Some(false))
        {
            CRIT
        } else if storage.smartctl_path.is_none() || storage.devices.is_empty() {
            WARN
        } else {
            OK
        };
        let ev = &self.diag.events;
        let events_value = if self.diag.scanned_at.is_none() {
            "ожидание сканирования".to_string()
        } else if ev.kernel_power_41
            + ev.storage_reset
            + ev.video_driver
            + ev.hardware
            + ev.bugcheck
            + ev.disk
            + ev.unexpected_shutdown
            > 0
        {
            format!("{} значимых · {} прочих", ev.relevant, ev.other)
        } else {
            "значимых событий нет".to_string()
        };
        let events_color = if ev.video_driver + ev.hardware + ev.bugcheck + ev.disk > 0 {
            CRIT
        } else if ev.kernel_power_41 + ev.storage_reset + ev.unexpected_shutdown > 0 {
            WARN
        } else if ev.errors.is_empty() && self.diag.scanned_at.is_some() {
            OK
        } else {
            UNKNOWN
        };
        let tiles: [(String, String, String, Color32); 6] = [
            ("Процессор".into(), cpu_value, cpu_small, ACCENT),
            ("Оперативная память".into(), ram_value, ram_small, ACCENT),
            ("Видео".into(), gpu_value, gpu_small, ACCENT),
            (battery_label, battery_value, battery_small, battery_color),
            (
                "Накопители / SMART".into(),
                smart_value,
                format!(
                    "smartctl: {}",
                    storage.smartctl_path.as_deref().unwrap_or("не найден")
                ),
                smart_color,
            ),
            (
                "Журналы за 30 дней".into(),
                events_value,
                format!(
                    "KP41: {} · сбросы 129: {} · видео: {} · WHEA: {}",
                    ev.kernel_power_41, ev.storage_reset, ev.video_driver, ev.hardware
                ),
                events_color,
            ),
        ];
        let tile_width = ((ui.available_width() - 2.0 * 9.0) / 3.0 - 26.0).clamp(210.0, 360.0);
        egui::Grid::new("summary_tiles")
            .num_columns(3)
            .spacing([9.0, 9.0])
            .show(ui, |ui| {
                for (index, (title, value, small, color)) in tiles.iter().enumerate() {
                    stat_tile(ui, title, value, small, *color, tile_width);
                    if index % 3 == 2 {
                        ui.end_row();
                    }
                }
            });
    }

    fn summary_ui_v2(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, findings: &[Finding]) {
        let (severity, headline, detail) = report::overall(findings);
        let assessment = report::final_assessment(findings);
        let count_ok = findings
            .iter()
            .filter(|f| f.severity == Severity::Ok)
            .count();
        let count_issues = findings
            .iter()
            .filter(|f| matches!(f.severity, Severity::Warn | Severity::Critical))
            .count();
        let count_unknown = findings
            .iter()
            .filter(|f| f.severity == Severity::Unknown)
            .count();
        let critical_count = findings
            .iter()
            .filter(|f| f.severity == Severity::Critical)
            .count();
        let issues_small = if critical_count > 0 {
            format!("из них критичных: {critical_count}")
        } else {
            "замечаний и предупреждений".to_string()
        };

        Frame::new()
            .fill(CARD_HI)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(CornerRadius::same(16))
            .inner_margin(Margin::same(20))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    badge_ui(ui, severity);
                    ui.label(RichText::new(headline).size(25.0).strong().color(TEXT));
                });
                ui.add_space(4.0);
                ui.add(egui::Label::new(RichText::new(detail).size(14.0).color(TEXT_DIM)).wrap());
                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Перейти к тестам")
                                    .strong()
                                    .color(Color32::from_rgb(6, 27, 25)),
                            )
                            .fill(ACCENT),
                        )
                        .clicked()
                    {
                        self.tab = Tab::Tests;
                    }
                    if ui.button("К стресс-тесту").clicked() {
                        self.tab = Tab::Stress;
                    }
                    if ui.button("Проверить CPU и память").clicked() {
                        self.tab = Tab::Occt;
                    }
                });
            });
        if self.scanning {
            ui.add_space(8.0);
            notice(ui, INFO, &format!("Сканирование: {}", self.scan_progress));
        }
        ui.add_space(10.0);

        let width = ((ui.available_width() - 2.0 * 9.0) / 3.0 - 20.0).clamp(140.0, 340.0);
        ui.push_id("summary_counts", |ui| {
            ui.horizontal_wrapped(|ui| {
                stat_tile(
                    ui,
                    "Подтверждено",
                    &count_ok.to_string(),
                    "пунктов «норма»",
                    OK,
                    width,
                );
                stat_tile(
                    ui,
                    "Требуют внимания",
                    &count_issues.to_string(),
                    &issues_small,
                    if critical_count > 0 { CRIT } else { WARN },
                    width,
                );
                stat_tile(
                    ui,
                    "Не проверено",
                    &count_unknown.to_string(),
                    "нужны тесты или датчики",
                    UNKNOWN,
                    width,
                );
            });
        });
        ui.add_space(10.0);

        if self.diag.scanned_at.is_some() {
            self.forecast_summary_ui(ui);
            ui.add_space(10.0);
        }

        Frame::new()
            .fill(CARD)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(CornerRadius::same(13))
            .inner_margin(Margin::same(16))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(
                    RichText::new("Что делать дальше")
                        .size(15.0)
                        .strong()
                        .color(ACCENT),
                );
                ui.add_space(3.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(&assessment.recommendation)
                            .size(14.5)
                            .color(TEXT),
                    )
                    .wrap(),
                );
            });
        ui.add_space(10.0);

        ui.label(
            RichText::new("Итоговая оценка")
                .size(21.0)
                .strong()
                .color(TEXT),
        );
        hint(
            ui,
            "Что подтверждено, что требует проверки и чего программа пока не знает. «Не проверено» — это не «норма».",
        );
        ui.add_space(6.0);
        ui.columns(2, |columns| {
            assessment_card_v2(
                &mut columns[0],
                "Что хорошо",
                OK,
                &assessment.strengths,
                "Подтверждённых хороших пунктов пока нет — выполните доступные проверки.",
            );
            assessment_card_v2(
                &mut columns[1],
                "Недочёты и риски",
                CRIT,
                &assessment.issues,
                "Критичных замечаний и предупреждений не найдено.",
            );
        });
        ui.add_space(6.0);
        ui.columns(2, |columns| {
            assessment_card_v2(
                &mut columns[0],
                "Не проверено / нет данных",
                UNKNOWN,
                &assessment.unchecked,
                "Все запланированные проверки дали данные.",
            );
            if assessment.notes.is_empty() {
                assessment_card_v2(
                    &mut columns[1],
                    "Примечания",
                    INFO,
                    &[],
                    "Дополнительных примечаний нет.",
                );
            } else {
                assessment_card_v2(&mut columns[1], "Примечания", INFO, &assessment.notes, "");
            }
        });
        ui.add_space(16.0);

        ui.label(
            RichText::new("Ключевое оборудование")
                .size(21.0)
                .strong()
                .color(TEXT),
        );
        ui.add_space(6.0);
        self.summary_tiles_ui(ui);
        ui.add_space(12.0);

        egui::CollapsingHeader::new(
            RichText::new(format!("Все выводы проверки · {}", findings.len()))
                .size(16.0)
                .strong()
                .color(TEXT),
        )
        .default_open(false)
        .show(ui, |ui| {
            for finding in findings {
                finding_ui(ui, finding);
                ui.add_space(5.0);
            }
        });
        let (guide_title, guide_steps) = self.device_plan();
        egui::CollapsingHeader::new(RichText::new(guide_title).size(16.0).strong().color(TEXT))
            .default_open(false)
            .show(ui, |ui| {
                for (time, text) in guide_steps {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(time).strong().color(ACCENT));
                        ui.add(
                            egui::Label::new(RichText::new(text).size(13.2).color(TEXT_DIM)).wrap(),
                        );
                    });
                }
            });
        ui.add_space(6.0);
        if !self.elevated {
            notice(
                ui,
                WARN,
                "Программа запущена без прав администратора. S.M.A.R.T. части дисков, температуры и BitLocker могут быть недоступны. Кнопка «Запустить от администратора» находится вверху.",
            );
        } else {
            hint(
                ui,
                "Права администратора получены — доступ к SMART, датчикам и BitLocker должен быть полнее.",
            );
        }
        let _ = ctx;
    }

    fn summary_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, findings: &[Finding]) {
        let (severity, headline, detail) = report::overall(findings);
        let color = severity_color(severity);
        Frame::new()
            .fill(CARD_HI)
            .stroke(Stroke::new(1.5, color))
            .corner_radius(CornerRadius::same(11))
            .inner_margin(Margin::same(15))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    badge_ui(ui, severity);
                    ui.label(RichText::new(headline).size(20.0).strong().color(TEXT));
                });
                ui.add(egui::Label::new(RichText::new(detail).size(14.0).color(TEXT_DIM)).wrap());
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Пересканировать").clicked() {
                        self.start_scan();
                    }
                    if ui.button("Перейти к тестам").clicked() {
                        self.tab = Tab::Tests;
                    }
                    if ui.button("Перейти к стресс-тесту").clicked() {
                        self.tab = Tab::Stress;
                    }
                    if ui.button("Сохранить HTML-отчёт").clicked() {
                        self.save_report_dialog();
                    }
                });
            });
        ui.add_space(8.0);
        if self.scanning {
            notice(ui, INFO, &format!("Сканирование: {}", self.scan_progress));
            ui.add_space(8.0);
        }
        self.summary_tiles_ui(ui);
        ui.add_space(9.0);
        ui.label(
            RichText::new("Выводы и что проверить")
                .size(18.0)
                .strong()
                .color(TEXT),
        );
        hint(ui, "Список обновляется автоматически после сканирования и после каждого интерактивного теста. «Нет данных» — не «норма».");
        ui.add_space(5.0);
        for finding in findings {
            finding_ui(ui, finding);
            ui.add_space(5.0);
        }
        ui.add_space(7.0);
        let assessment = report::final_assessment(findings);
        let assessment_color = severity_color(assessment.severity);
        Frame::new()
            .fill(CARD_HI)
            .stroke(Stroke::new(1.5, assessment_color))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(
                    RichText::new("ИТОГОВАЯ ОЦЕНКА")
                        .size(11.0)
                        .strong()
                        .color(assessment_color),
                );
                ui.label(
                    RichText::new(&assessment.headline)
                        .size(19.0)
                        .strong()
                        .color(TEXT),
                );
                ui.add(
                    egui::Label::new(
                        RichText::new(&assessment.summary)
                            .size(13.0)
                            .color(TEXT_DIM),
                    )
                    .wrap(),
                );
                ui.add_space(6.0);
                assessment_group_ui(
                    ui,
                    "Что хорошо",
                    OK,
                    &assessment.strengths,
                    "Подтверждённых хороших пунктов пока нет — выполните доступные проверки.",
                );
                assessment_group_ui(
                    ui,
                    "Недочёты и риски",
                    CRIT,
                    &assessment.issues,
                    "Критичных замечаний и предупреждений не найдено.",
                );
                assessment_group_ui(
                    ui,
                    "Не проверено / нет данных",
                    UNKNOWN,
                    &assessment.unchecked,
                    "Все запланированные проверки дали данные.",
                );
                if !assessment.notes.is_empty() {
                    assessment_group_ui(ui, "Примечания", INFO, &assessment.notes, "");
                }
                Frame::new()
                    .fill(CARD)
                    .stroke(Stroke::new(1.0, assessment_color))
                    .corner_radius(CornerRadius::same(7))
                    .inner_margin(Margin::same(9))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.label(RichText::new("Что делать дальше").strong().color(TEXT));
                        ui.add(
                            egui::Label::new(
                                RichText::new(&assessment.recommendation)
                                    .size(13.5)
                                    .color(TEXT_DIM),
                            )
                            .wrap(),
                        );
                    });
            });
        ui.add_space(8.0);
        card(ui, |ui| {
            let (_, plan_steps) = self.device_plan();
            ui.label(
                RichText::new(format!(
                    "План проверки б/у {}",
                    self.device_kind.object_ru()
                ))
                .size(16.0)
                .strong()
                .color(TEXT),
            );
            for (time, text) in plan_steps {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(time).strong().color(ACCENT));
                    ui.add(egui::Label::new(RichText::new(text).size(13.5).color(TEXT_DIM)).wrap());
                });
            }
        });
        ui.add_space(7.0);
        if !self.elevated {
            notice(ui, WARN, "Программа запущена без прав администратора. S.M.A.R.T. части дисков, температуры и BitLocker могут быть недоступны. Кнопка «Запустить от администратора» находится вверху.");
        } else {
            hint(ui, "Права администратора получены — доступ к SMART, датчикам и BitLocker должен быть полнее.");
        }
        let _ = ctx;
    }

    fn screen_test_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let now = ctx.input(|input| input.time);
        let (name, color) = SCREEN_COLORS[self.screen.index];
        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(color))
            .show(ui, |ui| {
                ui.allocate_space(ui.available_size());
            });

        let advance =
            ctx.input(|input| input.key_pressed(egui::Key::Space) || input.pointer.any_click());
        let escape = ctx.input(|input| input.key_pressed(egui::Key::Escape));
        if escape {
            self.leave_screen_test(&ctx, false);
            return;
        }
        if advance {
            self.screen.visited[self.screen.index] = true;
            if self.screen.index + 1 >= SCREEN_COLORS.len() {
                self.leave_screen_test(&ctx, true);
                return;
            }
            self.screen.index += 1;
            self.screen.hint_until = now + 1.5;
            ctx.request_repaint();
        }

        if now < self.screen.hint_until {
            let screen_rect = ctx.content_rect();
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::unique("screen_test_hint"),
            ));
            let light = color.r() as u32 + color.g() as u32 + color.b() as u32 > 380;
            let fg = if light {
                Color32::from_rgb(12, 18, 22)
            } else {
                Color32::WHITE
            };
            painter.text(
                screen_rect.left_top() + egui::vec2(24.0, 20.0),
                Align2::LEFT_TOP,
                format!("Экран · {} · {}/6", name, self.screen.index + 1),
                FontId::proportional(23.0),
                fg,
            );
            let pill = egui::Rect::from_center_size(
                egui::pos2(screen_rect.center().x, screen_rect.bottom() - 44.0),
                egui::vec2(690.0_f32.min(screen_rect.width() - 32.0), 42.0),
            );
            painter.rect(
                pill,
                CornerRadius::same(10),
                Color32::from_rgba_unmultiplied(8, 14, 19, 225),
                Stroke::NONE,
                StrokeKind::Inside,
            );
            painter.text(
                pill.center(),
                Align2::CENTER_CENTER,
                "ЛКМ или Пробел — следующий цвет   ·   Esc — выход   ·   подсказка исчезнет",
                FontId::proportional(16.0),
                Color32::WHITE,
            );
        }
        ctx.request_repaint_after(Duration::from_millis(60));
    }

    fn tests_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.label(
            RichText::new("Интерактивные проверки")
                .size(22.0)
                .strong()
                .color(TEXT),
        );
        hint(ui, "Выполняйте тесты на самом устройстве: программа фиксирует события, но качество изображения, звука и клавиш оцениваете вы.");
        ui.add_space(5.0);
        ui.horizontal_wrapped(|ui| {
            for test in TestTab::ALL {
                let selected = self.test_tab == test;
                let text = RichText::new(test.label()).strong().color(if selected {
                    Color32::WHITE
                } else {
                    TEXT_DIM
                });
                let button = egui::Button::new(text)
                    .fill(if selected { ACCENT_DARK } else { CARD })
                    .stroke(Stroke::new(1.0, if selected { ACCENT } else { BORDER }));
                if ui.add(button).clicked() && self.test_tab != test {
                    if self.test_tab == TestTab::AudioCamera && test != TestTab::AudioCamera {
                        self.stop_camera();
                    }
                    self.keyboard_pressed.clear();
                    self.test_tab = test;
                }
            }
        });
        ui.add_space(7.0);
        ui.separator();
        ui.add_space(5.0);
        match self.test_tab {
            TestTab::Screen => self.screen_subtab_ui(ui, ctx),
            TestTab::Keyboard => self.keyboard_subtab_ui(ui, ctx),
            TestTab::Usb => self.usb_subtab_ui(ui),
            TestTab::AudioCamera => self.audio_camera_subtab_ui(ui, ctx),
        }
    }

    fn screen_subtab_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        card(ui, |ui| {
            ui.label(
                RichText::new("Тест матрицы: 6 сплошных полноэкранных полей")
                    .size(17.0)
                    .strong()
                    .color(TEXT),
            );
            hint(ui, "На весь экран по очереди выводятся красный, зелёный, синий, белый, чёрный и серый (128) цвета. Внимательно ищите битые/залипшие пиксели, вертикальные полосы, неравномерность подсветки и пятна. Первые ~1,5 секунды каждого поля видны подсказка и название цвета, затем остаётся чистое поле.");
            ui.add_space(5.0);
            ui.horizontal_wrapped(|ui| {
                for (index, (name, color)) in SCREEN_COLORS.iter().enumerate() {
                    let seen = self.manual.screen.colors_seen.iter().any(|c| c == name);
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(58.0, 26.0), Sense::hover());
                    ui.painter().rect(
                        rect,
                        CornerRadius::same(4),
                        *color,
                        Stroke::new(if seen { 2.5 } else { 1.0 }, if seen { OK } else { BORDER }),
                        StrokeKind::Inside,
                    );
                    let fg = if color.r() as u32 + color.g() as u32 + color.b() as u32 > 380 {
                        Color32::BLACK
                    } else {
                        Color32::WHITE
                    };
                    ui.painter().text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        format!("{}", index + 1),
                        FontId::proportional(12.0),
                        fg,
                    );
                }
            });
            ui.add_space(5.0);
            let summary = if self.manual.screen.completed {
                "Все 6 цветов просмотрены. Если дефектов не увидели — тест экрана пройден."
            } else if self.manual.screen.colors_seen.is_empty() {
                "Тест ещё не запускался."
            } else {
                "Тест не доведён до конца. Запустите снова, чтобы пройти все 6 цветов."
            };
            ui.label(
                RichText::new(summary).color(if self.manual.screen.completed {
                    OK
                } else {
                    TEXT_DIM
                }),
            );
            ui.add_space(4.0);
            let button = egui::Button::new(
                RichText::new("Запустить полноэкранный тест")
                    .strong()
                    .color(Color32::from_rgb(8, 25, 30)),
            )
            .fill(ACCENT)
            .stroke(Stroke::NONE);
            if ui.add_sized([320.0, 38.0], button).clicked() {
                self.enter_screen_test(ctx);
            }
        });
        ui.add_space(7.0);
        notice(ui, INFO, "Управление в полноэкранном режиме: ЛКМ или Пробел — следующий цвет (после серого тест завершается), Esc — выйти досрочно. Полноэкранный режим возвращается автоматически. Проверьте также углы, область у веб-камеры и нижнюю кромку — там чаще всего появляются засветы.");
    }

    fn keyboard_subtab_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let focused = ctx.input(|input| input.focused);
        if focused {
            let before = self.keyboard_visited.len();
            let changed = keyboard::poll(&mut self.keyboard_pressed, &mut self.keyboard_visited);
            if self.keyboard_visited.len() > before {
                self.manual.keyboard.last_at = Some(Self::relative_now());
            }
            if changed {
                self.refresh_keyboard_summary();
            }
        } else {
            self.keyboard_pressed.clear();
        }
        ctx.request_repaint_after(Duration::from_millis(20));

        let total = self.manual.keyboard.total_count.max(1);
        let done = self.keyboard_visited.len().min(total);
        card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new("Проверка клавиатуры")
                        .size(17.0)
                        .strong()
                        .color(TEXT),
                );
                ui.label(
                    RichText::new(format!("{done} / {total} уникальных клавиш"))
                        .strong()
                        .color(if done >= total { OK } else { ACCENT }),
                );
                if ui.button("Сбросить отметки").clicked() {
                    self.reset_keyboard_test();
                }
            });
            ui.add(
                egui::ProgressBar::new(done as f32 / total as f32)
                    .desired_width(ui.available_width())
                    .fill(if done >= total { OK } else { ACCENT })
                    .text(format!("{:.0}%", done as f32 / total as f32 * 100.0)),
            );
            hint(ui, "Нажимайте каждую клавишу по очереди. Удерживаемая клавиша светится ярко-зелёным, уже проверенные остаются тёмно-зелёными. Сначала кликните по окну, чтобы оно получило фокус; если фокус потерян, подсветка гаснет. Fn и аппаратные переключатели ОС не видит — они не учитываются. При выключенном NumLock цифровой блок посылает навигационные VK и подсвечивает соответствующие навигационные клавиши. Проверьте также Shift/Ctrl/Alt слева и справа, Win, CapsLock, NumLock, PrintScreen и цифровой блок.");
        });
        ui.add_space(7.0);
        let unit = (ui.available_width() / keyboard::TOTAL_WIDTH_UNITS).clamp(26.0, 46.0);
        let size = egui::vec2(
            keyboard::TOTAL_WIDTH_UNITS * unit + 4.0,
            keyboard::TOTAL_HEIGHT_UNITS * unit + 4.0,
        );
        // A horizontal scroll area keeps the layout usable if the window is unusually narrow.
        ScrollArea::horizontal().show(ui, |ui| {
            let (response, painter) = ui.allocate_painter(size, Sense::hover());
            let origin = response.rect.min + egui::vec2(2.0, 2.0);
            for cap in keyboard::LAYOUT {
                let pressed = cap
                    .vkeys
                    .iter()
                    .any(|vk| self.keyboard_pressed.contains(vk));
                let visited = cap
                    .vkeys
                    .iter()
                    .any(|vk| self.keyboard_visited.contains(vk));
                let undetectable = cap.vkeys.is_empty();
                let gap = (unit * 0.085).max(2.0);
                let min = origin + egui::vec2(cap.x * unit + gap * 0.5, cap.y * unit + gap * 0.5);
                let max = origin
                    + egui::vec2(
                        (cap.x + cap.w) * unit - gap * 0.5,
                        (cap.y + cap.h) * unit - gap * 0.5,
                    );
                let rect = egui::Rect::from_min_max(min, max);
                let (fill, stroke_color, text_color) = if undetectable {
                    (Color32::from_rgb(20, 25, 33), BORDER, MUTED)
                } else if pressed {
                    (
                        OK,
                        Color32::from_rgb(208, 255, 229),
                        Color32::from_rgb(5, 27, 17),
                    )
                } else if visited {
                    (
                        Color32::from_rgb(25, 82, 59),
                        Color32::from_rgb(62, 173, 116),
                        Color32::from_rgb(211, 242, 224),
                    )
                } else {
                    (CARD_HI, BORDER, TEXT)
                };
                painter.rect(
                    rect,
                    CornerRadius::same(5),
                    fill,
                    Stroke::new(if pressed { 2.0 } else { 1.0 }, stroke_color),
                    StrokeKind::Inside,
                );
                let center = rect.center();
                let label_len = cap.label.chars().count().max(1) as f32;
                let label_size =
                    ((rect.width() - 8.0) / (label_len * 0.6)).clamp(7.0, (unit * 0.32).min(15.5));
                if cap.sub.is_empty() {
                    painter.text(
                        center,
                        Align2::CENTER_CENTER,
                        cap.label,
                        FontId::proportional(label_size),
                        text_color,
                    );
                } else {
                    painter.text(
                        center - egui::vec2(0.0, label_size * 0.30),
                        Align2::CENTER_CENTER,
                        cap.label,
                        FontId::proportional(label_size),
                        text_color,
                    );
                    let sub_len = cap.sub.chars().count().max(1) as f32;
                    let sub_size = ((rect.width() - 8.0) / (sub_len * 0.6))
                        .clamp(5.8, (label_size * 0.72).min(11.0));
                    painter.text(
                        center + egui::vec2(0.0, label_size * 0.55),
                        Align2::CENTER_CENTER,
                        cap.sub,
                        FontId::proportional(sub_size),
                        text_color,
                    );
                }
            }
        });
        if !focused {
            notice(ui, WARN, "Окно не в фокусе — опрос клавиш приостановлен. Кликните по окну LaptopCheck, чтобы продолжить.");
        }
    }

    fn usb_subtab_ui(&mut self, ui: &mut egui::Ui) {
        notice(ui, INFO, "Подключите и отключите USB-устройство (флешку, мышь, телефон) в каждом порту по очереди. WMI-опрос идёт в фоне примерно каждые 1,4 секунды. Журнал ниже обновляется в реальном времени; события показывают PnP-устройства, включая составные узлы.");
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(format!("Видно сейчас: {}", self.usb_devices.len()))
                    .size(17.0)
                    .strong()
                    .color(ACCENT),
            );
            ui.label(
                RichText::new(format!("Изменений за сеанс: {}", self.usb_events.len()))
                    .size(15.0)
                    .color(TEXT_DIM),
            );
            hint(ui, &format!("монитор запущен в {}", self.usb_started_at));
        });
        if let Some(error) = &self.usb_error {
            notice(ui, CRIT, error);
            ui.add_space(5.0);
        }
        ui.add_space(5.0);
        if self.usb_events.is_empty() {
            card(ui, |ui| {
                ui.label(RichText::new("Изменений пока нет").strong().color(TEXT));
                hint(ui, "Если вы уже подключали устройство, а событие не появилось: проверьте, что оно действительно USB (не только зарядка), подождите 2–3 секунды, попробуйте другой порт. Опрос WMI может не увидеть очень короткое подключение.");
            });
        } else {
            ScrollArea::vertical().max_height(285.0).show(ui, |ui| {
                for event in &self.usb_events {
                    let (color, prefix) = match event.change {
                        UsbChange::Connected => (OK, "+ ПОДКЛЮЧЕНО"),
                        UsbChange::Disconnected => (WARN, "− ОТКЛЮЧЕНО"),
                    };
                    Frame::new()
                        .fill(CARD)
                        .stroke(Stroke::new(1.0, color))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new(&event.time_text).size(12.0).color(MUTED));
                                ui.label(RichText::new(prefix).size(12.0).strong().color(color));
                                ui.label(
                                    RichText::new(&event.device.name)
                                        .size(14.0)
                                        .strong()
                                        .color(TEXT),
                                );
                            });
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&event.device.id).size(11.5).color(TEXT_DIM),
                                )
                                .wrap(),
                            );
                        });
                    ui.add_space(4.0);
                }
            });
        }
        ui.add_space(5.0);
        egui::CollapsingHeader::new(format!(
            "Текущие USB PnP-устройства ({})",
            self.usb_devices.len()
        ))
        .default_open(false)
        .show(ui, |ui| {
            if self.usb_devices.is_empty() {
                hint(
                    ui,
                    "Список пуст: WMI пока не вернул USB-устройств или монитор ещё запускается.",
                );
            }
            for device in &self.usb_devices {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(&device.name).size(13.0).color(TEXT));
                    ui.label(
                        RichText::new(format!("[{}]", device.status))
                            .size(11.5)
                            .color(MUTED),
                    );
                });
                ui.add(egui::Label::new(RichText::new(&device.id).size(11.0).color(MUTED)).wrap());
            }
        });
        hint(ui, "Мониторинг использует WMI-опрос Win32_PnPEntity, а не WM_DEVICECHANGE. Это позволяет показывать имена и ID, но редкие/мгновенные события между опросами могут быть пропущены. После проверки всех портов журнал попадёт в HTML-отчёт.");
    }

    fn audio_camera_subtab_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        card(ui, |ui| {
            ui.label(
                RichText::new("Звук: тестовый стереосигнал")
                    .size(17.0)
                    .strong()
                    .color(TEXT),
            );
            hint(ui, "Будет воспроизведён короткий сигнал (~1,75 с): 440 Гц на оба канала, затем слева 660 Гц, справа 880 Гц. Слушайте динамики или колонки, затем при возможности подключите наушники и повторите. Убавьте громкость заранее.");
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                let button = egui::Button::new(
                    RichText::new(if self.audio_busy {
                        "Воспроизведение…"
                    } else {
                        "Воспроизвести тестовый сигнал"
                    })
                    .strong()
                    .color(Color32::from_rgb(8, 25, 30)),
                )
                .fill(ACCENT)
                .stroke(Stroke::NONE);
                if ui.add_enabled(!self.audio_busy, button).clicked() {
                    self.start_audio();
                }
                if self.audio_busy {
                    ui.spinner();
                }
                let (color, text) = match self.manual.audio.last_ok {
                    Some(true) => (OK, "сигнал передан"),
                    Some(false) => (CRIT, "ошибка"),
                    None => (UNKNOWN, "не проверялось"),
                };
                ui.label(RichText::new(text).strong().color(color));
            });
            if !self.manual.audio.last_message.is_empty() {
                ui.add(
                    egui::Label::new(
                        RichText::new(&self.manual.audio.last_message)
                            .size(13.0)
                            .color(TEXT_DIM),
                    )
                    .wrap(),
                );
            }
            if let Some(device) = &self.manual.audio.device {
                hint(
                    ui,
                    &format!(
                        "Устройство вывода по умолчанию: {device}. Попыток: {}.",
                        self.manual.audio.attempts
                    ),
                );
            }
            hint(ui, "cPal/WASAPI подтверждает только факт запуска потока и отсутствие ошибок. Щелчки, хрип, тишину или неработающий канал определяет ваш слух.");
        });
        ui.add_space(7.0);
        card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new("Камера: предпросмотр и захват кадра")
                        .size(17.0)
                        .strong()
                        .color(TEXT),
                );
                let button_text = if self.camera.is_some() {
                    "Остановить камеру"
                } else {
                    "Включить камеру"
                };
                let button = egui::Button::new(button_text)
                    .fill(if self.camera.is_some() {
                        CARD_HI
                    } else {
                        ACCENT_DARK
                    })
                    .stroke(Stroke::new(
                        1.0,
                        if self.camera.is_some() { WARN } else { ACCENT },
                    ));
                if ui.add(button).clicked() {
                    self.toggle_camera();
                }
                let (color, text) = match self.manual.camera.last_ok {
                    Some(true) => (
                        OK,
                        format!(
                            "кадр {}×{}",
                            self.manual.camera.width.unwrap_or(0),
                            self.manual.camera.height.unwrap_or(0)
                        ),
                    ),
                    Some(false) => (CRIT, "ошибка захвата".into()),
                    None => (UNKNOWN, "не проверялось".into()),
                };
                ui.label(RichText::new(text).strong().color(color));
            });
            if self.device_kind == DeviceKind::Desktop {
                hint(ui, "Для стационарного ПК камера необязательна: проверяйте её только при наличии веб-камеры.");
            }
            hint(ui, "Захват идёт через nokhwa / Windows Media Foundation (камера №0). При первом запуске Windows может запросить разрешение на камеру. Закройте другие приложения, использующие камеру, откройте физическую шторку. Оцените резкость, цвет, засветы и пятна; последний кадр попадёт в HTML-отчёт.");
            if !self.manual.camera.last_message.is_empty() {
                ui.add(
                    egui::Label::new(
                        RichText::new(&self.manual.camera.last_message)
                            .size(13.0)
                            .color(TEXT_DIM),
                    )
                    .wrap(),
                );
            }
            if let Some(texture) = &self.camera_texture {
                let base = texture.resolution_vec2();
                let max_width = (ui.available_width() - 8.0).max(200.0).min(760.0);
                let scale = (max_width / base.x.max(1.0)).min(1.0);
                let shown = base * scale;
                ui.add_space(5.0);
                ui.add(egui::Image::from_texture(egui::load::SizedTexture::new(
                    texture.id(),
                    shown,
                )));
                hint(
                    ui,
                    &format!(
                        "Предпросмотр: {}×{} · кадров получено: {} · последний кадр: {}",
                        self.manual.camera.width.unwrap_or(0),
                        self.manual.camera.height.unwrap_or(0),
                        self.manual.camera.frames,
                        self.manual.camera.last_at.as_deref().unwrap_or("—")
                    ),
                );
            } else if self.camera.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("Ожидаю первый кадр от камеры…").color(TEXT_DIM));
                });
            }
            if !self.camera_log.is_empty() {
                ui.add_space(3.0);
                for line in self.camera_log.iter().rev().take(4) {
                    hint(ui, &format!("• {line}"));
                }
            }
        });
        // Keep the preview fresh while frames arrive; poll_background also requests repaint for camera.
        if self.camera.is_some() {
            ctx.request_repaint_after(Duration::from_millis(33));
        }
    }

    fn hardware_ui(&mut self, ui: &mut egui::Ui, _ctx: &egui::Context) {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("Железо: инвентаризация")
                    .size(22.0)
                    .strong()
                    .color(TEXT),
            );
            if ui.button("Пересканировать").clicked() {
                self.start_scan();
            }
        });
        hint(ui, "Данные WMI (root\\cimv2), sysinfo и разбор EDID из реестра. Поля, которые прошивка не раскрыла, помечены «не сообщено»; это не ноль и не отсутствие устройства.");
        if self.scanning {
            ui.add_space(5.0);
            notice(
                ui,
                INFO,
                &format!("Идёт сканирование: {}", self.scan_progress),
            );
        }
        if self.diag.scanned_at.is_none() {
            ui.add_space(6.0);
            hint(
                ui,
                "Дождитесь завершения автосканирования или нажмите «Пересканировать».",
            );
            return;
        }
        let hw = &self.diag.hardware;
        ui.add_space(6.0);
        for error in &hw.errors {
            notice(ui, WARN, error);
            ui.add_space(4.0);
        }
        ui.add_space(4.0);
        card(ui, |ui| {
            ui.label(
                RichText::new(format!("{}, плата и прошивка", self.device_kind.short_ru()))
                    .size(17.0)
                    .strong()
                    .color(TEXT),
            );
            let board = format!(
                "{} {}",
                hw.baseboard.vendor.as_deref().unwrap_or(""),
                hw.baseboard.product.as_deref().unwrap_or("")
            );
            let bios = format!(
                "{} {}",
                hw.bios.vendor.as_deref().unwrap_or(""),
                hw.bios.version.as_deref().unwrap_or("")
            );
            kv_grid(
                ui,
                "hw_base_grid",
                &[
                    ("Изготовитель", sv(&hw.computer.manufacturer)),
                    ("Модель", sv(&hw.computer.model)),
                    ("Семейство", sv(&hw.computer.family)),
                    ("Сетевое имя", sv(&hw.computer.name)),
                    ("Материнская плата", board.trim().to_string()),
                    ("Версия платы", sv(&hw.baseboard.version)),
                    (
                        "Серийный номер платы",
                        sv(&util::clean_serial(&hw.baseboard.serial)),
                    ),
                    ("BIOS", bios.trim().to_string()),
                    (
                        "Серийный номер BIOS",
                        sv(&util::clean_serial(&hw.bios.serial)),
                    ),
                ],
            );
        });

        ui.add_space(7.0);
        ui.label(RichText::new("Процессор").size(17.0).strong().color(TEXT));
        if hw.cpus.is_empty() {
            hint(ui, "WMI не вернул Win32_Processor.");
        }
        for (index, cpu) in hw.cpus.iter().enumerate() {
            card(ui, |ui| {
                ui.label(RichText::new(&cpu.name).size(15.5).strong().color(ACCENT));
                kv_grid(
                    ui,
                    &format!("cpu_grid_{index}"),
                    &[
                        ("Изготовитель", sv(&cpu.manufacturer)),
                        ("Сокет", sv(&cpu.socket)),
                        (
                            "Ядра / логические потоки",
                            format!("{} / {}", opt_or(cpu.cores, "?"), opt_or(cpu.logical, "?")),
                        ),
                        (
                            "Макс. частота (WMI)",
                            cpu.max_clock_mhz
                                .map_or_else(|| "не сообщено".into(), |v| format!("{v} МГц")),
                        ),
                        (
                            "Текущая частота (WMI)",
                            cpu.current_clock_mhz
                                .map_or_else(|| "не сообщено".into(), |v| format!("{v} МГц")),
                        ),
                        (
                            "Кэш L2 / L3",
                            format!(
                                "{} / {}",
                                cpu.l2_cache_kb
                                    .map_or_else(|| "н/д".into(), |v| format!("{v} КБ")),
                                cpu.l3_cache_kb
                                    .map_or_else(|| "н/д".into(), |v| format!("{v} КБ"))
                            ),
                        ),
                    ],
                );
            });
            ui.add_space(5.0);
        }

        ui.add_space(3.0);
        ui.label(
            RichText::new(format!(
                "Оперативная память — {} · модулей: {}",
                hw.total_ram_bytes
                    .map(format_bytes)
                    .unwrap_or_else(|| "объём не определён".into()),
                hw.memory.len()
            ))
            .size(17.0)
            .strong()
            .color(TEXT),
        );
        hint(ui, "Win32_PhysicalMemory: объём, частота номинальная/фактическая, тип SMBIOS и производитель. Если слоты распаяны или скрыты прошивкой, часть полей будет пустой.");
        if hw.memory.is_empty() {
            hint(ui, "WMI не вернул ни одного модуля памяти.");
        }
        for (index, module) in hw.memory.iter().enumerate() {
            card(ui, |ui| {
                let title = format!(
                    "{} · {} · {}",
                    module.locator.as_deref().unwrap_or("слот ?"),
                    module
                        .capacity_bytes
                        .map(format_bytes)
                        .unwrap_or_else(|| "объём ?".into()),
                    module.memory_type
                );
                ui.label(RichText::new(title).size(15.0).strong().color(TEXT));
                let top_speed = match (module.speed_mts, module.configured_speed_mts) {
                    (Some(nominal), Some(actual)) if nominal == actual => format!("{actual} МТ/с"),
                    (Some(nominal), Some(actual)) => {
                        format!("{nominal} МТ/с номинал / {actual} МТ/с фактически")
                    }
                    (Some(nominal), None) => format!("{nominal} МТ/с (номинал)"),
                    (None, Some(actual)) => format!("{actual} МТ/с (фактически)"),
                    _ => "не сообщено".into(),
                };
                kv_grid(
                    ui,
                    &format!("ram_grid_{index}"),
                    &[
                        ("Форм-фактор", module.form_factor.clone()),
                        ("Скорость", top_speed),
                        ("Банк / канал", sv(&module.bank)),
                        ("Производитель", sv(&module.manufacturer)),
                        ("Part Number", sv(&module.part_number)),
                        ("Серийный номер", sv(&util::clean_serial(&module.serial))),
                        (
                            "Напряжение (ConfiguredVoltage)",
                            module.voltage_mv.map_or_else(
                                || "не сообщено".into(),
                                |mv| format!("{:.2} В", mv as f64 / 1000.0),
                            ),
                        ),
                    ],
                );
            });
            ui.add_space(5.0);
        }

        ui.add_space(3.0);
        ui.label(
            RichText::new("Видеоадаптеры и экран")
                .size(17.0)
                .strong()
                .color(TEXT),
        );
        if hw.video.is_empty() {
            hint(ui, "WMI не вернул Win32_VideoController.");
        }
        for (index, gpu) in hw.video.iter().enumerate() {
            card(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(&gpu.name).size(15.5).strong().color(ACCENT));
                    let kind_color = match gpu.kind {
                        GpuKind::Discrete => Color32::from_rgb(203, 157, 255),
                        GpuKind::Integrated => Color32::from_rgb(130, 211, 255),
                        GpuKind::Unknown => UNKNOWN,
                    };
                    ui.label(
                        RichText::new(gpu.kind.label_ru())
                            .size(12.0)
                            .color(kind_color),
                    );
                });
                let mode = match (gpu.current_width, gpu.current_height) {
                    (Some(w), Some(h)) => format!(
                        "{w}×{h} @ {}",
                        gpu.refresh_hz
                            .map_or_else(|| "? Гц".into(), |hz| format!("{hz:.0} Гц"))
                    ),
                    _ => "не сообщено".into(),
                };
                kv_grid(
                    ui,
                    &format!("gpu_grid_{index}"),
                    &[
                        ("Текущий режим", mode),
                        ("Производитель адаптера", sv(&gpu.vendor)),
                        (
                            "Видеопамять (WMI AdapterRAM)",
                            gpu.vram_bytes
                                .map(format_bytes)
                                .unwrap_or_else(|| "не сообщено".into()),
                        ),
                        ("Драйвер", sv(&gpu.driver_version)),
                        (
                            "Статус / код ошибки",
                            format!(
                                "{} / {}",
                                gpu.status.as_deref().unwrap_or("не сообщено"),
                                gpu.config_error
                                    .map_or_else(|| "0".into(), |v| v.to_string())
                            ),
                        ),
                        (
                            "PNPDeviceID",
                            gpu.pnp_id.as_deref().unwrap_or("—").to_string(),
                        ),
                    ],
                );
            });
            ui.add_space(5.0);
        }
        hint(ui, "Тип «встроенная/дискретная» — эвристика по названию/PNP ID. AdapterRAM в WMI часто ограничен 4 ГиБ и не заменяет точный объём VRAM из драйвера.");

        ui.add_space(7.0);
        ui.label(
            RichText::new("Матрица (EDID из реестра)")
                .size(17.0)
                .strong()
                .color(TEXT),
        );
        if hw.monitors.is_empty() {
            hint(ui, "EDID-записи не найдены: возможен виртуальный дисплей/RDP или панель без EDID в реестре.");
        }
        for (index, monitor) in hw.monitors.iter().enumerate() {
            card(ui, |ui| {
                let model = format!(
                    "{} {} · {}",
                    monitor.manufacturer,
                    monitor.model,
                    monitor
                        .product_code
                        .map_or_else(|| "код ?".into(), |v| format!("0x{v:04X}"))
                );
                ui.label(RichText::new(model).size(15.5).strong().color(ACCENT));
                let native = match (monitor.width, monitor.height) {
                    (Some(w), Some(h)) => format!(
                        "{w}×{h} @ {}",
                        monitor
                            .refresh_hz
                            .map_or_else(|| "? Гц".into(), |hz| format!("{hz:.1} Гц"))
                    ),
                    _ => "тайминг не разобран".into(),
                };
                let date = match (monitor.year, monitor.week) {
                    (Some(y), Some(w)) => format!("{y}, неделя {w}"),
                    (Some(y), None) => y.to_string(),
                    _ => "не сообщено".into(),
                };
                kv_grid(
                    ui,
                    &format!("monitor_grid_{index}"),
                    &[
                        ("Родное разрешение / частота", native),
                        ("Серийный номер", sv(&monitor.serial)),
                        ("Дата выпуска EDID", date),
                        (
                            "Диагональ (из EDID)",
                            monitor
                                .size_inches
                                .map_or_else(|| "не сообщено".into(), |v| format!("{v:.1}″")),
                        ),
                        (
                            "Интерфейс",
                            monitor
                                .interface
                                .clone()
                                .unwrap_or_else(|| "не сообщено".into()),
                        ),
                        ("Источник", monitor.source.clone()),
                    ],
                );
            });
            ui.add_space(5.0);
        }
        hint(ui, "Текущее разрешение/герцовка — из Win32_VideoController (блок GPU). Модель панели и родной режим — из EDID; в реестре могут оставаться записи ранее подключавшихся внешних мониторов.");

        ui.add_space(7.0);
        card(ui, |ui| {
            ui.label(
                RichText::new("Операционная система и USB-контроллеры")
                    .size(17.0)
                    .strong()
                    .color(TEXT),
            );
            kv_grid(
                ui,
                "os_grid",
                &[
                    ("ОС", sv(&hw.os.caption)),
                    (
                        "Версия / сборка",
                        format!(
                            "{} / {}",
                            hw.os.version.as_deref().unwrap_or("?"),
                            hw.os.build.as_deref().unwrap_or("?")
                        ),
                    ),
                    ("Архитектура", sv(&hw.os.architecture)),
                    ("С последней загрузки", format_uptime(hw.os.uptime_secs)),
                    (
                        "Логических CPU (sysinfo)",
                        hw.os
                            .logical_cpus
                            .map_or_else(|| "неизвестно".into(), |v| v.to_string()),
                    ),
                ],
            );
            if !hw.usb_controllers.is_empty() {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!("USB-контроллеры ({})", hw.usb_controllers.len()))
                        .size(13.5)
                        .strong()
                        .color(TEXT_DIM),
                );
                for controller in &hw.usb_controllers {
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("• {controller}"))
                                .size(12.5)
                                .color(TEXT_DIM),
                        )
                        .wrap(),
                    );
                }
            }
        });
    }

    fn storage_ui(&mut self, ui: &mut egui::Ui) {
        ui.label(
            RichText::new(if self.device_kind == DeviceKind::Desktop {
                "Диски, S.M.A.R.T. и питание"
            } else {
                "Диски, S.M.A.R.T. и батарея"
            })
            .size(22.0)
            .strong()
            .color(TEXT),
        );
        hint(
            ui,
            if self.device_kind == DeviceKind::Desktop {
                "S.M.A.R.T. читается только внешним smartctl.exe (JSON --json). Без него видны лишь модели дисков из WMI. Для стационарного ПК батарея не проверяется."
            } else {
                "S.M.A.R.T. читается только внешним smartctl.exe (JSON --json). Без него видны лишь модели дисков из WMI. Батарея: Design Capacity / Full Charge Capacity, циклы, статус питания."
            },
        );
        if self.diag.scanned_at.is_none() {
            ui.add_space(6.0);
            hint(
                ui,
                "Дождитесь завершения автосканирования (WMI, smartctl, батарея).",
            );
            return;
        }
        let diag = &self.diag;
        let st = &diag.storage;
        ui.add_space(6.0);
        if st.smartctl_path.is_none() {
            notice(ui, WARN, "smartctl.exe не найден рядом с LaptopCheck.exe (или в PATH). Скопируйте smartctl.exe из smartmontools в папку с утилитой или в подпапку smartmontools\\bin и нажмите «Обновить диагностику». Без него HEALTH, температура, часы работы и TBW недоступны.");
            ui.add_space(5.0);
        }
        for error in &st.errors {
            notice(ui, WARN, error);
            ui.add_space(4.0);
        }
        for note in &st.notes {
            notice(ui, INFO, note);
            ui.add_space(4.0);
        }
        card(ui, |ui| {
            ui.label(
                RichText::new("Физические диски (Win32_DiskDrive)")
                    .size(17.0)
                    .strong()
                    .color(TEXT),
            );
            if st.physical_disks.is_empty() {
                hint(ui, "WMI не вернул физических дисков.");
            }
            for (index, disk) in st.physical_disks.iter().enumerate() {
                if index > 0 {
                    ui.separator();
                }
                ui.label(
                    RichText::new(format!(
                        "{} {}",
                        disk.index.map_or_else(|| "?".into(), |v| v.to_string()),
                        disk.model.as_deref().unwrap_or("Модель не сообщена")
                    ))
                    .size(14.5)
                    .strong()
                    .color(ACCENT),
                );
                kv_grid(
                    ui,
                    &format!("disk_grid_{index}"),
                    &[
                        (
                            "Объём",
                            disk.size_bytes
                                .map(format_bytes)
                                .unwrap_or_else(|| "не сообщено".into()),
                        ),
                        ("Интерфейс", sv(&disk.interface)),
                        ("Тип носителя", sv(&disk.media_type)),
                        ("Статус", sv(&disk.status)),
                        ("Серийный номер", sv(&util::clean_serial(&disk.serial))),
                        (
                            "PNPDeviceID",
                            disk.pnp_id.as_deref().unwrap_or("—").to_string(),
                        ),
                    ],
                );
            }
        });
        ui.add_space(7.0);
        card(ui, |ui| {
            ui.label(RichText::new("smartctl").size(17.0).strong().color(TEXT));
            kv_grid(
                ui,
                "smartctl_info",
                &[
                    (
                        "Путь",
                        st.smartctl_path
                            .as_deref()
                            .unwrap_or("не найден")
                            .to_string(),
                    ),
                    (
                        "Версия",
                        st.smartctl_version
                            .as_deref()
                            .unwrap_or("не определена")
                            .to_string(),
                    ),
                    ("Устройств с телеметрией", st.devices.len().to_string()),
                ],
            );
            hint(ui, "Запуск: smartctl --scan-open --json, затем smartctl --json -a -d <type> <device>. Ненулевой код выхода smartctl — битовая маска предупреждений; JSON всё равно разбирается. Запрос ограничен таймаутом 35–40 с на устройство.");
        });
        ui.add_space(7.0);
        if st.devices.is_empty() && st.smartctl_path.is_some() {
            notice(ui, WARN, "smartctl найден, но данные S.M.A.R.T. не получены. Запустите программу от администратора. Для NVMe/RAID на некоторых ноутбуках нужен режим AHCI или параметр -d csmi; смотрите сообщения выше.");
            ui.add_space(5.0);
        }
        for (index, dev) in st.devices.iter().enumerate() {
            card(ui, |ui| {
                let model = dev
                    .model
                    .clone()
                    .or_else(|| dev.info_name.clone())
                    .unwrap_or_else(|| dev.device.clone());
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(&model).size(16.0).strong().color(ACCENT));
                    let (severity, label) = match dev.health_passed {
                        Some(true) => (Severity::Ok, "SMART PASSED"),
                        Some(false) => (Severity::Critical, "SMART FAILED"),
                        None => (Severity::Unknown, "SMART НЕ СООБЩЁН"),
                    };
                    badge_ui(ui, severity);
                    ui.label(
                        RichText::new(label)
                            .size(12.0)
                            .color(severity_color(severity)),
                    );
                });
                let mut rows: Vec<(&str, String)> = vec![
                    (
                        "Устройство",
                        format!(
                            "{} ({}, {})",
                            dev.device,
                            dev.device_type.as_deref().unwrap_or("?"),
                            dev.protocol.as_deref().unwrap_or("?")
                        ),
                    ),
                    ("Семейство", sv(&dev.family)),
                    ("Серийный номер", sv(&util::clean_serial(&dev.serial))),
                    ("Прошивка", sv(&dev.firmware)),
                    (
                        "Ёмкость",
                        dev.capacity_bytes
                            .map(format_bytes)
                            .unwrap_or_else(|| "не сообщено".into()),
                    ),
                    (
                        "Носитель",
                        match dev.rotation_rate {
                            Some(0) => "SSD (0 об/мин)".into(),
                            Some(v) => format!("{v} об/мин (HDD)"),
                            None => "не сообщено".into(),
                        },
                    ),
                    (
                        "Температура",
                        dev.temperature_c
                            .map_or_else(|| "не сообщено".into(), |v| format!("{v:.0} °C")),
                    ),
                    (
                        "Часы работы",
                        dev.power_on_hours
                            .map_or_else(|| "не сообщено".into(), |v| format!("{v} ч")),
                    ),
                    (
                        "Записано (TBW)",
                        dev.tbw_bytes.map_or_else(
                            || "не сообщено".into(),
                            |bytes| {
                                format!(
                                    "{:.2} ТБ{}",
                                    bytes as f64 / 1e12,
                                    if dev.tbw_is_estimate {
                                        " — оценка по LBA (зависит от прошивки)"
                                    } else {
                                        ""
                                    }
                                )
                            },
                        ),
                    ),
                    (
                        "NVMe Percentage Used",
                        dev.percentage_used.map_or_else(
                            || "не применимо / не сообщено".into(),
                            |v| format!("{v}%"),
                        ),
                    ),
                    (
                        "NVMe Available Spare / порог",
                        match (dev.available_spare, dev.spare_threshold) {
                            (Some(spare), Some(threshold)) => format!("{spare}% / {threshold}%"),
                            (Some(spare), None) => format!("{spare}% / порог не сообщён"),
                            _ => "не применимо / не сообщено".into(),
                        },
                    ),
                    (
                        "Media errors / unsafe shutdowns",
                        format!(
                            "{} / {}",
                            dev.media_errors
                                .map_or_else(|| "н/д".into(), |v| v.to_string()),
                            dev.unsafe_shutdowns
                                .map_or_else(|| "н/д".into(), |v| v.to_string())
                        ),
                    ),
                    (
                        "Power cycles / переназначено секторов",
                        format!(
                            "{} / {}",
                            dev.power_cycles
                                .map_or_else(|| "н/д".into(), |v| v.to_string()),
                            dev.reallocated_sectors
                                .map_or_else(|| "н/д".into(), |v| v.to_string())
                        ),
                    ),
                ];
                if let Some(warning) = dev.critical_warning {
                    rows.push(("NVMe critical warning", format!("0x{warning:X}")));
                }
                kv_grid(ui, &format!("smart_grid_{index}"), &rows);
                for message in &dev.messages {
                    hint(ui, &format!("• {message}"));
                }
            });
            ui.add_space(5.0);
        }
        hint(ui, "TBW для NVMe = data_units_written × 512 000 байт. Для SATA — оценка по Total_LBAs_Written × 512 байт: единицы у разных прошивок отличаются, поэтому значение может быть неточным. Percentage Used — оценка ресурса самой прошивкой NVMe, а не гарантированный остаток.");

        if self.device_kind == DeviceKind::Desktop {
            ui.add_space(9.0);
            ui.label(
                RichText::new("Питание стационарного ПК")
                    .size(18.0)
                    .strong()
                    .color(TEXT),
            );
            ui.add_space(4.0);
            hint(ui, "Для стационарного ПК батарея не проверяется. Если это ноутбук без определяемой батареи, переключите тип устройства в боковой панели.");
            return;
        }

        ui.add_space(9.0);
        ui.label(
            RichText::new("Батарея и питание")
                .size(18.0)
                .strong()
                .color(TEXT),
        );
        ui.add_space(4.0);
        for error in &diag.battery.errors {
            notice(ui, WARN, error);
            ui.add_space(4.0);
        }
        for note in &diag.battery.notes {
            notice(ui, INFO, note);
            ui.add_space(4.0);
        }
        let ac = match diag.battery.ac_online {
            Some(true) => "сеть подключена",
            Some(false) => "питание от батареи",
            None => "не определено",
        };
        hint(
            ui,
            &format!(
                "Питание: {} · заряд по версии Windows: {}.",
                ac,
                diag.battery
                    .system_percent
                    .map_or_else(|| "не сообщено".into(), |v| format!("{v}%"))
            ),
        );
        ui.add_space(4.0);
        if diag.battery.batteries.is_empty() {
            card(ui, |ui| {
                ui.label(RichText::new("Батарея не обнаружена").strong().color(TEXT));
                hint(ui, "ACPI-классы WMI не вернули ни одной батареи. На настольном ПК/виртуальной машине это нормально; на ноутбуке проверьте драйвер Microsoft ACPI-Compliant Control Method Battery в Диспетчере устройств.");
            });
        }
        for (index, b) in diag.battery.batteries.iter().enumerate() {
            let (severity, label) = match b.wear_pct {
                Some(w) if w >= 40.0 => (Severity::Critical, "СИЛЬНЫЙ ИЗНОС"),
                Some(w) if w >= 25.0 => (Severity::Warn, "УМЕРЕННЫЙ ИЗНОС"),
                Some(_) => (Severity::Ok, "ИЗНОС В НОРМЕ"),
                None => (Severity::Unknown, "ИЗНОС НЕ РАССЧИТАН"),
            };
            card(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(&b.name).size(16.0).strong().color(ACCENT));
                    badge_ui(ui, severity);
                    ui.label(
                        RichText::new(label)
                            .size(12.0)
                            .color(severity_color(severity)),
                    );
                });
                if let Some(health) = b.health_pct {
                    ui.add_space(3.0);
                    ui.add(
                        egui::ProgressBar::new((health / 100.0) as f32)
                            .desired_width(ui.available_width().min(560.0))
                            .fill(severity_color(severity))
                            .text(format!(
                                "Остаточная ёмкость {:.1}% · износ {:.1}%",
                                health,
                                b.wear_pct.unwrap_or(0.0)
                            )),
                    );
                }
                kv_grid(
                    ui,
                    &format!("battery_grid_{index}"),
                    &[
                        ("Изготовитель", sv(&b.manufacturer)),
                        ("Серийный номер", sv(&util::clean_serial(&b.serial))),
                        ("Химия", sv(&b.chemistry)),
                        (
                            "Design Capacity",
                            b.design_mwh
                                .map(format_wh)
                                .unwrap_or_else(|| "не сообщено".into()),
                        ),
                        (
                            "Full Charge Capacity",
                            b.full_mwh
                                .map(format_wh)
                                .unwrap_or_else(|| "не сообщено".into()),
                        ),
                        (
                            "Циклов перезарядки",
                            b.cycle_count
                                .map_or_else(|| "не сообщено".into(), |v| v.to_string()),
                        ),
                        (
                            "Текущий заряд",
                            b.charge_pct
                                .map_or_else(|| "не сообщено".into(), |v| format!("{v:.0}%")),
                        ),
                        (
                            "Заряжается / разряжается / сеть",
                            format!(
                                "{} / {} / {}",
                                yn(b.charging),
                                yn(b.discharging),
                                yn(b.power_online)
                            ),
                        ),
                        (
                            "Остаток / напряжение",
                            format!(
                                "{} / {}",
                                b.remaining_mwh
                                    .map(format_wh)
                                    .unwrap_or_else(|| "н/д".into()),
                                b.voltage_mv.map_or_else(
                                    || "н/д".into(),
                                    |mv| format!("{:.2} В", mv as f64 / 1000.0)
                                )
                            ),
                        ),
                    ],
                );
                hint(ui, "Износ = 100% × (1 − Full Charge Capacity / Design Capacity), ограничен 0–100%. Значения берутся из ACPI/WMI; если прошивка не отдаёт ёмкости, процент честно не рассчитывается.");
            });
            ui.add_space(5.0);
        }
    }

    fn issues_ui(&mut self, ui: &mut egui::Ui) {
        ui.label(
            RichText::new("Скрытые ошибки: журналы Windows и BitLocker")
                .size(22.0)
                .strong()
                .color(TEXT),
        );
        hint(ui, "Windows Event Log API (EvtQuery): System и Application, уровни «Критическая» и «Ошибка» за 30 суток; в System также значимые предупреждения — сбросы накопителей Event 129 (stornvme/storahci), ошибки диска/NTFS и WHEA. Event 129 — сбой дискового стека/SSD, а не RAM; информационный Hyper-V Event 129 исключён. Время событий — локальное.");
        if self.diag.scanned_at.is_none() {
            ui.add_space(6.0);
            hint(ui, "Дождитесь завершения автосканирования.");
            return;
        }
        let diag = &self.diag;
        let ev = &diag.events;
        ui.add_space(5.0);
        let period = match (ev.since, ev.until) {
            (Some(since), Some(until)) => format!(
                "{} — {}",
                since.with_timezone(&chrono::Local).format("%d.%m.%Y %H:%M"),
                until.with_timezone(&chrono::Local).format("%d.%m.%Y %H:%M")
            ),
            _ => "период неизвестен".into(),
        };
        hint(
            ui,
            &format!(
                "Период: {period} · Error/Critical: {} · значимых Warning (System): {} · каналы: {}.",
                ev.scanned,
                ev.scanned_warnings,
                ev.channels.join(", ")
            ),
        );
        ui.add_space(5.0);
        let chips: [(&str, usize, Color32); 8] = [
            (
                "Kernel-Power 41",
                ev.kernel_power_41,
                if ev.kernel_power_41 > 0 { WARN } else { MUTED },
            ),
            (
                "Сбросы накопителя (129)",
                ev.storage_reset,
                if ev.storage_reset > 0 { WARN } else { MUTED },
            ),
            (
                "Сбои видеодрайвера",
                ev.video_driver,
                if ev.video_driver > 0 { CRIT } else { MUTED },
            ),
            (
                "WHEA (аппаратные)",
                ev.hardware,
                if ev.hardware > 0 { CRIT } else { MUTED },
            ),
            (
                "BugCheck / BSOD",
                ev.bugcheck,
                if ev.bugcheck > 0 { CRIT } else { MUTED },
            ),
            (
                "Диск / NTFS",
                ev.disk,
                if ev.disk > 0 { CRIT } else { MUTED },
            ),
            (
                "Неожиданное выключение 6008",
                ev.unexpected_shutdown,
                if ev.unexpected_shutdown > 0 {
                    WARN
                } else {
                    MUTED
                },
            ),
            (
                "Прочие Error/Critical",
                ev.other,
                if ev.other > 0 { INFO } else { MUTED },
            ),
        ];
        for row in chips.chunks(4) {
            ui.horizontal(|ui| {
                for (label, count, color) in row {
                    event_chip(ui, label, *count, *color);
                }
            });
            ui.add_space(4.0);
        }
        ui.add_space(5.0);
        for error in &ev.errors {
            notice(ui, WARN, error);
            ui.add_space(4.0);
        }
        let other_shown = ev
            .events
            .iter()
            .filter(|event| event.category == EventCategory::Other)
            .count();
        if ev.truncated {
            notice(ui, INFO, &format!("Журнал большой: счётчики охватывают все разобранные записи Error/Critical и значимые Warning (до 5000 на канал). В таблице — события профиля и до 30 самых свежих прочих (сейчас прочих в списке: {other_shown}). Полный список смотрите в оснастке «Просмотр событий»."));
            ui.add_space(4.0);
        }
        if ev.events.is_empty() {
            if ev.errors.is_empty() {
                notice(ui, OK, "Событий Error/Critical и значимых предупреждений профиля за 30 дней в System и Application не найдено. Это хороший признак, но не полная проверка: прочие предупреждения и сведения не входят в срез, журнал мог быть очищен.");
            }
        } else {
            card(ui, |ui| {
                ui.label(
                    RichText::new(format!("Найденные события ({})", ev.events.len()))
                        .size(17.0)
                        .strong()
                        .color(TEXT),
                );
                hint(ui, "Сначала идут события профиля (Kernel-Power 41, сбросы накопителей 129, TDR/видеодрайвер, WHEA, BugCheck, диск/NTFS), затем до 30 самых свежих прочих ошибок; внутри группы — от новых к старым. Event 129 — сброс дискового стека/SSD, не RAM. Event 41 с BugcheckCode=0 — обычно пропадание питания/зависание, а не обязательно BSOD.");
                ScrollArea::vertical().max_height(450.0).show(ui, |ui| {
                    for (index, event) in ev.events.iter().enumerate() {
                        let color = match event.category {
                            EventCategory::KernelPower
                            | EventCategory::StorageReset
                            | EventCategory::UnexpectedShutdown => WARN,
                            EventCategory::VideoDriver
                            | EventCategory::Hardware
                            | EventCategory::BugCheck
                            | EventCategory::Disk => CRIT,
                            EventCategory::Other => INFO,
                        };
                        Frame::new()
                            .fill(CARD_HI)
                            .stroke(Stroke::new(1.0, color))
                            .corner_radius(CornerRadius::same(7))
                            .inner_margin(Margin::same(9))
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        RichText::new(if event.local_time.is_empty() {
                                            "время ?"
                                        } else {
                                            &event.local_time
                                        })
                                        .size(12.0)
                                        .color(MUTED),
                                    );
                                    ui.label(
                                        RichText::new(event.category.label_ru())
                                            .size(12.5)
                                            .strong()
                                            .color(color),
                                    );
                                    ui.label(
                                        RichText::new(format!(
                                            "{} · Event ID {} · {}",
                                            event.provider, event.id, event.channel
                                        ))
                                        .size(12.0)
                                        .color(TEXT_DIM),
                                    );
                                });
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&event.summary).size(13.5).color(TEXT),
                                    )
                                    .wrap(),
                                );
                                if !event.details.is_empty() {
                                    ui.push_id(("event_details", index), |ui| {
                                        egui::CollapsingHeader::new(
                                            RichText::new("Параметры события")
                                                .size(12.0)
                                                .color(ACCENT),
                                        )
                                        .default_open(false)
                                        .show(ui, |ui| {
                                            for (key, value) in &event.details {
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(format!("{key}: {value}"))
                                                            .size(12.0)
                                                            .color(TEXT_DIM),
                                                    )
                                                    .wrap(),
                                                );
                                            }
                                        });
                                    });
                                }
                            });
                        ui.add_space(4.0);
                    }
                });
            });
        }

        ui.add_space(8.0);
        ui.label(RichText::new("BitLocker").size(18.0).strong().color(TEXT));
        ui.add_space(4.0);
        for error in &diag.bitlocker.errors {
            notice(ui, WARN, error);
            ui.add_space(4.0);
        }
        for note in &diag.bitlocker.notes {
            notice(ui, INFO, note);
            ui.add_space(4.0);
        }
        if diag.bitlocker.volumes.is_empty() && diag.bitlocker.errors.is_empty() {
            notice(ui, INFO, "Провайдер BitLocker не вернул томов. Это не значит, что шифрование выключено: на Windows Home или без прав администратора статус может быть недоступен. Проверьте вручную: manage-bde -status.");
        }
        for (index, volume) in diag.bitlocker.volumes.iter().enumerate() {
            let enabled = volume.protection_status.contains("Включена");
            let problem = volume.conversion_status.contains("приостановлено")
                || volume.conversion_status.contains("Идёт");
            let color = if problem {
                WARN
            } else if enabled {
                INFO
            } else {
                MUTED
            };
            card(ui, |ui| {
                let name = volume
                    .drive_letter
                    .as_deref()
                    .or(volume.mount_point.as_deref())
                    .unwrap_or("том");
                ui.label(
                    RichText::new(format!("{name} · {}", volume.protection_status))
                        .size(15.5)
                        .strong()
                        .color(color),
                );
                kv_grid(
                    ui,
                    &format!("bitlocker_grid_{index}"),
                    &[
                        ("Тип тома", volume.volume_type.clone()),
                        ("Статус преобразования", volume.conversion_status.clone()),
                        ("Метод шифрования", volume.encryption_method.clone()),
                        (
                            "Процент шифрования",
                            volume
                                .encryption_percent
                                .map_or_else(|| "н/д".into(), |v| format!("{v:.0}%")),
                        ),
                        ("Блокировка", volume.lock_status.clone()),
                        (
                            "Точка монтирования",
                            volume.mount_point.clone().unwrap_or_else(|| "—".into()),
                        ),
                    ],
                );
            });
            ui.add_space(4.0);
        }
        hint(ui, "При включённом BitLocker перед покупкой попросите продавца показать статус и сохранить ключ восстановления: иначе после сброса/замены комплектующих данные могут стать недоступны. Статус читается из WMI MicrosoftVolumeEncryption.");
    }

    fn sidebar_ui(&mut self, ui: &mut egui::Ui, _ctx: &egui::Context, findings_count: usize) {
        egui::Panel::left("lc_sidebar")
            .exact_size(224.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                Frame::new()
                    .fill(SIDEBAR)
                    .inner_margin(Margin::symmetric(14, 16)),
            )
            .show(ui, |ui| {
                ui.set_min_width(196.0);
                ui.horizontal(|ui| {
                    brand_mark(ui);
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new("LaptopCheck")
                                .size(19.0)
                                .strong()
                                .color(Color32::WHITE),
                        );
                        ui.label(
                            RichText::new("диагностика компьютера")
                                .size(10.5)
                                .color(MUTED),
                        );
                    });
                });
                ui.add_space(10.0);
                ui.label(RichText::new("ТИП УСТРОЙСТВА").size(10.0).strong().color(MUTED));
                ui.add_space(2.0);
                for kind in DeviceKind::ALL {
                    let selected = self.device_kind == kind;
                    let width = ui.available_width();
                    let button = egui::Button::new(
                        RichText::new(kind.label_ru())
                            .size(12.5)
                            .strong()
                            .color(if selected { Color32::WHITE } else { TEXT_DIM }),
                    )
                    .fill(if selected { ACCENT_DARK } else { CARD_HI })
                    .stroke(Stroke::new(1.0, if selected { ACCENT } else { BORDER }));
                    if ui
                        .add_sized([width, 28.0], button)
                        .on_hover_text(format!(
                            "Проверка {}: подсказки, батарея, камера и длительности тестов по умолчанию",
                            kind.genitive_ru()
                        ))
                        .clicked()
                    {
                        self.select_device_kind(kind);
                    }
                    ui.add_space(1.0);
                }
                let caption = if self.device_kind_user_set {
                    "выбрано вручную"
                } else if self.diag.scanned_at.is_some() {
                    "определено автоматически"
                } else {
                    "определим при сканировании"
                };
                ui.label(RichText::new(caption).size(10.5).color(MUTED));
                ui.add_space(8.0);
                ui.label(RichText::new("РАЗДЕЛЫ").size(10.0).strong().color(MUTED));
                ui.add_space(1.0);
                for tab in Tab::ALL {
                    let selected = self.tab == tab;
                    let (rect, response) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), 42.0),
                        Sense::click(),
                    );
                    let hovered = response.hovered();
                    let fill = if selected {
                        ACCENT_DARK
                    } else if hovered {
                        CARD_HI
                    } else {
                        Color32::TRANSPARENT
                    };
                    let stroke = if selected {
                        Stroke::new(1.0, ACCENT)
                    } else if hovered {
                        Stroke::new(1.0, BORDER)
                    } else {
                        Stroke::NONE
                    };
                    let painter = ui.painter();
                    painter.rect(
                        rect,
                        CornerRadius::same(9),
                        fill,
                        stroke,
                        StrokeKind::Inside,
                    );
                    painter.circle_filled(
                        egui::pos2(rect.left() + 16.0, rect.center().y),
                        3.0,
                        if selected {
                            ACCENT
                        } else {
                            Color32::from_rgb(71, 95, 108)
                        },
                    );
                    painter.text(
                        egui::pos2(rect.left() + 29.0, rect.center().y - 8.0),
                        Align2::LEFT_CENTER,
                        self.tab_label_for_device(tab),
                        FontId::proportional(14.0),
                        if selected { Color32::WHITE } else { TEXT },
                    );
                    painter.text(
                        egui::pos2(rect.left() + 29.0, rect.center().y + 9.0),
                        Align2::LEFT_CENTER,
                        self.tab_hint_for_device(tab),
                        FontId::proportional(10.5),
                        if selected {
                            Color32::from_rgb(187, 234, 222)
                        } else {
                            MUTED
                        },
                    );
                    if response.clicked() && self.tab != tab {
                        self.tab = tab;
                        if tab != Tab::Tests {
                            self.stop_camera();
                        }
                        self.keyboard_pressed.clear();
                        ui.ctx().request_repaint();
                    }
                    ui.add_space(1.0);
                }
                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!("Выводов сейчас: {findings_count}"))
                            .size(11.0)
                            .color(MUTED),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Данные остаются на этом ПК")
                            .size(11.0)
                            .color(TEXT_DIM),
                    );
                    ui.label(
                        RichText::new("ЛОКАЛЬНО · ОФЛАЙН")
                            .size(10.0)
                            .strong()
                            .color(OK),
                    );
                });
            });
    }

    fn top_bar_v2(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        egui::Panel::top("lc_header_v2")
            .frame(Frame::new().fill(BG).inner_margin(Margin::symmetric(22, 14)))
            .show(ui, |ui| {
                let show_subtitle = ui.available_width() >= 1120.0;
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(self.tab_label_for_device(self.tab))
                                .size(25.0)
                                .strong()
                                .color(TEXT),
                        );
                        if show_subtitle {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(self.tab_subtitle_for_device(self.tab))
                                        .size(12.0)
                                        .color(MUTED),
                                )
                                .wrap(),
                            );
                        }
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let save = egui::Button::new(
                            RichText::new("Сохранить HTML-отчёт")
                                .strong()
                                .color(Color32::from_rgb(6, 27, 25)),
                        )
                        .fill(ACCENT)
                        .stroke(Stroke::new(1.0, Color32::from_rgb(148, 241, 222)));
                        if ui
                            .add(save)
                            .on_hover_text("Сохранить автономный HTML-файл со всеми данными и результатами тестов")
                            .clicked()
                        {
                            self.save_report_dialog();
                        }
                        if self.scanning {
                            ui.spinner();
                            ui.label(RichText::new("Сканирование…").size(12.5).color(TEXT_DIM));
                        } else if ui
                            .add(egui::Button::new(RichText::new("Обновить").strong()))
                            .on_hover_text("Повторить сбор данных: оборудование, журналы, SMART, батарея")
                            .clicked()
                        {
                            self.start_scan();
                        }
                        if !self.elevated {
                            if ui
                                .add(egui::Button::new(
                                    RichText::new("Запустить от администратора").color(WARN),
                                ))
                                .on_hover_text("SMART, ACPI-температуры, BitLocker и OCCT требуют прав администратора. Откроется запрос UAC.")
                                .clicked()
                            {
                                match util::relaunch_elevated() {
                                    Ok(()) => {
                                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                                    }
                                    Err(error) => {
                                        self.set_status(StatusKind::Error, error);
                                    }
                                }
                            }
                        }
                    });
                });
            });
    }

    fn forecast_summary_ui(&mut self, ui: &mut egui::Ui) {
        let forecast = performance::forecast(
            &self.diag.hardware,
            performance::Resolution::FullHd,
            performance::Quality::High,
        );
        Frame::new()
            .fill(CARD)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(CornerRadius::same(15))
            .inner_margin(Margin::same(16))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new("Что умеет этот компьютер")
                            .size(19.0)
                            .strong()
                            .color(TEXT),
                    );
                    ui.label(
                        RichText::new("ориентир по модели железа")
                            .size(11.5)
                            .color(ACCENT),
                    );
                });
                let specs = format!(
                    "{} · {} · ОЗУ {}",
                    forecast
                        .gpu_name
                        .as_deref()
                        .unwrap_or("видеокарта не распознана"),
                    forecast.cpu_name.as_deref().unwrap_or("процессор не определён"),
                    forecast
                        .ram_gb
                        .map_or_else(|| "не сообщено".to_string(), |gb| format!("{gb:.0} ГБ"))
                );
                ui.add(
                    egui::Label::new(RichText::new(specs).size(12.0).color(MUTED)).wrap(),
                );
                ui.add_space(5.0);
                ui.add(
                    egui::Label::new(RichText::new(&forecast.summary).size(14.2).color(TEXT))
                        .wrap(),
                );
                ui.add_space(8.0);
                if forecast.estimates.is_empty() {
                    hint(
                        ui,
                        "FPS не рассчитываем: видеокарта не распознана в базе оценок. Проверьте драйвер в разделе «Железо».",
                    );
                } else {
                    ui.horizontal_wrapped(|ui| {
                        for estimate in &forecast.estimates {
                            Frame::new()
                                .fill(CARD_HI)
                                .stroke(Stroke::new(1.0, BORDER))
                                .corner_radius(CornerRadius::same(10))
                                .inner_margin(Margin::symmetric(11, 8))
                                .show(ui, |ui| {
                                    ui.set_min_width(138.0);
                                    ui.label(
                                        RichText::new(estimate.name)
                                            .size(11.5)
                                            .color(TEXT_DIM),
                                    );
                                    ui.label(
                                        RichText::new(format!(
                                            "≈ {}–{} FPS",
                                            estimate.fps_low, estimate.fps_high
                                        ))
                                        .size(15.5)
                                        .strong()
                                        .color(fps_color(estimate.rating)),
                                    );
                                });
                        }
                    });
                    ui.add_space(3.0);
                    hint(
                        ui,
                        "Full HD · высокие настройки · диапазон ±20% · это оценка по модели, а не замер на этом ПК",
                    );
                }
                ui.add_space(5.0);
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("Открыть прогноз FPS и задач")
                                .strong()
                                .color(Color32::WHITE),
                        )
                        .fill(ACCENT_DARK)
                        .stroke(Stroke::new(1.0, ACCENT)),
                    )
                    .clicked()
                {
                    self.tab = Tab::Performance;
                }
            });
    }

    fn performance_ui(&mut self, ui: &mut egui::Ui) {
        ui.label(
            RichText::new("Для чего подходит этот компьютер")
                .size(24.0)
                .strong()
                .color(TEXT),
        );
        hint(
            ui,
            "Оценка по модели видеокарты, процессора и объёму ОЗУ. Это ориентир, а не измерение FPS на этом экземпляре.",
        );
        ui.add_space(7.0);

        let mut resolution = self.forecast_resolution;
        let mut quality = self.forecast_quality;
        Frame::new()
            .fill(CARD)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(CornerRadius::same(13))
            .inner_margin(Margin::symmetric(15, 11))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Разрешение").size(12.0).color(MUTED));
                    for value in performance::Resolution::ALL {
                        if choice_button(ui, value.short_ru(), resolution == value) {
                            resolution = value;
                        }
                    }
                    ui.add_space(12.0);
                    ui.label(RichText::new("Настройки").size(12.0).color(MUTED));
                    for value in performance::Quality::ALL {
                        if choice_button(ui, value.label_ru(), quality == value) {
                            quality = value;
                        }
                    }
                });
            });
        self.forecast_resolution = resolution;
        self.forecast_quality = quality;
        let forecast = performance::forecast(&self.diag.hardware, resolution, quality);
        ui.add_space(9.0);

        Frame::new()
            .fill(CARD_HI)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(CornerRadius::same(15))
            .inner_margin(Margin::same(17))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Коротко").size(15.0).strong().color(ACCENT));
                });
                ui.add(
                    egui::Label::new(RichText::new(&forecast.summary).size(15.0).color(TEXT))
                        .wrap(),
                );
                ui.add_space(4.0);
                let specs = format!(
                    "Видеокарта: {} · Процессор: {} · ОЗУ: {}{}",
                    forecast.gpu_name.as_deref().unwrap_or("не распознана"),
                    forecast.cpu_name.as_deref().unwrap_or("не определён"),
                    forecast
                        .ram_gb
                        .map_or_else(|| "не сообщено".to_string(), |gb| format!("{gb:.1} ГБ")),
                    forecast
                        .gpu_vram_gb
                        .filter(|vram| *vram > 0.0)
                        .map_or_else(String::new, |vram| format!(" · VRAM ≈ {vram:.0} ГБ"))
                );
                hint(ui, &specs);
            });
        ui.add_space(10.0);

        Frame::new()
            .fill(CARD)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(Margin::same(16))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new("Ориентировочный FPS в играх")
                            .size(19.0)
                            .strong()
                            .color(TEXT),
                    );
                    ui.label(
                        RichText::new(format!(
                            "{} · {}",
                            resolution.label_ru(),
                            quality.label_ru().to_lowercase()
                        ))
                        .size(12.0)
                        .strong()
                        .color(ACCENT),
                    );
                });
                ui.add_space(4.0);
                if forecast.estimates.is_empty() {
                    notice(
                        ui,
                        WARN,
                        "Видеокарта не распознана в базе оценок или не установлен её драйвер. FPS не рассчитываем, чтобы не выдумывать цифры.",
                    );
                } else {
                    for estimate in &forecast.estimates {
                        Frame::new()
                            .fill(CARD_HI)
                            .corner_radius(CornerRadius::same(9))
                            .inner_margin(Margin::symmetric(12, 9))
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.label(
                                            RichText::new(estimate.name)
                                                .size(14.5)
                                                .strong()
                                                .color(TEXT),
                                        );
                                        if estimate.cpu_limited {
                                            ui.label(
                                                RichText::new("упирается в процессор")
                                                    .size(10.5)
                                                    .color(WARN),
                                            );
                                        }
                                    });
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.label(
                                            RichText::new(format!(
                                                "≈ {}–{} FPS",
                                                estimate.fps_low, estimate.fps_high
                                            ))
                                            .size(17.0)
                                            .strong()
                                            .color(TEXT),
                                        );
                                        ui.add_space(8.0);
                                        ui.label(
                                            RichText::new(estimate.rating.label_ru())
                                                .size(11.5)
                                                .strong()
                                                .color(fps_color(estimate.rating)),
                                        );
                                    });
                                });
                            });
                        ui.add_space(5.0);
                    }
                    hint(
                        ui,
                        "Диапазон ±20% вокруг оценки. Трассировка лучей, FSR/DLSS, нагрев и лимит мощности ноутбука не учтены. В CS2 и Dota 2 потолок задаёт процессор.",
                    );
                }
            });
        ui.add_space(14.0);

        ui.label(
            RichText::new("Для каких задач подходит")
                .size(21.0)
                .strong()
                .color(TEXT),
        );
        ui.add_space(6.0);
        for pair in forecast.tasks.chunks(2) {
            ui.columns(2, |columns| {
                for (index, task) in pair.iter().enumerate() {
                    forecast_task_card(&mut columns[index], task);
                }
            });
            ui.add_space(6.0);
        }
        ui.add_space(4.0);

        Frame::new()
            .fill(CARD)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(CornerRadius::same(13))
            .inner_margin(Margin::symmetric(15, 12))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(
                    RichText::new("Почему такие цифры")
                        .size(14.0)
                        .strong()
                        .color(INFO),
                );
                ui.add(
                    egui::Label::new(
                        RichText::new(
                            "FPS и оценки задач считаются по модели GPU/CPU и типовым обзорам, а не по замерам на этом компьютере. Реальный результат зависит от драйвера, охлаждения, режима питания, памяти, разрешения монитора и конкретной игры. Для точной проверки запустите встроенный бенчмарк игры или стресс-тест.",
                        )
                        .size(12.5)
                        .color(TEXT_DIM),
                    )
                    .wrap(),
                );
                if forecast.cpu_approx {
                    ui.add_space(4.0);
                    hint(
                        ui,
                        "Процессор распознан приблизительно по семейству — оценка в CPU-зависимых играх может быть грубее.",
                    );
                }
                if forecast.gpu_mobile {
                    ui.add_space(4.0);
                    hint(
                        ui,
                        "Обнаружена мобильная видеокарта: фактический FPS ноутбука зависит от охлаждения и лимита мощности.",
                    );
                }
            });
        ui.add_space(12.0);
    }

    fn memtest_vulkan_tool() -> Option<PathBuf> {
        util::find_tool(
            &["memtest_vulkan.exe"],
            &["MemoryTests", "memtest_vulkan", "MemTest"],
        )
    }

    fn start_mem_test(&mut self, kind: memcheck::MemKind, ctx: &egui::Context) {
        if self.mem_session.is_some() {
            self.mem_notes
                .push("Дождитесь окончания текущей проверки или остановите её.".into());
            return;
        }
        let tool = Self::memtest_vulkan_tool();
        if kind == memcheck::MemKind::Vram && tool.is_none() {
            let error = "memtest_vulkan.exe не найден рядом с LaptopCheck.exe или в подпапке MemoryTests. Он входит в комплект.".to_string();
            self.mem_notes.push(error.clone());
            self.set_status(StatusKind::Error, error);
            return;
        }
        let log_dir = util::default_logs_dir().join("memtest");
        match memcheck::start(kind, self.mem_duration_secs, tool.as_deref(), &log_dir) {
            Ok(session) => {
                self.mem_report.tool_path = tool.map(|path| path.display().to_string());
                self.mem_report.runs.retain(|old| old.kind != kind);
                self.mem_report
                    .runs
                    .push(memcheck::new_run(kind, self.mem_duration_secs));
                self.mem_session = Some(session);
                self.mem_notes.push(format!(
                    "{}: проверка запущена на {} с и завершится автоматически. Ничего нажимать не нужно.",
                    kind.label_ru(),
                    self.mem_duration_secs
                ));
                self.set_status(
                    StatusKind::Info,
                    format!("{}: проверка выполняется…", kind.label_ru()),
                );
                ctx.request_repaint_after(Duration::from_millis(400));
            }
            Err(error) => {
                self.mem_notes.push(error.clone());
                self.set_status(StatusKind::Error, error);
            }
        }
    }

    fn stop_mem_test(&mut self) {
        if let Some(session) = &self.mem_session {
            session.request_stop();
            self.mem_notes.push("Останавливаю проверку…".into());
            self.set_status(StatusKind::Info, "Останавливаю проверку…");
        }
    }

    fn memory_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.label(
            RichText::new("CPU, RAM и видеопамять: автоматические проверки")
                .size(25.0)
                .strong()
                .color(TEXT),
        );
        hint(
            ui,
            "Нажмите одну кнопку — проверка сама стартует, сама завершится по таймеру и запишет результат. Без EULA, без сторонних окон и без ручных нажатий.",
        );
        ui.add_space(6.0);

        card(ui, |ui| {
            ui.label(
                RichText::new("Что проверяется")
                    .size(16.0)
                    .strong()
                    .color(TEXT),
            );
            hint(ui, "• Процессор — встроенная многопоточная арифметическая самопроверка (xorshift64 + плавающая арифметика) на эталонный результат.");
            hint(ui, "• Оперативная память — встроенный тест шаблонов в выделенном блоке до 2 ГБ: запись, чтение и инверсия; любое несовпадение считается ошибкой.");
            hint(ui, "• Видеопамять — свободный CLI-тест memtest_vulkan (лицензия zlib): запись и многократная проверка шаблонов через Vulkan. Нужен установленный драйвер GPU с Vulkan.");
            hint(ui, "Права администратора для этих трёх проверок не требуются, но для полноты остальных разделов программу лучше запускать от администратора.");
        });
        ui.add_space(8.0);

        let busy = self.mem_session.is_some();
        card(ui, |ui| {
            ui.label(
                RichText::new("Длительность проверки")
                    .size(16.0)
                    .strong()
                    .color(TEXT),
            );
            ui.horizontal_wrapped(|ui| {
                for (seconds, label) in [
                    (30u64, "30 секунд"),
                    (60, "1 минута"),
                    (180, "3 минуты"),
                    (300, "5 минут"),
                ] {
                    if ui
                        .add_enabled(
                            !busy,
                            egui::Button::new(RichText::new(label).strong().color(
                                if self.mem_duration_secs == seconds {
                                    Color32::WHITE
                                } else {
                                    TEXT_DIM
                                },
                            ))
                            .fill(if self.mem_duration_secs == seconds {
                                ACCENT_DARK
                            } else {
                                CARD_HI
                            })
                            .stroke(Stroke::new(
                                1.0,
                                if self.mem_duration_secs == seconds {
                                    ACCENT
                                } else {
                                    BORDER
                                },
                            )),
                        )
                        .clicked()
                    {
                        self.mem_duration_secs = seconds;
                    }
                }
            });
            hint(
                ui,
                &format!(
                    "Профиль {}: по умолчанию {} мин. Для VRAM рекомендуется 5 минут (стандартный тест 5–6 минут); встроенные проверки CPU/RAM можно запускать на 1–3 минуты. Тест остановится сам по истечении времени.",
                    self.device_kind.genitive_ru(),
                    self.device_kind.default_mem_secs() / 60
                ),
            );
            if busy {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spinner();
                    ui.label(
                        RichText::new("Проверка выполняется — можно перейти на другие вкладки.")
                            .color(INFO),
                    );
                    if ui.button("Остановить проверку").clicked() {
                        self.stop_mem_test();
                    }
                });
            }
        });
        ui.add_space(8.0);

        let mut launch: Option<memcheck::MemKind> = None;
        let mut open_log: Option<PathBuf> = None;
        let vram_available = Self::memtest_vulkan_tool().is_some();
        for kind in memcheck::MemKind::ALL {
            let run = self.mem_report.latest(kind).cloned();
            let (state_label, state_color) = match run.as_ref().map(|r| r.state) {
                None | Some(memcheck::MemState::NotRun) => ("НЕ ЗАПУСКАЛАСЬ", MUTED),
                Some(memcheck::MemState::Running) => ("ВЫПОЛНЯЕТСЯ…", INFO),
                Some(memcheck::MemState::Passed) => ("ОШИБОК НЕ НАЙДЕНО", OK),
                Some(memcheck::MemState::Failed) => ("ОБНАРУЖЕНЫ ОШИБКИ", CRIT),
                Some(memcheck::MemState::Stopped) => ("ОСТАНОВЛЕНО", WARN),
                Some(memcheck::MemState::Error) => ("ОШИБКА ЗАПУСКА", WARN),
            };
            card(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(kind.label_ru())
                            .size(18.0)
                            .strong()
                            .color(TEXT),
                    );
                    ui.label(
                        RichText::new(state_label)
                            .size(12.0)
                            .strong()
                            .color(state_color),
                    );
                });
                hint(ui, kind.description());
                if let Some(run) = &run {
                    if let Some(errors) = run.errors {
                        ui.label(
                            RichText::new(format!(
                                "Ошибок: {errors} · длительность: {:.0} с · {}",
                                run.elapsed_secs, run.message
                            ))
                            .size(13.0)
                            .color(state_color),
                        );
                    } else if !run.message.is_empty() {
                        hint(ui, &run.message);
                    }
                }
                ui.horizontal_wrapped(|ui| {
                    let enabled = !busy && (kind != memcheck::MemKind::Vram || vram_available);
                    let label = if run.is_some() {
                        "Запустить снова"
                    } else {
                        "Запустить проверку"
                    };
                    if ui
                        .add_enabled(
                            enabled,
                            egui::Button::new(RichText::new(label).strong().color(if enabled {
                                Color32::from_rgb(8, 25, 30)
                            } else {
                                MUTED
                            }))
                            .fill(if enabled { ACCENT } else { CARD_HI })
                            .stroke(Stroke::NONE),
                        )
                        .on_hover_text("Проверка стартует сразу и сама завершится по таймеру.")
                        .clicked()
                    {
                        launch = Some(kind);
                    }
                    if let Some(log) = run.as_ref().and_then(|r| r.log_path.as_ref()) {
                        if ui.button("Открыть лог проверки").clicked() {
                            open_log = Some(PathBuf::from(log));
                        }
                    }
                });
                if kind == memcheck::MemKind::Vram && !vram_available {
                    hint(ui, "memtest_vulkan.exe не найден. Он должен лежать в подпапке MemoryTests рядом с LaptopCheck.exe (входит в комплект).");
                }
            });
            ui.add_space(6.0);
        }
        if let Some(kind) = launch {
            self.start_mem_test(kind, ctx);
        }
        if let Some(path) = open_log {
            if let Err(error) = util::open_path(&path) {
                self.mem_notes.push(error);
            }
        }
        for note in &self.mem_notes {
            hint(ui, &format!("• {note}"));
        }
        ui.add_space(6.0);
        hint(ui, "Ограничения: встроенный тест RAM проверяет выделенный блок (до 2 ГБ), а не всю память, и не заменяет длительный MemTest86. Проверка CPU ловит вычислительные ошибки, но не гарантирует отсутствие любой нестабильности. memtest_vulkan — сторонний свободный инструмент (zlib); для VRAM желательно 5–6 минут. При ошибках повторите тест, верните штатные частоты/напряжение и проверьте охлаждение.");
    }

    fn occt_tool() -> Option<PathBuf> {
        util::find_tool(
            &["occt.exe", "OCCT.exe"],
            &["OCCT", "occt", "OCCT\\Resources"],
        )
    }

    fn start_occt_test(&mut self, kind: OcctKind, ctx: &egui::Context) {
        if self.occt_rx.is_some() {
            self.occt_notes
                .push("Дождитесь завершения текущего OCCT-теста или остановите его.".into());
            return;
        }
        if !self.elevated {
            self.occt_notes.push(
                "OCCT требует прав администратора. Нажмите «Запустить от администратора» вверху."
                    .into(),
            );
            return;
        }
        let Some(tool) = Self::occt_tool() else {
            self.occt_notes
                .push("occt.exe не найден рядом с LaptopCheck.exe или в подпапке OCCT.".into());
            return;
        };
        let dir = util::default_logs_dir().join("occt");
        let stamp = Local::now().format("%Y%m%d_%H%M%S").to_string();
        let report_path = dir.join(format!("OCCT_{}_{}.html", kind.key(), stamp));
        let schedule_path = dir.join(format!("OCCT_{}_{}_schedule.json", kind.key(), stamp));
        match occt::start(
            kind,
            self.occt_duration_secs,
            &tool,
            &report_path,
            &schedule_path,
        ) {
            Ok(rx) => {
                self.occt_report.tool_path = Some(tool.display().to_string());
                self.occt_report.runs.retain(|old| old.kind != kind);
                self.occt_report
                    .runs
                    .push(occt::new_run(kind, self.occt_duration_secs));
                self.occt_rx = Some(rx);
                self.occt_notes.push(format!(
                    "OCCT · {}: запускается. Если поверх открылось окно с лицензией — нажмите в нём Accept; после этого тест начнётся и завершится автоматически. Отчёт сохранится в журнале LaptopCheck.",
                    kind.label_ru()
                ));
                self.set_status(
                    StatusKind::Info,
                    format!(
                        "OCCT · {}: запускается — окно OCCT откроется поверх.",
                        kind.label_ru()
                    ),
                );
                ctx.request_repaint_after(Duration::from_millis(600));
            }
            Err(error) => {
                self.occt_notes.push(error.clone());
                self.set_status(StatusKind::Error, error);
            }
        }
    }

    fn stop_occt_test(&mut self) {
        match occt::stop_occt() {
            Ok(()) => {
                if let Some(run) = self
                    .occt_report
                    .runs
                    .iter_mut()
                    .rev()
                    .find(|r| r.state == OcctState::Running)
                {
                    run.state = OcctState::Stopped;
                    run.finished_at = Local::now().format("%H:%M:%S").to_string();
                    run.message = "Тест остановлен пользователем через LaptopCheck.".into();
                }
                self.occt_rx = None;
                self.set_status(StatusKind::Info, "OCCT-тест остановлен.");
            }
            Err(error) => {
                self.occt_notes.push(error);
            }
        }
    }

    fn occt_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.label(
            RichText::new("OCCT: ошибки CPU, памяти и видеопамяти")
                .size(26.0)
                .strong()
                .color(TEXT),
        );
        hint(
            ui,
            "OCCT ищет ошибки вычислений CPU, RAM и видеопамяти. Запуск автоматический: нажмите одну кнопку; при первом запуске в окне OCCT примите лицензию (Accept) — после этого тест сам начнётся и закроется по таймеру.",
        );
        ui.add_space(8.0);

        let detected = Self::occt_tool();
        let busy = self.occt_rx.is_some();
        if !self.occt_prewarm_requested && self.elevated {
            if let Some(tool) = detected.as_deref() {
                self.occt_prewarm_requested = true;
                if !occt::is_running() {
                    match occt::prewarm(tool) {
                        Ok(()) => self.occt_notes.push(
                            "OCCT открыт для принятия лицензии. Нажмите Accept в его окне, затем — «Запустить OCCT»: тест начнётся и завершится сам."
                                .into(),
                        ),
                        Err(error) => self.occt_notes.push(error),
                    }
                }
            }
        }
        card(ui, |ui| {
            ui.label(
                RichText::new("Видеокарта и драйвер в системе")
                    .size(16.0)
                    .strong()
                    .color(TEXT),
            );
            let active: Vec<&GpuInfo> = self
                .diag
                .hardware
                .video
                .iter()
                .filter(|gpu| {
                    gpu.config_error.unwrap_or(0) == 0
                        && gpu
                            .status
                            .as_deref()
                            .is_some_and(|st| st.eq_ignore_ascii_case("OK"))
                })
                .collect();
            if active.is_empty() {
                notice(ui, WARN, "Активный видеоадаптер с нормальным статусом не найден. Откройте «Железо» — там подробности.");
            } else {
                for gpu in active {
                    let version = gpu
                        .driver_version
                        .clone()
                        .unwrap_or_else(|| "версия не сообщена".into());
                    ui.label(
                        RichText::new(format!("{} — драйвер {}, статус OK", gpu.name, version))
                            .size(14.5)
                            .color(OK),
                    );
                }
                hint(ui, "Это данные Win32_VideoController: устройство включено, код ошибки 0. Для дополнительной проверки VRAM запустите OCCT ниже.");
            }
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Встроенный OCCT:").color(MUTED));
                let label = if detected.is_some() {
                    "OCCT Personal 18.0.2 · готов к запуску"
                } else {
                    "occt.exe не найден"
                };
                let response =
                    ui.label(RichText::new(label).strong().color(if detected.is_some() {
                        ACCENT
                    } else {
                        WARN
                    }));
                if let Some(path) = &detected {
                    response.on_hover_text(format!("Файл: {}", path.display()));
                }
            });
            if detected.is_none() {
                hint(ui, "Положите портативный occt.exe в подпапку OCCT рядом с LaptopCheck.exe (в комплекте с флешки он уже там).");
            }
            if !self.elevated {
                ui.add_space(4.0);
                notice(ui, WARN, "Нет прав администратора — OCCT не сможет запустить тест. Нажмите «Запустить от администратора» в верхней панели.");
            }
        });
        ui.add_space(8.0);
        card(ui, |ui| {
            ui.label(
                RichText::new("Длительность одного этапа")
                    .size(16.0)
                    .strong()
                    .color(TEXT),
            );
            ui.horizontal_wrapped(|ui| {
                for seconds in [180u64, 300, 600, 900] {
                    let selected = self.occt_duration_secs == seconds;
                    let label = format!("{} мин", seconds / 60);
                    if ui
                        .add_enabled(
                            !busy,
                            egui::Button::new(RichText::new(label).strong().color(if selected {
                                Color32::WHITE
                            } else {
                                TEXT_DIM
                            }))
                            .fill(if selected { ACCENT_DARK } else { CARD_HI })
                            .stroke(Stroke::new(1.0, if selected { ACCENT } else { BORDER })),
                        )
                        .clicked()
                    {
                        self.occt_duration_secs = seconds;
                    }
                }
            });
            hint(ui, "Для CPU + RAM это два этапа: CPU:OCCT, затем Memtest — суммарно в 2 раза дольше выбранного времени. Для VRAM и питания — один этап.");
            if busy {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spinner();
                    ui.label(
                        RichText::new(
                            "OCCT запускается / выполняется — можно перейти на другие вкладки.",
                        )
                        .color(INFO),
                    );
                    if ui.button("Остановить OCCT").clicked() {
                        self.stop_occt_test();
                    }
                });
                notice(
                    ui,
                    INFO,
                    "Если поверх открылось окно OCCT с лицензией — нажмите в нём Accept. После этого тест начнётся сам, а окно закроется по таймеру. Если окно не видно — переключитесь на него через панель задач.",
                );
            }
        });
        ui.add_space(8.0);

        let mut launch: Option<OcctKind> = None;
        let mut open_report: Option<PathBuf> = None;
        let enabled = !busy && detected.is_some() && self.elevated;
        for kind in OcctKind::ALL {
            let run = self.occt_report.latest(kind).cloned();
            let (state_label, state_color) = match run.as_ref().map(|r| r.state) {
                None | Some(OcctState::NotRun) => ("НЕ ЗАПУСКАЛСЯ", MUTED),
                Some(OcctState::Running) => ("ВЫПОЛНЯЕТСЯ…", INFO),
                Some(OcctState::Passed) => ("ОШИБОК НЕ НАЙДЕНО", OK),
                Some(OcctState::Failed) => ("ОШИБКИ ОБНАРУЖЕНЫ", CRIT),
                Some(OcctState::Stopped) => ("ОСТАНОВЛЕН", WARN),
                Some(OcctState::Error) => ("ОШИБКА ЗАПУСКА", WARN),
                Some(OcctState::UnknownResult) => ("ИТОГ НЕ РАСПОЗНАН", WARN),
            };
            let description = match kind {
                OcctKind::CpuRam => "CPU:OCCT (Large, Variable, Normal) → затем Memtest, 80% RAM. Ищет ошибки CPU, контроллера памяти и оперативной памяти.",
                OcctKind::Vram => "OCCT VRAM: проверка битовых ошибок видеопамяти. FurMark этого не делает.",
                OcctKind::Power => "Одновременная нагрузка CPU и GPU. Необязательный тест БП: его часто пропускают, если стресс-тест прошёл без выключений.",
            };
            card(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(kind.label_ru())
                            .size(17.0)
                            .strong()
                            .color(TEXT),
                    );
                    if kind == OcctKind::Power {
                        let _ = ui.small_button("необязательно");
                    }
                    ui.label(
                        RichText::new(state_label)
                            .size(12.0)
                            .strong()
                            .color(state_color),
                    );
                });
                hint(ui, description);
                if let Some(run) = &run {
                    if run.state == OcctState::Passed || run.state == OcctState::Failed {
                        let errs = run.error_count.unwrap_or(0);
                        let whea = run.whea_error_count.unwrap_or(0);
                        ui.label(
                            RichText::new(format!(
                                "Ошибки: {errs} · WHEA: {whea} · длительность: {} мин/этап · {}",
                                run.duration_secs / 60,
                                run.message
                            ))
                            .size(13.0)
                            .color(state_color),
                        );
                    } else if !run.message.is_empty() {
                        hint(ui, &run.message);
                    }
                }
                ui.horizontal_wrapped(|ui| {
                    let label = if run.is_some() { "Запустить снова" } else { "Запустить OCCT" };
                    if ui
                        .add_enabled(enabled, egui::Button::new(RichText::new(label).strong().color(if enabled { Color32::from_rgb(8, 25, 30) } else { MUTED })).fill(if enabled { ACCENT } else { CARD_HI }).stroke(Stroke::NONE))
                        .on_hover_text("Запускает OCCT с автоматическим расписанием и сохранением HTML-отчёта.")
                        .clicked()
                    {
                        launch = Some(kind);
                    }
                    if let Some(report) = run.as_ref().and_then(|r| r.report_path.as_ref()).filter(|p| PathBuf::from(p).is_file()) {
                        if ui.button("Открыть отчёт OCCT").clicked() {
                            open_report = Some(PathBuf::from(report));
                        }
                    }
                });
            });
            ui.add_space(6.0);
        }
        if let Some(kind) = launch {
            self.start_occt_test(kind, ctx);
        }
        if let Some(path) = open_report {
            if let Err(error) = occt::open_report(&path) {
                self.occt_notes.push(error);
            }
        }
        for note in &self.occt_notes {
            hint(ui, &format!("• {note}"));
        }
        ui.add_space(6.0);
        hint(ui, "Что означают ошибки: CPU:OCCT — нестабильность CPU / IMC / RAM; Memtest — ошибки памяти; VRAM — ошибки видеопамяти; WHEA — аппаратные ошибки, замеченные Windows. Один плохой прогон не диагноз: верните штатные частоты и напряжение, проверьте охлаждение, повторите тест. OCCT Personal не заменяет MemTest86 и длительный игровой тест.");
    }

    fn stress_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.label(
            RichText::new("Стресс-тест: FurMark / HeavyLoad и телеметрия")
                .size(22.0)
                .strong()
                .color(TEXT),
        );
        hint(ui, "Встроенный FurMark 2 запускается автоматически: нажмите одну кнопку — нагрузка начнётся сама, а тест и окно закроются по таймеру. Для GPU-датчиков используется LibreHardwareMonitor с WMI (в комплекте — 0.9.4).");
        if self.device_kind == DeviceKind::Desktop {
            hint(ui, "Для стационарного ПК следите за температурой CPU/GPU, шумом вентиляторов и стабильностью питания: во время теста не должно быть перезагрузок или выключений.");
        } else {
            hint(ui, "Для ноутбука следите за температурой, оборотами вентилятора и отсутствием троттлинга; тест выполняйте от сети.");
        }
        ui.add_space(6.0);
        let running = self.stress_run.is_some();
        let detected = self.stress_tool_override.clone().or_else(|| {
            util::find_tool(
                &[
                    "FurMark_GUI.exe",
                    "FurMark.exe",
                    "FurMark2.exe",
                    "HeavyLoad.exe",
                    "HeavyLoad_x64.exe",
                ],
                &["FurMark", "FurMark2", "HeavyLoad", "Geeks3D"],
            )
        });
        let auto_mode = detected.as_ref().is_some_and(|path| {
            stress::autonomous_furmark2_command(path, self.stress_duration_secs).is_some()
        });

        card(ui, |ui| {
            ui.label(
                RichText::new("Внешний инструмент и длительность")
                    .size(17.0)
                    .strong()
                    .color(TEXT),
            );
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Инструмент:").color(MUTED));
                let label = detected.as_ref().map_or_else(
                    || "не найден".to_string(),
                    |path| {
                        if auto_mode {
                            "FurMark 2 · встроенный".to_string()
                        } else {
                            path.file_name().map_or_else(
                                || path.display().to_string(),
                                |n| n.to_string_lossy().into_owned(),
                            )
                        }
                    },
                );
                let response =
                    ui.label(RichText::new(label).strong().color(if detected.is_some() {
                        ACCENT
                    } else {
                        WARN
                    }));
                if let Some(path) = &detected {
                    response.on_hover_text(path.display().to_string());
                }
            });
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(!running, egui::Button::new("Выбрать FurMark / HeavyLoad вручную…")).clicked() {
                    if let Some(path) = rfd::FileDialog::new()
                        .set_title("Выберите FurMark_GUI.exe (FurMark 2) или HeavyLoad.exe")
                        .add_filter("Исполняемый файл", &["exe"])
                        .pick_file()
                    {
                        self.stress_tool_override = Some(path);
                    }
                }
                if self.stress_tool_override.is_some() && ui.add_enabled(!running, egui::Button::new("Сбросить ручной выбор")).clicked() {
                    self.stress_tool_override = None;
                }
                if let Some(lhm) = Self::lhm_tool() {
                    let lhm_name = lhm
                        .file_name()
                        .map_or_else(|| "монитор".to_string(), |name| name.to_string_lossy().into_owned());
                    ui.label(RichText::new(format!("Рядом есть {lhm_name}:")).size(12.0).color(TEXT_DIM));
                    if ui
                        .add_enabled(!running, egui::Button::new("Запустить LibreHardwareMonitor"))
                        .on_hover_text("Запускает LHM для WMI-датчиков (температуры/частоты/мощность). Требуются права администратора; при старте стресс-теста утилита попробует запустить его сама.")
                        .clicked()
                    {
                        if let Err(error) = self.ensure_lhm_running() {
                            self.stress_notes.push(format!("LibreHardwareMonitor не запущен: {error}"));
                            self.set_status(StatusKind::Error, error);
                        }
                    }
                } else {
                    hint(ui, "LibreHardwareMonitor.exe рядом не найден; без него температура/частота GPU обычно недоступны.");
                }
            });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Длительность:").color(MUTED));
                for seconds in [180u64, 300, 600, 900] {
                    let selected = self.stress_duration_secs == seconds;
                    let text = format!("{} мин", seconds / 60);
                    if ui
                        .add_enabled(
                            !running,
                            egui::Button::new(RichText::new(text).strong().color(if selected {
                                Color32::WHITE
                            } else {
                                TEXT_DIM
                            }))
                            .fill(if selected { ACCENT_DARK } else { CARD_HI })
                            .stroke(Stroke::new(1.0, if selected { ACCENT } else { BORDER })),
                        )
                        .clicked()
                    {
                        self.stress_duration_secs = seconds;
                    }
                }
                if !running {
                    let start = egui::Button::new(
                        RichText::new("Запустить стресс-тест")
                            .strong()
                            .color(Color32::from_rgb(8, 25, 30)),
                    )
                    .fill(ACCENT)
                    .stroke(Stroke::NONE);
                    if ui.add_enabled(detected.is_some(), start).clicked() {
                        self.start_stress_test();
                    }
                } else if ui.button("Остановить стресс-тест").clicked() {
                    self.stop_stress_test();
                }
            });
            if auto_mode {
                hint(ui, "FurMark 2 сам начнёт нагрузку и закроется по таймеру — ничего нажимать в его окне не нужно. На время теста окно FurMark будет полноценной нагрузкой на GPU; вкладки LaptopCheck можно переключать. Не запускайте длительный тест без присмотра и следите за охлаждением.");
            } else {
                hint(ui, "FurMark 2 стартует без GO и закрывается по таймеру; старые версии FurMark или HeavyLoad могут потребовать нажать Start в их окне. Не запускайте длительный тест без присмотра и следите за охлаждением.");
            }
        });
        if running {
            ui.add_space(5.0);
            let elapsed = self.stress_report.started_at.clone();
            notice(
                ui,
                INFO,
                &format!(
                    "Стресс-тест выполняется (старт {elapsed}). Идёт опрос датчиков каждые ~2 с; CSV пишется в фоне. {}. Вкладки можно переключать — логирование и таймер продолжатся в фоне.",
                    if auto_mode {
                        "FurMark уже нагружает GPU; окно закроется автоматически"
                    } else {
                        "Нажмите GO / Start в окне инструмента, если он открыт"
                    }
                ),
            );
        }
        ui.add_space(6.0);
        for note in &self.stress_notes {
            hint(ui, &format!("• {note}"));
        }
        if !self.stress_notes.is_empty() {
            ui.add_space(4.0);
        }

        let st = &self.stress_report;
        let early_stop =
            st.state == StressState::Stopped && st.elapsed_secs < st.planned_secs as f64 * 0.8;
        let has_temps = st.max_cpu_temp_c.is_some() || st.max_gpu_temp_c.is_some();
        let (sev, label, color) = match (st.state, st.throttle_detected) {
            (StressState::Idle, _) => (Severity::Unknown, "ТЕСТ НЕ ЗАПУСКАЛСЯ", UNKNOWN),
            (StressState::Running, _) => (Severity::Info, "ВЫПОЛНЯЕТСЯ", INFO),
            (StressState::Failed, _) => (Severity::Critical, "ОШИБКА ЗАПУСКА", CRIT),
            (_, true) => (Severity::Warn, "ЕСТЬ ПРИЗНАКИ ТРОТТЛИНГА/ПЕРЕГРЕВА", WARN),
            (_, false) if st.samples.is_empty() => {
                (Severity::Unknown, "ТЕЛЕМЕТРИЯ НЕ ПОЛУЧЕНА", UNKNOWN)
            }
            (_, false) if early_stop => (Severity::Info, "ОСТАНОВЛЕН ДОСРОЧНО — МАЛО ДАННЫХ", INFO),
            (_, false) if !has_temps => (
                Severity::Info,
                "ЧАСТОТЫ БЕЗ ТРОТТЛИНГА; ТЕМПЕРАТУРЫ Н/Д",
                INFO,
            ),
            (_, false) => (Severity::Ok, "БЕЗ ПРИЗНАКОВ ТРОТТЛИНГА", OK),
        };
        Frame::new()
            .fill(CARD)
            .stroke(Stroke::new(1.25, color))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    badge_ui(ui, sev);
                    ui.label(RichText::new(label).size(17.0).strong().color(color));
                    ui.label(RichText::new(stress_state_label_ru(st.state)).size(12.5).color(TEXT_DIM));
                });
                if st.state == StressState::Idle {
                    hint(ui, "Выберите длительность и нажмите «Запустить стресс-тест». Если FurMark/HeavyLoad не найден, укажите EXE вручную или положите его рядом с программой.");
                    return;
                }
                if let Some(message) = &st.message {
                    ui.add(egui::Label::new(RichText::new(message).size(13.0).color(TEXT_DIM)).wrap());
                }
                if !st.tool_name.is_empty() || !st.tool_path.is_empty() {
                    hint(ui, &format!("Инструмент: {} · {} · старт {} · {:.0} с из {} с.", st.tool_name, st.tool_path, st.started_at, st.elapsed_secs, st.planned_secs));
                }
                if let Some(log_path) = &st.log_path {
                    hint(ui, &format!("CSV-лог: {log_path}"));
                }
                if st.state != StressState::Idle && st.state != StressState::Failed {
                    ui.add_space(5.0);
                    let mut idx = 0;
                    let metric_width = ((ui.available_width() - 2.0 * 8.0) / 3.0 - 26.0).clamp(190.0, 330.0);
                    egui::Grid::new("stress_metric_grid").num_columns(3).spacing([8.0, 7.0]).show(ui, |ui| {
                        for (title, value) in [
                            ("Макс. температура CPU", st.max_cpu_temp_c.map_or_else(|| "н/д".into(), |v| format!("{v:.1} °C"))),
                            ("Макс. температура GPU", st.max_gpu_temp_c.map_or_else(|| "н/д".into(), |v| format!("{v:.1} °C"))),
                            ("Макс. частота CPU", st.max_cpu_clock_mhz.map_or_else(|| "н/д".into(), |v| format!("{v:.0} МГц"))),
                            ("Макс. частота GPU", st.max_gpu_clock_mhz.map_or_else(|| "н/д".into(), |v| format!("{v:.0} МГц"))),
                            ("Средняя загрузка CPU", st.avg_cpu_usage_pct.map_or_else(|| "н/д".into(), |v| format!("{v:.0}%"))),
                            ("Средняя загрузка GPU", st.avg_gpu_usage_pct.map_or_else(|| "н/д".into(), |v| format!("{v:.0}%"))),
                        ] {
                            stat_tile(ui, title, &value, "", color, metric_width);
                            idx += 1;
                            if idx % 3 == 0 {
                                ui.end_row();
                            }
                        }
                    });
                    if st.throttle_detected {
                        notice(ui, WARN, &format!("Зафиксированы признаки: {}", st.throttle_notes.join(" · ")));
                    } else if early_stop {
                        notice(ui, INFO, "Тест остановлен досрочно: этих данных недостаточно для вывода об устойчивости под длительной нагрузкой. Запустите снова и дайте ему поработать хотя бы 3–5 минут.");
                    } else if !st.samples.is_empty() && !has_temps {
                        notice(ui, INFO, "По доступным частотам устойчивого снижения не замечено, но датчики температуры не ответили. Перегрев не проверен; запустите программу от администратора и LibreHardwareMonitor, затем повторите тест.");
                    } else if !st.samples.is_empty() {
                        notice(ui, OK, "Устойчивых признаков троттлинга/перегрева по выбранным порогам не выявлено. Это эвристика, а не гарантия исправности системы охлаждения.");
                    }
                }
            });
        ui.add_space(6.0);
        if !st.sensor_sources.is_empty() {
            egui::CollapsingHeader::new("Источники датчиков и ограничения")
                .default_open(false)
                .show(ui, |ui| {
                    for note in &st.sensor_sources {
                        hint(ui, &format!("• {note}"));
                    }
                });
        }
        if !st.samples.is_empty() {
            ui.add_space(5.0);
            let temp_series = vec![
                (
                    "CPU °C",
                    CRIT,
                    st.samples
                        .iter()
                        .filter_map(|s| s.cpu_temp_c.map(|v| (s.elapsed_s as f32, v)))
                        .collect::<Vec<_>>(),
                ),
                (
                    "GPU °C",
                    INFO,
                    st.samples
                        .iter()
                        .filter_map(|s| s.gpu_temp_c.map(|v| (s.elapsed_s as f32, v)))
                        .collect::<Vec<_>>(),
                ),
            ];
            draw_series_chart(ui, "Температуры под нагрузкой, °C", &temp_series);
            ui.add_space(4.0);
            let clock_series = vec![
                (
                    "CPU МГц",
                    WARN,
                    st.samples
                        .iter()
                        .filter_map(|s| s.cpu_clock_mhz.map(|v| (s.elapsed_s as f32, v)))
                        .collect::<Vec<_>>(),
                ),
                (
                    "GPU МГц",
                    Color32::from_rgb(188, 154, 255),
                    st.samples
                        .iter()
                        .filter_map(|s| s.gpu_clock_mhz.map(|v| (s.elapsed_s as f32, v)))
                        .collect::<Vec<_>>(),
                ),
            ];
            draw_series_chart(ui, "Частоты под нагрузкой, МГц", &clock_series);
            ui.add_space(5.0);
            ui.label(
                RichText::new(format!(
                    "Журнал измерений (последние 120 из {})",
                    st.samples.len()
                ))
                .size(15.5)
                .strong()
                .color(TEXT),
            );
            let start = st.samples.len().saturating_sub(120);
            ScrollArea::both().max_height(310.0).show(ui, |ui| {
                egui::Grid::new("stress_samples_grid")
                    .striped(true)
                    .num_columns(8)
                    .spacing([12.0, 4.0])
                    .show(ui, |ui| {
                        for header in [
                            "с",
                            "CPU %",
                            "CPU МГц",
                            "CPU °C",
                            "GPU %",
                            "GPU МГц",
                            "GPU °C",
                            "Признаки",
                        ] {
                            ui.label(RichText::new(header).size(11.5).strong().color(MUTED));
                        }
                        ui.end_row();
                        for sample in &st.samples[start..] {
                            ui.label(
                                RichText::new(format!("{:.0}", sample.elapsed_s))
                                    .size(12.0)
                                    .color(TEXT_DIM),
                            );
                            ui.label(fmt_opt_sample(sample.cpu_usage_pct));
                            ui.label(fmt_opt_sample(sample.cpu_clock_mhz));
                            ui.label(fmt_opt_sample(sample.cpu_temp_c));
                            ui.label(fmt_opt_sample(sample.gpu_usage_pct));
                            ui.label(fmt_opt_sample(sample.gpu_clock_mhz));
                            ui.label(fmt_opt_sample(sample.gpu_temp_c));
                            ui.add(
                                egui::Label::new(
                                    RichText::new(if sample.throttle_signs.is_empty() {
                                        "—".to_string()
                                    } else {
                                        sample.throttle_signs.join("; ")
                                    })
                                    .size(11.5)
                                    .color(
                                        if sample.throttle_signs.is_empty() {
                                            MUTED
                                        } else {
                                            WARN
                                        },
                                    ),
                                )
                                .wrap(),
                            );
                            ui.end_row();
                        }
                    });
            });
            hint(ui, "В HTML-отчёт попадут все отсчёты. Полный CSV-лог — по пути, указанному выше. «—» означает, что датчик не дал значения; это не ноль.");
        }
        ui.add_space(6.0);
        notice(ui, INFO, "Пороги троттлинга: после прогрева (12–30 с) частота CPU <= 80% от пиковой в этом прогоне при загрузке CPU >= 55% три отсчёта подряд; GPU <= 80% при загрузке GPU >= 70% три отсчёта подряд; CPU >= 95 °C при загрузке >= 40% два отсчёта подряд; GPU >= 87 °C при загрузке >= 60% два отсчёта подряд. Это эвристика: boost-политики и драйверы могут влиять на результат. Без LHM температуры/частоты GPU и мощность обычно недоступны, а WMI-частота CPU может быть неточной.");
        let _ = ctx;
    }
}

fn sv(value: &Option<String>) -> String {
    util::format_opt_string(value, "не сообщено")
}

fn opt_or(value: Option<u32>, missing: &str) -> String {
    value.map_or_else(|| missing.to_string(), |v| v.to_string())
}

fn yn(value: Option<bool>) -> &'static str {
    match value {
        Some(true) => "да",
        Some(false) => "нет",
        None => "н/д",
    }
}

fn format_uptime(seconds: Option<u64>) -> String {
    let Some(seconds) = seconds else {
        return "неизвестно".into();
    };
    format!(
        "{} д {} ч {} мин",
        seconds / 86_400,
        (seconds % 86_400) / 3_600,
        (seconds % 3_600) / 60
    )
}

fn event_chip(ui: &mut egui::Ui, label: &str, count: usize, color: Color32) {
    Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, color))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(Margin::same(8))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.set_min_width(168.0);
                ui.set_max_width(168.0);
                ui.label(
                    RichText::new(count.to_string())
                        .size(21.0)
                        .strong()
                        .color(color),
                );
                ui.add(egui::Label::new(RichText::new(label).size(11.5).color(TEXT_DIM)).wrap());
            });
        });
}

fn stress_state_label_ru(state: StressState) -> &'static str {
    match state {
        StressState::Idle => "не запускался",
        StressState::Running => "выполняется",
        StressState::Completed => "завершён по таймеру",
        StressState::Stopped => "остановлен",
        StressState::Failed => "ошибка запуска",
    }
}

fn fmt_opt_sample(value: Option<f32>) -> RichText {
    RichText::new(value.map_or_else(|| "—".into(), |v| format!("{v:.1}")))
        .size(12.0)
        .color(TEXT_DIM)
}

fn draw_series_chart(ui: &mut egui::Ui, title: &str, series: &[(&str, Color32, Vec<(f32, f32)>)]) {
    let non_empty: Vec<&(&str, Color32, Vec<(f32, f32)>)> = series
        .iter()
        .filter(|(_, _, points)| points.len() >= 2)
        .collect();
    if non_empty.is_empty() {
        return;
    }
    let width = ui.available_width().clamp(320.0, 1180.0);
    let height = 205.0;
    ui.label(RichText::new(title).size(14.0).strong().color(TEXT_DIM));
    let (response, painter) = ui.allocate_painter(egui::vec2(width, height), Sense::hover());
    let rect = response.rect.shrink2(egui::vec2(8.0, 4.0));
    painter.rect_filled(rect, CornerRadius::same(6), Color32::from_rgb(18, 26, 35));
    let plot = egui::Rect::from_min_max(
        rect.min + egui::vec2(52.0, 12.0),
        rect.max - egui::vec2(14.0, 24.0),
    );
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for (_, _, points) in &non_empty {
        for (x, y) in points {
            min_x = min_x.min(*x);
            max_x = max_x.max(*x);
            min_y = min_y.min(*y);
            max_y = max_y.max(*y);
        }
    }
    if !min_x.is_finite() || !min_y.is_finite() {
        return;
    }
    if (max_x - min_x).abs() < 0.5 {
        max_x = min_x + 1.0;
    }
    let pad = ((max_y - min_y) * 0.12).max(2.0);
    min_y -= pad;
    max_y += pad;
    if (max_y - min_y).abs() < 0.5 {
        max_y = min_y + 1.0;
    }
    for step in 0..=4 {
        let t = step as f32 / 4.0;
        let y = plot.bottom() - plot.height() * t;
        painter.line_segment(
            [egui::pos2(plot.left(), y), egui::pos2(plot.right(), y)],
            Stroke::new(1.0, Color32::from_rgb(37, 50, 64)),
        );
        painter.text(
            egui::pos2(plot.left() - 6.0, y),
            Align2::RIGHT_CENTER,
            format!("{:.0}", min_y + (max_y - min_y) * t),
            FontId::monospace(10.5),
            MUTED,
        );
    }
    for (index, (label, color, points)) in non_empty.iter().enumerate() {
        let mut last = None;
        for (x, y) in points {
            let px = plot.left() + ((*x - min_x) / (max_x - min_x)) * plot.width();
            let py = plot.bottom() - ((*y - min_y) / (max_y - min_y)) * plot.height();
            let pos = egui::pos2(px, py);
            if let Some(prev) = last {
                painter.line_segment([prev, pos], Stroke::new(2.1, *color));
            }
            last = Some(pos);
        }
        let legend_x = plot.left() + 10.0 + index as f32 * 112.0;
        let legend_y = rect.top() + 10.0;
        painter.line_segment(
            [
                egui::pos2(legend_x, legend_y),
                egui::pos2(legend_x + 20.0, legend_y),
            ],
            Stroke::new(3.0, *color),
        );
        painter.text(
            egui::pos2(legend_x + 25.0, legend_y),
            Align2::LEFT_CENTER,
            *label,
            FontId::proportional(11.5),
            TEXT_DIM,
        );
    }
    painter.text(
        egui::pos2(plot.left(), plot.bottom() + 6.0),
        Align2::LEFT_TOP,
        format!("{:.0} с", min_x),
        FontId::monospace(10.5),
        MUTED,
    );
    painter.text(
        egui::pos2(plot.right(), plot.bottom() + 6.0),
        Align2::RIGHT_TOP,
        format!("{:.0} с", max_x),
        FontId::monospace(10.5),
        MUTED,
    );
}
