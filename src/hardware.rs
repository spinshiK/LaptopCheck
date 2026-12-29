//! Hardware inventory: WMI classes for the machine/CPU/RAM/GPU/OS and EDID
//! parsing straight from the registry for display panels.

use std::collections::HashSet;

use winreg::enums::{KEY_READ, KEY_WOW64_64KEY};
use winreg::RegKey;
use wmi::WMIConnection;

use crate::model::{
    BiosInfo, BoardInfo, ComputerInfo, CpuInfo, GpuInfo, GpuKind, HardwareInfo, MonitorInfo,
    OsInfo, RamModule,
};
use crate::util::{wf64, wstr, wu64, WmiRow};

type QueryResult<T> = std::result::Result<T, String>;

fn rows(con: &WMIConnection, query: &str) -> QueryResult<Vec<WmiRow>> {
    con.raw_query::<WmiRow>(query)
        .map_err(|error| format!("{error}"))
}

pub fn collect(errors: &mut Vec<String>) -> HardwareInfo {
    let mut info = HardwareInfo::default();
    let con = match WMIConnection::new() {
        Ok(con) => con,
        Err(error) => {
            errors.push(format!(
                "Не удалось подключиться к WMI (root\\cimv2): {error}. Инвентаризация WMI недоступна."
            ));
            info.errors = errors.clone();
            return info;
        }
    };

    match rows(
        &con,
        "SELECT Manufacturer, Model, SystemFamily, Name, TotalPhysicalMemory FROM Win32_ComputerSystem",
    ) {
        Ok(list) => {
            if let Some(row) = list.first() {
                info.computer = ComputerInfo {
                    manufacturer: wstr(row, "Manufacturer"),
                    model: wstr(row, "Model"),
                    family: wstr(row, "SystemFamily"),
                    name: wstr(row, "Name"),
                };
                info.total_ram_bytes = wu64(row, "TotalPhysicalMemory");
            }
        }
        Err(error) => errors.push(format!("Win32_ComputerSystem: {error}")),
    }

    match rows(
        &con,
        "SELECT Manufacturer, SMBIOSBIOSVersion, SerialNumber FROM Win32_BIOS",
    ) {
        Ok(list) => {
            if let Some(row) = list.first() {
                info.bios = BiosInfo {
                    vendor: wstr(row, "Manufacturer"),
                    version: wstr(row, "SMBIOSBIOSVersion"),
                    serial: wstr(row, "SerialNumber"),
                };
            }
        }
        Err(error) => errors.push(format!("Win32_BIOS: {error}")),
    }

    match rows(
        &con,
        "SELECT Manufacturer, Product, Version, SerialNumber FROM Win32_BaseBoard",
    ) {
        Ok(list) => {
            if let Some(row) = list.first() {
                info.baseboard = BoardInfo {
                    vendor: wstr(row, "Manufacturer"),
                    product: wstr(row, "Product"),
                    version: wstr(row, "Version"),
                    serial: wstr(row, "SerialNumber"),
                };
            }
        }
        Err(error) => errors.push(format!("Win32_BaseBoard: {error}")),
    }

    match rows(
        &con,
        "SELECT Name, Manufacturer, SocketDesignation, NumberOfCores, NumberOfLogicalProcessors, MaxClockSpeed, CurrentClockSpeed, L2CacheSize, L3CacheSize FROM Win32_Processor",
    ) {
        Ok(list) => {
            info.cpus = list
                .iter()
                .map(|row| CpuInfo {
                    name: normalize_spaces(wstr(row, "Name").unwrap_or_else(|| "Неизвестный процессор".into())),
                    manufacturer: wstr(row, "Manufacturer"),
                    socket: wstr(row, "SocketDesignation"),
                    cores: wu64(row, "NumberOfCores").map(|v| v as u32),
                    logical: wu64(row, "NumberOfLogicalProcessors").map(|v| v as u32),
                    max_clock_mhz: wu64(row, "MaxClockSpeed").map(|v| v as u32),
                    current_clock_mhz: wu64(row, "CurrentClockSpeed").map(|v| v as u32),
                    l2_cache_kb: wu64(row, "L2CacheSize"),
                    l3_cache_kb: wu64(row, "L3CacheSize"),
                })
                .collect();
        }
        Err(error) => errors.push(format!("Win32_Processor: {error}")),
    }

    match rows(
        &con,
        "SELECT DeviceLocator, BankLabel, Capacity, Speed, ConfiguredClockSpeed, SMBIOSMemoryType, MemoryType, Manufacturer, PartNumber, SerialNumber, ConfiguredVoltage, FormFactor FROM Win32_PhysicalMemory",
    ) {
        Ok(list) => {
            for row in &list {
                let smbios_type = wu64(row, "SMBIOSMemoryType").unwrap_or(0) as u32;
                let legacy_type = wu64(row, "MemoryType").unwrap_or(0) as u32;
                let type_code = if smbios_type != 0 { smbios_type } else { legacy_type };
                info.memory.push(RamModule {
                    locator: wstr(row, "DeviceLocator"),
                    bank: wstr(row, "BankLabel"),
                    capacity_bytes: wu64(row, "Capacity"),
                    speed_mts: wu64(row, "Speed").map(|v| v as u32),
                    configured_speed_mts: wu64(row, "ConfiguredClockSpeed").map(|v| v as u32),
                    memory_type: memory_type_name(type_code),
                    form_factor: form_factor_name(wu64(row, "FormFactor").unwrap_or(0) as u32),
                    manufacturer: wstr(row, "Manufacturer"),
                    part_number: wstr(row, "PartNumber"),
                    serial: wstr(row, "SerialNumber"),
                    voltage_mv: wu64(row, "ConfiguredVoltage").map(|v| v as u32),
                });
            }
        }
        Err(error) => errors.push(format!("Win32_PhysicalMemory: {error}")),
    }

    match rows(
        &con,
        "SELECT Name, AdapterCompatibility, AdapterRAM, DriverVersion, PNPDeviceID, CurrentHorizontalResolution, CurrentVerticalResolution, CurrentRefreshRate, Status, ConfigManagerErrorCode FROM Win32_VideoController",
    ) {
        Ok(list) => {
            info.video = list
                .iter()
                .map(|row| {
                    let name = normalize_spaces(wstr(row, "Name").unwrap_or_else(|| "Неизвестный видеоадаптер".into()));
                    let pnp = wstr(row, "PNPDeviceID");
                    GpuInfo {
                        kind: classify_gpu(&name, pnp.as_deref()),
                        name,
                        vendor: wstr(row, "AdapterCompatibility"),
                        vram_bytes: wu64(row, "AdapterRAM").filter(|v| *v > 0),
                        driver_version: wstr(row, "DriverVersion"),
                        pnp_id: pnp,
                        current_width: wu64(row, "CurrentHorizontalResolution").filter(|v| *v > 0).map(|v| v as u32),
                        current_height: wu64(row, "CurrentVerticalResolution").filter(|v| *v > 0).map(|v| v as u32),
                        refresh_hz: wf64(row, "CurrentRefreshRate").filter(|v| *v > 0.0),
                        status: wstr(row, "Status"),
                        config_error: wu64(row, "ConfigManagerErrorCode").map(|v| v as u32),
                    }
                })
                .collect();
        }
        Err(error) => errors.push(format!("Win32_VideoController: {error}")),
    }

    match rows(
        &con,
        "SELECT Caption, Version, BuildNumber, OSArchitecture FROM Win32_OperatingSystem",
    ) {
        Ok(list) => {
            if let Some(row) = list.first() {
                info.os = OsInfo {
                    caption: wstr(row, "Caption"),
                    version: wstr(row, "Version"),
                    build: wstr(row, "BuildNumber"),
                    architecture: wstr(row, "OSArchitecture"),
                    ..OsInfo::default()
                };
            }
        }
        Err(error) => errors.push(format!("Win32_OperatingSystem: {error}")),
    }
    info.os.hostname = info.computer.name.clone();
    info.os.uptime_secs = sysinfo::System::uptime().ok();
    info.os.logical_cpus = info
        .cpus
        .iter()
        .filter_map(|cpu| cpu.logical)
        .sum::<u32>()
        .checked_sub(0)
        .filter(|v| *v > 0)
        .or_else(|| {
            std::thread::available_parallelism()
                .ok()
                .map(|n| n.get() as u32)
        });

    match rows(
        &con,
        "SELECT Name, Manufacturer, Status FROM Win32_USBController",
    ) {
        Ok(list) => {
            info.usb_controllers = list
                .iter()
                .filter_map(|row| wstr(row, "Name"))
                .map(normalize_spaces)
                .collect();
        }
        Err(error) => errors.push(format!("Win32_USBController: {error}")),
    }

    // System RAM is also available through sysinfo as a second source.
    if let Ok(system) = sysinfo::System::new_with_specifics(
        sysinfo::RefreshKind::nothing().with_memory(sysinfo::MemoryRefreshKind::everything()),
    ) {
        if info.total_ram_bytes.is_none() && system.total_memory() > 0 {
            info.total_ram_bytes = Some(system.total_memory());
        }
    }

    let (monitors, edid_errors) = read_edid_monitors();
    info.monitors = monitors;
    errors.extend(edid_errors);

    info.errors = errors.clone();
    info
}

