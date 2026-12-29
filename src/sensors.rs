//! Live temperature / clock / power collection for the stress test.
//!
//! Priority: LibreHardwareMonitor (or OpenHardwareMonitor) WMI sensors, then
//! standard Windows WMI fallbacks. Every sensor is optional; absent hardware
//! or firmware support produces fewer columns, not an error dialog.

use std::time::{Duration, Instant};

use wmi::WMIConnection;

use crate::util::{wf64, wstr, wu64, WmiRow};

#[derive(Clone, Debug, Default)]
pub struct SensorReading {
    pub cpu_clock_mhz: Option<f32>,
    pub cpu_temp_c: Option<f32>,
    pub cpu_power_w: Option<f32>,
    pub gpu_clock_mhz: Option<f32>,
    pub gpu_temp_c: Option<f32>,
    pub gpu_usage_pct: Option<f32>,
    pub gpu_power_w: Option<f32>,
}

#[derive(Clone, Debug)]
struct LhmSensor {
    name: String,
    parent: String,
    identifier: String,
    kind: String,
    value: f32,
}

impl LhmSensor {
    fn text(&self) -> String {
        format!("{} {} {}", self.name, self.parent, self.identifier).to_ascii_lowercase()
    }
}

pub struct SensorReader {
    cim: Option<WMIConnection>,
    acpi: Option<WMIConnection>,
    lhm: Option<WMIConnection>,
    last_lhm_attempt: Instant,
    lhm_read_error_noted: bool,
    acpi_error_noted: bool,
    cpu_temp_noted: bool,
    lhm_connected: bool,
    lhm_attempts: u32,
    notes: Vec<String>,
}

impl SensorReader {
    pub fn new() -> Self {
        let mut notes = Vec::new();
        let cim = match WMIConnection::new() {
            Ok(con) => Some(con),
            Err(error) => {
                notes.push(format!("WMI CIMV2 недоступен для датчиков: {error}"));
                None
            }
        };
        let acpi = match WMIConnection::with_namespace_path("ROOT\\WMI") {
            Ok(con) => Some(con),
            Err(error) => {
                notes.push(format!(
                    "WMI ROOT\\WMI недоступен для ACPI-датчика: {error}"
                ));
                None
            }
        };
        let mut reader = Self {
            cim,
            acpi,
            lhm: None,
            // Try LHM immediately in the first read.
            last_lhm_attempt: Instant::now() - Duration::from_secs(60),
            lhm_read_error_noted: false,
            acpi_error_noted: false,
            cpu_temp_noted: false,
            lhm_connected: false,
            lhm_attempts: 0,
            notes,
        };
        reader.ensure_lhm();
        if reader.lhm_connected {
            reader.notes.push(
                "Температуры/частоты/мощность: LibreHardwareMonitor WMI (root\\LibreHardwareMonitor)."
                    .into(),
            );
        }
        reader
    }

    pub fn notes(&self) -> Vec<String> {
        self.notes.clone()
    }

    fn ensure_lhm(&mut self) {
        if self.lhm_connected {
            return;
        }
        // Retry quickly after startup (LHM may be launched right before the
        // stress test and take a few seconds to publish its WMI namespace),
        // then back off so a long test without LHM is not slowed by probes.
        let delay = match self.lhm_attempts {
            0 => Duration::ZERO,
            1 => Duration::from_secs(3),
            2 => Duration::from_secs(6),
            3 => Duration::from_secs(12),
            _ => Duration::from_secs(30),
        };
        if self.lhm_attempts > 0 && self.last_lhm_attempt.elapsed() < delay {
            return;
        }
        self.lhm_attempts = self.lhm_attempts.saturating_add(1);
        self.last_lhm_attempt = Instant::now();
        for namespace in ["ROOT\\LibreHardwareMonitor", "ROOT\\OpenHardwareMonitor"] {
            match WMIConnection::with_namespace_path(namespace) {
                Ok(con) => match con.raw_query::<WmiRow>(
                    "SELECT Identifier, Name, Parent, SensorType, Value FROM Sensor",
                ) {
                    Ok(rows) => {
                        let count = rows.len();
                        if count == 0 {
                            // The WMI namespace can exist before LHM has
                            // published its sensors. Treat an empty result as
                            // "not ready yet" and retry instead of caching a
                            // misleading "0 sensors" connection.
                            continue;
                        }
                        self.lhm = Some(con);
                        self.lhm_connected = true;
                        self.notes.retain(|note| !note.contains("WMI не обнаружен"));
                        self.notes.push(format!(
                            "Подключены датчики {namespace} ({} сенсоров).",
                            count
                        ));
                        return;
                    }
                    Err(error) => {
                        if !self.lhm_read_error_noted {
                            self.notes
                                .push(format!("{namespace}: запрос Sensor не удался: {error}"));
                            self.lhm_read_error_noted = true;
                        }
                    }
                },
                Err(_) => {
                    // Namespace simply not installed / monitor not running; silent by design.
                }
            }
        }
        if self.lhm_attempts >= 4
            && !self
                .notes
                .iter()
                .any(|note| note.contains("WMI не обнаружен"))
        {
            self.notes.push(
                "LibreHardwareMonitor/OpenHardwareMonitor WMI не обнаружен. Температура GPU, частота GPU и мощность без него обычно недоступны; можно положить и запустить LibreHardwareMonitor рядом с утилитой. Используются WMI-датчики Windows, если они отвечают."
                    .into(),
            );
        }
    }

