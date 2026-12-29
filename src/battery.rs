//! Battery wear: capacities and cycle count come from the ACPI battery WMI
//! classes (root\wmi), with Win32_Battery and GetSystemPowerStatus as
//! fallbacks. Missing batteries simply produce a note, never a failure.

use wmi::WMIConnection;

use crate::model::{BatteryEntry, BatteryInfo};
use crate::util::{wbool, wstr, wu64, WmiRow};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

pub fn collect() -> BatteryInfo {
    let mut out = BatteryInfo::default();
    let mut wmi_had_success = false;

    let wmi = match WMIConnection::with_namespace_path("ROOT\\WMI") {
        Ok(con) => Some(con),
        Err(error) => {
            out.errors
                .push(format!("WMI ROOT\\WMI недоступен: {error}"));
            None
        }
    };

    let static_rows = query(&wmi, "SELECT DeviceName, ManufactureName, SerialNumber, DesignedCapacity, Chemistry, CycleCount, InstanceName, DesignedVoltage FROM BatteryStaticData", &mut out, &mut wmi_had_success);
    let full_rows = query(
        &wmi,
        "SELECT FullChargedCapacity, InstanceName FROM BatteryFullChargedCapacity",
        &mut out,
        &mut wmi_had_success,
    );
    let cycle_rows = query(
        &wmi,
        "SELECT CycleCount, InstanceName FROM BatteryCycleCount",
        &mut out,
        &mut wmi_had_success,
    );
    let status_rows = query(&wmi, "SELECT Charging, Discharging, PowerOnline, RemainingCapacity, Voltage, InstanceName FROM BatteryStatus", &mut out, &mut wmi_had_success);

    for (index, row) in static_rows.iter().enumerate() {
        let key = instance_key(row);
        let full_row = matched(&full_rows, &key, index);
        let cycle_row = matched(&cycle_rows, &key, index);
        let status_row = matched(&status_rows, &key, index);
        let design = meaningful_capacity(wu64(row, "DesignedCapacity"));
        let full = full_row.and_then(|r| meaningful_capacity(wu64(r, "FullChargedCapacity")));
        let (wear, health) = wear_and_health(design, full);
        let name = wstr(row, "DeviceName").unwrap_or_else(|| format!("Батарея {}", index + 1));
        let chemistry_code = wu64(row, "Chemistry").map(|v| v as u32);
        out.batteries.push(BatteryEntry {
            name,
            manufacturer: wstr(row, "ManufactureName"),
            serial: wstr(row, "SerialNumber"),
            chemistry: chemistry_code.map(chemistry_name),
            design_mwh: design,
            full_mwh: full,
            wear_pct: wear,
            health_pct: health,
            cycle_count: cycle_row
                .and_then(|r| wu64(r, "CycleCount"))
                .or_else(|| wu64(row, "CycleCount"))
                .map(|v| v as u32),
            charge_pct: None,
            charging: status_row.and_then(|r| wbool(r, "Charging")),
            discharging: status_row.and_then(|r| wbool(r, "Discharging")),
            power_online: status_row.and_then(|r| wbool(r, "PowerOnline")),
            remaining_mwh: status_row
                .and_then(|r| meaningful_capacity(wu64(r, "RemainingCapacity"))),
            voltage_mv: status_row
                .and_then(|r| wu64(r, "Voltage"))
                .filter(|v| *v > 0),
        });
    }

    // Legacy Win32_Battery is also useful for the charge percentage and works
    // when the ACPI classes are partly unavailable.
    if let Ok(con) = WMIConnection::new() {
        match con.raw_query::<WmiRow>(
            "SELECT Name, DeviceID, EstimatedChargeRemaining, BatteryStatus FROM Win32_Battery",
        ) {
            Ok(rows) if !rows.is_empty() => {
                wmi_had_success = true;
                for (index, row) in rows.iter().enumerate() {
                    let percent = wu64(row, "EstimatedChargeRemaining")
                        .map(|v| v as f64)
                        .filter(|v| *v <= 100.0);
                    let status_code = wu64(row, "BatteryStatus").unwrap_or(0) as u32;
                    if let Some(entry) = out.batteries.get_mut(index) {
                        entry.charge_pct = percent;
                        if entry.charging.is_none() {
                            entry.charging = matches!(status_code, 6..=9).then_some(true);
                        }
                    } else {
                        let name = wstr(row, "Name")
                            .or_else(|| wstr(row, "DeviceID"))
                            .unwrap_or_else(|| format!("Батарея {}", index + 1));
                        let full_row = matched(&full_rows, "", index);
                        let full = full_row
                            .and_then(|r| meaningful_capacity(wu64(r, "FullChargedCapacity")));
                        out.batteries.push(BatteryEntry {
                            name,
                            full_mwh: full,
                            charge_pct: percent,
                            charging: matches!(status_code, 6..=9).then_some(true),
                            ..BatteryEntry::default()
                        });
                    }
                }
            }
            Ok(_) => {}
            Err(error) => out.errors.push(format!("Win32_Battery: {error}")),
        }
    }

    // Attach design capacity when BatteryStaticData did not pair up but
    // BatteryFullChargedCapacity existed (rare firmware layout).
    if out.batteries.is_empty() && !full_rows.is_empty() {
        for (index, row) in full_rows.iter().enumerate() {
            let full = meaningful_capacity(wu64(row, "FullChargedCapacity"));
            let status_row = matched(&status_rows, &instance_key(row), index);
            out.batteries.push(BatteryEntry {
                name: format!("Батарея {}", index + 1),
                full_mwh: full,
                charging: status_row.and_then(|r| wbool(r, "Charging")),
                discharging: status_row.and_then(|r| wbool(r, "Discharging")),
                power_online: status_row.and_then(|r| wbool(r, "PowerOnline")),
                remaining_mwh: status_row
                    .and_then(|r| meaningful_capacity(wu64(r, "RemainingCapacity"))),
                voltage_mv: status_row
                    .and_then(|r| wu64(r, "Voltage"))
                    .filter(|v| *v > 0),
                ..BatteryEntry::default()
            });
        }
    }

    if let Some(entry) = out.batteries.first_mut() {
        if entry.charge_pct.is_none() {
            if let (Some(remaining), Some(full)) = (entry.remaining_mwh, entry.full_mwh) {
                if full > 0 {
                    entry.charge_pct =
                        Some((remaining as f64 / full as f64 * 100.0).clamp(0.0, 100.0));
                }
            }
        }
    }

    unsafe {
        let mut status = SYSTEM_POWER_STATUS::default();
        if GetSystemPowerStatus(&mut status).is_ok() {
            out.ac_online = match status.ACLineStatus {
                0 => Some(false),
                1 => Some(true),
                _ => None,
            };
            let no_battery = status.BatteryFlag & 128 != 0 || status.BatteryFlag == 255;
            if !no_battery && status.BatteryLifePercent <= 100 {
                out.system_percent = Some(status.BatteryLifePercent);
                if out.batteries.len() == 1 && out.batteries[0].charge_pct.is_none() {
                    out.batteries[0].charge_pct = Some(status.BatteryLifePercent as f64);
                }
            }
            if no_battery && out.batteries.is_empty() {
                out.notes.push("Windows не видит ни одной батареи (нет ACPI-батареи, виртуальная машина или батарея отключена в BIOS).".into());
            }
        }
    }

    if out.batteries.is_empty() && wmi_had_success && out.notes.is_empty() {
        out.notes.push("Батарея не обнаружена: классы ACPI-батареи существуют, но не вернули ни одного устройства.".into());
    }
    for entry in &mut out.batteries {
        if entry.design_mwh.is_none() || entry.full_mwh.is_none() {
            out.notes.push(format!(
                "Для «{}» прошивка не сообщила Design Capacity и/или Full Charge Capacity; процент износа честно не рассчитывается.",
                entry.name
            ));
        }
    }
    out
}

