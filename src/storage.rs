//! S.M.A.R.T. collection through an adjacent smartctl.exe. Whenever possible
//! smartctl is asked for JSON (`--json`); its bit-mask exit status is treated
//! as data because smartctl sets bits for preserved warnings on healthy disks.

use std::collections::HashSet;
use std::time::Duration;

use serde_json::Value;
use wmi::WMIConnection;

use crate::model::{PhysicalDisk, SmartDevice, StorageInfo};
use crate::util::{find_tool, run_capture_timeout, wstr, wu64, CmdOutput, WmiRow};

const EXIT_BIT_TEXT: [&str; 8] = [
    "smartctl: ошибка разбора командной строки",
    "smartctl: не удалось открыть устройство",
    "smartctl: команда SMART/health завершилась ошибкой",
    "smartctl: диск сообщает FAILING",
    "smartctl: атрибут pre-fail на пороге",
    "smartctl: атрибут в прошлом был ниже порога",
    "smartctl: в журнале ошибок есть записи",
    "smartctl: в журнале self-test есть ошибки",
];

pub fn collect() -> StorageInfo {
    let mut out = StorageInfo::default();
    collect_physical_disks(&mut out);

    let Some(tool) = find_tool(
        &["smartctl.exe"],
        &["smartmontools\\bin", "smartmontools", "smartctl"],
    ) else {
        out.notes.push(
            "smartctl.exe не найден рядом с LaptopCheck. Положите smartmontools (smartctl.exe) в папку утилиты или в подпапку smartmontools\\bin — появится HEALTH, температура, часы работы и TBW. Список физических дисков ниже всё равно доступен."
                .into(),
        );
        return out;
    };
    out.smartctl_path = Some(tool.display().to_string());

    if let Ok(version) = run_capture_timeout(&tool, &["--version"], Duration::from_secs(12)) {
        out.smartctl_version = version
            .stdout_text()
            .lines()
            .next()
            .map(|line| line.trim().to_string())
            .filter(|line| !line.is_empty());
    } else {
        out.errors
            .push("Не удалось получить версию smartctl.exe".into());
    }

    let scan_args = ["--scan-open", "--json"];
    let scan = match run_capture_timeout(&tool, &scan_args, Duration::from_secs(35)) {
        Ok(output) => output,
        Err(error) => {
            out.errors
                .push(format!("smartctl --scan-open --json: {error}"));
            return out;
        }
    };
    let scan_text = scan.stdout_text();
    let scan_json: Value = match serde_json::from_str(scan_text.trim()) {
        Ok(value) => value,
        Err(error) => {
            out.errors.push(format!(
                "smartctl --scan-open --json вернул не JSON ({error}); код выхода {:?}, stderr: {}",
                scan.status_code,
                abbreviate(scan.stderr_text().trim(), 400)
            ));
            out.notes.push(
                "Проверьте, что используется smartctl.exe из smartmontools 7.x или новее.".into(),
            );
            return out;
        }
    };
    let exit_messages = smartctl_exit_messages(&scan_json);
    if !exit_messages.is_empty() {
        out.notes.extend(exit_messages.iter().cloned());
    }

    let mut scan_devices: Vec<(String, String)> = Vec::new();
    if let Some(list) = scan_json.get("devices").and_then(Value::as_array) {
        for item in list {
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .or_else(|| item.get("info_name").and_then(Value::as_str))
                .unwrap_or("")
                .trim()
                .to_string();
            if name.is_empty() {
                continue;
            }
            let device_type = item
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            scan_devices.push((name, device_type));
        }
    }
    // Some smartctl builds write the device list even when exit status has bit 1.
    if scan_devices.is_empty() {
        out.notes.push(
            "smartctl не вернул ни одного устройства. Запустите программу от имени администратора; для RAID/Intel RST может понадобиться параметр -d csmi или режим AHCI в BIOS."
                .into(),
        );
        return out;
    }

    let mut seen = HashSet::new();
    for (name, device_type) in scan_devices {
        if !seen.insert(name.clone()) {
            continue;
        }
        let args = smartctl_args(&name, &device_type);
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        match run_capture_timeout(&tool, &arg_refs, Duration::from_secs(40)) {
            Ok(output) => out.devices.push(parse_smart_output(&name, &output)),
            Err(error) => out.devices.push(SmartDevice {
                device: name,
                messages: vec![format!("Не удалось опросить устройство: {error}")],
                ..SmartDevice::default()
            }),
        }
    }
    out
}

fn smartctl_args(name: &str, device_type: &str) -> Vec<String> {
    let mut args = vec!["--json".to_string(), "-a".to_string()];
    if !device_type.is_empty() && !device_type.eq_ignore_ascii_case("auto") {
        args.push("-d".into());
        args.push(device_type.to_string());
    }
    args.push(name.to_string());
    args
}

fn abbreviate(text: &str, max_chars: usize) -> String {
    let mut result: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        result.push('…');
    }
    result
}

