//! Live USB device tracking. WM_DEVICECHANGE would require subclassing the
//! eframe/winit window; WMI polling (explicitly allowed for this utility) is
//! simpler and gives device names as well as arrival/removal events.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use chrono::Local;
use wmi::WMIConnection;

use crate::util::{wstr, WmiRow};

const POLL_INTERVAL: Duration = Duration::from_millis(1400);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsbDevice {
    pub id: String,
    pub name: String,
    pub status: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsbChange {
    Connected,
    Disconnected,
}

#[derive(Clone, Debug)]
pub struct UsbEvent {
    pub time_text: String,
    pub change: UsbChange,
    pub device: UsbDevice,
}

pub enum UsbMsg {
    /// Full current device list, with zero or more changes that produced it.
    Update {
        devices: Vec<UsbDevice>,
        events: Vec<UsbEvent>,
    },
    Error(String),
}

pub struct UsbMonitor {
    stop: Arc<AtomicBool>,
    pub rx: Receiver<UsbMsg>,
    join: Option<JoinHandle<()>>,
}

impl Drop for UsbMonitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

pub fn start() -> UsbMonitor {
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();
    let worker_stop = stop.clone();
    let join = thread::Builder::new()
        .name("usb-wmi-monitor".into())
        .spawn(move || worker(worker_stop, tx))
        .ok();
    if join.is_none() {
        // A failed thread spawn should still leave the GUI with a useful note.
        let (fallback_tx, fallback_rx) = mpsc::channel();
        let _ = fallback_tx.send(UsbMsg::Error(
            "Не удалось запустить фоновый монитор USB-портов.".into(),
        ));
        return UsbMonitor {
            stop,
            rx: fallback_rx,
            join: None,
        };
    }
    UsbMonitor { stop, rx, join }
}

fn worker(stop: Arc<AtomicBool>, tx: Sender<UsbMsg>) {
    let query = "SELECT PNPDeviceID, Name, Description, Status FROM Win32_PnPEntity WHERE PNPDeviceID LIKE 'USB%' OR PNPDeviceID LIKE 'USBSTOR%'";
    let mut previous: Option<BTreeMap<String, UsbDevice>> = None;
    let mut last_error: Option<String> = None;
    let mut connection: Option<WMIConnection> = None;

    while !stop.load(Ordering::SeqCst) {
        if connection.is_none() {
            connection = WMIConnection::new().ok();
        }
        let outcome = match &connection {
            Some(con) => con.raw_query::<WmiRow>(query),
            None => {
                // Retry opening WMI; keep the message stable to avoid spam.
                if last_error.is_none() {
                    last_error = Some(
                        "WMI недоступен: мониторинг USB-портов ожидает восстановления WMI.".into(),
                    );
                    let _ = tx.send(UsbMsg::Error(last_error.clone().unwrap_or_default()));
                }
                thread::sleep(Duration::from_secs(3));
                continue;
            }
        };
        match outcome {
            Ok(rows) => {
                last_error = None;
                let now = Local::now().format("%H:%M:%S").to_string();
                let current = map_rows(&rows);
                let mut events = Vec::new();
                if let Some(previous) = &previous {
                    for (id, device) in &current {
                        if !previous.contains_key(id) {
                            events.push(UsbEvent {
                                time_text: now.clone(),
                                change: UsbChange::Connected,
                                device: device.clone(),
                            });
                        }
                    }
                    for (id, device) in previous {
                        if !current.contains_key(id) {
                            events.push(UsbEvent {
                                time_text: now.clone(),
                                change: UsbChange::Disconnected,
                                device: device.clone(),
                            });
                        }
                    }
                }
                let devices: Vec<UsbDevice> = current.values().cloned().collect();
                previous = Some(current);
                let _ = tx.send(UsbMsg::Update { devices, events });
            }
            Err(error) => {
                let message = format!("Ошибка опроса USB-устройств через WMI: {error}");
                if last_error.as_deref() != Some(message.as_str()) {
                    last_error = Some(message.clone());
                    let _ = tx.send(UsbMsg::Error(message));
                }
                connection = None;
            }
        }
        // Sleep in small slices so closing the GUI is not delayed.
        let until = std::time::Instant::now() + POLL_INTERVAL;
        while std::time::Instant::now() < until && !stop.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(100));
        }
    }
}

fn map_rows(rows: &[WmiRow]) -> BTreeMap<String, UsbDevice> {
    let mut map = BTreeMap::new();
    for row in rows {
        let Some(id) = wstr(row, "PNPDeviceID") else {
            continue;
        };
        let name = wstr(row, "Name")
            .or_else(|| wstr(row, "Description"))
            .unwrap_or_else(|| id.clone());
        let device = UsbDevice {
            id: id.clone(),
            name,
            status: wstr(row, "Status").unwrap_or_default(),
        };
        map.insert(id, device);
    }
    map
}