fn normalize_spaces(text: String) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn memory_type_name(code: u32) -> String {
    match code {
        20 => "DDR".into(),
        21 => "DDR2".into(),
        22 => "DDR2 FB-DIMM".into(),
        24 => "DDR3".into(),
        25 => "FBD2".into(),
        26 => "DDR4".into(),
        27 => "LPDDR".into(),
        28 => "LPDDR2".into(),
        29 => "LPDDR3".into(),
        30 => "LPDDR4".into(),
        31 => "Logical non-volatile".into(),
        32 => "HBM".into(),
        33 => "HBM2".into(),
        34 => "DDR5".into(),
        35 => "LPDDR5".into(),
        36 => "HBM3".into(),
        37 => "LPDDR5X".into(),
        38 => "HBM3E".into(),
        39 => "LPDDR6".into(),
        40 => "HBM4".into(),
        0 => "тип не сообщён".into(),
        other => format!("SMBIOS type {other}"),
    }
}

fn form_factor_name(code: u32) -> String {
    match code {
        8 => "DIMM".into(),
        12 => "SO-DIMM".into(),
        13 => "SRIMM".into(),
        16 => "SMD".into(),
        23 => "LGA".into(),
        0 => "форм-фактор не сообщён".into(),
        other => format!("SMBIOS form factor {other}"),
    }
}

