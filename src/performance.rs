//! Approximate gaming FPS and "what is this PC for" guidance.
//!
//! These numbers are model-based estimates, not measurements of the current
//! machine. The table is intentionally small and conservative: an unknown GPU
//! never gets invented FPS numbers.

use crate::model::HardwareInfo;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Resolution {
    #[default]
    FullHd,
    Qhd,
    Uhd,
}

impl Resolution {
    pub const ALL: [Resolution; 3] = [Resolution::FullHd, Resolution::Qhd, Resolution::Uhd];

    pub fn short_ru(self) -> &'static str {
        match self {
            Self::FullHd => "Full HD",
            Self::Qhd => "2K",
            Self::Uhd => "4K",
        }
    }

    pub fn label_ru(self) -> &'static str {
        match self {
            Self::FullHd => "Full HD (1920×1080)",
            Self::Qhd => "2K / QHD (2560×1440)",
            Self::Uhd => "4K UHD (3840×2160)",
        }
    }

    fn factor(self) -> f32 {
        match self {
            Self::FullHd => 1.0,
            Self::Qhd => 0.70,
            Self::Uhd => 0.42,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Quality {
    Medium,
    #[default]
    High,
    Ultra,
}

impl Quality {
    pub const ALL: [Quality; 3] = [Quality::Medium, Quality::High, Quality::Ultra];

    pub fn label_ru(self) -> &'static str {
        match self {
            Self::Medium => "Средние",
            Self::High => "Высокие",
            Self::Ultra => "Ультра",
        }
    }

    fn factor(self) -> f32 {
        match self {
            Self::Medium => 1.22,
            Self::High => 1.0,
            Self::Ultra => 0.86,
        }
    }

    fn cpu_factor(self) -> f32 {
        match self {
            Self::Medium => 1.04,
            Self::High => 1.0,
            Self::Ultra => 0.96,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FpsRating {
    Great,
    Comfortable,
    Playable,
    Low,
}

impl FpsRating {
    fn from_mid(fps: u32) -> Self {
        if fps >= 120 {
            Self::Great
        } else if fps >= 60 {
            Self::Comfortable
        } else if fps >= 30 {
            Self::Playable
        } else {
            Self::Low
        }
    }

    pub fn label_ru(self) -> &'static str {
        match self {
            Self::Great => "очень высокий FPS",
            Self::Comfortable => "комфортно",
            Self::Playable => "играбельно",
            Self::Low => "тяжело",
        }
    }

    pub fn css_class(self) -> &'static str {
        match self {
            Self::Great | Self::Comfortable => "ok",
            Self::Playable => "warn",
            Self::Low => "critical",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Advice {
    Excellent,
    Good,
    Limited,
    Poor,
    Unknown,
}

impl Advice {
    pub fn label_ru(self) -> &'static str {
        match self {
            Self::Excellent => "уверенно",
            Self::Good => "хорошо",
            Self::Limited => "с оговорками",
            Self::Poor => "не для этого",
            Self::Unknown => "мало данных",
        }
    }

    pub fn is_positive(self) -> bool {
        matches!(self, Self::Excellent | Self::Good)
    }

    pub fn css_class(self) -> &'static str {
        match self {
            Self::Excellent | Self::Good => "ok",
            Self::Limited => "warn",
            Self::Poor => "critical",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Debug)]
pub struct GameEstimate {
    pub name: &'static str,
    pub fps_low: u32,
    pub fps_mid: u32,
    pub fps_high: u32,
    pub rating: FpsRating,
    pub cpu_limited: bool,
}

#[derive(Clone, Debug)]
pub struct TaskAssessment {
    pub title: &'static str,
    pub advice: Advice,
    pub detail: String,
}

#[derive(Clone, Debug, Default)]
pub struct Forecast {
    pub gpu_name: Option<String>,
    #[allow(dead_code)]
    pub gpu_score: Option<u32>,
    pub gpu_vram_gb: Option<f32>,
    pub gpu_mobile: bool,
    pub cpu_name: Option<String>,
    #[allow(dead_code)]
    pub cpu_score: Option<u32>,
    pub cpu_approx: bool,
    pub ram_gb: Option<f32>,
    pub estimates: Vec<GameEstimate>,
    pub tasks: Vec<TaskAssessment>,
    pub summary: String,
}

#[derive(Clone, Copy)]
struct GpuSpec {
    score: u32,
    vram_gb: f32,
}

/// Relative raster performance. Reference: Radeon RX 9070 XT = 100.
/// The VRAM figure is for the typical version of the card; it is used only for
/// coarse task suitability, not for FPS arithmetic.
const GPU_TABLE: &[(&str, u32, f32)] = &[
    ("rtx 5090 laptop", 130, 24.0),
    ("rtx 5080 laptop", 92, 16.0),
    ("rtx 5070 ti laptop", 72, 12.0),
    ("rtx 5070 laptop", 56, 8.0),
    ("rtx 5060 laptop", 44, 8.0),
    ("rtx 5050 laptop", 31, 8.0),
    ("rtx 4090 laptop", 85, 16.0),
    ("rtx 4080 laptop", 70, 12.0),
    ("rtx 4070 laptop", 52, 8.0),
    ("rtx 4060 laptop", 36, 8.0),
    ("rtx 4050 laptop", 25, 6.0),
    ("rtx 3080 ti laptop", 55, 16.0),
    ("rtx 3080 laptop", 48, 16.0),
    ("rtx 3070 ti laptop", 43, 8.0),
    ("rtx 3070 laptop", 38, 8.0),
    ("rtx 3060 laptop", 28, 6.0),
    ("rtx 3050 ti laptop", 22, 4.0),
    ("rtx 3050 laptop", 18, 4.0),
    ("rtx 2080 laptop", 30, 8.0),
    ("rtx 2070 laptop", 24, 8.0),
    ("rtx 2060 laptop", 19, 6.0),
    ("gtx 1660 ti laptop", 20, 6.0),
    ("gtx 1650 laptop", 13, 4.0),
    ("rx 7900m", 62, 16.0),
    ("rx 7800m", 55, 12.0),
    ("rx 7700s", 45, 8.0),
    ("rx 7600s", 34, 8.0),
    ("rx 7600m xt", 33, 8.0),
    ("rx 7600m", 29, 8.0),
    ("rx 6800m", 48, 12.0),
    ("rx 6700m", 39, 10.0),
    ("rx 6600m", 28, 8.0),
    ("rx 6500m", 18, 4.0),
    ("rtx 5090", 220, 32.0),
    ("rtx 5080", 150, 16.0),
    ("rtx 5070 ti", 118, 16.0),
    ("rtx 5070", 98, 12.0),
    ("rtx 5060 ti", 82, 8.0),
    ("rtx 5060", 65, 8.0),
    ("rtx 5050", 44, 8.0),
    ("rtx 4090", 145, 24.0),
    ("rtx 4080 super", 113, 16.0),
    ("rtx 4080", 108, 16.0),
    ("rtx 4070 ti super", 94, 16.0),
    ("rtx 4070 ti", 86, 12.0),
    ("rtx 4070 super", 82, 12.0),
    ("rtx 4070", 70, 12.0),
    ("rtx 4060 ti", 57, 8.0),
    ("rtx 4060", 43, 8.0),
    ("rtx 4050", 28, 6.0),
    ("rtx 3090 ti", 112, 24.0),
    ("rtx 3090", 102, 24.0),
    ("rtx 3080 ti", 96, 12.0),
    ("rtx 3080", 86, 10.0),
    ("rtx 3070 ti", 72, 8.0),
    ("rtx 3070", 66, 8.0),
    ("rtx 3060 ti", 58, 8.0),
    ("rtx 3060", 42, 12.0),
    ("rtx 3050", 26, 6.0),
    ("rtx 2080 ti", 64, 11.0),
    ("rtx 2080 super", 53, 8.0),
    ("rtx 2080", 50, 8.0),
    ("rtx 2070 super", 45, 8.0),
    ("rtx 2070", 40, 8.0),
    ("rtx 2060 super", 38, 8.0),
    ("rtx 2060", 31, 6.0),
    ("gtx 1660 ti", 27, 6.0),
    ("gtx 1660 super", 25, 6.0),
    ("gtx 1660", 23, 6.0),
    ("gtx 1650 super", 21, 4.0),
    ("gtx 1650", 16, 4.0),
    ("gtx 1080 ti", 45, 11.0),
    ("gtx 1080", 36, 8.0),
    ("gtx 1070 ti", 31, 8.0),
    ("gtx 1070", 29, 8.0),
    ("gtx 1060", 16, 6.0),
    ("gtx 1050 ti", 10, 4.0),
    ("gtx 1050", 8, 2.0),
    ("gt 1030", 4, 2.0),
    ("rx 9070 xt", 100, 16.0),
    ("rx 9070", 88, 16.0),
    ("rx 9060 xt", 62, 16.0),
    ("rx 7900 xtx", 108, 24.0),
    ("rx 7900 xt", 91, 20.0),
    ("rx 7900 gre", 80, 16.0),
    ("rx 7800 xt", 71, 16.0),
    ("rx 7700 xt", 60, 12.0),
    ("rx 7600 xt", 43, 16.0),
    ("rx 7600", 39, 8.0),
    ("rx 6950 xt", 87, 16.0),
    ("rx 6900 xt", 82, 16.0),
    ("rx 6800 xt", 77, 16.0),
    ("rx 6800", 68, 16.0),
    ("rx 6750 xt", 60, 12.0),
    ("rx 6700 xt", 55, 12.0),
    ("rx 6650 xt", 44, 8.0),
    ("rx 6600 xt", 42, 8.0),
    ("rx 6600", 36, 8.0),
    ("rx 6500 xt", 20, 4.0),
    ("rx 5700 xt", 40, 8.0),
    ("rx 5600 xt", 31, 6.0),
    ("rx 5500 xt", 20, 4.0),
    ("rx vega 56", 25, 8.0),
    ("radeon vii", 36, 16.0),
    ("arc b580", 68, 12.0),
    ("arc b570", 56, 10.0),
    ("arc a770", 45, 16.0),
    ("arc a750", 40, 8.0),
    ("arc a580", 34, 8.0),
    ("arc a380", 19, 6.0),
    ("arc 140v", 12, 0.0),
    ("arc 130v", 8, 0.0),
    ("radeon 890m", 12, 0.0),
    ("radeon 880m", 10, 0.0),
    ("radeon 780m", 9, 0.0),
    ("radeon 760m", 7, 0.0),
    ("radeon 740m", 4, 0.0),
    ("radeon 680m", 6, 0.0),
    ("radeon 660m", 5, 0.0),
    ("radeon vega 8", 3, 0.0),
    ("radeon vega 7", 2, 0.0),
    ("iris xe", 4, 0.0),
    ("uhd graphics", 2, 0.0),
    ("hd graphics", 1, 0.0),
];

/// CPU score for the FPS ceiling. Reference: Ryzen 7 7700 = 100.
/// Longest matching model wins, so "7700X" is not mistaken for "7700".
const CPU_TABLE: &[(&str, u32)] = &[
    ("ryzen 9 9950x3d", 145),
    ("ryzen 9 9950x", 140),
    ("ryzen 9 9900x", 132),
    ("ryzen 7 9800x3d", 140),
    ("ryzen 7 7800x3d", 132),
    ("ryzen 9 7945hx", 126),
    ("ryzen 9 8945hs", 96),
    ("ryzen 9 7940hs", 95),
    ("ryzen 7 8845hs", 94),
    ("ryzen 7 7840hs", 90),
    ("ryzen 7 7735hs", 79),
    ("ryzen 7 7435hs", 74),
    ("ryzen 7 6800h", 78),
    ("ryzen 5 7640hs", 84),
    ("ryzen 5 7535hs", 69),
    ("ryzen 5 6600h", 67),
    ("ryzen 5 5625u", 55),
    ("ryzen 5 5500u", 50),
    ("ryzen 7 9700x", 124),
    ("ryzen 7 7700x", 108),
    ("ryzen 7 7700", 100),
    ("ryzen 5 9600x", 116),
    ("ryzen 5 7600x", 99),
    ("ryzen 5 7600", 95),
    ("ryzen 5 7500f", 93),
    ("ryzen 7 5800x3d", 105),
    ("ryzen 7 5700x3d", 95),
    ("ryzen 7 5800x", 90),
    ("ryzen 7 5700x", 84),
    ("ryzen 7 5700g", 78),
    ("ryzen 7 5800h", 72),
    ("ryzen 7 4800h", 65),
    ("ryzen 5 5600x", 82),
    ("ryzen 5 5600", 79),
    ("ryzen 5 5500", 68),
    ("ryzen 5 3600", 61),
    ("ryzen 9 7950x", 132),
    ("ryzen 9 7900x", 126),
    ("ryzen 9 5950x", 108),
    ("ryzen 9 5900x", 100),
    ("ryzen 9 3900x", 86),
    ("ultra 9 285k", 128),
    ("ultra 7 265k", 122),
    ("ultra 5 245k", 112),
    ("ultra 9 275hx", 125),
    ("ultra 7 255h", 100),
    ("ultra 7 155h", 88),
    ("ultra 5 125h", 78),
    ("i9 14900", 122),
    ("i9 13900", 118),
    ("i7 14700", 112),
    ("i7 13700", 112),
    ("i5 14600", 108),
    ("i5 13600", 100),
    ("i5 13400", 88),
    ("i5 12400", 82),
    ("i5 11400", 70),
    ("i5 10400", 60),
    ("i7 12700h", 86),
    ("i7 12700", 94),
    ("i7 11800h", 78),
    ("i7 10750h", 70),
    ("i7 10700", 80),
    ("i7 9750h", 64),
    ("i7 9700", 72),
    ("i5 12500h", 80),
    ("i5 11400h", 68),
    ("i5 10300h", 56),
    ("i5 9300h", 52),
    ("i3 12100", 72),
    ("i3 10100", 55),
    ("i9 14900hx", 124),
    ("i7 14650hx", 105),
    ("i7 13650hx", 96),
];

/// Games are anchored to RX 9070 XT + Ryzen 7 7700 at 1080p, High settings
/// (no ray tracing, no upscaling). Values are rounded reviewer averages, not
/// in-game benchmarks of this particular machine.
struct GameBase {
    name: &'static str,
    fps_1080p_high: f32,
    cpu_cap_1080p: f32,
}

const GAMES: &[GameBase] = &[
    GameBase {
        name: "Counter-Strike 2",
        fps_1080p_high: 300.0,
        cpu_cap_1080p: 300.0,
    },
    GameBase {
        name: "Dota 2",
        fps_1080p_high: 230.0,
        cpu_cap_1080p: 250.0,
    },
    GameBase {
        name: "Fortnite",
        fps_1080p_high: 160.0,
        cpu_cap_1080p: 210.0,
    },
    GameBase {
        name: "GTA V",
        fps_1080p_high: 160.0,
        cpu_cap_1080p: 180.0,
    },
    GameBase {
        name: "Cyberpunk 2077",
        fps_1080p_high: 80.0,
        cpu_cap_1080p: 135.0,
    },
];

fn normalize_name(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    let cleaned = lower.replace("(tm)", " ").replace("(r)", " ");
    let mut out = String::with_capacity(name.len());
    let mut pending_space = false;
    for ch in cleaned.chars() {
        if ch.is_ascii_alphanumeric() {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            out.push(ch);
            pending_space = false;
        } else {
            pending_space = true;
        }
    }
    out
}

fn gpu_spec(name: &str) -> Option<GpuSpec> {
    let normalized = normalize_name(name);
    let mut best: Option<(&str, GpuSpec)> = None;
    for &(pattern, score, vram_gb) in GPU_TABLE {
        if normalized.contains(pattern)
            && best.is_none_or(|(current, _)| pattern.len() > current.len())
        {
            best = Some((pattern, GpuSpec { score, vram_gb }));
        }
    }
    best.map(|(_, spec)| spec)
}

fn cpu_score(name: &str) -> (Option<u32>, bool) {
    let normalized = normalize_name(name);
    let mut best: Option<(&str, u32)> = None;
    for &(pattern, score) in CPU_TABLE {
        if normalized.contains(pattern)
            && best.is_none_or(|(current, _)| pattern.len() > current.len())
        {
            best = Some((pattern, score));
        }
    }
    if let Some((_, score)) = best {
        return (Some(score), false);
    }
    let fallback = if normalized.contains("ryzen ai 9") {
        Some(105)
    } else if normalized.contains("ryzen ai 7") {
        Some(90)
    } else if normalized.contains("ultra 9") {
        Some(120)
    } else if normalized.contains("ultra 7") {
        Some(100)
    } else if normalized.contains("ultra 5") {
        Some(80)
    } else if normalized.contains("ryzen 9") || normalized.contains("i9") {
        Some(85)
    } else if normalized.contains("ryzen 7") || normalized.contains("i7") {
        Some(70)
    } else if normalized.contains("ryzen 5") || normalized.contains("i5") {
        Some(55)
    } else if normalized.contains("ryzen 3") || normalized.contains("i3") {
        Some(40)
    } else if normalized.contains("celeron") || normalized.contains("athlon") {
        Some(20)
    } else {
        None
    };
    (fallback, fallback.is_some())
}

fn is_basic_display(gpu: &crate::model::GpuInfo) -> bool {
    let lower = gpu.name.to_ascii_lowercase();
    lower.contains("microsoft basic display") || lower.contains("microsoft basic render")
}

fn is_working(gpu: &crate::model::GpuInfo) -> bool {
    gpu.config_error.unwrap_or(0) == 0
        && gpu
            .status
            .as_deref()
            .is_none_or(|status| status.eq_ignore_ascii_case("ok"))
}

fn pick_gpu(hw: &HardwareInfo) -> Option<(&crate::model::GpuInfo, Option<GpuSpec>)> {
    let candidates: Vec<&crate::model::GpuInfo> = hw
        .video
        .iter()
        .filter(|gpu| !is_basic_display(gpu) && is_working(gpu))
        .collect();
    let candidates = if candidates.is_empty() {
        hw.video
            .iter()
            .filter(|gpu| !is_basic_display(gpu))
            .collect::<Vec<_>>()
    } else {
        candidates
    };
    candidates
        .into_iter()
        .map(|gpu| (gpu, gpu_spec(&gpu.name)))
        .max_by_key(|(_, spec)| spec.map_or(0, |value| value.score))
}

fn effective_ram_gb(hw: &HardwareInfo) -> Option<f32> {
    let bytes = hw.total_ram_bytes.or_else(|| {
        let sum: u64 = hw
            .memory
            .iter()
            .filter_map(|module| module.capacity_bytes)
            .sum();
        (sum > 0).then_some(sum)
    })?;
    if bytes == 0 {
        return None;
    }
    let gib = bytes as f32 / 1024.0 / 1024.0 / 1024.0;
    // Windows reserves a little RAM, so a 32 GB kit often reports ~31.6 GiB.
    // Round to the installed capacity class for sensible task thresholds.
    let nominal = if gib >= 56.0 {
        64.0
    } else if gib >= 40.0 {
        48.0
    } else if gib >= 28.0 {
        32.0
    } else if gib >= 20.0 {
        24.0
    } else if gib >= 14.0 {
        16.0
    } else if gib >= 10.0 {
        12.0
    } else if gib >= 6.5 {
        8.0
    } else if gib >= 3.0 {
        4.0
    } else {
        gib
    };
    Some(nominal)
}

fn estimate_one(
    game: &GameBase,
    gpu_rel: f32,
    cpu_rel: f32,
    resolution: Resolution,
    quality: Quality,
) -> GameEstimate {
    let gpu_fps = game.fps_1080p_high * gpu_rel * resolution.factor() * quality.factor();
    let cpu_cap = game.cpu_cap_1080p * cpu_rel * quality.cpu_factor();
    let fps = gpu_fps.min(cpu_cap).max(5.0);
    let mid = round_to_5(fps);
    let low = round_to_5(mid as f32 * 0.82);
    let high = round_to_5(mid as f32 * 1.18);
    GameEstimate {
        name: game.name,
        fps_low: low,
        fps_mid: mid,
        fps_high: high,
        rating: FpsRating::from_mid(mid),
        cpu_limited: cpu_cap < gpu_fps * 0.98,
    }
}

fn round_to_5(value: f32) -> u32 {
    ((value / 5.0).round() as u32 * 5).max(5)
}

fn fps_for(
    game: &GameBase,
    gpu_rel: f32,
    cpu_rel: f32,
    resolution: Resolution,
    quality: Quality,
) -> GameEstimate {
    estimate_one(game, gpu_rel, cpu_rel, resolution, quality)
}

fn gaming_advice(fps: &GameEstimate) -> Advice {
    match fps.fps_mid {
        value if value >= 75 => Advice::Excellent,
        value if value >= 50 => Advice::Good,
        value if value >= 30 => Advice::Limited,
        _ => Advice::Poor,
    }
}

fn task(title: &'static str, advice: Advice, detail: impl Into<String>) -> TaskAssessment {
    TaskAssessment {
        title,
        advice,
        detail: detail.into(),
    }
}

fn build_tasks(
    gpu_score: Option<u32>,
    vram_gb: Option<f32>,
    cpu_score: Option<u32>,
    ram_gb: Option<f32>,
    gpu_rel: f32,
    cpu_rel: f32,
) -> Vec<TaskAssessment> {
    let mut tasks = Vec::new();

    // Office, study and browser.
    let (office, office_detail) = match (cpu_score, ram_gb) {
        (Some(cpu), Some(ram)) if cpu >= 50 && ram >= 16.0 => (
            Advice::Excellent,
            "Браузер, документы, таблицы, онлайн-видео и учёба — без заметных ограничений.",
        ),
        (Some(cpu), Some(ram)) if cpu >= 35 && ram >= 8.0 => (
            Advice::Good,
            "Базовые офисные задачи и учёба идут уверенно; при десятках вкладок 16 ГБ ОЗУ будет комфортнее.",
        ),
        (Some(cpu), Some(ram)) if cpu >= 20 && ram >= 4.0 => (
            Advice::Limited,
            "Для простых документов и браузера хватит, но 4–8 ГБ ОЗУ и слабый процессор будут заметно тормозить.",
        ),
        (Some(_), Some(_)) => (
            Advice::Poor,
            "Для современного браузера и офисных задач объём ОЗУ и возможности процессора слишком малы.",
        ),
        _ => (
            Advice::Unknown,
            "Недостаточно данных о процессоре или объёме оперативной памяти.",
        ),
    };
    tasks.push(task("Учёба, офис и браузер", office, office_detail));

    // Programming.
    let (programming, prog_detail) = match (cpu_score, ram_gb) {
        (Some(cpu), Some(ram)) if cpu >= 80 && ram >= 16.0 => (
            Advice::Excellent,
            "Среда разработки, сборка проектов, контейнеры и несколько сервисов одновременно — с хорошим запасом.",
        ),
        (Some(cpu), Some(ram)) if cpu >= 60 && ram >= 16.0 => (
            Advice::Good,
            "Учебные и рабочие проекты, IDE и локальные сервисы идут комфортно; тяжёлые сборки зависят от процессора.",
        ),
        (Some(cpu), Some(ram)) if cpu >= 45 && ram >= 8.0 => (
            Advice::Limited,
            "Для простых проектов и учёбы подойдёт; для тяжёлых сборок и виртуальных машин стоит добавить ОЗУ.",
        ),
        (Some(_), Some(_)) => (
            Advice::Poor,
            "Для комфортной разработки не хватает производительности процессора или памяти.",
        ),
        _ => (
            Advice::Unknown,
            "Недостаточно данных о процессоре или объёме оперативной памяти.",
        ),
    };
    tasks.push(task("Программирование и работа", programming, prog_detail));

    // Photo and video editing.
    let (photo, photo_detail) = match (gpu_score, vram_gb, ram_gb) {
        (None, _, _) => (
            Advice::Unknown,
            "Видеокарта не распознана в базе оценок — для монтажа и обработки фото нужен установленный драйвер.",
        ),
        (Some(score), Some(vram), Some(ram)) if score >= 75 && vram >= 8.0 && ram >= 32.0 => (
            Advice::Excellent,
            "Фотообработка, монтаж 4K-роликов и цветокоррекция — уверенно; большой объём ОЗУ помогает в многозадачности.",
        ),
        (Some(score), Some(vram), Some(ram)) if score >= 45 && vram >= 6.0 && ram >= 16.0 => (
            Advice::Good,
            "Монтаж Full HD и 4K средних проектов, обработка фото — комфортно; очень тяжёлые таймлайны могут потребовать больше ОЗУ.",
        ),
        (Some(score), Some(_), Some(ram)) if score >= 8 && ram >= 8.0 => (
            Advice::Limited,
            "Простые фото и короткие ролики — да; для серьёзного монтажа нужна дискретная видеокарта и 16+ ГБ ОЗУ.",
        ),
        (Some(_), _, Some(_)) => (
            Advice::Poor,
            "Для современного видеомонтажа возможностей видеокарты и памяти недостаточно.",
        ),
        _ => (
            Advice::Unknown,
            "Недостаточно данных о видеокарте или оперативной памяти.",
        ),
    };
    tasks.push(task("Фото и видеомонтаж", photo, photo_detail));

    // 3D modelling and rendering.
    let (three_d, three_d_detail) = match (gpu_score, vram_gb, ram_gb) {
        (None, _, _) => (
            Advice::Unknown,
            "Видеокарта не распознана в базе оценок — оценить 3D и рендер нельзя.",
        ),
        (Some(score), Some(vram), Some(ram)) if score >= 85 && vram >= 12.0 && ram >= 32.0 => (
            Advice::Excellent,
            "Моделирование, GPU-рендер и текстуры высокого разрешения — уверенно; 16 ГБ видеопамяти дают хороший запас.",
        ),
        (Some(score), Some(vram), Some(ram)) if score >= 55 && vram >= 8.0 && ram >= 16.0 => (
            Advice::Good,
            "Учебные и средние 3D-проекты, рендер и моделирование — хорошо; очень сложные сцены будут рендериться дольше.",
        ),
        (Some(score), Some(vram), Some(ram)) if score >= 25 && vram >= 6.0 && ram >= 8.0 => (
            Advice::Limited,
            "Простые 3D-модели и учебные проекты — с оговорками; для тяжёлых сцен не хватит видеопамяти и скорости.",
        ),
        (Some(_), _, Some(_)) => (
            Advice::Poor,
            "Для современного 3D-моделирования и рендера производительности недостаточно.",
        ),
        _ => (
            Advice::Unknown,
            "Недостаточно данных о видеокарте или оперативной памяти.",
        ),
    };
    tasks.push(task("3D-моделирование и рендер", three_d, three_d_detail));

    // Local AI.
    let (ai, ai_detail) = match (gpu_score, vram_gb) {
        (None, _) => (
            Advice::Unknown,
            "Видеокарта не распознана в базе оценок — локальные нейросети не оцениваются.",
        ),
        (Some(score), Some(vram)) if score >= 60 && vram >= 16.0 => (
            Advice::Excellent,
            "Локальные нейросети среднего размера (в том числе языковые модели и генерация изображений) — уверенно; скорость зависит от модели и софта.",
        ),
        (Some(score), Some(vram)) if score >= 40 && vram >= 10.0 => (
            Advice::Good,
            "Небольшие и средние локальные модели — комфортно; очень большие модели требуют больше видеопамяти.",
        ),
        (Some(score), Some(vram)) if score >= 20 && vram >= 6.0 => (
            Advice::Limited,
            "Только компактные локальные модели; для серьёзной работы с нейросетями нужна видеокарта с 12+ ГБ памяти.",
        ),
        (Some(_), Some(_)) => (
            Advice::Poor,
            "Для локальных нейросетей не хватает видеопамяти; облачные сервисы остаются разумной альтернативой.",
        ),
        _ => (
            Advice::Unknown,
            "Недостаточно данных о видеопамяти.",
        ),
    };
    tasks.push(task("Локальные нейросети", ai, ai_detail));

    // Games: judge standard presets independently from the selected FPS view.
    if gpu_score.is_none() {
        for title in [
            "Современные игры Full HD",
            "Современные игры 2K",
            "Современные игры 4K",
        ] {
            tasks.push(task(
                title,
                Advice::Unknown,
                "Видеокарта не распознана в базе оценок — FPS не рассчитываем, чтобы не выдумывать цифры.",
            ));
        }
    } else {
        let cyberpunk = &GAMES[GAMES.len() - 1];
        for (title, resolution) in [
            ("Современные игры Full HD", Resolution::FullHd),
            ("Современные игры 2K", Resolution::Qhd),
            ("Современные игры 4K", Resolution::Uhd),
        ] {
            let estimate = fps_for(cyberpunk, gpu_rel, cpu_rel, resolution, Quality::High);
            let advice = gaming_advice(&estimate);
            let detail = format!(
                "{} — высокие настройки: ≈ {}–{} FPS. Ориентир по Cyberpunk 2077 и другим тяжёлым играм.",
                resolution.short_ru(),
                estimate.fps_low,
                estimate.fps_high
            );
            tasks.push(task(title, advice, detail));
        }
    }
    tasks
}

fn build_summary(gpu_score: Option<u32>, tasks: &[TaskAssessment], ram_gb: Option<f32>) -> String {
    if gpu_score.is_none() {
        let office_ok = tasks.first().is_some_and(|item| item.advice.is_positive());
        return if office_ok {
            "Видеокарта не распознана в базе оценок, поэтому FPS, 3D и нейросети не оцениваются. Для учёбы, офиса и браузера компьютер подходит.".into()
        } else {
            "Видеокарта не распознана в базе оценок — FPS и творческие задачи оценить нельзя. Проверьте, установлен ли драйвер видеоадаптера.".into()
        };
    }
    let advice = |title: &str| {
        tasks
            .iter()
            .find(|item| item.title == title)
            .map(|item| item.advice)
    };
    let mut suitable = Vec::new();
    if advice("Учёба, офис и браузер").is_some_and(Advice::is_positive) {
        suitable.push("учёба, офис и браузер");
    }
    if advice("Программирование и работа").is_some_and(Advice::is_positive) {
        suitable.push("программирование");
    }
    if advice("Фото и видеомонтаж").is_some_and(Advice::is_positive) {
        suitable.push("фото и видеомонтаж");
    }
    if advice("3D-моделирование и рендер").is_some_and(Advice::is_positive) {
        suitable.push("3D-моделирование и рендер");
    }
    if advice("Локальные нейросети").is_some_and(Advice::is_positive) {
        suitable.push("локальные нейросети");
    }
    let full_hd = advice("Современные игры Full HD").is_some_and(Advice::is_positive);
    let two_k = advice("Современные игры 2K").is_some_and(Advice::is_positive);
    let four_k = advice("Современные игры 4K").is_some_and(Advice::is_positive);
    let games = match (full_hd, two_k, four_k) {
        (true, true, true) => Some("современные игры в Full HD, 2K и 4K"),
        (true, true, false) => Some("современные игры в Full HD и 2K"),
        (true, false, _) => Some("современные игры в Full HD"),
        _ => None,
    };
    if let Some(games) = games {
        suitable.push(games);
    }
    let mut tail = String::new();
    if !full_hd {
        tail.push_str(" Для современных тяжёлых игр возможностей видеокарты недостаточно.");
    } else if !four_k {
        tail.push_str(
            " 4K-игры возможны с понижением настроек; для ультра-4K нужен более быстрый GPU.",
        );
    }
    if ram_gb.is_some_and(|ram| ram < 16.0) {
        tail.push_str(" Для современных игр и многозадачности желательно 16 ГБ ОЗУ.");
    }
    if suitable.is_empty() {
        return format!(
            "Для современных игр и тяжёлых задач компьютер не предназначен.{}",
            tail
        );
    }
    let prefix = if four_k || suitable.len() >= 6 {
        "Компьютер уверенно подходит для"
    } else {
        "Компьютер хорошо подходит для"
    };
    format!("{prefix}: {}.{}", suitable.join(", "), tail)
}

pub fn forecast(hw: &HardwareInfo, resolution: Resolution, quality: Quality) -> Forecast {
    let (gpu, spec) = match pick_gpu(hw) {
        Some((gpu, spec)) => (Some(gpu), spec),
        None => (None, None),
    };
    let gpu_name = gpu.map(|gpu| gpu.name.clone());
    let gpu_score = spec.map(|spec| spec.score);
    let gpu_vram_gb = spec.map(|spec| spec.vram_gb);
    let gpu_mobile = gpu_name
        .as_deref()
        .is_some_and(|name| name.to_ascii_lowercase().contains("laptop"));
    let gpu_rel = gpu_score.map_or(0.0, |score| score as f32 / 100.0);

    let cpu = hw.cpus.first();
    let cpu_name = cpu.map(|cpu| cpu.name.clone());
    let (cpu_score, cpu_approx) = cpu.map(|cpu| cpu_score(&cpu.name)).unwrap_or((None, false));
    let cpu_rel = cpu_score.map_or(1.0, |score| score as f32 / 100.0);
    let ram_gb = effective_ram_gb(hw);

    let mut estimates = Vec::new();
    if gpu_score.is_some() {
        for game in GAMES {
            estimates.push(estimate_one(game, gpu_rel, cpu_rel, resolution, quality));
        }
    }
    let tasks = build_tasks(gpu_score, gpu_vram_gb, cpu_score, ram_gb, gpu_rel, cpu_rel);
    let summary = build_summary(gpu_score, &tasks, ram_gb);

    Forecast {
        gpu_name,
        gpu_score,
        gpu_vram_gb,
        gpu_mobile,
        cpu_name,
        cpu_score,
        cpu_approx,
        ram_gb,
        estimates,
        tasks,
        summary,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CpuInfo, GpuInfo};

    fn hardware(gpu: &str, cpu: &str, ram_gb: u64) -> HardwareInfo {
        let mut hw = HardwareInfo::default();
        hw.video.push(GpuInfo {
            name: gpu.into(),
            status: Some("OK".into()),
            config_error: Some(0),
            ..Default::default()
        });
        hw.cpus.push(CpuInfo {
            name: cpu.into(),
            ..Default::default()
        });
        hw.total_ram_bytes = Some(ram_gb * 1024 * 1024 * 1024);
        hw
    }

    #[test]
    fn gpu_database_prefers_longest_variant() {
        assert_eq!(
            gpu_spec("NVIDIA GeForce RTX 4060 Laptop GPU").map(|s| s.score),
            Some(36)
        );
        assert_eq!(
            gpu_spec("NVIDIA GeForce RTX 4060").map(|s| s.score),
            Some(43)
        );
        assert_eq!(
            gpu_spec("AMD Radeon RX 9070 XT").map(|s| s.score),
            Some(100)
        );
        assert_eq!(gpu_spec("AMD Radeon RX 9070").map(|s| s.score), Some(88));
        assert_eq!(
            gpu_spec("NVIDIA GeForce RTX 4070 Ti SUPER").map(|s| s.score),
            Some(94)
        );
        assert_eq!(
            gpu_spec("AMD Radeon(TM) 780M Graphics").map(|s| s.score),
            Some(9)
        );
        assert!(gpu_spec("Microsoft Basic Display Adapter").is_none());
        assert!(gpu_spec("AMD Radeon(TM) Graphics").is_none());
    }

    #[test]
    fn cpu_models_and_fallback_work() {
        assert_eq!(
            cpu_score("AMD Ryzen 7 7700 8-Core Processor"),
            (Some(100), false)
        );
        assert_eq!(
            cpu_score("AMD Ryzen 7 7700X 8-Core Processor"),
            (Some(108), false)
        );
        assert_eq!(cpu_score("Intel(R) Core(TM) i5-12400F"), (Some(82), false));
        assert_eq!(
            cpu_score("AMD Ryzen(TM) 7 7840HS w/ Radeon 780M"),
            (Some(90), false)
        );
        assert_eq!(cpu_score("AMD Ryzen 5 4500U"), (Some(55), true));
        assert_eq!(cpu_score("Celeron N4020"), (Some(20), true));
    }

    #[test]
    fn reference_pc_gets_plausible_fps_and_4k_is_slower() {
        let hw = hardware(
            "AMD Radeon RX 9070 XT",
            "AMD Ryzen 7 7700 8-Core Processor",
            32,
        );
        let full_hd = forecast(&hw, Resolution::FullHd, Quality::High);
        let ultra_hd = forecast(&hw, Resolution::Uhd, Quality::High);
        let cyberpunk = full_hd
            .estimates
            .iter()
            .find(|e| e.name == "Cyberpunk 2077")
            .expect("cyberpunk estimate");
        assert_eq!(cyberpunk.fps_mid, 80);
        assert!(full_hd
            .tasks
            .iter()
            .any(|t| t.title == "Современные игры Full HD" && t.advice == Advice::Excellent));
        let cyberpunk_4k = ultra_hd
            .estimates
            .iter()
            .find(|e| e.name == "Cyberpunk 2077")
            .expect("4k estimate");
        assert!(cyberpunk_4k.fps_mid < cyberpunk.fps_mid);
        assert!(full_hd
            .tasks
            .iter()
            .any(|t| t.title == "3D-моделирование и рендер" && t.advice == Advice::Excellent));
        assert!(full_hd.summary.contains("Full HD"));
    }

    #[test]
    fn unknown_gpu_does_not_invent_fps() {
        let hw = hardware("AMD Radeon(TM) Graphics", "AMD Ryzen 5 5500U", 16);
        let result = forecast(&hw, Resolution::FullHd, Quality::High);
        assert!(result.estimates.is_empty());
        assert!(result
            .tasks
            .iter()
            .any(|t| t.title == "Локальные нейросети" && t.advice == Advice::Unknown));
        assert!(result.summary.contains("не распознана"));
    }

    #[test]
    fn basic_display_is_not_selected_even_if_it_is_the_only_gpu() {
        let hw = hardware("Microsoft Basic Display Adapter", "AMD Ryzen 5 5600", 16);
        let result = forecast(&hw, Resolution::FullHd, Quality::High);
        assert!(result.gpu_name.is_none());
        assert!(result.estimates.is_empty());
    }
}
