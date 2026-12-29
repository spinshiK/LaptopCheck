#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod audio;
mod battery;
mod bitlocker;
mod camera;
mod events;
mod hardware;
mod keyboard;
mod memcheck;
mod model;
mod occt;
mod performance;
mod report;
mod scan;
mod sensors;
mod storage;
mod stress;
mod usb;
mod util;

use std::path::PathBuf;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        print_usage();
        return;
    }
    if let Some(position) = args
        .iter()
        .position(|arg| arg == "--headless" || arg == "--report")
    {
        let path = args
            .get(position + 1)
            .filter(|arg| !arg.starts_with("--"))
            .map(PathBuf::from)
            .unwrap_or_else(util::default_report_path);
        let code = headless_report(&path);
        std::process::exit(code);
    }

    let native_options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("LaptopCheck — диагностика компьютера")
            .with_inner_size([1280.0, 690.0])
            .with_min_inner_size([1000.0, 600.0]),
        centered: true,
        ..Default::default()
    };
    let result = eframe::run_native(
        "LaptopCheck",
        native_options,
        Box::new(|cc| Ok(Box::new(app::DiagApp::new(cc)))),
    );
    if let Err(error) = result {
        fatal_message(&format!(
            "Не удалось запустить графический интерфейс LaptopCheck:\n{error}\n\nПроверьте драйвер видеокарты/OpenGL. Для сбора отчёта без GUI можно запустить:\nLaptopCheck.exe --headless report.html"
        ));
    }
}

fn print_usage() {
    println!("LaptopCheck 0.6.0 — портативная диагностика компьютера\n\nИспользование:\n  LaptopCheck.exe                         запустить GUI\n  LaptopCheck.exe --headless [file.html]  собрать автоматический отчёт без окна\n  LaptopCheck.exe --report file.html      то же, что --headless\n\nНеобязательные помощники рядом с EXE:\n  smartctl.exe (smartmontools), FurMark_GUI.exe / furmark.exe / HeavyLoad.exe,\n  LibreHardwareMonitor.exe, MemoryTests\\memtest_vulkan.exe (проверка VRAM).\n\nОтчёт по умолчанию: Документы\\LaptopCheck\\LaptopCheck_ГГГГММДД_ЧЧММСС.html\nЛоги стресс-теста:    Документы\\LaptopCheck\\logs\\stress_ГГГГММДД_ЧЧММСС.csv\nЛоги VRAM:            Документы\\LaptopCheck\\logs\\memtest\\memtest_vulkan_*.log\nЕсли папка «Документы» недоступна для записи, автоматически выбирается\nрезервная доступная папка рядом с EXE, в LOCALAPPDATA или TEMP.");
}

/// Headless mode is useful for validating collectors on a new machine and for
/// producing a report if OpenGL is unavailable. Interactive results are absent
/// by design (nobody performed them), which the report clearly marks.
fn headless_report(path: &std::path::Path) -> i32 {
    let receiver = scan::start();
    let mut diag = model::Diagnostics::default();
    while let Ok(message) = receiver.recv() {
        match message {
            scan::ScanMsg::Progress(text) => eprintln!("{text}"),
            scan::ScanMsg::Finished(finished) => {
                diag = finished;
                break;
            }
        }
    }
    let manual = model::ManualResults::default();
    let stress_report = model::StressReport::default();
    let mem_report = memcheck::MemReport::default();
    let extras = report::ReportExtras {
        manual: &manual,
        stress: &stress_report,
        mem: &mem_report,
        device: model::DeviceKind::detect(&diag),
        usb_devices: &[],
        usb_events: &[],
        usb_error: Some("В режиме --headless USB-монитор не запускался."),
        usb_started_at: "",
    };
    match report::save(&diag, &extras, path) {
        Ok(()) => {
            eprintln!("HTML-отчёт сохранён: {}", path.display());
            0
        }
        Err(error) => {
            eprintln!("Ошибка: {error}");
            2
        }
    }
}

fn fatal_message(message: &str) {
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
        let text: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
        let caption: Vec<u16> = "LaptopCheck — ошибка запуска"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            MessageBoxW(
                None,
                PCWSTR(text.as_ptr()),
                PCWSTR(caption.as_ptr()),
                MB_OK | MB_ICONERROR,
            );
        }
    }
    #[cfg(not(windows))]
    eprintln!("{message}");
}