fn classify_gpu(name: &str, pnp: Option<&str>) -> GpuKind {
    let n = name.to_ascii_lowercase();
    let p = pnp.unwrap_or("").to_ascii_uppercase();
    if n.contains("microsoft basic display") || n.contains("microsoft remote display") {
        return GpuKind::Unknown;
    }
    if n.contains("nvidia")
        || n.contains("geforce")
        || n.contains("quadro")
        || n.contains("rtx")
        || n.contains("gtx")
        || p.contains("VEN_10DE")
    {
        return GpuKind::Discrete;
    }
    if n.contains("radeon rx")
        || n.contains("radeon pro")
        || n.contains("firepro")
        || n.contains("rx Vega")
        || n.contains("rx 5")
        || n.contains("rx 6")
        || n.contains("rx 7")
        || n.contains("rx 9")
    {
        return GpuKind::Discrete;
    }
    // Intel Arc A/B-series add-in cards are discrete; integrated Arc graphics
    // normally have no model suffix.
    if n.contains("intel") && n.contains("arc") {
        let discrete_hint = ["a3", "a5", "a7", "a770", "a750", "a580", "a380", "b5", "b7"]
            .iter()
            .any(|part| n.contains(part));
        if discrete_hint {
            return GpuKind::Discrete;
        }
    }
    if n.contains("intel")
        || n.contains("radeon(tm) graphics")
        || n.contains("radeon graphics")
        || n.contains("vega")
        || n.contains("uhd graphics")
        || n.contains("iris")
    {
        return GpuKind::Integrated;
    }
    GpuKind::Unknown
}

// ---------------------------------------------------------------------------
// EDID
// ---------------------------------------------------------------------------