fn query(
    con: &Option<WMIConnection>,
    wql: &str,
    out: &mut BatteryInfo,
    had_success: &mut bool,
) -> Vec<WmiRow> {
    let Some(con) = con else {
        return Vec::new();
    };
    match con.raw_query::<WmiRow>(wql) {
        Ok(rows) => {
            *had_success = true;
            rows
        }
        Err(error) => {
            let class = wql.split("FROM ").nth(1).unwrap_or("WMI");
            out.errors.push(format!("{class}: {error}"));
            Vec::new()
        }
    }
}

fn instance_key(row: &WmiRow) -> String {
    wstr(row, "InstanceName")
        .or_else(|| wstr(row, "DeviceName"))
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn matched<'a>(rows: &'a [WmiRow], key: &str, index: usize) -> Option<&'a WmiRow> {
    if rows.is_empty() {
        return None;
    }
    let exact = (!key.is_empty())
        .then(|| rows.iter().find(|row| instance_key(row) == key))
        .flatten();
    if exact.is_some() {
        return exact;
    }
    // If there is one battery of each class, positional pairing is safe.
    rows.get(index).or_else(|| rows.first())
}

fn meaningful_capacity(value: Option<u64>) -> Option<u64> {
    // 0 and 0xFFFFFFFF are the documented "unknown" values.
    value.filter(|v| *v > 0 && *v < 4_000_000_000)
}

pub fn wear_and_health(
    design_mwh: Option<u64>,
    full_mwh: Option<u64>,
) -> (Option<f64>, Option<f64>) {
    match (design_mwh, full_mwh) {
        (Some(design), Some(full)) if design > 0 && full > 0 => {
            let health = (full as f64 / design as f64 * 100.0).clamp(0.0, 100.0);
            let wear = (100.0 - health).clamp(0.0, 100.0);
            (Some(wear), Some(health))
        }
        _ => (None, None),
    }
}

fn chemistry_name(code: u32) -> String {
    let name = match code {
        1 => "Pb-acid",
        2 | 3 => "Li-ion",
        4 => "NiCd",
        5 => "NiMH",
        6 => "NiZn",
        7 => "LiFe",
        _ => return format!("код {code}"),
    };
    format!("{name} (код {code})")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wear_is_computed_from_capacities() {
        let (wear, health) = wear_and_health(Some(50_000), Some(40_000));
        assert_eq!(wear, Some(20.0));
        assert_eq!(health, Some(80.0));
    }

    #[test]
    fn unknown_capacity_does_not_become_zero_wear() {
        assert_eq!(wear_and_health(None, Some(40_000)), (None, None));
        assert_eq!(wear_and_health(Some(0), Some(40_000)), (None, None));
    }

    #[test]
    fn over_design_capacity_is_clamped() {
        let (wear, health) = wear_and_health(Some(50_000), Some(51_000));
        assert_eq!(wear, Some(0.0));
        assert_eq!(health, Some(100.0));
    }
}
