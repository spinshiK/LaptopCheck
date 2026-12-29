//! Plain data structures shared by the collectors, GUI and HTML report.

use chrono::{DateTime, Local, Utc};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeviceKind {
    #[default]
    Laptop,
    Desktop,
}

impl DeviceKind {
    pub const ALL: [DeviceKind; 2] = [DeviceKind::Laptop, DeviceKind::Desktop];

    pub fn label_ru(self) -> &'static str {
        match self {
            Self::Laptop => "Ноутбук",
            Self::Desktop => "Стационарный ПК",
        }
    }

    pub fn short_ru(self) -> &'static str {
        match self {
            Self::Laptop => "Ноутбук",
            Self::Desktop => "ПК",
        }
    }

    pub fn object_ru(self) -> &'static str {
        match self {
            Self::Laptop => "ноутбук",
            Self::Desktop => "компьютер",
        }
    }

    pub fn genitive_ru(self) -> &'static str {
        match self {
            Self::Laptop => "ноутбука",
            Self::Desktop => "стационарного ПК",
        }
    }

    pub fn default_stress_secs(self) -> u64 {
        match self {
            Self::Laptop => 180,
            Self::Desktop => 300,
        }
    }

    pub fn default_mem_secs(self) -> u64 {
        match self {
            Self::Laptop => 60,
            Self::Desktop => 180,
        }
    }

    /// A battery is the practical differentiator available without vendor
    /// data: laptops have one, desktops and VMs normally do not. The user can
    /// always override the detected value in the sidebar.
    pub fn detect(diag: &Diagnostics) -> Self {
        if diag.battery.batteries.is_empty() {
            Self::Desktop
        } else {
            Self::Laptop
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Diagnostics {
    pub scanned_at: Option<DateTime<Local>>,
    pub elapsed_ms: u128,
    pub hardware: HardwareInfo,
    pub storage: StorageInfo,
    pub battery: BatteryInfo,
    pub events: EventReport,
    pub bitlocker: BitLockerReport,
}

#[derive(Clone, Debug, Default)]
pub struct HardwareInfo {
    pub computer: ComputerInfo,
    pub bios: BiosInfo,
    pub baseboard: BoardInfo,
    pub cpus: Vec<CpuInfo>,
    pub memory: Vec<RamModule>,
    pub total_ram_bytes: Option<u64>,
    pub video: Vec<GpuInfo>,
    pub monitors: Vec<MonitorInfo>,
    pub os: OsInfo,
    pub usb_controllers: Vec<String>,
    pub errors: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ComputerInfo {
    pub manufacturer: Option<String>,
    pub model: Option<String>,
    pub family: Option<String>,
    pub name: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct BiosInfo {
    pub vendor: Option<String>,
    pub version: Option<String>,
    pub serial: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct BoardInfo {
    pub vendor: Option<String>,
    pub product: Option<String>,
    pub version: Option<String>,
    pub serial: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct CpuInfo {
    pub name: String,
    pub manufacturer: Option<String>,
    pub socket: Option<String>,
    pub cores: Option<u32>,
    pub logical: Option<u32>,
    pub max_clock_mhz: Option<u32>,
    pub current_clock_mhz: Option<u32>,
    pub l2_cache_kb: Option<u64>,
    pub l3_cache_kb: Option<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct RamModule {
    pub locator: Option<String>,
    pub bank: Option<String>,
    pub capacity_bytes: Option<u64>,
    pub speed_mts: Option<u32>,
    pub configured_speed_mts: Option<u32>,
    pub memory_type: String,
    pub form_factor: String,
    pub manufacturer: Option<String>,
    pub part_number: Option<String>,
    pub serial: Option<String>,
    pub voltage_mv: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GpuKind {
    Integrated,
    Discrete,
    #[default]
    Unknown,
}

impl GpuKind {
    pub fn label_ru(self) -> &'static str {
        match self {
            Self::Integrated => "встроенная",
            Self::Discrete => "дискретная",
            Self::Unknown => "тип не определён",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct GpuInfo {
    pub name: String,
    pub vendor: Option<String>,
    pub vram_bytes: Option<u64>,
    pub driver_version: Option<String>,
    pub pnp_id: Option<String>,
    pub kind: GpuKind,
    pub current_width: Option<u32>,
    pub current_height: Option<u32>,
    pub refresh_hz: Option<f64>,
    pub status: Option<String>,
    pub config_error: Option<u32>,
}

#[derive(Clone, Debug, Default)]
pub struct MonitorInfo {
    pub manufacturer: String,
    pub model: String,
    pub product_code: Option<u16>,
    pub serial: Option<String>,
    pub year: Option<u16>,
    pub week: Option<u8>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub refresh_hz: Option<f64>,
    pub size_inches: Option<f64>,
    pub interface: Option<String>,
    pub source: String,
}

#[derive(Clone, Debug, Default)]
pub struct OsInfo {
    pub caption: Option<String>,
    pub version: Option<String>,
    pub build: Option<String>,
    pub architecture: Option<String>,
    pub hostname: Option<String>,
    pub uptime_secs: Option<u64>,
    pub logical_cpus: Option<u32>,
}

#[derive(Clone, Debug, Default)]
pub struct StorageInfo {
    pub smartctl_path: Option<String>,
    pub smartctl_version: Option<String>,
    pub devices: Vec<SmartDevice>,
    pub physical_disks: Vec<PhysicalDisk>,
    pub notes: Vec<String>,
    pub errors: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct PhysicalDisk {
    pub index: Option<u32>,
    pub model: Option<String>,
    pub serial: Option<String>,
    pub size_bytes: Option<u64>,
    pub interface: Option<String>,
    pub media_type: Option<String>,
    pub status: Option<String>,
    pub pnp_id: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct SmartDevice {
    pub device: String,
    pub info_name: Option<String>,
    pub device_type: Option<String>,
    pub protocol: Option<String>,
    pub model: Option<String>,
    pub family: Option<String>,
    pub serial: Option<String>,
    pub firmware: Option<String>,
    pub capacity_bytes: Option<u64>,
    pub rotation_rate: Option<u32>,
    pub health_passed: Option<bool>,
    pub temperature_c: Option<f64>,
    pub power_on_hours: Option<u64>,
    pub tbw_bytes: Option<u64>,
    /// True when TBW was derived from a vendor-specific ATA LBA counter.
    pub tbw_is_estimate: bool,
    pub percentage_used: Option<u8>,
    pub available_spare: Option<u8>,
    pub spare_threshold: Option<u8>,
    pub media_errors: Option<u64>,
    pub unsafe_shutdowns: Option<u64>,
    pub power_cycles: Option<u64>,
    pub reallocated_sectors: Option<u64>,
    pub critical_warning: Option<u64>,
    pub messages: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct BatteryInfo {
    pub batteries: Vec<BatteryEntry>,
    pub ac_online: Option<bool>,
    pub system_percent: Option<u8>,
    pub errors: Vec<String>,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct BatteryEntry {
    pub name: String,
    pub manufacturer: Option<String>,
    pub serial: Option<String>,
    pub chemistry: Option<String>,
    pub design_mwh: Option<u64>,
    pub full_mwh: Option<u64>,
    pub wear_pct: Option<f64>,
    pub health_pct: Option<f64>,
    pub cycle_count: Option<u32>,
    pub charge_pct: Option<f64>,
    pub charging: Option<bool>,
    pub discharging: Option<bool>,
    pub power_online: Option<bool>,
    pub remaining_mwh: Option<u64>,
    pub voltage_mv: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EventCategory {
    KernelPower,
    StorageReset,
    VideoDriver,
    Hardware,
    UnexpectedShutdown,
    BugCheck,
    Disk,
    #[default]
    Other,
}

impl EventCategory {
    pub fn label_ru(self) -> &'static str {
        match self {
            Self::KernelPower => "Kernel-Power 41",
            Self::StorageReset => "Сброс накопителя (Event 129)",
            Self::VideoDriver => "Сбой видеодрайвера",
            Self::Hardware => "Аппаратная ошибка (WHEA)",
            Self::UnexpectedShutdown => "Неожиданное завершение работы",
            Self::BugCheck => "BugCheck / BSOD",
            Self::Disk => "Ошибка диска / файловой системы",
            Self::Other => "Прочие критичные ошибки",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct LogEvent {
    pub time_utc: Option<DateTime<Utc>>,
    pub local_time: String,
    pub channel: String,
    pub provider: String,
    pub id: u32,
    pub level: u8,
    pub category: EventCategory,
    pub summary: String,
    pub details: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default)]
pub struct EventReport {
    pub since: Option<DateTime<Utc>>,
    pub until: Option<DateTime<Utc>>,
    pub channels: Vec<String>,
    pub scanned: usize,
    /// Relevant Warning-level events (storage resets, disk/NTFS, WHEA).
    pub scanned_warnings: usize,
    pub critical_or_error: usize,
    pub relevant: usize,
    pub kernel_power_41: usize,
    pub storage_reset: usize,
    pub video_driver: usize,
    pub hardware: usize,
    pub unexpected_shutdown: usize,
    pub bugcheck: usize,
    pub disk: usize,
    pub other: usize,
    pub events: Vec<LogEvent>,
    pub truncated: bool,
    pub errors: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct BitLockerReport {
    pub volumes: Vec<BitLockerVolume>,
    pub errors: Vec<String>,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct BitLockerVolume {
    pub drive_letter: Option<String>,
    pub mount_point: Option<String>,
    pub volume_type: String,
    pub protection_status: String,
    pub conversion_status: String,
    pub encryption_method: String,
    pub encryption_percent: Option<f64>,
    pub lock_status: String,
}

#[derive(Clone, Debug, Default)]
pub struct SensorSample {
    pub local_time: String,
    pub elapsed_s: f64,
    pub cpu_usage_pct: Option<f32>,
    pub cpu_clock_mhz: Option<f32>,
    pub cpu_temp_c: Option<f32>,
    pub cpu_power_w: Option<f32>,
    pub gpu_usage_pct: Option<f32>,
    pub gpu_clock_mhz: Option<f32>,
    pub gpu_temp_c: Option<f32>,
    pub gpu_power_w: Option<f32>,
    pub throttle_signs: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StressState {
    #[default]
    Idle,
    Running,
    Completed,
    Stopped,
    Failed,
}

#[derive(Clone, Debug, Default)]
pub struct StressReport {
    pub state: StressState,
    pub tool_name: String,
    pub tool_path: String,
    pub started_at: String,
    pub planned_secs: u64,
    pub elapsed_secs: f64,
    pub samples: Vec<SensorSample>,
    pub max_cpu_temp_c: Option<f32>,
    pub max_gpu_temp_c: Option<f32>,
    pub max_cpu_clock_mhz: Option<f32>,
    pub max_gpu_clock_mhz: Option<f32>,
    pub avg_cpu_usage_pct: Option<f32>,
    pub avg_gpu_usage_pct: Option<f32>,
    pub throttle_detected: bool,
    pub throttle_notes: Vec<String>,
    pub sensor_sources: Vec<String>,
    pub log_path: Option<String>,
    pub message: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OcctKind {
    #[default]
    CpuRam,
    Vram,
    Power,
}

impl OcctKind {
    pub const ALL: [OcctKind; 3] = [OcctKind::CpuRam, OcctKind::Vram, OcctKind::Power];

    pub fn key(self) -> &'static str {
        match self {
            Self::CpuRam => "cpu_ram",
            Self::Vram => "vram",
            Self::Power => "power",
        }
    }

    pub fn label_ru(self) -> &'static str {
        match self {
            Self::CpuRam => "Процессор + оперативная память",
            Self::Vram => "Видеопамять",
            Self::Power => "Питание под нагрузкой",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OcctState {
    #[default]
    NotRun,
    Running,
    Passed,
    Failed,
    Stopped,
    Error,
    UnknownResult,
}

#[derive(Clone, Debug, Default)]
pub struct OcctRun {
    pub kind: OcctKind,
    pub state: OcctState,
    pub started_at: String,
    pub finished_at: String,
    pub duration_secs: u64,
    pub report_path: Option<String>,
    pub error_count: Option<u32>,
    pub whea_error_count: Option<u32>,
    pub message: String,
}

#[derive(Clone, Debug, Default)]
pub struct OcctReport {
    pub runs: Vec<OcctRun>,
    pub tool_path: Option<String>,
    pub tool_version: Option<String>,
}

impl OcctReport {
    pub fn latest(&self, kind: OcctKind) -> Option<&OcctRun> {
        self.runs.iter().rev().find(|run| run.kind == kind)
    }
}

#[derive(Clone, Debug, Default)]
pub struct ScreenSummary {
    pub colors_seen: Vec<String>,
    pub completed: bool,
    pub last_at: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct KeyboardSummary {
    pub pressed_count: usize,
    pub total_count: usize,
    pub visited_labels: Vec<String>,
    pub last_at: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct AudioSummary {
    pub last_ok: Option<bool>,
    pub last_message: String,
    pub device: Option<String>,
    pub attempts: u32,
    pub last_at: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct CameraSummary {
    pub last_ok: Option<bool>,
    pub last_message: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub frames: u64,
    pub last_at: Option<String>,
    pub snapshot_jpeg: Option<Vec<u8>>,
}

/// Everything the operator observed interactively in this session.
#[derive(Clone, Debug, Default)]
pub struct ManualResults {
    pub screen: ScreenSummary,
    pub keyboard: KeyboardSummary,
    pub audio: AudioSummary,
    pub camera: CameraSummary,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Ok,
    Info,
    Warn,
    Critical,
    Unknown,
}

impl Severity {
    pub fn label_ru(self) -> &'static str {
        match self {
            Self::Ok => "НОРМА",
            Self::Info => "ИНФО",
            Self::Warn => "ВНИМАНИЕ",
            Self::Critical => "КРИТИЧНО",
            Self::Unknown => "НЕТ ДАННЫХ",
        }
    }

    pub fn css_class(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Critical => "critical",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Finding {
    pub severity: Severity,
    pub title: String,
    pub detail: String,
}

impl Finding {
    pub fn new(severity: Severity, title: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            severity,
            title: title.into(),
            detail: detail.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_type_detection_and_adaptive_defaults() {
        let mut diag = Diagnostics::default();
        assert_eq!(DeviceKind::detect(&diag), DeviceKind::Desktop);
        diag.battery.batteries.push(BatteryEntry::default());
        assert_eq!(DeviceKind::detect(&diag), DeviceKind::Laptop);
        assert!(
            DeviceKind::Desktop.default_stress_secs() > DeviceKind::Laptop.default_stress_secs()
        );
        assert!(DeviceKind::Desktop.default_mem_secs() > DeviceKind::Laptop.default_mem_secs());
        assert_eq!(DeviceKind::Desktop.label_ru(), "Стационарный ПК");
    }
}