fn read_edid_monitors() -> (Vec<MonitorInfo>, Vec<String>) {
    let mut errors = Vec::new();
    let mut raw: Vec<(Vec<u8>, String)> = Vec::new();
    let hklm = RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE);
    let flags = KEY_READ | KEY_WOW64_64KEY;

    // Primary location: Enum\DISPLAY\<vendor>\<instance>\Device Parameters.
    match hklm.open_subkey_with_flags(r"SYSTEM\CurrentControlSet\Enum\DISPLAY", flags) {
        Ok(display) => {
            for vendor_name in display.enum_keys().flatten() {
                let Ok(vendor) = display.open_subkey_with_flags(&vendor_name, flags) else {
                    continue;
                };
                for instance_name in vendor.enum_keys().flatten() {
                    let path = format!(r"{vendor_name}\{instance_name}\Device Parameters");
                    let Ok(params) = vendor.open_subkey_with_flags(
                        format!(r"{instance_name}\Device Parameters"),
                        flags,
                    ) else {
                        continue;
                    };
                    if let Ok(value) = params.get_raw_value("EDID") {
                        let edid = value.bytes.into_owned();
                        if !edid.is_empty() {
                            raw.push((
                                edid,
                                format!(r"HKLM\SYSTEM\CurrentControlSet\Enum\DISPLAY\{path}"),
                            ));
                        }
                    }
                }
            }
        }
        Err(error) => errors.push(format!("Реестр EDID (Enum\\DISPLAY): {error}")),
    }

    // Fallback/duplicate location: display class key \0000, \0001, ...
    if let Ok(class) = hklm.open_subkey_with_flags(
        r"SYSTEM\CurrentControlSet\Control\Class\{4d36e96e-e325-11ce-bfc1-08002be10318}",
        flags,
    ) {
        for name in class.enum_keys().flatten() {
            if !name.chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            let Ok(key) = class.open_subkey_with_flags(&name, flags) else {
                continue;
            };
            if let Ok(value) = key.get_raw_value("EDID") {
                let edid = value.bytes.into_owned();
                if !edid.is_empty() {
                    raw.push((
                        edid,
                        format!(
                            r"HKLM\SYSTEM\CurrentControlSet\Control\Class\{{4d36e96e-...}}\{name}"
                        ),
                    ));
                }
            }
        }
    }

    let mut seen = HashSet::new();
    let mut monitors = Vec::new();
    for (bytes, source) in raw {
        if bytes.len() < 128 || !seen.insert(bytes.clone()) {
            continue;
        }
        if let Some(monitor) = parse_edid(&bytes, source) {
            monitors.push(monitor);
        }
    }
    if monitors.is_empty() && errors.is_empty() {
        errors.push(
            "EDID не найден в реестре (возможен виртуальный дисплей/RDP или монитор без EDID)."
                .into(),
        );
    }
    (monitors, errors)
}

fn be16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes([bytes[offset], bytes[offset + 1]])
}