    pub fn read(&mut self) -> SensorReading {
        self.ensure_lhm();
        let mut reading = SensorReading::default();

        if let Some(lhm) = &self.lhm {
            match lhm.raw_query::<WmiRow>(
                "SELECT Identifier, Name, Parent, SensorType, Value FROM Sensor",
            ) {
                Ok(rows) => {
                    let sensors = parse_lhm_sensors(&rows);
                    reading.cpu_temp_c = select_cpu_temperature(&sensors);
                    reading.gpu_temp_c = select_gpu_temperature(&sensors);
                    reading.cpu_clock_mhz = select_cpu_clock(&sensors);
                    reading.gpu_clock_mhz = select_gpu_clock(&sensors);
                    reading.gpu_usage_pct = select_gpu_load(&sensors);
                    reading.cpu_power_w = select_cpu_power(&sensors);
                    reading.gpu_power_w = select_gpu_power(&sensors);
                }
                Err(error) => {
                    if !self.lhm_read_error_noted {
                        self.notes.push(format!(
                            "Ошибка чтения датчиков LibreHardwareMonitor: {error}"
                        ));
                        self.lhm_read_error_noted = true;
                    }
                }
            }
        }

        // CPU clock fallback from Win32_Processor.
        if reading.cpu_clock_mhz.is_none() {
            if let Some(cim) = &self.cim {
                if let Ok(rows) = cim.raw_query::<WmiRow>(
                    "SELECT CurrentClockSpeed, MaxClockSpeed FROM Win32_Processor",
                ) {
                    let current = rows
                        .iter()
                        .filter_map(|row| wu64(row, "CurrentClockSpeed"))
                        .max()
                        .filter(|v| *v > 0)
                        .map(|v| v as f32);
                    reading.cpu_clock_mhz = current;
                }
            }
        }

        // ACPI thermal-zone fallback. Its reading is often coarse and can be a
        // motherboard zone rather than a CPU core; it is still useful.
        if reading.cpu_temp_c.is_none() {
            if let Some(acpi) = &self.acpi {
                match acpi.raw_query::<WmiRow>(
                    "SELECT InstanceName, CurrentTemperature FROM MSAcpi_ThermalZoneTemperature",
                ) {
                    Ok(rows) => {
                        let temps: Vec<f32> = rows
                            .iter()
                            .filter_map(|row| wu64(row, "CurrentTemperature"))
                            .filter_map(|raw| {
                                let celsius = raw as f32 / 10.0 - 273.15;
                                // Many desktop boards expose a meaningless
                                // 15-18 °C ACPI thermal zone. Such a reading is
                                // below any plausible live CPU temperature and
                                // must not be shown as a measurement.
                                (celsius > 25.0 && celsius < 130.0).then_some(celsius)
                            })
                            .collect();
                        reading.cpu_temp_c = temps.into_iter().reduce(f32::max);
                    }
                    Err(error) => {
                        if !self.acpi_error_noted {
                            self.notes.push(format!(
                                "ACPI-датчик MSAcpi_ThermalZoneTemperature недоступен ({error}); часто нужны права администратора или он не поддерживается прошивкой."
                            ));
                            self.acpi_error_noted = true;
                        }
                    }
                }
            }
        }

        reading.gpu_usage_pct = reading.gpu_usage_pct.map(|v| v.clamp(0.0, 100.0));
        reading.gpu_temp_c = reading.gpu_temp_c.filter(|v| *v > 0.0 && *v < 130.0);
        reading.cpu_temp_c = reading.cpu_temp_c.filter(|v| *v > 0.0 && *v < 130.0);
        if self.lhm_connected && reading.cpu_temp_c.is_none() && !self.cpu_temp_noted {
            self.notes.push(
                "Температура CPU недоступна: LHM 0.9.4 не отдаёт CPU-датчик на этой платформе, а запасное ACPI-значение ниже 25 °C отклонено как недостоверное. GPU-датчики при этом работают."
                    .into(),
            );
            self.cpu_temp_noted = true;
        }
        reading
    }
}