fn smartctl_exit_messages(json: &Value) -> Vec<String> {
    let status = json
        .pointer("/smartctl/exit_status")
        .and_then(value_u64)
        .unwrap_or(0);
    let mut messages = Vec::new();
    for (bit, text) in EXIT_BIT_TEXT.iter().enumerate() {
        if status & (1u64 << bit) != 0 {
            messages.push((*text).to_string());
        }
    }
    if let Some(list) = json.pointer("/smartctl/messages").and_then(Value::as_array) {
        for message in list {
            if let Some(text) = message.get("string").and_then(Value::as_str) {
                let severity = message
                    .get("severity")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let line = if severity.is_empty() {
                    text.trim().to_string()
                } else {
                    format!("[{}] {}", severity.trim(), text.trim())
                };
                if !line.is_empty() && !messages.iter().any(|m| m == &line) {
                    messages.push(abbreviate(&line, 280));
                }
            }
        }
    }
    messages
}

fn value_u64(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_i64().and_then(|v| u64::try_from(v).ok()))
        .or_else(|| {
            value
                .as_f64()
                .filter(|v| v.is_finite() && *v >= 0.0)
                .map(|v| v as u64)
        })
        .or_else(|| value.as_str().and_then(|v| v.trim().parse::<u64>().ok()))
}

fn value_f64(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|v| v.trim().parse::<f64>().ok()))
}