fn le16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn parse_edid(bytes: &[u8], source: String) -> Option<MonitorInfo> {
    const HEADER: [u8; 8] = [0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00];
    if bytes.len() < 128 || bytes[0..8] != HEADER {
        return None;
    }
    let packed = be16(bytes, 8);
    let letters = [
        ((packed >> 10) & 0x1F) as u8,
        ((packed >> 5) & 0x1F) as u8,
        (packed & 0x1F) as u8,
    ];
    let manufacturer = if letters.iter().all(|v| (1..=26).contains(v)) {
        letters
            .iter()
            .map(|v| (b'A' + v - 1) as char)
            .collect::<String>()
    } else {
        "???".to_string()
    };
    let product_code = le16(bytes, 10);
    let serial_number = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
    let week = bytes[16];
    let year = 1990u16 + bytes[17] as u16;
    let size_h_cm = bytes[21] as f64;
    let size_v_cm = bytes[22] as f64;
    let size_inches = (size_h_cm > 0.0 && size_v_cm > 0.0).then(|| {
        ((size_h_cm * size_h_cm + size_v_cm * size_v_cm).sqrt() / 2.54 * 10.0).round() / 10.0
    });

    let mut preferred_timing: Option<(u32, u32, f64)> = None;
    let mut name_text = String::new();
    let mut serial_text = String::new();

    for block in 0..4usize {
        let start = 54 + block * 18;
        let Some(d) = bytes.get(start..start + 18) else {
            break;
        };
        let pixel_clock_10khz = le16(d, 0);
        if pixel_clock_10khz != 0 {
            if preferred_timing.is_none() {
                let h_active = d[2] as u32 + (((d[4] & 0xF0) as u32) << 4);
                let h_blank = d[3] as u32 + (((d[4] & 0x0F) as u32) << 8);
                let v_active = d[5] as u32 + (((d[7] & 0xF0) as u32) << 4);
                let v_blank = d[6] as u32 + (((d[7] & 0x0F) as u32) << 8);
                let h_total = h_active + h_blank;
                let v_total = v_active + v_blank;
                if h_active > 0 && v_active > 0 && h_total > 0 && v_total > 0 {
                    let pclk_hz = pixel_clock_10khz as f64 * 10_000.0;
                    let hz = pclk_hz / (h_total as f64 * v_total as f64);
                    preferred_timing = Some((h_active, v_active, (hz * 10.0).round() / 10.0));
                }
            }
            continue;
        }
        // Display descriptor: bytes 3..5 contain the tag.
        if d[3] == 0xFC {
            name_text = descriptor_text(&d[5..18]);
        } else if d[3] == 0xFF {
            serial_text = descriptor_text(&d[5..18]);
        }
    }

    let (width, height, refresh_hz) = match preferred_timing {
        Some((w, h, hz)) => (Some(w), Some(h), Some(hz)),
        None => (None, None, None),
    };
    let model = if !name_text.trim().is_empty() {
        name_text.trim().to_string()
    } else {
        format!("{manufacturer} {product_code:04X}")
    };
    let serial = if !serial_text.trim().is_empty() {
        Some(serial_text.trim().to_string())
    } else if serial_number != 0 {
        Some(format!("{serial_number:08X}"))
    } else {
        None
    };

    Some(MonitorInfo {
        manufacturer,
        model,
        product_code: Some(product_code),
        serial,
        year: Some(year),
        week: (week != 0 && week != 0xFF).then_some(week),
        width,
        height,
        refresh_hz,
        size_inches,
        interface: Some(if bytes[20] & 0x80 != 0 {
            "Digital".into()
        } else {
            "Аналоговый".into()
        }),
        source,
    })
}

fn descriptor_text(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .position(|b| *b == 0x0A || *b == 0)
        .unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_names_cover_common_types() {
        assert_eq!(memory_type_name(26), "DDR4");
        assert_eq!(memory_type_name(34), "DDR5");
        assert_eq!(form_factor_name(12), "SO-DIMM");
    }

    #[test]
    fn edid_parser_rejects_garbage() {
        assert!(parse_edid(&[0u8; 128], "test".into()).is_none());
        assert!(parse_edid(&[0u8; 8], "test".into()).is_none());
    }

    #[test]
    fn edid_parser_reads_name_and_timing() {
        let mut edid = vec![0u8; 128];
        edid[0..8].copy_from_slice(&[0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0]);
        // DEL -> 0x10AC, product 0xA1B2, week 12, year 2024.
        edid[8..10].copy_from_slice(&0x10ACu16.to_be_bytes());
        edid[10..12].copy_from_slice(&0xA1B2u16.to_le_bytes());
        edid[16] = 12;
        edid[17] = 34;
        edid[21] = 30;
        edid[22] = 17;
        // Preferred timing: 1920x1080 @ 60 Hz, pixel clock 148.5 MHz.
        let d = &mut edid[54..72];
        d[0..2].copy_from_slice(&14850u16.to_le_bytes());
        d[2] = 0x80;
        d[3] = 0x18;
        d[4] = 0x71;
        d[5] = 0x38;
        d[6] = 0x2D;
        d[7] = 0x40;
        // Monitor name descriptor.
        let n = &mut edid[72..90];
        n[3] = 0xFC;
        n[4] = 0x00;
        n[5..18].copy_from_slice(b"TestPanel 24\n");
        let m = parse_edid(&edid, "unit-test".into()).expect("valid EDID");
        assert_eq!(m.manufacturer, "DEL");
        assert_eq!(m.model, "TestPanel 24");
        assert_eq!((m.width, m.height), (Some(1920), Some(1080)));
        assert!((m.refresh_hz.unwrap() - 60.0).abs() < 0.2);
    }
}