fn parse_lhm_sensors(rows: &[WmiRow]) -> Vec<LhmSensor> {
    rows.iter()
        .filter_map(|row| {
            let kind = wstr(row, "SensorType")?.to_ascii_lowercase();
            let value = wf64(row, "Value")? as f32;
            if !value.is_finite() {
                return None;
            }
            Some(LhmSensor {
                name: wstr(row, "Name").unwrap_or_default(),
                parent: wstr(row, "Parent").unwrap_or_default(),
                identifier: wstr(row, "Identifier").unwrap_or_default(),
                kind,
                value,
            })
        })
        .collect()
}

fn is_cpu(sensor: &LhmSensor) -> bool {
    let text = sensor.text();
    (text.contains("cpu") || text.contains("ryzen") || text.contains("intel"))
        && !text.contains("gpu")
}

fn is_gpu(sensor: &LhmSensor) -> bool {
    sensor.text().contains("gpu")
}

fn select_cpu_temperature(sensors: &[LhmSensor]) -> Option<f32> {
    let mut best: Option<(i32, f32)> = None;
    for sensor in sensors
        .iter()
        .filter(|s| s.kind == "temperature" && is_cpu(s))
    {
        let text = sensor.text();
        let name = sensor.name.to_ascii_lowercase();
        let score = if name.contains("cpu package") || name.contains("cpu (tctl/tdie)") {
            100
        } else if text.contains("tctl") || text.contains("tdie") {
            95
        } else if name.contains("core max") {
            90
        } else if name.contains("package") {
            80
        } else if name.contains("cpu") && !name.contains("core") {
            70
        } else if name.contains("core") {
            40
        } else {
            0
        };
        if score > 0 && sensor.value > 0.0 && sensor.value < 130.0 {
            if best.map_or(true, |(best_score, _)| score > best_score) {
                best = Some((score, sensor.value));
            }
        }
    }
    best.map(|(_, value)| value)
}

fn select_gpu_temperature(sensors: &[LhmSensor]) -> Option<f32> {
    let mut best: Option<(i32, f32)> = None;
    for sensor in sensors
        .iter()
        .filter(|s| s.kind == "temperature" && is_gpu(s))
    {
        let name = sensor.name.to_ascii_lowercase();
        let score = if name.contains("gpu core") || name == "gpu" {
            100
        } else if name.contains("hot spot") {
            85
        } else if name.contains("gpu") {
            60
        } else {
            0
        };
        if score > 0 && sensor.value > 0.0 && sensor.value < 130.0 {
            if best.map_or(true, |(best_score, _)| score > best_score) {
                best = Some((score, sensor.value));
            }
        }
    }
    best.map(|(_, value)| value)
}

fn select_cpu_clock(sensors: &[LhmSensor]) -> Option<f32> {
    let mut core_values = Vec::new();
    let mut fallback: Option<f32> = None;
    for sensor in sensors
        .iter()
        .filter(|s| s.kind == "clock" && is_cpu(s) && s.value > 0.0)
    {
        let name = sensor.name.to_ascii_lowercase();
        if name.starts_with("core #") || (name.contains("core") && !name.contains("effective")) {
            core_values.push(sensor.value);
        } else if name.contains("cpu") {
            fallback = Some(fallback.map_or(sensor.value, |old: f32| old.max(sensor.value)));
        }
    }
    if !core_values.is_empty() {
        Some(core_values.iter().sum::<f32>() / core_values.len() as f32)
    } else {
        fallback
    }
}

fn select_gpu_clock(sensors: &[LhmSensor]) -> Option<f32> {
    let mut best: Option<(i32, f32)> = None;
    for sensor in sensors
        .iter()
        .filter(|s| s.kind == "clock" && is_gpu(s) && s.value > 0.0)
    {
        let text = sensor.text();
        let name = sensor.name.to_ascii_lowercase();
        let score = if name.contains("gpu core") || name == "gpu" {
            100
        } else if name.contains("gpu") && (name.contains("clock") || text.contains("clock")) {
            60
        } else {
            0
        };
        if score > 0 && best.map_or(true, |(best_score, _)| score > best_score) {
            best = Some((score, sensor.value));
        }
    }
    best.map(|(_, value)| value)
}

