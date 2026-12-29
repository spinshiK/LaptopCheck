//! Background orchestration of all automatic collectors.

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Instant;

use chrono::Local;

use crate::model::Diagnostics;
use crate::{battery, bitlocker, events, hardware, storage};

pub enum ScanMsg {
    Progress(String),
    Finished(Diagnostics),
}

pub fn start() -> Receiver<ScanMsg> {
    let (tx, rx) = mpsc::channel();
    let worker_tx = tx.clone();
    if let Err(error) = thread::Builder::new()
        .name("diagnostic-scan".into())
        .spawn(move || run(worker_tx))
    {
        let _ = tx.send(ScanMsg::Progress(format!(
            "Не удалось запустить фоновый сбор диагностики: {error}"
        )));
        let _ = tx.send(ScanMsg::Finished(Diagnostics::default()));
    }
    rx
}

fn run(tx: Sender<ScanMsg>) {
    let started = Instant::now();
    let mut diag = Diagnostics::default();

    let _ = tx.send(ScanMsg::Progress(
        "Инвентаризация: WMI (ноутбук, BIOS, CPU, ОЗУ, GPU), sysinfo и EDID из реестра…".into(),
    ));
    let mut hardware_errors = Vec::new();
    diag.hardware = hardware::collect(&mut hardware_errors);

    let _ = tx.send(ScanMsg::Progress(
        "Диски: Win32_DiskDrive и S.M.A.R.T. через smartctl --json…".into(),
    ));
    diag.storage = storage::collect();

    let _ = tx.send(ScanMsg::Progress(
        "Батарея: Design Capacity / Full Charge Capacity, циклы и питание…".into(),
    ));
    diag.battery = battery::collect();

    let _ = tx.send(ScanMsg::Progress(
        "Журналы Windows: ошибки и критические события System/Application за 30 дней…".into(),
    ));
    diag.events = events::collect();

    let _ = tx.send(ScanMsg::Progress(
        "BitLocker: статус томов через WMI…".into(),
    ));
    diag.bitlocker = bitlocker::collect();

    diag.scanned_at = Some(Local::now());
    diag.elapsed_ms = started.elapsed().as_millis();
    let _ = tx.send(ScanMsg::Finished(diag));
}