fn value_str(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn parse_smart_output(requested_name: &str, output: &CmdOutput) -> SmartDevice {
    let text = output.stdout_text();
    let json: Value = match serde_json::from_str(text.trim()) {
        Ok(value) => value,
        Err(error) => {
            let stderr = output.stderr_text();
            return SmartDevice {
                device: requested_name.to_string(),
                messages: vec![format!(
                    "smartctl вернул не JSON ({error}); код выхода {:?}. {}",
                    output.status_code,
                    abbreviate(stderr.trim(), 400)
                )],
                ..SmartDevice::default()
            };
        }
    };

    let device_obj = json.get("device");
    let device_name = value_str(device_obj.and_then(|d| d.get("name")))
        .or_else(|| value_str(device_obj.and_then(|d| d.get("info_name"))))
        .unwrap_or_else(|| requested_name.to_string());
    let mut device = SmartDevice {
        device: device_name,
        info_name: value_str(device_obj.and_then(|d| d.get("info_name"))),
        device_type: value_str(device_obj.and_then(|d| d.get("type"))),
        protocol: value_str(device_obj.and_then(|d| d.get("protocol"))),
        model: value_str(json.get("model_name")).or_else(|| value_str(json.get("scsi_model_name"))),
        family: value_str(json.get("model_family")),
        serial: value_str(json.get("serial_number")),
        firmware: value_str(json.get("firmware_version")),
        capacity_bytes: json.pointer("/user_capacity/bytes").and_then(value_u64),
        rotation_rate: json
            .get("rotation_rate")
            .and_then(value_u64)
            .map(|v| v as u32),
        health_passed: json
            .pointer("/smart_status/passed")
            .and_then(Value::as_bool),
        temperature_c: json.pointer("/temperature/current").and_then(value_f64),
        power_on_hours: json.pointer("/power_on_time/hours").and_then(value_u64),
        messages: smartctl_exit_messages(&json),
        ..SmartDevice::default()
    };

    if let Some(nvme) = json.get("nvme_smart_health_information_log").and_then(|v| {
        v.as_object()
            .map(|_| v)
            .or_else(|| v.as_array().and_then(|a| a.first()))
    }) {
        device.temperature_c = device
            .temperature_c
            .or_else(|| nvme.get("temperature").and_then(value_f64));
        device.power_on_hours = device
            .power_on_hours
            .or_else(|| nvme.get("power_on_hours").and_then(value_u64));
        device.percentage_used = nvme
            .get("percentage_used")
            .and_then(value_u64)
            .map(|v| v.min(255) as u8);
        device.available_spare = nvme
            .get("available_spare")
            .and_then(value_u64)
            .map(|v| v.min(255) as u8);
        device.spare_threshold = nvme
            .get("available_spare_threshold")
            .and_then(value_u64)
            .map(|v| v.min(255) as u8);
        device.media_errors = nvme.get("media_errors").and_then(value_u64);
        device.unsafe_shutdowns = nvme.get("unsafe_shutdowns").and_then(value_u64);
        device.power_cycles = nvme.get("power_cycles").and_then(value_u64);
        device.critical_warning = nvme.get("critical_warning").and_then(value_u64);
        if let Some(units) = nvme.get("data_units_written").and_then(value_u64) {
            // One NVMe data unit is 1000 * 512 bytes (512,000 bytes).
            device.tbw_bytes = Some(units.saturating_mul(512_000));
        }
    }

    if let Some(table) = json
        .pointer("/ata_smart_attributes/table")
        .and_then(Value::as_array)
    {
        for attr in table {
            let id = attr.get("id").and_then(value_u64).unwrap_or(0) as u16;
            let raw_value = attr.pointer("/raw/value").and_then(value_u64);
            let raw_string = value_str(attr.pointer("/raw/string"));
            match id {
                5 => device.reallocated_sectors = raw_value,
                9 => {
                    if device.power_on_hours.is_none() {
                        device.power_on_hours = raw_value;
                    }
                }
                194 => {
                    if device.temperature_c.is_none() {
                        device.temperature_c = raw_value.map(|v| v as f64);
                    }
                }
                241 => {
                    if device.tbw_bytes.is_none() {
                        if let Some(lba) = raw_value.or_else(|| {
                            raw_string
                                .as_deref()
                                .and_then(|s| s.split_whitespace().next())
                                .and_then(|s| s.parse::<u64>().ok())
                        }) {
                            // SATA Total_LBAs_Written is expressed in 512-byte sectors.
                            device.tbw_bytes = Some(lba.saturating_mul(512));
                            device.tbw_is_estimate = true;
                        }
                    }
                }
                246 if device.tbw_bytes.is_none() => {
                    if let Some(lba) = raw_value {
                        device.tbw_bytes = Some(lba.saturating_mul(512));
                        device.tbw_is_estimate = true;
                    }
                }
                0 => {}
                _ => {}
            }
        }
    }

    if let Some(stderr) = Some(output.stderr_text()).filter(|s| !s.trim().is_empty()) {
        let line = format!("stderr: {}", abbreviate(stderr.trim(), 240));
        if !device.messages.iter().any(|m| m == &line) {
            device.messages.push(line);
        }
    }
    device
}

fn collect_physical_disks(out: &mut StorageInfo) {
    let Ok(con) = WMIConnection::new() else {
        out.errors
            .push("WMI недоступен: не удалось перечислить Win32_DiskDrive".into());
        return;
    };
    let query = "SELECT Index, Model, SerialNumber, Size, InterfaceType, MediaType, Status, PNPDeviceID FROM Win32_DiskDrive";
    match con.raw_query::<WmiRow>(query) {
        Ok(rows) => {
            for row in &rows {
                out.physical_disks.push(PhysicalDisk {
                    index: wu64(row, "Index").map(|v| v as u32),
                    model: wstr(row, "Model"),
                    serial: wstr(row, "SerialNumber"),
                    size_bytes: wu64(row, "Size"),
                    interface: wstr(row, "InterfaceType"),
                    media_type: wstr(row, "MediaType"),
                    status: wstr(row, "Status"),
                    pnp_id: wstr(row, "PNPDeviceID"),
                });
            }
        }
        Err(error) => out.errors.push(format!("Win32_DiskDrive: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nvme_json() {
        let json = r#"{
          "smartctl": {"exit_status": 0},
          "device": {"name": "/dev/nvme0", "info_name": "/dev/nvme0", "type": "nvme", "protocol": "NVMe"},
          "model_name": "Test NVMe", "serial_number": "S1", "user_capacity": {"bytes": 512110190592},
          "smart_status": {"passed": true}, "temperature": {"current": 41},
          "power_on_time": {"hours": 1234},
          "nvme_smart_health_information_log": {"percentage_used": 7,
            "data_units_written": 2000000, "media_errors": 0, "unsafe_shutdowns": 3}
        }"#;
        let output = CmdOutput {
            status_code: Some(0),
            stdout: json.as_bytes().to_vec(),
            stderr: vec![],
        };
        let d = parse_smart_output("/dev/nvme0", &output);
        assert_eq!(d.model.as_deref(), Some("Test NVMe"));
        assert_eq!(d.health_passed, Some(true));
        assert_eq!(d.percentage_used, Some(7));
        assert_eq!(d.tbw_bytes, Some(1_024_000_000_000));
        assert_eq!(d.temperature_c, Some(41.0));
    }

    #[test]
    fn parses_ata_attributes() {
        let json = r#"{
          "device": {"name": "/dev/sda"}, "model_name": "Test SSD",
          "smart_status": {"passed": true},
          "ata_smart_attributes": {"table": [
            {"id": 5, "raw": {"value": 0}}, {"id": 9, "raw": {"value": 777}},
            {"id": 194, "raw": {"value": 35}}, {"id": 241, "raw": {"value": 1000000}}
          ]}
        }"#;
        let output = CmdOutput {
            status_code: Some(0),
            stdout: json.as_bytes().to_vec(),
            stderr: vec![],
        };
        let d = parse_smart_output("/dev/sda", &output);
        assert_eq!(d.power_on_hours, Some(777));
        assert_eq!(d.temperature_c, Some(35.0));
        assert_eq!(d.tbw_bytes, Some(512_000_000));
        assert!(d.tbw_is_estimate);
    }

    #[test]
    fn garbage_output_becomes_an_error_message() {
        let output = CmdOutput {
            status_code: Some(1),
            stdout: b"not json".to_vec(),
            stderr: b"denied".to_vec(),
        };
        let d = parse_smart_output("/dev/sda", &output);
        assert!(d.model.is_none());
        assert!(d.messages[0].contains("не JSON"));
    }
}