fn select_gpu_load(sensors: &[LhmSensor]) -> Option<f32> {
    let mut best: Option<(i32, f32)> = None;
    for sensor in sensors.iter().filter(|s| s.kind == "load" && is_gpu(s)) {
        let name = sensor.name.to_ascii_lowercase();
        let score = if name.contains("gpu core") {
            100
        } else if name.contains("d3d") {
            80
        } else if name.contains("gpu") {
            60
        } else {
            0
        };
        if score > 0 && (0.0..=100.0).contains(&sensor.value) {
            if best.map_or(true, |(best_score, _)| score > best_score) {
                best = Some((score, sensor.value));
            }
        }
    }
    best.map(|(_, value)| value)
}

fn select_cpu_power(sensors: &[LhmSensor]) -> Option<f32> {
    let mut best: Option<(i32, f32)> = None;
    for sensor in sensors
        .iter()
        .filter(|s| s.kind == "power" && is_cpu(s) && s.value > 0.0)
    {
        let name = sensor.name.to_ascii_lowercase();
        let score = if name.contains("package") {
            100
        } else if name.contains("cpu") {
            60
        } else {
            0
        };
        if score > 0 && best.map_or(true, |(best_score, _)| score > best_score) {
            best = Some((score, sensor.value));
        }
    }
    best.map(|(_, value)| value)
}

fn select_gpu_power(sensors: &[LhmSensor]) -> Option<f32> {
    let mut best: Option<(i32, f32)> = None;
    for sensor in sensors
        .iter()
        .filter(|s| s.kind == "power" && is_gpu(s) && s.value > 0.0)
    {
        let name = sensor.name.to_ascii_lowercase();
        let score = if name.contains("package") || name.contains("gpu power") {
            100
        } else if name.contains("gpu") {
            60
        } else {
            0
        };
        if score > 0 && best.map_or(true, |(best_score, _)| score > best_score) {
            best = Some((score, sensor.value));
        }
    }
    best.map(|(_, value)| value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sensor(name: &str, parent: &str, id: &str, kind: &str, value: f32) -> LhmSensor {
        LhmSensor {
            name: name.into(),
            parent: parent.into(),
            identifier: id.into(),
            kind: kind.into(),
            value,
        }
    }

    #[test]
    fn prefers_package_temperature_and_averages_cores() {
        let list = vec![
            sensor(
                "Core #1",
                "Intel CPU",
                "/intelcpu/0/temperature/1",
                "temperature",
                70.0,
            ),
            sensor(
                "CPU Package",
                "Intel CPU",
                "/intelcpu/0/temperature/0",
                "temperature",
                83.0,
            ),
            sensor(
                "Core #1",
                "Intel CPU",
                "/intelcpu/0/clock/1",
                "clock",
                3500.0,
            ),
            sensor(
                "Core #2",
                "Intel CPU",
                "/intelcpu/0/clock/2",
                "clock",
                3700.0,
            ),
        ];
        assert_eq!(select_cpu_temperature(&list), Some(83.0));
        assert_eq!(select_cpu_clock(&list), Some(3600.0));
    }

    #[test]
    fn gpu_sensors_are_not_confused_with_cpu() {
        let list = vec![
            sensor(
                "CPU Package",
                "CPU",
                "/intelcpu/0/temperature/0",
                "temperature",
                73.0,
            ),
            sensor(
                "GPU Core",
                "RTX",
                "/gpu-nvidia/0/temperature/0",
                "temperature",
                66.0,
            ),
            sensor("GPU Core", "RTX", "/gpu-nvidia/0/clock/0", "clock", 1800.0),
            sensor("GPU Core", "RTX", "/gpu-nvidia/0/load/0", "load", 98.0),
            sensor("GPU Power", "RTX", "/gpu-nvidia/0/power/0", "power", 140.0),
        ];
        assert_eq!(select_gpu_temperature(&list), Some(66.0));
        assert_eq!(select_gpu_clock(&list), Some(1800.0));
        assert_eq!(select_gpu_load(&list), Some(98.0));
        assert_eq!(select_gpu_power(&list), Some(140.0));
        assert_eq!(select_cpu_temperature(&list), Some(73.0));
    }

    #[test]
    fn missing_sensors_mean_none_not_zero() {
        assert_eq!(select_cpu_temperature(&[]), None);
        assert_eq!(select_gpu_clock(&[]), None);
    }
}
