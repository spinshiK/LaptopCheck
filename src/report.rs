//! Rule-based findings and a self-contained, printable HTML report.
//! No external scripts, fonts or images are referenced: the file works offline.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use base64::Engine as _;
use chrono::Local;

use crate::memcheck::{MemKind, MemReport, MemState};
use crate::model::*;
use crate::performance::{self, Quality, Resolution};
use crate::usb::{UsbChange, UsbDevice, UsbEvent};
use crate::util::{format_bytes, format_opt_string, format_wh};

pub struct ReportExtras<'a> {
    pub manual: &'a ManualResults,
    pub stress: &'a StressReport,
    pub mem: &'a MemReport,
    pub device: DeviceKind,
    pub usb_devices: &'a [UsbDevice],
    pub usb_events: &'a [UsbEvent],
    pub usb_error: Option<&'a str>,
    pub usb_started_at: &'a str,
}

fn e(text: &str) -> String {
    html_escape::encode_text(text).into_owned()
}

fn s(value: &Option<String>) -> String {
    e(&format_opt_string(value, "не сообщено"))
}

pub fn build_findings(diag: &Diagnostics, extras: &ReportExtras<'_>) -> Vec<Finding> {
    let mut f = Vec::new();
    if diag.scanned_at.is_none() {
        f.push(Finding::new(
            Severity::Unknown,
            "Диагностика ещё не выполнялась",
            "Нажмите «Обновить диагностику». Пока отчёт содержит только интерактивные результаты.",
        ));
    }

    let hw = &diag.hardware;
    if !hw.errors.is_empty() {
        f.push(Finding::new(
            Severity::Unknown,
            "Часть инвентаризации недоступна",
            format!("При чтении оборудования/EDID возникло замечаний: {}. Подробности — в разделе «Железо».", hw.errors.len()),
        ));
    }
    for gpu in &hw.video {
        let lower = gpu.name.to_ascii_lowercase();
        let bad_status = gpu
            .status
            .as_deref()
            .is_some_and(|st| !st.eq_ignore_ascii_case("OK"));
        let code = gpu.config_error.unwrap_or(0);
        if lower.contains("microsoft basic display") {
            f.push(Finding::new(
                Severity::Critical,
                format!("Проблема с видеоадаптером: {}", gpu.name),
                format!(
                    "Windows использует базовый видеоадаптер без полноценного драйвера (статус: {}). Установите/восстановите драйвер GPU.",
                    format_opt_string(&gpu.status, "не сообщён")
                ),
            ));
        } else if code == 22 {
            f.push(Finding::new(
                Severity::Warn,
                format!("Видеоадаптер отключён в системе: {}", gpu.name),
                "Код 22 (CM_PROB_DISABLED) означает, что устройство отключено в Диспетчере устройств/BIOS, а не обязательно сломано. Если это встроенная графика, убедитесь, что активный видеоадаптер и его драйвер работают и переключение графики не нарушено.",
            ));
        } else if code != 0 || bad_status {
            f.push(Finding::new(
                Severity::Critical,
                format!("Проблема с видеоадаптером: {}", gpu.name),
                format!(
                    "Статус: {}, код ошибки: {code}. Устройство может работать без штатного драйвера или с ошибкой.",
                    format_opt_string(&gpu.status, "не сообщён"),
                ),
            ));
        } else if let Some(version) = gpu
            .driver_version
            .as_deref()
            .filter(|v| !v.trim().is_empty())
        {
            f.push(Finding::new(
                Severity::Ok,
                format!("Драйвер видеоадаптера установлен: {}", gpu.name),
                format!(
                    "Устройство включено и нормально отображается в Диспетчере устройств: статус OK, код ошибки 0. Версия драйвера: {version}. Это подтверждает установку драйвера, но не отсутствие ошибок GPU/VRAM под нагрузкой — для этого нужны проверка видеопамяти (memtest_vulkan) и стресс-тест."
                ),
            ));
        }
    }
    if hw.video.is_empty()
        && diag.scanned_at.is_some()
        && !hw
            .errors
            .iter()
            .any(|er| er.contains("Win32_VideoController"))
    {
        f.push(Finding::new(
            Severity::Unknown,
            "Видеоадаптеры не перечислены",
            "WMI не вернул ни одного видеоадаптера.",
        ));
    }

    // Storage / SMART
    let storage = &diag.storage;
    if storage.smartctl_path.is_none() {
        f.push(Finding::new(
            Severity::Warn,
            "S.M.A.R.T. не проверен: нет smartctl.exe",
            "Положите smartctl.exe рядом с LaptopCheck.exe. Без него здоровье, температура и TBW накопителей неизвестны.",
        ));
    } else if storage.devices.is_empty() {
        f.push(Finding::new(
            Severity::Unknown,
            "S.M.A.R.T. не дал данных",
            "smartctl найден, но не вернул устройств. Проверьте права администратора; для RAID/RST может понадобиться режим AHCI.",
        ));
    }
    for dev in &storage.devices {
        let name = dev
            .model
            .clone()
            .or_else(|| dev.info_name.clone())
            .unwrap_or_else(|| dev.device.clone());
        if dev.health_passed == Some(false) {
            f.push(Finding::new(
                Severity::Critical,
                format!("SMART FAILED: {name}"),
                "Накопитель сообщает, что его здоровье не в норме. Не оставляйте на нём важные данные.",
            ));
        } else if dev.health_passed.is_none() {
            f.push(Finding::new(
                Severity::Unknown,
                format!("SMART health не сообщён: {name}"),
                dev.messages.join(" · "),
            ));
        }
        if let Some(used) = dev.percentage_used {
            if used >= 80 {
                f.push(Finding::new(
                    Severity::Critical,
                    format!("NVMe-ресурс почти исчерпан: {name}"),
                    format!(
                        "Износ по оценке накопителя: {used}% (осталось {}%).",
                        100u32.saturating_sub(used as u32)
                    ),
                ));
            } else if used >= 50 {
                f.push(Finding::new(
                    Severity::Warn,
                    format!("Заметный износ NVMe: {name}"),
                    format!(
                        "Percentage Used = {used}%. Остаточный ресурс по оценке накопителя: {}%.",
                        100u32.saturating_sub(used as u32)
                    ),
                ));
            }
        }
        if dev.critical_warning.is_some_and(|v| v != 0) {
            f.push(Finding::new(
                Severity::Critical,
                format!("NVMe critical warning: {name}"),
                format!(
                    "Критический флаг NVMe = 0x{:X}. Проверьте резервные блоки и журнал ошибок.",
                    dev.critical_warning.unwrap_or(0)
                ),
            ));
        }
        if dev.media_errors.is_some_and(|v| v > 0) || dev.reallocated_sectors.is_some_and(|v| v > 0)
        {
            f.push(Finding::new(
                Severity::Critical,
                format!("Ошибки/переназначенные секторы: {name}"),
                format!(
                    "Media errors: {}, переназначено секторов: {}.",
                    dev.media_errors
                        .map_or_else(|| "н/д".into(), |v| v.to_string()),
                    dev.reallocated_sectors
                        .map_or_else(|| "н/д".into(), |v| v.to_string())
                ),
            ));
        }
        if let Some(spare) = dev.available_spare {
            if dev.spare_threshold.is_some_and(|t| spare <= t) || spare < 10 {
                f.push(Finding::new(
                    Severity::Critical,
                    format!("Мало резервных блоков: {name}"),
                    format!(
                        "Available spare = {spare}%, порог = {}%.",
                        dev.spare_threshold
                            .map_or_else(|| "н/д".into(), |v| v.to_string())
                    ),
                ));
            }
        }
        if dev.temperature_c.is_some_and(|t| t >= 70.0) {
            f.push(Finding::new(
                Severity::Warn,
                format!("Высокая температура накопителя: {name}"),
                format!(
                    "Температура {:.0} °C. Проверьте охлаждение и нагрузку.",
                    dev.temperature_c.unwrap_or(0.0)
                ),
            ));
        }
    }

    // Battery
    let battery = &diag.battery;
    if extras.device == DeviceKind::Desktop {
        f.push(Finding::new(
            Severity::Info,
            "Батарея: проверка не требуется",
            "Выбран тип «Стационарный ПК»: батарея, её износ и автономность не проверяются. Если это ноутбук, переключите тип устройства в боковой панели.",
        ));
    } else {
        if battery.batteries.is_empty() {
            if diag.scanned_at.is_some() {
                f.push(Finding::new(
                    Severity::Info,
                    "Батарея не обнаружена",
                    battery.notes.join(" · "),
                ));
            }
        }
        for b in &battery.batteries {
            match b.wear_pct {
                Some(wear) if wear >= 40.0 => f.push(Finding::new(
                    Severity::Critical,
                    format!("Сильный износ батареи: {}", b.name),
                    format!("Износ {:.0}% (Full / Design = {} / {}). Автономность будет заметно ниже новой.", wear, format_opt_u64(b.full_mwh, "н/д"), format_opt_u64(b.design_mwh, "н/д")),
                )),
                Some(wear) if wear >= 25.0 => f.push(Finding::new(
                    Severity::Warn,
                    format!("Умеренный износ батареи: {}", b.name),
                    format!("Износ {:.0}%. Остаточная ёмкость {:.0}% от заводской.", wear, b.health_pct.unwrap_or(0.0)),
                )),
                Some(wear) => f.push(Finding::new(
                    Severity::Ok,
                    format!("Батарея в хорошей форме: {}", b.name),
                    format!(
                        "Износ {:.0}%, остаточная ёмкость {:.0}% ({} из {}), циклов: {}.",
                        wear,
                        b.health_pct.unwrap_or(0.0),
                        b.full_mwh.map_or_else(|| "н/д".into(), format_wh),
                        b.design_mwh.map_or_else(|| "н/д".into(), format_wh),
                        b.cycle_count.map_or_else(|| "н/д".into(), |v| v.to_string())
                    ),
                )),
                None => f.push(Finding::new(
                    Severity::Unknown,
                    format!("Износ батареи не рассчитан: {}", b.name),
                    "Прошивка не сообщила Design Capacity и/или Full Charge Capacity. Это не значит, что батарея новая.",
                )),
            }
        }
    }

    // Event log
    let ev = &diag.events;
    if !ev.errors.is_empty() {
        f.push(Finding::new(
            Severity::Unknown,
            "Журнал событий прочитан не полностью",
            ev.errors.join(" · "),
        ));
    }
    if ev.kernel_power_41 > 0 {
        f.push(Finding::new(
            Severity::Warn,
            format!("Kernel-Power 41 за 30 дней: {}", ev.kernel_power_41),
            "Были внезапные выключения/перезагрузки. Это может быть плохой контакт питания, изношенная батарея, перегрев или зависание. Смотрите BugcheckCode в событиях ниже.",
        ));
    }
    if ev.storage_reset > 0 {
        f.push(Finding::new(
            Severity::Warn,
            format!("Сбросы накопителя (Event 129) за 30 дней: {}", ev.storage_reset),
            "Драйвер накопителя (обычно stornvme или storahci) сбрасывал устройство после таймаута. Event 129 — предупреждение дискового стека/SSD, а не ошибка оперативной памяти. Частые сбросы — повод проверить SMART, прошивку и драйвер накопителя, настройки питания/ASPM, охлаждение и контакт в слоте.",
        ));
    }
    if ev.video_driver > 0 {
        f.push(Finding::new(
            Severity::Critical,
            format!("Сбои видеодрайвера за 30 дней: {}", ev.video_driver),
            "Зафиксированы события TDR/ошибок драйвера или GPU. Возможны перегрев GPU, нестабильный драйвер или аппаратная деградация.",
        ));
    }
    if ev.hardware > 0 {
        f.push(Finding::new(
            Severity::Critical,
            format!("Аппаратные ошибки WHEA за 30 дней: {}", ev.hardware),
            "WHEA обычно указывает на память, процессор, шину PCIe или питание. Требует внимательной проверки.",
        ));
    }
    if ev.bugcheck > 0 {
        f.push(Finding::new(
            Severity::Critical,
            format!("BugCheck/BSOD за 30 дней: {}", ev.bugcheck),
            "В журнале есть записи о синих экранах. Смотрите код BugCheck в событиях ниже.",
        ));
    }
    if ev.disk > 0 {
        f.push(Finding::new(
            Severity::Critical,
            format!("Ошибки диска/файловой системы за 30 дней: {}", ev.disk),
            "Ошибки ввода-вывода, bad block или NTFS могут предшествовать отказу накопителя.",
        ));
    }
    if ev.unexpected_shutdown > 0 {
        f.push(Finding::new(
            Severity::Warn,
            format!(
                "Неожиданные завершения работы (6008): {}",
                ev.unexpected_shutdown
            ),
            "Событие 6008 подтверждает, что Windows не завершилась штатно.",
        ));
    }
    if ev.critical_or_error == 0
        && ev.scanned_warnings == 0
        && ev.errors.is_empty()
        && diag.scanned_at.is_some()
    {
        f.push(Finding::new(
            Severity::Ok,
            "В журналах System и Application нет ошибок/критических событий за 30 дней",
            "Проверялись уровни «Критическая» и «Ошибка» в System и Application; в System также проверялись значимые предупреждения: сбросы накопителей 129, ошибки диска/NTFS и WHEA. Прочие предупреждения и сведения не входят в срез.",
        ));
    } else if ev.relevant == 0 && ev.other > 0 {
        f.push(Finding::new(
            Severity::Info,
            format!("Прочие ошибки в журналах: {}", ev.other),
            "Событий профиля Kernel-Power/видео/WHEA/диск не найдено, но есть другие ошибки уровня Error/Critical.",
        ));
    }

    // BitLocker
    let bl = &diag.bitlocker;
    if !bl.errors.is_empty() {
        f.push(Finding::new(
            Severity::Unknown,
            "Статус BitLocker прочитать не удалось",
            format!(
                "{}. Запустите от администратора или проверьте вручную: manage-bde -status.",
                bl.errors.join(" · ")
            ),
        ));
    }
    for volume in &bl.volumes {
        let name = volume
            .drive_letter
            .as_deref()
            .unwrap_or(volume.mount_point.as_deref().unwrap_or("том"));
        if volume.protection_status.contains("Включена") {
            let problem = volume.conversion_status.contains("приостановлено")
                || volume.conversion_status.contains("Идёт");
            f.push(Finding::new(
                if problem {
                    Severity::Warn
                } else {
                    Severity::Info
                },
                format!("BitLocker включён: {name}"),
                format!(
                    "{}; {}; метод: {}; шифрование {}%; {}.",
                    volume.conversion_status,
                    volume.volume_type,
                    volume.encryption_method,
                    volume
                        .encryption_percent
                        .map_or_else(|| "н/д".into(), |v| format!("{v:.0}")),
                    volume.lock_status
                ),
            ));
        } else if volume.protection_status.contains("Выключена") {
            f.push(Finding::new(
                Severity::Info,
                format!("BitLocker выключен: {name}"),
                format!(
                    "{}; {}. Данные на томе не шифруются BitLocker.",
                    volume.conversion_status, volume.volume_type
                ),
            ));
        }
    }

    // Stress test
    let st = extras.stress;
    match st.state {
        StressState::Idle => f.push(Finding::new(
            Severity::Info,
            "Стресс-тест не запускался",
            "Температуры, частоты и троттлинг под длительной нагрузкой не проверены.",
        )),
        StressState::Running => f.push(Finding::new(
            Severity::Info,
            "Стресс-тест выполняется",
            "Дождитесь завершения и нажмите «Обновить» на вкладке стресс-теста.",
        )),
        StressState::Failed => f.push(Finding::new(
            Severity::Warn,
            "Стресс-тест не запустился",
            st.message
                .clone()
                .unwrap_or_else(|| "FurMark/HeavyLoad не запущен.".into()),
        )),
        StressState::Completed | StressState::Stopped => {
            let early_stop =
                st.state == StressState::Stopped && st.elapsed_secs < st.planned_secs as f64 * 0.8;
            let has_temps = st.max_cpu_temp_c.is_some() || st.max_gpu_temp_c.is_some();
            let has_clocks = st.max_cpu_clock_mhz.is_some() || st.max_gpu_clock_mhz.is_some();
            if st.samples.is_empty() {
                f.push(Finding::new(
                    Severity::Unknown,
                    "Стресс-тест не дал телеметрии",
                    st.message
                        .clone()
                        .unwrap_or_else(|| "Нет ни одного отсчёта датчиков.".into()),
                ));
            } else if st.throttle_detected {
                f.push(Finding::new(
                    Severity::Warn,
                    "Стресс-тест: признаки троттлинга или перегрева",
                    st.throttle_notes.join(" · "),
                ));
            } else if early_stop {
                f.push(Finding::new(
                    Severity::Info,
                    "Стресс-тест остановлен досрочно — устойчивость не проверена",
                    format!(
                        "Длительность {:.0} с из запланированных {} с. {}",
                        st.elapsed_secs,
                        st.planned_secs,
                        st.message.clone().unwrap_or_default()
                    ),
                ));
            } else if !has_temps && !has_clocks {
                f.push(Finding::new(
                    Severity::Unknown,
                    "Стресс-тест: датчики температуры/частоты недоступны",
                    "Троттлинг не обнаружен, но и подтвердить отсутствие перегрева нечем. Установите/запустите LibreHardwareMonitor и повторите тест.",
                ));
            } else if !has_temps {
                f.push(Finding::new(
                    Severity::Info,
                    "Стресс-тест: по частотам троттлинг не выявлен, температуры недоступны",
                    format!(
                        "Длительность {:.0} с; макс. частота CPU {}, GPU {}. Датчики температуры не ответили, поэтому перегрев не проверен; для полноты запустите LibreHardwareMonitor и программу от администратора.",
                        st.elapsed_secs,
                        st.max_cpu_clock_mhz.map_or_else(|| "н/д".into(), |v| format!("{v:.0} МГц")),
                        st.max_gpu_clock_mhz.map_or_else(|| "н/д".into(), |v| format!("{v:.0} МГц")),
                    ),
                ));
            } else {
                f.push(Finding::new(
                    Severity::Ok,
                    "Стресс-тест: устойчивого троттлинга/перегрева не обнаружено",
                    format!(
                        "Длительность {:.0} с; макс. CPU {:.0} °C / {:.0} МГц, макс. GPU {} / {}. Это ограниченная проверка, а не гарантия отсутствия дефекта.",
                        st.elapsed_secs,
                        st.max_cpu_temp_c.unwrap_or(0.0),
                        st.max_cpu_clock_mhz.unwrap_or(0.0),
                        st.max_gpu_temp_c.map_or_else(|| "н/д".into(), |v| format!("{v:.0} °C")),
                        st.max_gpu_clock_mhz.map_or_else(|| "н/д".into(), |v| format!("{v:.0} МГц")),
                    ),
                ));
            }
        }
    }

    // Built-in CPU/RAM and memtest_vulkan VRAM checks.
    let mem = extras.mem;
    for kind in MemKind::ALL {
        match mem.latest(kind) {
            None => f.push(Finding::new(
                Severity::Unknown,
                format!("{}: проверка не выполнялась", kind.label_ru()),
                match kind {
                    MemKind::Cpu => "Запустите вкладку «CPU и память» → «Процессор». Встроенная самопроверка не требует EULA и ручных действий.",
                    MemKind::Ram => "Запустите вкладку «CPU и память» → «Оперативная память». Проверяются шаблоны в выделенном блоке ОЗУ (до 2 ГБ).",
                    MemKind::Vram => "Запустите «Видеопамять» (memtest_vulkan). Для стандартной проверки рекомендуется 5–6 минут.",
                },
            )),
            Some(run) => match run.state {
                MemState::Running => f.push(Finding::new(
                    Severity::Info,
                    format!("{}: проверка выполняется", kind.label_ru()),
                    "Дождитесь окончания; тест остановится сам по таймеру.",
                )),
                MemState::Passed => f.push(Finding::new(
                    Severity::Ok,
                    format!("{}: ошибок не обнаружено", kind.label_ru()),
                    run.message.clone(),
                )),
                MemState::Failed => f.push(Finding::new(
                    Severity::Critical,
                    format!("{}: обнаружены ошибки", kind.label_ru()),
                    run.message.clone(),
                )),
                MemState::Stopped => f.push(Finding::new(
                    Severity::Info,
                    format!("{}: проверка остановлена досрочно", kind.label_ru()),
                    "Результат неполный. Запустите тест снова на выбранное время.",
                )),
                MemState::Error => f.push(Finding::new(
                    Severity::Warn,
                    format!("{}: ошибка запуска", kind.label_ru()),
                    run.message.clone(),
                )),
                MemState::NotRun => f.push(Finding::new(
                    Severity::Unknown,
                    format!("{}: проверка не выполнялась", kind.label_ru()),
                    run.message.clone(),
                )),
            },
        }
    }

    // Interactive tests
    let m = extras.manual;
    if m.screen.completed {
        f.push(Finding::new(
            Severity::Ok,
            "Экран: проверены все 6 цветовых полей",
            m.screen.colors_seen.join(", "),
        ));
    } else if !m.screen.colors_seen.is_empty() {
        f.push(Finding::new(
            Severity::Info,
            "Экран: тест не доведён до конца",
            format!("Просмотрено цветов: {}/6.", m.screen.colors_seen.len()),
        ));
    } else {
        f.push(Finding::new(
            Severity::Unknown,
            "Экран: цветовой тест не выполнялся",
            "Битые пиксели и полосы не проверены.",
        ));
    }
    if m.keyboard.total_count > 0 && m.keyboard.pressed_count >= m.keyboard.total_count {
        f.push(Finding::new(
            Severity::Ok,
            "Клавиатура: нажаты все обнаруживаемые клавиши",
            format!(
                "{}/{} уникальных VK. Fn и аппаратные переключатели ОС не видны.",
                m.keyboard.pressed_count, m.keyboard.total_count
            ),
        ));
    } else if m.keyboard.pressed_count > 0 {
        f.push(Finding::new(
            Severity::Info,
            "Клавиатура: проверена частично",
            format!(
                "Нажато уникальных клавиш: {} из {}.",
                m.keyboard.pressed_count, m.keyboard.total_count
            ),
        ));
    } else {
        f.push(Finding::new(Severity::Unknown, "Клавиатура: тест не выполнялся", "Нажимайте клавиши на вкладке «Клавиатура»; зелёная подсветка подтверждает регистрацию."));
    }
    match m.audio.last_ok {
        Some(true) => f.push(Finding::new(Severity::Ok, "Звук: тестовый сигнал воспроизведён", format!("Устройство: {}. Проверка на слух обязательна: программа не измеряет громкость/искажения.", m.audio.device.clone().unwrap_or_else(|| "н/д".into())))),
        Some(false) => f.push(Finding::new(Severity::Warn, "Звук: тест не удался", m.audio.last_message.clone())),
        None => f.push(Finding::new(Severity::Unknown, "Звук: тест не выполнялся", "Воспроизведение сигнала не проверено.")),
    }
    match m.camera.last_ok {
        Some(true) => f.push(Finding::new(
            Severity::Ok,
            "Камера: кадр получен",
            format!(
                "{}×{}, кадров: {}. Проверьте изображение глазами.",
                m.camera.width.unwrap_or(0),
                m.camera.height.unwrap_or(0),
                m.camera.frames
            ),
        )),
        Some(false) => f.push(Finding::new(
            Severity::Warn,
            "Камера: кадр получить не удалось",
            m.camera.last_message.clone(),
        )),
        None if extras.device == DeviceKind::Desktop => f.push(Finding::new(
            Severity::Info,
            "Камера: проверка необязательна",
            "Для стационарного ПК веб-камера не входит в обязательную проверку. Если она есть, запустите тест камеры во вкладке «Тесты».",
        )),
        None => f.push(Finding::new(
            Severity::Unknown,
            "Камера: тест не выполнялся",
            "Захват изображения не проверен.",
        )),
    }
    if let Some(error) = extras.usb_error {
        f.push(Finding::new(
            Severity::Unknown,
            "Мониторинг USB: ошибка",
            error.to_string(),
        ));
    } else if !extras.usb_devices.is_empty() {
        f.push(Finding::new(
            Severity::Info,
            format!("USB: сейчас видно устройств — {}", extras.usb_devices.len()),
            format!("За сеанс зафиксировано изменений: {}. Подключайте/отключайте флешки и мышь в каждой колодке USB.", extras.usb_events.len()),
        ));
    }
    f
}

pub fn overall(f: &[Finding]) -> (Severity, &'static str, String) {
    let critical = f
        .iter()
        .filter(|x| x.severity == Severity::Critical)
        .count();
    let warn = f.iter().filter(|x| x.severity == Severity::Warn).count();
    let unknown = f.iter().filter(|x| x.severity == Severity::Unknown).count();
    if critical > 0 {
        (
            Severity::Critical,
            "Обнаружены критические замечания",
            format!("Критических: {critical}, предупреждений: {warn}. Разберитесь с ними до покупки; отчёт не заменяет разбор продавцом."),
        )
    } else if warn > 0 {
        (
            Severity::Warn,
            "Есть замечания, требующие проверки",
            format!("Предупреждений: {warn}. Часть данных может отсутствовать; смотрите подробности ниже."),
        )
    } else if unknown > 0 {
        (
            Severity::Info,
            "Явных проблем не найдено, но часть проверок не дала данных",
            format!("Недостаточно данных для {unknown} пунктов. Выполните интерактивные тесты и стресс-тест."),
        )
    } else {
        (
            Severity::Ok,
            "По выполненным проверкам проблем не найдено",
            "Это не гарантия идеального состояния: учитывайте ограничения методики в конце отчёта."
                .into(),
        )
    }
}

/// Human-readable bottom line: what is good, what needs attention, what was
/// simply not checked, and what to do next. No numeric "health score" is
/// invented when tests were skipped or sensors were unavailable.
#[derive(Clone, Debug)]
pub struct FinalAssessment {
    pub severity: Severity,
    pub headline: String,
    pub summary: String,
    pub recommendation: String,
    pub strengths: Vec<String>,
    pub issues: Vec<String>,
    pub unchecked: Vec<String>,
    pub notes: Vec<String>,
}

pub fn final_assessment(findings: &[Finding]) -> FinalAssessment {
    let (severity, headline, summary) = overall(findings);
    let mut strengths = Vec::new();
    let mut issues = Vec::new();
    let mut unchecked = Vec::new();
    let mut notes = Vec::new();
    for finding in findings {
        match finding.severity {
            Severity::Ok => strengths.push(finding.title.clone()),
            Severity::Critical | Severity::Warn => issues.push(finding.title.clone()),
            Severity::Unknown => unchecked.push(finding.title.clone()),
            Severity::Info => notes.push(finding.title.clone()),
        }
    }
    let critical = findings
        .iter()
        .filter(|f| f.severity == Severity::Critical)
        .count();
    let warn = findings
        .iter()
        .filter(|f| f.severity == Severity::Warn)
        .count();
    let unknown = findings
        .iter()
        .filter(|f| f.severity == Severity::Unknown)
        .count();
    let ok = findings
        .iter()
        .filter(|f| f.severity == Severity::Ok)
        .count();
    let recommendation = if critical > 0 {
        "Я бы воздержался от покупки, пока критические пункты не устранены и не перепроверены (или пока продавец не сделает существенную скидку, покрывающую ремонт). Это повод для торга или отказа, а не приговор без осмотра специалистом."
    } else if warn > 0 {
        "Покупка возможна, но сначала разберитесь с каждым пунктом «Недочёты и риски»: часть из них может быть безобидной (например, отключённый встроенный GPU или отсутствие прав), а часть — поводом для торга, ремонта или отказа. Не все предупреждения означают поломку."
    } else if unknown > 0 {
        "Критичных замечаний и предупреждений нет, но проверка неполная. Не делайте окончательный вывод, пока не закрыты пункты «Не проверено» — особенно тесты экрана, клавиатуры, звука, камеры и стресс-тест."
    } else if ok > 0 {
        "По проверенным пунктам всё хорошо. Это не гарантия: обязательно осмотрите корпус, петли и вентилятор, проверьте батарею под нагрузкой, комплект поставки и историю устройства."
    } else {
        "Данных пока недостаточно для общей оценки. Запустите диагностику и интерактивные тесты."
    }
    .to_string();
    FinalAssessment {
        severity,
        headline: headline.to_string(),
        summary,
        recommendation,
        strengths,
        issues,
        unchecked,
        notes,
    }
}

fn format_opt_u64(value: Option<u64>, missing: &str) -> String {
    value.map_or_else(|| missing.to_string(), |v| v.to_string())
}

fn badge(severity: Severity) -> String {
    format!(
        "<span class=\"badge {}\">{}</span>",
        severity.css_class(),
        severity.label_ru()
    )
}

fn html_finding(f: &Finding) -> String {
    format!(
        "<article class=\"finding {}\"><div class=\"finding-head\">{}<h3>{}</h3></div><p>{}</p></article>",
        f.severity.css_class(),
        badge(f.severity),
        e(&f.title),
        e(&f.detail)
    )
}

fn kv_table(rows: &[(&str, String)]) -> String {
    let mut out = String::from("<table class=\"kv\"><tbody>");
    for (key, value) in rows {
        let _ = write!(out, "<tr><th>{}</th><td>{}</td></tr>", e(key), value);
    }
    out.push_str("</tbody></table>");
    out
}

fn issues(title: &str, items: &[String], class_name: &str) -> String {
    if items.is_empty() {
        return String::new();
    }
    let mut out = format!(
        "<div class=\"callout {class_name}\"><strong>{}</strong><ul>",
        e(title)
    );
    for item in items {
        let _ = write!(out, "<li>{}</li>", e(item));
    }
    out.push_str("</ul></div>");
    out
}

fn opt_u32(value: Option<u32>, suffix: &str) -> String {
    value.map_or_else(|| "не сообщено".into(), |v| format!("{v}{suffix}"))
}

fn opt_bool(value: Option<bool>) -> String {
    match value {
        Some(true) => "да".into(),
        Some(false) => "нет".into(),
        None => "не сообщено".into(),
    }
}

fn format_uptime(seconds: Option<u64>) -> String {
    let Some(seconds) = seconds else {
        return "неизвестно".into();
    };
    let days = seconds / 86_400;
    let hours = (seconds % 86_400) / 3_600;
    let minutes = (seconds % 3_600) / 60;
    format!("{days} д {hours} ч {minutes} мин")
}

fn stress_state_label(state: StressState) -> &'static str {
    match state {
        StressState::Idle => "не запускался",
        StressState::Running => "выполняется",
        StressState::Completed => "завершён по таймеру",
        StressState::Stopped => "остановлен",
        StressState::Failed => "ошибка запуска",
    }
}

const CSS_REDESIGN: &str = r#"
:root {
  --bg:#f3f0e7; --paper:#fffdf8; --ink:#16262a; --muted:#56676a; --line:#d6d2c5;
  --line-strong:#b8b9ab; --accent:#0d5c55; --accent-soft:#e1efeb; --accent-ink:#073f3a;
  --ok:#176e4d; --warn:#94600d; --critical:#ae4230; --unknown:#596575; --info:#225c91;
  --display:"Palatino Linotype","Book Antiqua",Georgia,serif;
  --sans:"Segoe UI Variable Text","Aptos","Segoe UI",sans-serif;
  --shadow:0 10px 28px rgba(20,38,38,.055);
}
* { box-sizing:border-box; }
html { scroll-behavior:smooth; scroll-padding-top:20px; }
body { margin:0; background:var(--bg); color:var(--ink); font:15.5px/1.62 var(--sans); }
::selection { background:#c6e3dc; color:#102b2c; }
:focus-visible { outline:2px solid var(--accent); outline-offset:3px; }
.wrap { max-width:1240px; margin:0 auto; padding:0 24px; }
.hero { background:radial-gradient(circle at 88% 0,rgba(110,181,163,.22),transparent 32rem),#10292b; color:#f9f6ec; padding:30px 0 34px; border-bottom:5px solid #dfab55; }
.hero .wrap { max-width:1240px; }
.hero-top { display:flex; align-items:center; justify-content:space-between; gap:20px; padding-bottom:15px; border-bottom:1px solid rgba(255,255,255,.15); }
.brand { display:flex; align-items:center; gap:11px; font:700 14px/1 var(--sans); letter-spacing:.04em; text-transform:uppercase; }
.brand svg { width:34px; height:34px; flex:none; }
.hero-meta { color:#b7cfca; font-size:12.5px; text-align:right; line-height:1.45; }
.hero h1 { margin:30px 0 8px; max-width:780px; font:600 52px/1.04 var(--display); letter-spacing:-.015em; color:#fbf8ee; }
.hero .device { font:500 23px/1.3 var(--display); margin:14px 0 2px; color:#f4e6c7; }
.hero .meta { color:#b8cdca; font-size:13px; }
.verdict { display:flex; align-items:flex-start; gap:17px; margin-top:24px; padding:18px 20px; border:1px solid rgba(255,255,255,.2); border-radius:16px; background:rgba(255,255,255,.065); }
.verdict .vbadge { flex:none; border-radius:8px; padding:5px 11px; background:#f0cc82; color:#241b0a; font-weight:750; font-size:11px; letter-spacing:.06em; }
.verdict.critical .vbadge { background:#ffd3ca; color:#711d15; }
.verdict.warn .vbadge { background:#f7d997; color:#4b2f00; }
.verdict.ok .vbadge { background:#c8edda; color:#0a4e35; }
.verdict.info .vbadge { background:#cfe5ff; color:#123f6d; }
.verdict h2 { margin:0 0 3px; font:650 22px/1.25 var(--sans); color:#fffdf7; }
.verdict p { margin:0; color:#d5e4e0; font-size:14px; max-width:82ch; }
.quick { display:grid; grid-template-columns:repeat(6,minmax(0,1fr)); gap:0; margin:25px 0 0; padding-top:18px; border-top:1px solid rgba(255,255,255,.16); }
.quick .kpi { padding:0 16px; border-left:1px solid rgba(255,255,255,.14); min-width:0; }
.quick .kpi:first-child { padding-left:0; border-left:0; }
.kpi .label { color:#9fc0b9; font-size:10.5px; text-transform:uppercase; letter-spacing:.1em; font-weight:700; }
.kpi .value { margin-top:5px; color:#fffdf4; font:600 20px/1.25 var(--display); overflow-wrap:anywhere; }
.kpi .small { margin-top:3px; color:#b5cbc6; font-size:12px; line-height:1.4; overflow-wrap:anywhere; }
.report-layout { display:grid; grid-template-columns:minmax(168px,218px) minmax(0,1fr); gap:34px; align-items:start; padding-top:34px; padding-bottom:46px; }
.rail { position:sticky; top:22px; align-self:start; min-width:0; }
.rail-label { margin:4px 12px 10px; color:var(--muted); font-size:10.5px; text-transform:uppercase; letter-spacing:.12em; font-weight:750; }
.toc { display:flex; flex-direction:column; gap:2px; margin:0; }
.toc a { display:flex; align-items:baseline; gap:10px; padding:8px 12px; border:1px solid transparent; border-radius:9px; color:var(--ink); text-decoration:none; font-size:13.5px; line-height:1.4; }
.toc a::before { content:""; display:inline-block; width:6px; height:6px; flex:none; border-radius:50%; background:var(--line-strong); }
.toc a:hover { background:var(--paper); border-color:var(--line); color:var(--accent); }
.to-top { display:inline-flex; align-items:center; gap:6px; margin:14px 12px 0; padding:7px 0; color:var(--accent); font-size:12.5px; font-weight:650; text-decoration:none; }
.to-top:hover { text-decoration:underline; text-underline-offset:4px; }
main.report { min-width:0; }
section { margin:0 0 26px; padding:29px 31px; border:1px solid var(--line); border-radius:16px; background:var(--paper); box-shadow:var(--shadow); }
section > h2 { margin:0 0 8px; color:var(--ink); font:600 30px/1.17 var(--display); letter-spacing:-.01em; }
section > .lead { margin:0 0 20px; max-width:78ch; color:var(--muted); font-size:14.5px; line-height:1.6; }
h3 { margin:22px 0 8px; color:var(--ink); font:700 17px/1.35 var(--sans); }
h4 { margin:18px 0 8px; color:var(--ink); font:700 14.5px/1.4 var(--sans); }
p { margin:8px 0; }
.muted, .small { color:var(--muted); font-size:13px; }
.finding-grid { display:grid; grid-template-columns:repeat(2,minmax(0,1fr)); gap:12px; }
.finding { padding:15px 16px; border:1px solid var(--line); border-radius:14px; background:#faf8f1; break-inside:avoid; }
.finding.critical { border-color:#e1b3a6; background:#fbede8; }
.finding.warn { border-color:#e1c895; background:#fbf4e2; }
.finding.ok { border-color:#bddbc7; background:#eef6ef; }
.finding.info { border-color:#c3d7e7; background:#eef4fa; }
.finding-head { display:flex; align-items:flex-start; gap:9px; }
.finding h3 { flex:1; margin:0; font:650 14.5px/1.42 var(--sans); }
.finding p { margin:7px 0 0; color:#33474b; font-size:13.5px; line-height:1.55; }
.badge { display:inline-block; flex:none; padding:3px 8px; border-radius:6px; font-size:10.5px; font-weight:750; letter-spacing:.035em; white-space:nowrap; }
.badge.ok { background:#cfe9da; color:#0a5034; }
.badge.info { background:#d5e6f7; color:#163f6a; }
.badge.warn { background:#f6dfae; color:#5b3800; }
.badge.critical { background:#f7d4cb; color:#711f15; }
.badge.unknown { background:#e2e4de; color:#414d57; }
.callout { margin:11px 0; padding:12px 15px; border:1px solid var(--line); border-radius:12px; background:#f7f5ee; font-size:13.5px; line-height:1.55; }
.callout strong { display:block; margin-bottom:3px; color:var(--ink); }
.callout ul { margin:5px 0 0 18px; padding:0; }
.callout.warn { background:#fbf4e1; border-color:#dfc48d; }
.callout.critical { background:#fbebe6; border-color:#dfb1a5; }
.callout.info { background:#eef4fa; border-color:#c2d7e8; }
table { width:100%; margin:9px 0 15px; border-collapse:collapse; font-size:13.3px; }
th, td { padding:9px 10px; text-align:left; vertical-align:top; border-bottom:1px solid #e4e0d4; overflow-wrap:anywhere; }
thead th { background:#edf1eb; color:#3d5554; font-size:11px; letter-spacing:.055em; text-transform:uppercase; }
tbody tr:nth-child(even) td { background:#fbfaf5; }
table.kv th { width:238px; background:#f6f4ed; color:#405553; font-weight:600; }
table.kv td { font-weight:500; }
.metrics { display:grid; grid-template-columns:repeat(4,minmax(0,1fr)); gap:10px; margin:12px 0 16px; }
.metric { padding:12px 14px; border:1px solid var(--line); border-radius:12px; background:#f8f6ef; break-inside:avoid; }
.metric .n { color:var(--ink); font:700 24px/1.2 var(--display); }
.metric .t { margin-top:2px; color:var(--muted); font-size:12px; line-height:1.4; }
.metric.bad .n { color:var(--critical); }
.metric.warn .n { color:var(--warn); }
.grid2 { display:grid; grid-template-columns:repeat(2,minmax(0,1fr)); gap:18px; align-items:start; }
.card { margin:12px 0; padding:16px 18px; border:1px solid var(--line); border-radius:13px; background:#fffefa; break-inside:avoid; }
.card h3, .card h4 { margin-top:0; }
.scroll { overflow-x:auto; }
.scroll.tablewrap { max-height:520px; overflow:auto; border:1px solid var(--line); border-radius:12px; background:#fbfaf5; }
.scroll.tablewrap table { margin:0; }
.scroll.tablewrap thead th { position:sticky; top:0; z-index:1; }
code, .mono { padding:1px 5px; border-radius:4px; background:#eef1ea; color:#294945; font-family:Consolas,"Cascadia Mono",monospace; font-size:12.2px; overflow-wrap:anywhere; }
details { margin:6px 0; }
summary { cursor:pointer; color:var(--accent); font-weight:650; }
summary:hover { color:var(--accent-ink); }
.event-details { color:#40575a; font-size:12.5px; }
.pill { display:inline-block; padding:2px 9px; border-radius:20px; background:#e4efea; color:#1f554e; font-size:11px; font-weight:650; }
.camera-shot { display:block; max-width:min(100%,760px); max-height:560px; border-radius:12px; border:1px solid var(--line); margin:10px 0; }
.usb-changes { list-style:none; padding:0; margin:8px 0; }
.usb-changes li { margin:6px 0; padding:8px 11px; border:1px solid var(--line); border-radius:10px; background:#f9f7f0; font-size:13.5px; }
.usb-changes li.on { border-color:#bddbc7; background:#eef6ef; }
.usb-changes li.off { border-color:#dfc59a; background:#fbf4e3; }
.foot { margin-top:8px; padding-top:16px; border-top:1px solid var(--line); color:var(--muted); font-size:12.5px; }
.foot ol { margin:6px 0 0 19px; padding:0; }
#final { border-color:#94b9b0; box-shadow:0 14px 34px rgba(13,92,85,.10); }
.final-verdict { display:flex; align-items:center; flex-wrap:wrap; gap:11px; margin:11px 0 15px; padding:15px 17px; border:1px solid #b7d4cd; border-radius:13px; background:#e9f3ef; }
.final-verdict.critical { background:#fbebe6; border-color:#dfb1a5; }
.final-verdict.warn { background:#fbf4e1; border-color:#dfc48d; }
.final-verdict.ok { background:#eaf5ee; border-color:#b7d8c5; }
.final-verdict.info { background:#edf4fa; border-color:#bfd5e8; }
.final-verdict h3 { flex:1; min-width:240px; margin:0; font:650 21px/1.3 var(--sans); }
.final-verdict p { flex-basis:100%; margin:0; color:#3b5356; font-size:13.5px; }
.assessment-grid { display:grid; grid-template-columns:repeat(2,minmax(0,1fr)); gap:13px; align-items:start; }
.assess-card { padding:15px 16px; border:1px solid var(--line); border-radius:13px; background:#fbfaf5; break-inside:avoid; }
.assess-card.good { border-color:#bddbc7; background:#eef6ef; }
.assess-card.bad { border-color:#e1b8ac; background:#fbeeea; }
.assess-card.unknown { border-color:#d5d7ce; background:#f5f4ee; }
.assess-card.notes { border-color:#c3d7e7; background:#eef4fa; }
.assess-card h4 { margin:0 0 5px; font-size:14.5px; }
.assess-card ul { margin:4px 0 0 18px; padding:0; font-size:13.5px; }
.assess-card li { margin:4px 0; overflow-wrap:anywhere; }
.assess-card p { margin:4px 0 0; color:var(--muted); font-size:13px; }
.recommendation { margin-top:14px; padding:14px 17px; border:1px solid #b6d3cc; border-radius:12px; background:#e9f3ef; }
.recommendation strong { display:block; margin-bottom:2px; color:var(--accent-ink); font-size:15px; }
.recommendation p { margin:0; color:#234448; font-size:14px; }
@media (prefers-reduced-motion: no-preference) {
  .toc a, .to-top, summary { transition:background-color .18s ease-out,color .18s ease-out,border-color .18s ease-out; }
}
@media (max-width: 1050px) {
  .report-layout { display:block; padding-top:20px; }
  .rail { position:static; margin-bottom:18px; }
  .rail-label { display:none; }
  .toc { flex-direction:row; flex-wrap:wrap; gap:6px; }
  .toc a { padding:6px 11px; border:1px solid var(--line); border-radius:99px; background:var(--paper); font-size:12.5px; }
  .toc a::before { display:none; }
  .to-top { display:none; }
}
@media (max-width: 900px) {
  .quick { grid-template-columns:repeat(3,minmax(0,1fr)); row-gap:18px; }
  .quick .kpi:nth-child(3n+1) { padding-left:0; border-left:0; }
  .finding-grid, .grid2, .assessment-grid { grid-template-columns:1fr; }
  .metrics { grid-template-columns:repeat(2,minmax(0,1fr)); }
}
@media (max-width: 620px) {
  .wrap { padding:0 16px; }
  .hero { padding:22px 0 26px; }
  .hero h1 { font-size:37px; margin-top:22px; }
  .hero-top { align-items:flex-start; flex-direction:column; gap:8px; }
  .hero-meta { text-align:left; }
  .verdict { padding:15px; gap:11px; }
  .verdict h2 { font-size:19px; }
  .quick { grid-template-columns:repeat(2,minmax(0,1fr)); }
  .quick .kpi { padding:0; border-left:0; }
  section { padding:21px 18px; border-radius:14px; }
  section > h2 { font-size:25px; }
  .final-verdict h3 { font-size:18px; }
  th, td { padding:8px 7px; font-size:12.5px; }
}
@media print {
  body { background:#fff; font-size:11.5px; }
  .wrap { max-width:none; padding:0; }
  .hero { background:#10292b !important; -webkit-print-color-adjust:exact; print-color-adjust:exact; padding:18px 0; }
  .hero h1 { font-size:34px; }
  .quick { margin-top:14px; padding-top:10px; }
  .quick .kpi { padding:0 10px; }
  .report-layout { display:block; padding:12px 0 0; }
  .rail { display:none; }
  section { margin-bottom:12px; padding:15px 0; border:1px solid #d5d1c6; border-radius:0; box-shadow:none; }
  .finding, .card, .metric, .assess-card { break-inside:avoid; }
  .scroll.tablewrap { max-height:none; overflow:visible; }
  thead { display:table-header-group; }
  .assessment-grid { grid-template-columns:repeat(2,minmax(0,1fr)); }
  a { color:inherit; text-decoration:none; }
  @page { margin:11mm; }
}
"#;

pub fn render(diag: &Diagnostics, extras: &ReportExtras<'_>) -> String {
    let findings = build_findings(diag, extras);
    let assessment = final_assessment(&findings);
    let (overall_severity, headline, overall_detail) = overall(&findings);
    let critical = findings
        .iter()
        .filter(|f| f.severity == Severity::Critical)
        .count();
    let warn = findings
        .iter()
        .filter(|f| f.severity == Severity::Warn)
        .count();
    let hw = &diag.hardware;
    let device = format!(
        "{} {}",
        hw.computer.manufacturer.as_deref().unwrap_or("Компьютер"),
        hw.computer
            .model
            .as_deref()
            .unwrap_or("(модель не определена)")
    );
    let generated = Local::now().format("%d.%m.%Y %H:%M:%S").to_string();
    let scanned = diag
        .scanned_at
        .map(|time| time.format("%d.%m.%Y %H:%M:%S").to_string())
        .unwrap_or_else(|| "не выполнялась".into());
    let mut out = String::with_capacity(90_000);
    out.push_str("<!doctype html>\n<html lang=\"ru\"><head><meta charset=\"utf-8\">");
    out.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">");
    out.push_str("<title>LaptopCheck — отчёт о диагностике</title><style>");
    out.push_str(CSS_REDESIGN);
    out.push_str("</style></head><body id=\"top\">");
    out.push_str("<header class=\"hero\"><div class=\"wrap\">");
    out.push_str("<div class=\"hero-top\"><span class=\"brand\"><svg viewBox=\"0 0 32 32\" aria-hidden=\"true\"><rect width=\"32\" height=\"32\" rx=\"9\" fill=\"#e1efeb\"/><path d=\"M6 17h5l2.2-6 4.1 12 2.6-7H26\" fill=\"none\" stroke=\"#0d5c55\" stroke-width=\"2.3\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/></svg>LaptopCheck</span><div class=\"hero-meta\">Автономная диагностика · локальные данные</div></div>");
    out.push_str("<h1>Диагностика компьютера</h1>");
    let _ = write!(out, "<div class=\"device\">{}</div>", e(&device));
    let _ = write!(
        out,
        "<div class=\"meta\">Отчёт сформирован {generated} · Автодиагностика: {scanned} · LaptopCheck 0.6.0 · Тип устройства: {} · офлайн</div>",
        extras.device.label_ru()
    );
    let _ = write!(
        out,
        "<div class=\"verdict {}\"><span class=\"vbadge\">{}</span><div><h2>{}</h2><p>{}</p></div></div>",
        overall_severity.css_class(),
        overall_severity.label_ru(),
        e(headline),
        e(&overall_detail)
    );
    out.push_str("<div class=\"quick\">");
    quick_kpi(
        &mut out,
        "Процессор",
        hw.cpus
            .first()
            .map(|c| c.name.as_str())
            .unwrap_or("не определён"),
        "",
    );
    quick_kpi(
        &mut out,
        "Память",
        &hw.total_ram_bytes
            .map(format_bytes)
            .unwrap_or_else(|| "не определена".into()),
        &format!("{} модул(ь/я/ей) в WMI", hw.memory.len()),
    );
    let gpu_short = hw
        .video
        .iter()
        .map(|g| g.name.as_str())
        .collect::<Vec<_>>()
        .join(" · ");
    quick_kpi(
        &mut out,
        "Видео",
        if gpu_short.is_empty() {
            "не определено"
        } else {
            &gpu_short
        },
        "",
    );
    let battery_short = diag
        .battery
        .batteries
        .first()
        .map(|b| {
            b.health_pct.map_or_else(
                || "износ не рассчитан".into(),
                |h| format!("здоровье {h:.0}%"),
            )
        })
        .unwrap_or_else(|| "батарея не обнаружена".into());
    let (power_label, power_value, power_note) = if extras.device == DeviceKind::Desktop {
        (
            "Питание",
            "от сети",
            "батарея не проверяется для стационарного ПК".to_string(),
        )
    } else {
        (
            "Батарея",
            battery_short.as_str(),
            diag.battery.notes.first().cloned().unwrap_or_default(),
        )
    };
    quick_kpi(&mut out, power_label, power_value, &power_note);
    let smart_text = if diag.storage.smartctl_path.is_none() {
        "нет smartctl.exe".into()
    } else if diag.storage.devices.is_empty() {
        "нет данных".into()
    } else {
        format!("{} накопител(ь/я/ей)", diag.storage.devices.len())
    };
    quick_kpi(
        &mut out,
        "S.M.A.R.T.",
        &smart_text,
        if diag.storage.errors.is_empty() {
            ""
        } else {
            "см. ошибки в отчёте"
        },
    );
    quick_kpi(
        &mut out,
        "Найдено",
        &format!("{critical} крит. · {warn} предупр."),
        &format!("всего выводов: {}", findings.len()),
    );
    out.push_str("</div></div></header>");
    out.push_str("<div class=\"wrap report-layout\"><aside class=\"rail\"><div class=\"rail-label\">Содержание</div><nav class=\"toc\" aria-label=\"Разделы отчёта\"><a href=\"#summary\">Кратко о главном</a><a href=\"#final\">Итоговая оценка</a><a href=\"#performance\">Возможности ПК</a><a href=\"#hardware\">Оборудование</a><a href=\"#storage\">Диски и питание</a><a href=\"#events\">Журналы Windows</a><a href=\"#tests\">Интерактивные тесты</a><a href=\"#stress\">Стресс и температуры</a><a href=\"#memory\">CPU, RAM и VRAM</a><a href=\"#method\">Методика и ограничения</a></nav><a class=\"to-top\" href=\"#top\">↑ Наверх</a></aside><main class=\"report\">");

    let _ = write!(out, "<section id=\"summary\"><h2>Итоговая сводка</h2><p class=\"lead\">Автоматические выводы по собранным данным и результатам ваших интерактивных проверок. «Нет данных» — это не «норма».</p><div class=\"finding-grid\">");
    for finding in &findings {
        out.push_str(&html_finding(finding));
    }
    out.push_str("</div></section>");

    out.push_str(&final_assessment_html(&assessment));
    out.push_str(&performance_html(hw));
    out.push_str(&hardware_html(diag, extras.device));
    out.push_str(&storage_battery_html(diag, extras.device));
    out.push_str(&events_html(diag));
    out.push_str(&interactive_html(extras));
    out.push_str(&stress_html(extras.stress));
    out.push_str(&memtests_html(extras.mem));
    out.push_str(&method_html(diag, extras.device));
    out.push_str("</main></div></body></html>");
    out
}

fn quick_kpi(out: &mut String, label: &str, value: &str, small: &str) {
    let _ = write!(
        out,
        "<div class=\"kpi\"><div class=\"label\">{}</div><div class=\"value\">{}</div><div class=\"small\">{}</div></div>",
        e(label),
        e(value),
        e(small)
    );
}

pub fn save(diag: &Diagnostics, extras: &ReportExtras<'_>, path: &Path) -> Result<(), String> {
    let html = render(diag, extras);
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|error| {
                format!("Не удалось создать папку {}: {error}", parent.display())
            })?;
        }
    }
    let tmp = path.with_extension("html.tmp");
    fs::write(&tmp, html.as_bytes())
        .map_err(|error| format!("Не удалось записать {}: {error}", tmp.display()))?;
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path).map_err(|error| {
        let _ = fs::remove_file(&tmp);
        format!("Не удалось сохранить {}: {error}", path.display())
    })?;
    Ok(())
}

fn hardware_html(diag: &Diagnostics, device: DeviceKind) -> String {
    let hw = &diag.hardware;
    let mut o = String::new();
    o.push_str("<section id=\"hardware\"><h2>Оборудование</h2><p class=\"lead\">WMI, реестр EDID и sysinfo. Значения показываются как есть; «не сообщено» означает, что прошивка/драйвер не раскрыли поле.</p>");
    o.push_str(&issues("Замечания при сборе железа", &hw.errors, "warn"));
    let _ = write!(
        o,
        "<h3>{}, материнская плата и BIOS</h3>",
        if device == DeviceKind::Desktop {
            "Компьютер"
        } else {
            "Ноутбук"
        }
    );
    o.push_str(&kv_table(&[
        ("Изготовитель", s(&hw.computer.manufacturer)),
        ("Модель", s(&hw.computer.model)),
        ("Семейство", s(&hw.computer.family)),
        ("Сетевое имя", s(&hw.computer.name)),
        (
            "Материнская плата",
            e(&format!(
                "{} {}",
                hw.baseboard.vendor.as_deref().unwrap_or(""),
                hw.baseboard.product.as_deref().unwrap_or("")
            )
            .trim()),
        ),
        ("Версия платы", s(&hw.baseboard.version)),
        (
            "Серийный номер платы",
            s(&clean_value(&hw.baseboard.serial)),
        ),
        (
            "BIOS",
            e(&format!(
                "{} {}",
                hw.bios.vendor.as_deref().unwrap_or(""),
                hw.bios.version.as_deref().unwrap_or("")
            )
            .trim()),
        ),
        ("Серийный номер BIOS", s(&clean_value(&hw.bios.serial))),
    ]));

    o.push_str("<h3>Процессор</h3>");
    if hw.cpus.is_empty() {
        o.push_str("<p class=\"muted\">Процессор не описан WMI.</p>");
    }
    for cpu in &hw.cpus {
        o.push_str("<div class=\"card\">");
        let _ = write!(o, "<h3>{}</h3>", e(&cpu.name));
        o.push_str(&kv_table(&[
            ("Изготовитель", s(&cpu.manufacturer)),
            ("Сокет", s(&cpu.socket)),
            (
                "Ядра / логические потоки",
                e(&format!(
                    "{} / {}",
                    opt_u32(cpu.cores, ""),
                    opt_u32(cpu.logical, "")
                )),
            ),
            (
                "Макс. частота (WMI MaxClockSpeed)",
                e(&opt_u32(cpu.max_clock_mhz, " МГц")),
            ),
            (
                "Текущая частота (WMI)",
                e(&opt_u32(cpu.current_clock_mhz, " МГц")),
            ),
            (
                "Кэш L2 / L3",
                e(&format!(
                    "{} / {}",
                    cpu.l2_cache_kb
                        .map_or_else(|| "н/д".into(), |v| format!("{v} КБ")),
                    cpu.l3_cache_kb
                        .map_or_else(|| "н/д".into(), |v| format!("{v} КБ"))
                )),
            ),
        ]));
        o.push_str("</div>");
    }

    o.push_str("<h3>Оперативная память</h3>");
    if hw.memory.is_empty() {
        o.push_str("<p class=\"muted\">WMI не вернул ни одного модуля Win32_PhysicalMemory.</p>");
    } else {
        o.push_str("<div class=\"scroll\"><table><thead><tr><th>Слот</th><th>Канал/банк</th><th>Объём</th><th>Тип</th><th>Скорость (номинал / факт)</th><th>Производитель</th><th>Part Number</th><th>Серийный</th><th>Напряжение</th></tr></thead><tbody>");
        for m in &hw.memory {
            let _ = write!(
                o,
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                s(&m.locator),
                s(&m.bank),
                e(&m.capacity_bytes.map(format_bytes).unwrap_or_else(|| "не сообщено".into())),
                e(&format!("{} · {}", m.memory_type, m.form_factor)),
                e(&format!("{} / {}", opt_u32(m.speed_mts, " МТ/с"), opt_u32(m.configured_speed_mts, " МТ/с"))),
                s(&m.manufacturer),
                s(&m.part_number),
                s(&clean_value(&m.serial)),
                e(&m.voltage_mv.map_or_else(|| "не сообщено".into(), |v| format!("{:.2} В", v as f64 / 1000.0))),
            );
        }
        o.push_str("</tbody></table></div>");
    }
    let total_modules: u64 = hw.memory.iter().filter_map(|m| m.capacity_bytes).sum();
    if total_modules > 0 {
        let _ = write!(
            o,
            "<p class=\"small\">Сумма по модулям: <strong>{}</strong>. Всего ОЗУ по WMI/sysinfo: <strong>{}</strong>.</p>",
            format_bytes(total_modules),
            hw.total_ram_bytes.map(format_bytes).unwrap_or_else(|| "не определено".into())
        );
    }

    o.push_str("<h3>Видеоадаптеры</h3>");
    if hw.video.is_empty() {
        o.push_str("<p class=\"muted\">WMI не вернул видеоадаптеров.</p>");
    } else {
        o.push_str("<div class=\"scroll\"><table><thead><tr><th>Тип (эвристика)</th><th>Адаптер</th><th>VRAM</th><th>Драйвер</th><th>Текущий режим</th><th>Статус / код</th><th>PNPDeviceID</th></tr></thead><tbody>");
        for gpu in &hw.video {
            let mode = match (gpu.current_width, gpu.current_height) {
                (Some(w), Some(h)) => format!(
                    "{w}×{h} @ {}",
                    gpu.refresh_hz
                        .map_or_else(|| "? Гц".into(), |hz| format!("{hz:.0} Гц"))
                ),
                _ => "не сообщено".into(),
            };
            let status = format!(
                "{} / {}",
                gpu.status.as_deref().unwrap_or("не сообщено"),
                gpu.config_error
                    .map_or_else(|| "код 0".into(), |c| format!("код {c}"))
            );
            let _ = write!(
                o,
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td class=\"mono\">{}</td></tr>",
                e(gpu.kind.label_ru()),
                e(&gpu.name),
                e(&gpu.vram_bytes.map(format_bytes).unwrap_or_else(|| "не сообщено".into())),
                s(&gpu.driver_version),
                e(&mode),
                e(&status),
                e(gpu.pnp_id.as_deref().unwrap_or("—")),
            );
        }
        o.push_str("</tbody></table></div><p class=\"small\">Тип «встроенная/дискретная» определяется по названию и PNP ID и может ошибаться для нестандартных/новых моделей. AdapterRAM в WMI часто ограничен 4 ГиБ.</p>");
    }

    o.push_str("<h3>Матрица и EDID</h3>");
    if hw.monitors.is_empty() {
        o.push_str("<p class=\"muted\">EDID-записи не найдены.</p>");
    } else {
        o.push_str("<div class=\"scroll\"><table><thead><tr><th>Изготовитель</th><th>Модель панели</th><th>Код</th><th>Серийный</th><th>Год / неделя</th><th>Родное разрешение (EDID)</th><th>Частота (EDID)</th><th>Диагональ</th><th>Интерфейс</th><th>Источник EDID</th></tr></thead><tbody>");
        for m in &hw.monitors {
            let native = match (m.width, m.height) {
                (Some(w), Some(h)) => format!("{w}×{h}"),
                _ => "не разобрано".into(),
            };
            let _ = write!(
                o,
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td class=\"mono\">{}</td></tr>",
                e(&m.manufacturer),
                e(&m.model),
                e(&m.product_code.map_or_else(|| "—".into(), |v| format!("0x{v:04X}"))),
                s(&m.serial),
                e(&match (m.year, m.week) {
                    (Some(y), Some(w)) => format!("{y}, нед. {w}"),
                    (Some(y), None) => y.to_string(),
                    _ => "не сообщено".into(),
                }),
                e(&native),
                e(&m.refresh_hz.map_or_else(|| "не сообщено".into(), |v| format!("{v:.1} Гц"))),
                e(&m.size_inches.map_or_else(|| "не сообщено".into(), |v| format!("{v:.1}″"))),
                e(m.interface.as_deref().unwrap_or("не сообщено")),
                e(&m.source),
            );
        }
        o.push_str("</tbody></table></div>");
    }
    o.push_str("<p class=\"small\">Текущее разрешение/герцовка берутся из Win32_VideoController (таблица выше), модель и родной режим — из EDID в реестре. Для внешних мониторов в реестре могут оставаться старые EDID; сверяйте модель с наклейкой/сервисным меню.</p>");

    o.push_str("<h3>Операционная система и USB-контроллеры</h3>");
    o.push_str(&kv_table(&[
        ("ОС", s(&hw.os.caption)),
        (
            "Версия / сборка",
            e(&format!(
                "{} / {}",
                hw.os.version.as_deref().unwrap_or("?"),
                hw.os.build.as_deref().unwrap_or("?")
            )),
        ),
        ("Архитектура", s(&hw.os.architecture)),
        (
            "Время с последней загрузки",
            e(&format_uptime(hw.os.uptime_secs)),
        ),
        (
            "Логических CPU (sysinfo)",
            e(&hw
                .os
                .logical_cpus
                .map_or_else(|| "неизвестно".into(), |v| v.to_string())),
        ),
        (
            "USB-контроллеры",
            if hw.usb_controllers.is_empty() {
                "не перечислены".into()
            } else {
                hw.usb_controllers
                    .iter()
                    .map(|n| e(n))
                    .collect::<Vec<_>>()
                    .join("<br>")
            },
        ),
    ]));
    o.push_str("</section>");
    o
}

fn clean_value(value: &Option<String>) -> Option<String> {
    crate::util::clean_serial(value)
}

fn storage_battery_html(diag: &Diagnostics, device: DeviceKind) -> String {
    let st = &diag.storage;
    let mut o = String::new();
    let (storage_title, storage_lead) = if device == DeviceKind::Desktop {
        (
            "Диски, S.M.A.R.T. и питание",
            "S.M.A.R.T. читается через внешний smartctl.exe с JSON-выводом. Батарея для стационарного ПК не проверяется.",
        )
    } else {
        (
            "Диски, S.M.A.R.T. и батарея",
            "S.M.A.R.T. читается через внешний smartctl.exe с JSON-выводом; батарея — через ACPI/WMI и WinAPI.",
        )
    };
    let _ = write!(
        o,
        "<section id=\"storage\"><h2>{storage_title}</h2><p class=\"lead\">{storage_lead}</p>"
    );

    o.push_str("<h3>Физические диски (Win32_DiskDrive)</h3>");
    if st.physical_disks.is_empty() {
        o.push_str("<p class=\"muted\">WMI не вернул физических дисков.</p>");
    } else {
        o.push_str("<div class=\"scroll\"><table><thead><tr><th>№</th><th>Модель</th><th>Серийный</th><th>Объём</th><th>Интерфейс</th><th>Тип носителя</th><th>Статус</th><th>PNPDeviceID</th></tr></thead><tbody>");
        for disk in &st.physical_disks {
            let _ = write!(
                o,
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td class=\"mono\">{}</td></tr>",
                disk.index.map_or_else(|| "—".into(), |v| v.to_string()),
                s(&disk.model),
                s(&clean_value(&disk.serial)),
                e(&disk.size_bytes.map(format_bytes).unwrap_or_else(|| "не сообщено".into())),
                s(&disk.interface),
                s(&disk.media_type),
                s(&disk.status),
                e(disk.pnp_id.as_deref().unwrap_or("—")),
            );
        }
        o.push_str("</tbody></table></div>");
    }
    o.push_str(&kv_table(&[
        (
            "smartctl.exe",
            e(st.smartctl_path
                .as_deref()
                .unwrap_or("не найден рядом с утилитой или в PATH")),
        ),
        ("Версия smartctl", s(&st.smartctl_version)),
        ("Устройств с телеметрией", e(&st.devices.len().to_string())),
    ]));
    o.push_str(&issues("Замечания по хранилищу", &st.errors, "warn"));
    o.push_str(&issues("Примечания", &st.notes, "info"));

    if st.devices.is_empty() {
        o.push_str("<div class=\"callout info\"><strong>Данных S.M.A.R.T. нет</strong>Это не означает, что диск исправен. Добавьте smartctl.exe рядом с LaptopCheck.exe и запустите программу от администратора.</div>");
    }
    for dev in &st.devices {
        let model = dev
            .model
            .clone()
            .unwrap_or_else(|| dev.info_name.clone().unwrap_or_else(|| dev.device.clone()));
        let (health_badge, health_word) = match dev.health_passed {
            Some(true) => ("ok", "SMART PASSED"),
            Some(false) => ("critical", "SMART FAILED"),
            None => ("unknown", "SMART: не сообщено"),
        };
        let _ = write!(
            o,
            "<div class=\"card\"><h3>{} <span class=\"badge {}\">{}</span></h3>",
            e(&model),
            health_badge,
            health_word
        );
        let mut rows: Vec<(&str, String)> = Vec::new();
        rows.push((
            "Устройство smartctl",
            format!(
                "<span class=\"mono\">{}</span> ({}, {})",
                e(&dev.device),
                e(dev.device_type.as_deref().unwrap_or("тип ?")),
                e(dev.protocol.as_deref().unwrap_or("протокол ?"))
            ),
        ));
        rows.push(("Семейство", s(&dev.family)));
        rows.push(("Серийный номер", s(&clean_value(&dev.serial))));
        rows.push(("Прошивка", s(&dev.firmware)));
        rows.push((
            "Ёмкость",
            e(&dev
                .capacity_bytes
                .map(format_bytes)
                .unwrap_or_else(|| "не сообщено".into())),
        ));
        rows.push((
            "Носитель",
            e(&match dev.rotation_rate {
                Some(0) => "SSD (0 об/мин)".into(),
                Some(rate) => format!("{rate} об/мин (HDD)"),
                None => "не сообщено".into(),
            }),
        ));
        rows.push((
            "Температура",
            e(&dev
                .temperature_c
                .map_or_else(|| "не сообщено".into(), |v| format!("{v:.0} °C"))),
        ));
        rows.push((
            "Часы работы",
            e(&dev
                .power_on_hours
                .map_or_else(|| "не сообщено".into(), |v| format!("{v} ч"))),
        ));
        rows.push((
            "Записано (TBW)",
            e(&match dev.tbw_bytes {
                Some(bytes) => format!(
                    "{:.2} ТБ{}",
                    bytes as f64 / 1e12,
                    if dev.tbw_is_estimate {
                        " — оценка по Total_LBAs_Written, зависит от прошивки"
                    } else {
                        ""
                    }
                ),
                None => "не сообщено".into(),
            }),
        ));
        rows.push((
            "NVMe Percentage Used",
            e(&dev
                .percentage_used
                .map_or_else(|| "не применимо / не сообщено".into(), |v| format!("{v}%"))),
        ));
        rows.push((
            "NVMe Available Spare / порог",
            e(&match (dev.available_spare, dev.spare_threshold) {
                (Some(spare), Some(threshold)) => format!("{spare}% / {threshold}%"),
                (Some(spare), None) => format!("{spare}% / порог не сообщён"),
                _ => "не применимо / не сообщено".into(),
            }),
        ));
        rows.push((
            "Media errors / unsafe shutdowns",
            e(&format!(
                "{} / {}",
                dev.media_errors
                    .map_or_else(|| "н/д".into(), |v| v.to_string()),
                dev.unsafe_shutdowns
                    .map_or_else(|| "н/д".into(), |v| v.to_string())
            )),
        ));
        rows.push((
            "Power cycles / переназначено секторов",
            e(&format!(
                "{} / {}",
                dev.power_cycles
                    .map_or_else(|| "н/д".into(), |v| v.to_string()),
                dev.reallocated_sectors
                    .map_or_else(|| "н/д".into(), |v| v.to_string())
            )),
        ));
        if let Some(warning) = dev.critical_warning {
            rows.push(("NVMe critical warning", format!("0x{warning:X}")));
        }
        o.push_str(&kv_table(&rows));
        if !dev.messages.is_empty() {
            o.push_str(&issues(
                "Сообщения smartctl",
                &dev.messages,
                if dev.health_passed == Some(true) {
                    "info"
                } else {
                    "warn"
                },
            ));
        }
        o.push_str("</div>");
    }

    if device == DeviceKind::Desktop {
        o.push_str("<h3>Питание стационарного ПК</h3><p class=\"muted\">Батарея, её износ и автономность в этом режиме не проверяются. Если это ноутбук без определяемой батареи, переключите тип устройства в боковой панели и сформируйте отчёт заново.</p></section>");
        return o;
    }
    o.push_str("<h3>Батарея и питание</h3>");
    let ac = match diag.battery.ac_online {
        Some(true) => "сеть подключена",
        Some(false) => "питание от батареи",
        None => "не определено",
    };
    o.push_str(&kv_table(&[
        ("Сеть / батарея", e(ac)),
        (
            "Заряд по версии Windows",
            e(&diag
                .battery
                .system_percent
                .map_or_else(|| "не сообщено".into(), |v| format!("{v}%"))),
        ),
    ]));
    o.push_str(&issues(
        "Замечания по батарее",
        &diag.battery.errors,
        "warn",
    ));
    o.push_str(&issues(
        "Примечания по батарее",
        &diag.battery.notes,
        "info",
    ));
    if diag.battery.batteries.is_empty() {
        o.push_str(
            "<p class=\"muted\">Батареи не найдены или прошивка не предоставила ACPI-батарею.</p>",
        );
    }
    for b in &diag.battery.batteries {
        let (class, word) = match b.wear_pct {
            Some(w) if w >= 40.0 => ("critical", "СИЛЬНЫЙ ИЗНОС"),
            Some(w) if w >= 25.0 => ("warn", "УМЕРЕННЫЙ ИЗНОС"),
            Some(_) => ("ok", "ИЗНОС В НОРМЕ"),
            None => ("unknown", "ИЗНОС НЕ РАССЧИТАН"),
        };
        let _ = write!(
            o,
            "<div class=\"card\"><h3>{} <span class=\"badge {class}\">{word}</span></h3>",
            e(&b.name)
        );
        let mut rows: Vec<(&str, String)> = Vec::new();
        rows.push(("Изготовитель", s(&b.manufacturer)));
        rows.push(("Серийный номер", s(&clean_value(&b.serial))));
        rows.push(("Химия", s(&b.chemistry)));
        rows.push((
            "Design Capacity",
            e(&b.design_mwh
                .map(format_wh)
                .unwrap_or_else(|| "не сообщено".into())),
        ));
        rows.push((
            "Full Charge Capacity",
            e(&b.full_mwh
                .map(format_wh)
                .unwrap_or_else(|| "не сообщено".into())),
        ));
        rows.push((
            "Износ (расчёт)",
            e(&b.wear_pct
                .map_or_else(|| "не рассчитан".into(), |v| format!("{v:.1}%"))),
        ));
        rows.push((
            "Остаточная ёмкость",
            e(&b.health_pct
                .map_or_else(|| "не рассчитана".into(), |v| format!("{v:.1}%"))),
        ));
        rows.push((
            "Циклов перезарядки",
            e(&b.cycle_count
                .map_or_else(|| "не сообщено".into(), |v| v.to_string())),
        ));
        rows.push((
            "Текущий заряд",
            e(&b.charge_pct
                .map_or_else(|| "не сообщено".into(), |v| format!("{v:.0}%"))),
        ));
        rows.push((
            "Состояние",
            e(&format!(
                "заряжается: {}; разряжается: {}; сеть: {}",
                opt_bool(b.charging),
                opt_bool(b.discharging),
                opt_bool(b.power_online)
            )),
        ));
        rows.push((
            "Остаток / напряжение",
            e(&format!(
                "{} / {}",
                b.remaining_mwh
                    .map(format_wh)
                    .unwrap_or_else(|| "н/д".into()),
                b.voltage_mv
                    .map_or_else(|| "н/д".into(), |v| format!("{:.2} В", v as f64 / 1000.0))
            )),
        ));
        o.push_str(&kv_table(&rows));
        o.push_str("<p class=\"small\">Износ = 100% × (1 − Full Charge Capacity / Design Capacity); значения ограничены диапазоном 0–100%. Ёмкости в mWh взяты из ACPI-классов WMI; некоторые прошивки их не отдают.</p></div>");
    }
    o.push_str("</section>");
    o
}

fn events_html(diag: &Diagnostics) -> String {
    let ev = &diag.events;
    let mut o = String::new();
    o.push_str("<section id=\"events\"><h2>Журналы Windows и BitLocker</h2><p class=\"lead\">Через EvtQuery прочитаны System и Application за 30 дней: уровни «Критическая» и «Ошибка» в обоих каналах, а в System — также значимые предупреждения (сбросы накопителей 129, ошибки диска/NTFS, WHEA). Времена событий переведены в локальное время.</p>");
    let period = match (ev.since, ev.until) {
        (Some(since), Some(until)) => format!(
            "{} — {}",
            since.with_timezone(&Local).format("%d.%m.%Y %H:%M"),
            until.with_timezone(&Local).format("%d.%m.%Y %H:%M")
        ),
        _ => "неизвестен".into(),
    };
    o.push_str(&kv_table(&[
        ("Период", e(&period)),
        ("Каналы", e(&ev.channels.join(", "))),
        (
            "Просмотрено событий Error/Critical",
            e(&ev.scanned.to_string()),
        ),
        (
            "Значимых предупреждений (System)",
            e(&ev.scanned_warnings.to_string()),
        ),
    ]));
    o.push_str("<div class=\"metrics\">");
    event_metric(
        &mut o,
        "Kernel-Power 41",
        ev.kernel_power_41,
        ev.kernel_power_41 > 0,
    );
    event_metric(
        &mut o,
        "Сбросы накопителя (Event 129)",
        ev.storage_reset,
        ev.storage_reset > 0,
    );
    event_metric(
        &mut o,
        "Сбои видеодрайвера",
        ev.video_driver,
        ev.video_driver > 0,
    );
    event_metric(&mut o, "WHEA (аппаратные)", ev.hardware, ev.hardware > 0);
    event_metric(&mut o, "BugCheck / BSOD", ev.bugcheck, ev.bugcheck > 0);
    event_metric(&mut o, "Диск / NTFS", ev.disk, ev.disk > 0);
    event_metric(
        &mut o,
        "Неожиданное выключение 6008",
        ev.unexpected_shutdown,
        ev.unexpected_shutdown > 0,
    );
    event_metric(&mut o, "Прочие Error/Critical", ev.other, false);
    event_metric(&mut o, "Показано событий", ev.events.len(), false);
    o.push_str("</div>");
    o.push_str(&issues("Ошибки чтения журналов", &ev.errors, "warn"));
    if ev.truncated {
        o.push_str("<div class=\"callout info\"><strong>Список сокращён</strong>Счётчики выше охватывают все разобранные записи (до 5000 на канал). В таблице — события профиля (Kernel-Power, сбросы накопителей 129, видео, WHEA, BugCheck, диск, 6008) и до 30 самых свежих прочих ошибок; внутри группы порядок от новых к старым.</div>");
    }

    if ev.events.is_empty() {
        if ev.errors.is_empty() {
            o.push_str("<div class=\"callout info\"><strong>Событий Error/Critical и значимых предупреждений профиля за 30 дней не найдено</strong>Это хороший признак, но не полная проверка: прочие предупреждения и сведения не входят в срез, а журнал мог быть очищен.</div>");
        }
    } else {
        o.push_str("<h3>Найденные события</h3><div class=\"scroll tablewrap\"><table><thead><tr><th>Дата и время</th><th>Канал</th><th>Провайдер / Event ID</th><th>Уровень</th><th>Категория</th><th>Что это значит</th></tr></thead><tbody>");
        for event in &ev.events {
            let level = match event.level {
                1 => "Критическая",
                2 => "Ошибка",
                3 => "Предупреждение",
                _ => "—",
            };
            let details = if event.details.is_empty() {
                String::new()
            } else {
                let mut d = String::from(
                    "<details><summary>Параметры события</summary><div class=\"event-details\">",
                );
                for (key, value) in &event.details {
                    let _ = write!(d, "<div><strong>{}</strong>: {}</div>", e(key), e(value));
                }
                d.push_str("</div></details>");
                d
            };
            let _ = write!(
                o,
                "<tr><td>{}</td><td>{}</td><td><strong>{}</strong><br>ID {}</td><td>{}</td><td>{}</td><td>{}<br>{}</td></tr>",
                e(if event.local_time.is_empty() { "время неизвестно" } else { event.local_time.as_str() }),
                e(&event.channel),
                e(&event.provider),
                event.id,
                e(level),
                e(event.category.label_ru()),
                e(&event.summary),
                details,
            );
        }
        o.push_str("</tbody></table></div>");
    }

    o.push_str("<h3>BitLocker</h3>");
    o.push_str(&issues(
        "Ошибки проверки BitLocker",
        &diag.bitlocker.errors,
        "warn",
    ));
    o.push_str(&issues(
        "Примечания BitLocker",
        &diag.bitlocker.notes,
        "info",
    ));
    if !diag.bitlocker.volumes.is_empty() {
        o.push_str("<div class=\"scroll\"><table><thead><tr><th>Буква / точка монтирования</th><th>Тип тома</th><th>Защита</th><th>Шифрование</th><th>Метод</th><th>%</th><th>Блокировка</th></tr></thead><tbody>");
        for v in &diag.bitlocker.volumes {
            let _ = write!(
                o,
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                e(v.drive_letter.as_deref().or(v.mount_point.as_deref()).unwrap_or("—")),
                e(&v.volume_type),
                e(&v.protection_status),
                e(&v.conversion_status),
                e(&v.encryption_method),
                e(&v.encryption_percent.map_or_else(|| "н/д".into(), |p| format!("{p:.0}%"))),
                e(&v.lock_status),
            );
        }
        o.push_str("</tbody></table></div>");
    }
    o.push_str("<p class=\"small\">Статус BitLocker читается из WMI-провайдера MicrosoftVolumeEncryption. На Windows Home / без прав администратора провайдер может быть недоступен — это не значит, что шифрование выключено. При включённом BitLocker перед покупкой попросите продавца показать статус и сохранить ключ восстановления.</p>");
    o.push_str("</section>");
    o
}

fn event_metric(out: &mut String, title: &str, count: usize, bad: bool) {
    let _ = write!(
        out,
        "<div class=\"metric{}\"><div class=\"n\">{}</div><div class=\"t\">{}</div></div>",
        if bad { " bad" } else { "" },
        count,
        e(title)
    );
}

fn interactive_html(extras: &ReportExtras<'_>) -> String {
    let m = extras.manual;
    let mut o = String::new();
    o.push_str("<section id=\"tests\"><h2>Интерактивные проверки</h2><p class=\"lead\">Эти результаты получены в текущем сеансе: программа фиксирует нажатия, кадры и сигналы, но качество картинки и звука оценивает человек.</p>");
    o.push_str("<div class=\"grid2\">");

    let screen_class = if m.screen.completed {
        "ok"
    } else if m.screen.colors_seen.is_empty() {
        "unknown"
    } else {
        "info"
    };
    let screen_summary = if m.screen.completed {
        "Все 6 цветовых полей просмотрены".to_string()
    } else if m.screen.colors_seen.is_empty() {
        "Тест не запускался".to_string()
    } else {
        format!("Просмотрено {}/6 цветов", m.screen.colors_seen.len())
    };
    let _ = write!(
        o,
        "<div class=\"card\"><h3>Экран <span class=\"badge {screen_class}\">{}</span></h3><p>{}</p>",
        if m.screen.completed { "ПРОЙДЕН" } else if m.screen.colors_seen.is_empty() { "НЕТ ДАННЫХ" } else { "ЧАСТИЧНО" },
        e(&screen_summary)
    );
    if !m.screen.colors_seen.is_empty() {
        let _ = write!(
            o,
            "<p class=\"small\">Цвета: {}.</p>",
            e(&m.screen.colors_seen.join(" → "))
        );
    }
    if let Some(at) = &m.screen.last_at {
        let _ = write!(o, "<p class=\"small\">Последнее действие: {}.</p>", e(at));
    }
    o.push_str("<p class=\"small\">Полноэкранные сплошные поля R/G/B/белый/чёрный/серый. Программа не анализирует битые пиксели автоматически — смотрит оператор.</p></div>");

    let keyboard_class =
        if m.keyboard.total_count > 0 && m.keyboard.pressed_count >= m.keyboard.total_count {
            "ok"
        } else if m.keyboard.pressed_count > 0 {
            "info"
        } else {
            "unknown"
        };
    let keyboard_summary = if m.keyboard.total_count == 0 {
        "Тест не запускался".to_string()
    } else {
        format!(
            "Нажато {} из {} уникальных клавиш (VK)",
            m.keyboard.pressed_count, m.keyboard.total_count
        )
    };
    let _ = write!(
        o,
        "<div class=\"card\"><h3>Клавиатура <span class=\"badge {keyboard_class}\">{}</span></h3><p>{}</p>",
        if keyboard_class == "ok" { "ВСЕ НАЙДЕНЫ" } else if keyboard_class == "info" { "ЧАСТИЧНО" } else { "НЕТ ДАННЫХ" },
        e(&keyboard_summary)
    );
    if !m.keyboard.visited_labels.is_empty() {
        let _ = write!(
            o,
            "<details><summary>Нажатые клавиши ({} шт.)</summary><p class=\"small\">{}</p></details>",
            m.keyboard.visited_labels.len(),
            e(&m.keyboard.visited_labels.join(" · "))
        );
    }
    if let Some(at) = &m.keyboard.last_at {
        let _ = write!(o, "<p class=\"small\">Последнее нажатие: {}.</p>", e(at));
    }
    o.push_str("<p class=\"small\">Подсветка зелёная при удержании; посещённые клавиши остаются отмеченными. Fn и аппаратные переключатели не имеют VK и ОС их не видит; при выключенном NumLock цифровой блок посылает навигационные VK.</p></div>");

    let audio_class = match m.audio.last_ok {
        Some(true) => "ok",
        Some(false) => "warn",
        None => "unknown",
    };
    let audio_word = match m.audio.last_ok {
        Some(true) => "СИГНАЛ ПРОИГРАН",
        Some(false) => "ОШИБКА",
        None => "НЕТ ДАННЫХ",
    };
    let _ = write!(
        o,
        "<div class=\"card\"><h3>Звук <span class=\"badge {audio_class}\">{audio_word}</span></h3><p>{}</p>",
        e(if m.audio.last_message.is_empty() { "Тест не запускался." } else { &m.audio.last_message })
    );
    if let Some(device) = &m.audio.device {
        let _ = write!(
            o,
            "<p class=\"small\">Устройство вывода: {}.</p>",
            e(device)
        );
    }
    if let Some(at) = &m.audio.last_at {
        let _ = write!(o, "<p class=\"small\">Последний запуск: {}.</p>", e(at));
    }
    o.push_str("<p class=\"small\">Сигнал: 440 Гц на оба канала, затем слева 660 Гц и справа 880 Гц (≈1,75 с). Программа не измеряет фактическую громкость и искажения — слушайте динамики/разъём 3,5 мм.</p></div>");

    let camera_class = match m.camera.last_ok {
        Some(true) => "ok",
        Some(false) => "warn",
        None => "unknown",
    };
    let camera_word = match m.camera.last_ok {
        Some(true) => "КАДР ПОЛУЧЕН",
        Some(false) => "ОШИБКА",
        None if extras.device == DeviceKind::Desktop => "НЕОБЯЗАТЕЛЬНО",
        None => "НЕТ ДАННЫХ",
    };
    let _ = write!(
        o,
        "<div class=\"card\"><h3>Камера <span class=\"badge {camera_class}\">{camera_word}</span></h3><p>{}</p>",
        e(if m.camera.last_message.is_empty() { "Тест не запускался." } else { &m.camera.last_message })
    );
    if let Some(at) = &m.camera.last_at {
        let _ = write!(o, "<p class=\"small\">Последний кадр: {}.</p>", e(at));
    }
    o.push_str("<p class=\"small\">Захват через nokhwa / Windows Media Foundation. Проверьте резкость, цвет, битые пиксели и отсутствие посторонних пятен; снимок ниже — последний кадр сеанса.</p>");
    if let Some(jpeg) = &m.camera.snapshot_jpeg {
        let encoded = base64::engine::general_purpose::STANDARD.encode(jpeg);
        let _ = write!(
            o,
            "<img class=\"camera-shot\" alt=\"Последний кадр с камеры\" src=\"data:image/jpeg;base64,{encoded}\">"
        );
    }
    o.push_str("</div></div>");

    o.push_str("<h3>USB-порты: мониторинг в реальном времени</h3>");
    o.push_str("<p class=\"small\">Монитор запущен с начала сеанса (WMI-опрос Win32_PnPEntity примерно каждые 1,4 с). <strong>Подключите и отключите устройство в каждом порту</strong> — изменения появятся в журнале ниже.</p>");
    o.push_str(&kv_table(&[
        (
            "Мониторинг запущен",
            e(if extras.usb_started_at.is_empty() {
                "—"
            } else {
                extras.usb_started_at
            }),
        ),
        (
            "Устройств видно сейчас",
            e(&extras.usb_devices.len().to_string()),
        ),
        (
            "Изменений за сеанс",
            e(&extras.usb_events.len().to_string()),
        ),
    ]));
    if let Some(error) = extras.usb_error {
        o.push_str(&issues("Ошибка USB-монитора", &[error.to_string()], "warn"));
    }
    if extras.usb_events.is_empty() {
        o.push_str("<p class=\"muted\">Изменений пока не зафиксировано. Подключение/отключение во время выключенного компьютера, разумеется, сюда не попадёт.</p>");
    } else {
        o.push_str("<ul class=\"usb-changes\">");
        for event in extras.usb_events {
            let (class, word) = match event.change {
                UsbChange::Connected => ("on", "ПОДКЛЮЧЕНО"),
                UsbChange::Disconnected => ("off", "ОТКЛЮЧЕНО"),
            };
            let _ = write!(
                o,
                "<li class=\"{class}\"><strong>{}</strong> · <span class=\"pill\">{word}</span> {}<br><span class=\"mono small\">{}</span></li>",
                e(&event.time_text),
                e(&event.device.name),
                e(&event.device.id)
            );
        }
        o.push_str("</ul>");
    }
    if !extras.usb_devices.is_empty() {
        o.push_str("<details><summary>Текущий список USB-устройств (PnP)</summary><div class=\"scroll tablewrap\"><table><thead><tr><th>Имя</th><th>Статус</th><th>PNPDeviceID</th></tr></thead><tbody>");
        for device in extras.usb_devices {
            let _ = write!(
                o,
                "<tr><td>{}</td><td>{}</td><td class=\"mono\">{}</td></tr>",
                e(&device.name),
                e(&device.status),
                e(&device.id)
            );
        }
        o.push_str("</tbody></table></div></details>");
    }
    o.push_str("</section>");
    o
}

fn stress_html(st: &StressReport) -> String {
    let mut o = String::new();
    o.push_str("<section id=\"stress\"><h2>Стресс-тест и температуры</h2><p class=\"lead\">FurMark или HeavyLoad запускается как отдельный процесс; телеметрия пишется в память и CSV, затем анализируется на устойчивое снижение частоты и перегрев.</p>");
    let class = match st.state {
        StressState::Completed => "ok",
        StressState::Stopped => "info",
        StressState::Running => "info",
        StressState::Failed => "critical",
        StressState::Idle => "unknown",
    };
    let _ = write!(
        o,
        "<div class=\"card\"><h3>Статус: {} <span class=\"badge {class}\">{}</span></h3>",
        stress_state_label(st.state),
        if st.throttle_detected {
            "ТРОТТЛИНГ / ПЕРЕГРЕВ"
        } else {
            "БЕЗ ПРИЗНАКОВ"
        }
    );
    if st.state == StressState::Idle {
        o.push_str("<p>Стресс-тест в этом сеансе не запускался. Для него нужны права администратора для части датчиков и FurMark/HeavyLoad рядом с утилитой.</p></div>");
        return o + "</section>";
    }
    o.push_str(&kv_table(&[
        (
            "Инструмент",
            e(&format!("{} · {}", st.tool_name, st.tool_path)),
        ),
        ("Начат", e(&st.started_at)),
        (
            "Длительность",
            e(&format!(
                "{:.0} с из запланированных {} с",
                st.elapsed_secs, st.planned_secs
            )),
        ),
        ("CSV-лог", e(st.log_path.as_deref().unwrap_or("не создан"))),
        ("Итог", e(st.message.as_deref().unwrap_or("—"))),
    ]));
    o.push_str("<div class=\"metrics\">");
    stress_metric(&mut o, "Макс. температура CPU", st.max_cpu_temp_c, "°C");
    stress_metric(&mut o, "Макс. температура GPU", st.max_gpu_temp_c, "°C");
    stress_metric(&mut o, "Макс. частота CPU", st.max_cpu_clock_mhz, "МГц");
    stress_metric(&mut o, "Макс. частота GPU", st.max_gpu_clock_mhz, "МГц");
    stress_metric(&mut o, "Средняя загрузка CPU", st.avg_cpu_usage_pct, "%");
    stress_metric(&mut o, "Средняя загрузка GPU", st.avg_gpu_usage_pct, "%");
    let _ = write!(
        o,
        "<div class=\"metric\"><div class=\"n\">{}</div><div class=\"t\">Отсчётов телеметрии (интервал ~2 с)</div></div></div>",
        st.samples.len()
    );
    if st.throttle_detected {
        let items: Vec<String> = st.throttle_notes.clone();
        o.push_str(&issues(
            "Признаки троттлинга/перегрева зафиксированы",
            &items,
            "warn",
        ));
    } else if st.samples.is_empty() {
        o.push_str("<div class=\"callout warn\"><strong>Нет телеметрии</strong>Инструмент был запущен, но ни одного отсчёта не получено. Проверьте, что стресс-тест реально запущен в окне FurMark/HeavyLoad и что WMI отвечает.</div>");
    } else {
        o.push_str("<div class=\"callout info\"><strong>Устойчивых признаков троттлинга/перегрева не выявлено</strong>Это ограниченный автоматический вывод по выбранным порогам; он не гарантирует отсутствие дефекта охлаждения. Смотрите максимальные температуры и таблицу отсчётов.</div>");
    }
    if !st.sensor_sources.is_empty() {
        o.push_str("<h4>Источники датчиков и ограничения</h4><ul class=\"small\">");
        for note in &st.sensor_sources {
            let _ = write!(o, "<li>{}</li>", e(note));
        }
        o.push_str("</ul>");
    }
    if !st.samples.is_empty() {
        o.push_str("<h4>Журнал измерений</h4><div class=\"scroll tablewrap\"><table><thead><tr><th>Время</th><th>с</th><th>CPU %</th><th>CPU МГц</th><th>CPU °C</th><th>CPU Вт</th><th>GPU %</th><th>GPU МГц</th><th>GPU °C</th><th>GPU Вт</th><th>Признаки</th></tr></thead><tbody>");
        for sample in &st.samples {
            let _ = write!(
                o,
                "<tr><td>{}</td><td>{:.0}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                e(&sample.local_time),
                sample.elapsed_s,
                opt_sample(sample.cpu_usage_pct, 0),
                opt_sample(sample.cpu_clock_mhz, 0),
                opt_sample(sample.cpu_temp_c, 0),
                opt_sample(sample.cpu_power_w, 1),
                opt_sample(sample.gpu_usage_pct, 0),
                opt_sample(sample.gpu_clock_mhz, 0),
                opt_sample(sample.gpu_temp_c, 0),
                opt_sample(sample.gpu_power_w, 1),
                e(&sample.throttle_signs.join("; ")),
            );
        }
        o.push_str("</tbody></table></div>");
    }
    o.push_str("<p class=\"small\"><strong>Как определяется троттлинг.</strong> Первые 12–30 с (15% плана) считаются прогревом и не учитываются. После них: частота CPU ≤ 80% от пиковой в этом прогоне при загрузке CPU ≥ 55% три отсчёта подряд; частота GPU ≤ 80% от пиковой при загрузке GPU ≥ 70% три отсчёта подряд; CPU ≥ 95 °C при загрузке ≥ 40% два отсчёта подряд; GPU ≥ 87 °C при загрузке ≥ 60% два отсчёта подряд. Это эвристика: кратковременный boost и разные политики энергосбережения могут влиять на результат.</p>");
    o.push_str("</div></section>");
    o
}

fn stress_metric(out: &mut String, title: &str, value: Option<f32>, unit: &str) {
    let shown = value.map_or_else(|| "н/д".into(), |v| format!("{v:.1} {unit}"));
    let _ = write!(
        out,
        "<div class=\"metric\"><div class=\"n\">{}</div><div class=\"t\">{}</div></div>",
        e(&shown),
        e(title)
    );
}

fn opt_sample(value: Option<f32>, decimals: usize) -> String {
    value.map_or_else(String::new, |v| format!("{v:.decimals$}"))
}

fn occt_html(occt: &OcctReport) -> String {
    let mut o = String::from(
        "<section id=\"occt\"><h2>OCCT: CPU, память и видеопамять</h2><p class=\"lead\">Отдельный контроль ошибок вычислений и памяти. FurMark проверяет нагрев и стабильность вывода GPU, но не выявляет битовые ошибки VRAM; обычный стресс-тест также не заменяет проверку CPU + RAM в OCCT.</p>",
    );
    if let Some(tool) = &occt.tool_path {
        let _ = write!(
            o,
            "<p class=\"small\">Инструмент: <code>{}</code> (OCCT Personal).</p>",
            e(tool)
        );
    }
    if occt.runs.is_empty() {
        o.push_str("<div class=\"callout info\"><strong>OCCT-тесты ещё не запускались</strong>Откройте вкладку «OCCT» в приложении. Запускайте только от имени администратора: OCCT требует повышенные права. Для CPU + RAM и VRAM ошибки должны быть равны нулю; ненулевой счётчик — повод повторить тест и проверить стабильность компонента.</div>");
    } else {
        o.push_str("<div class=\"scroll tablewrap\"><table><thead><tr><th>Проверка</th><th>Статус</th><th>Ошибки</th><th>WHEA</th><th>Длительность</th><th>Что это значит</th></tr></thead><tbody>");
        for kind in OcctKind::ALL {
            let run = occt.latest(kind);
            let state = run.map_or(OcctState::NotRun, |r| r.state);
            let badge_class = match state {
                OcctState::Passed => "ok",
                OcctState::Failed => "critical",
                OcctState::Running => "info",
                OcctState::Stopped => "warn",
                _ => "unknown",
            };
            let status = match state {
                OcctState::NotRun => "НЕ ЗАПУСКАЛСЯ",
                OcctState::Running => "ВЫПОЛНЯЕТСЯ",
                OcctState::Passed => "ОШИБОК НЕ НАЙДЕНО",
                OcctState::Failed => "ОШИБКИ ОБНАРУЖЕНЫ",
                OcctState::Stopped => "ОСТАНОВЛЕН",
                OcctState::Error => "ОШИБКА ЗАПУСКА",
                OcctState::UnknownResult => "ИТОГ НЕ РАСПОЗНАН",
            };
            let errors = run
                .and_then(|r| r.error_count)
                .map_or_else(|| "—".into(), |n| n.to_string());
            let whea = run
                .and_then(|r| r.whea_error_count)
                .map_or_else(|| "—".into(), |n| n.to_string());
            let duration = run.map_or_else(
                || "—".into(),
                |r| format!("{} мин/этап", r.duration_secs / 60),
            );
            let meaning = match kind {
                OcctKind::CpuRam => "Ошибки CPU:OCCT — нестабильность CPU/памяти/IMC; ошибки Memtest — дефект или нестабильность RAM. Для памяти дополнительно используют MemTest86.",
                OcctKind::Vram => "Тест памяти графического процессора: битовые ошибки VRAM. FurMark их не проверяет.",
                OcctKind::Power => "Одновременная нагрузка CPU и GPU. Необязательный тест: показателен для блока питания, но сам по себе не подтверждает отсутствие дефекта.",
            };
            let note = run
                .map(|r| r.message.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("");
            let _ = write!(
                o,
                "<tr><td><strong>{}</strong></td><td><span class=\"badge {badge_class}\">{status}</span></td><td>{errors}</td><td>{whea}</td><td>{duration}</td><td>{} {}</td></tr>",
                e(kind.label_ru()),
                e(meaning),
                e(note)
            );
        }
        o.push_str("</tbody></table></div>");
        for run in &occt.runs {
            if let Some(path) = &run.report_path {
                let _ = write!(
                    o,
                    "<p class=\"small\">Отчёт OCCT · {} · {} — <code>{}</code></p>",
                    e(run.kind.label_ru()),
                    e(&run.started_at),
                    e(path)
                );
            }
        }
        o.push_str("<div class=\"callout warn\"><strong>Как читать результат OCCT</strong>Нулевое число ошибок — хороший признак, но не доказательство абсолютной надёжности. OCCT Personal ограничивает длительность теста, не тестирует занятую Windows память и не заменяет длительное игровое тестирование. При ненулевых ошибках не игнорируйте результат: верните штатные частоты и напряжение, проверьте охлаждение и повторите тест.</div>");
    }
    o.push_str("</section>");
    o
}

fn memtests_html(mem: &MemReport) -> String {
    let mut o = String::from(
        "<section id=\"memory\"><h2>CPU, RAM и видеопамять: автоматические проверки</h2><p class=\"lead\">Встроенные самопроверяемые нагрузки CPU и RAM плюс свободный CLI-тест видеопамяти memtest_vulkan. Всё запускается одной кнопкой, не требует EULA и ручных нажатий и завершается по таймеру.</p>",
    );
    o.push_str("<div class=\"scroll tablewrap\"><table><thead><tr><th>Проверка</th><th>Статус</th><th>Длительность</th><th>Результат</th></tr></thead><tbody>");
    for kind in MemKind::ALL {
        let run = mem.latest(kind);
        let state = run.map_or(MemState::NotRun, |r| r.state);
        let (badge_class, status) = match state {
            MemState::Passed => ("ok", "ПРОЙДЕНО"),
            MemState::Failed => ("critical", "ОШИБКИ"),
            MemState::Running => ("info", "ВЫПОЛНЯЕТСЯ"),
            MemState::Stopped => ("warn", "ОСТАНОВЛЕНО"),
            MemState::Error => ("warn", "ОШИБКА ЗАПУСКА"),
            MemState::NotRun => ("unknown", "НЕ ЗАПУСКАЛОСЬ"),
        };
        let duration = run.map_or_else(|| "—".into(), |r| format!("{} с", r.duration_secs));
        let note = run
            .map(|r| r.message.as_str())
            .filter(|text| !text.is_empty())
            .unwrap_or("Нажмите кнопку проверки в приложении.");
        let _ = write!(
            o,
            "<tr><td><strong>{}</strong></td><td><span class=\"badge {badge_class}\">{status}</span></td><td>{}</td><td>{}</td></tr>",
            e(kind.label_ru()),
            e(&duration),
            e(note)
        );
    }
    o.push_str("</tbody></table></div>");
    for run in &mem.runs {
        if let Some(path) = &run.log_path {
            let _ = write!(
                o,
                "<p class=\"small\">Лог memtest_vulkan · {} · {} — <code>{}</code></p>",
                e(run.kind.label_ru()),
                e(&run.started_at),
                e(path)
            );
        }
    }
    if let Some(tool) = &mem.tool_path {
        let _ = write!(
            o,
            "<p class=\"small\">Инструмент VRAM: <code>{}</code> (memtest_vulkan, лицензия zlib).</p>",
            e(tool)
        );
    }
    o.push_str("<div class=\"callout info\"><strong>Что именно проверяется</strong>CPU: многопоточная арифметическая самопроверка (xorshift64 и плавающая арифметика) на эталонный результат. RAM: запись, чтение и инверсия шаблонов в выделенном блоке до 2 ГБ; любое несовпадение — ошибка памяти. VRAM: memtest_vulkan записывает и многократно проверяет шаблоны через Vulkan; при обнаружении ошибок выводит подробности в лог.</div>");
    o.push_str("<div class=\"callout warn\"><strong>Ограничения</strong>Встроенная проверка RAM тестирует только выделенный ей блок (до 2 ГБ), а не всю память, и не заменяет длительный MemTest86. Проверка CPU ловит вычислительные ошибки, но не является сертификацией стабильности. Для VRAM желательно 5–6 минут и актуальный драйвер видеокарты. При ошибках повторите тест, верните штатные частоты/напряжение и проверьте охлаждение.</div>");
    o.push_str("</section>");
    o
}

fn assessment_card(class_name: &str, title: &str, items: &[String], empty_text: &str) -> String {
    let mut out = format!(
        "<div class=\"assess-card {class_name}\"><h4>{}</h4>",
        e(title)
    );
    if items.is_empty() {
        let _ = write!(out, "<p>{}</p>", e(empty_text));
    } else {
        out.push_str("<ul>");
        for item in items {
            let _ = write!(out, "<li>{}</li>", e(item));
        }
        out.push_str("</ul>");
    }
    out.push_str("</div>");
    out
}

fn performance_html(hw: &HardwareInfo) -> String {
    let main = performance::forecast(hw, Resolution::FullHd, Quality::High);
    let presets = [
        (Resolution::FullHd, Quality::Medium, "Full HD, средние"),
        (Resolution::FullHd, Quality::High, "Full HD, высокие"),
        (Resolution::Qhd, Quality::High, "2K, высокие"),
        (Resolution::Uhd, Quality::High, "4K, высокие"),
    ];
    let forecasts: Vec<_> = presets
        .iter()
        .map(|(resolution, quality, _)| performance::forecast(hw, *resolution, *quality))
        .collect();
    let mut o = String::from(
        "<section id=\"performance\"><h2>Для чего подходит этот компьютер</h2><p class=\"lead\">Понятная оценка без терминов: для каких задач железа достаточно и сколько кадров в секунду примерно ждать в популярных играх. Это ориентир по модели комплектующих, а не замер на этом ПК.</p>",
    );
    let specs = format!(
        "Видеокарта: {} · Процессор: {} · ОЗУ: {}",
        main.gpu_name.as_deref().unwrap_or("не распознана"),
        main.cpu_name.as_deref().unwrap_or("не определён"),
        main.ram_gb
            .map_or_else(|| "не сообщено".to_string(), |gb| format!("{gb:.1} ГБ"))
    );
    let _ = write!(o, "<p class=\"small\">{}</p>", e(&specs));
    let _ = write!(
        o,
        "<div class=\"callout info\"><strong>Коротко</strong>{}</div>",
        e(&main.summary)
    );
    o.push_str("<h3>Кому и для чего подходит</h3><div class=\"assessment-grid\">");
    for task in &main.tasks {
        let card_class = match task.advice {
            performance::Advice::Excellent | performance::Advice::Good => "good",
            performance::Advice::Limited => "notes",
            performance::Advice::Poor => "bad",
            performance::Advice::Unknown => "unknown",
        };
        let _ = write!(
            o,
            "<div class=\"assess-card {card_class}\"><h4>{} <span class=\"badge {}\">{}</span></h4><p>{}</p></div>",
            e(task.title),
            task.advice.css_class(),
            task.advice.label_ru(),
            e(&task.detail)
        );
    }
    o.push_str("</div>");

    o.push_str("<h3>Ориентировочный FPS в играх</h3>");
    if main.estimates.is_empty() {
        o.push_str("<div class=\"callout warn\"><strong>FPS не рассчитан</strong>Видеокарта не распознана в базе оценок или не установлен её драйвер. Мы не подставляем «средние» цифры для незнакомого железа: проверьте Диспетчер устройств и запустите стресс-тест.</div>");
    } else {
        o.push_str("<div class=\"scroll tablewrap\"><table><thead><tr><th>Игра</th>");
        for (_, _, label) in &presets {
            let _ = write!(o, "<th>{}</th>", e(label));
        }
        o.push_str("</tr></thead><tbody>");
        for index in 0..main.estimates.len() {
            let game = &main.estimates[index];
            let _ = write!(o, "<tr><td><strong>{}</strong></td>", e(game.name));
            for forecast in &forecasts {
                let Some(estimate) = forecast.estimates.get(index) else {
                    continue;
                };
                let _ = write!(
                    o,
                    "<td>≈ {}–{} FPS<br><span class=\"badge {}\">{}</span></td>",
                    estimate.fps_low,
                    estimate.fps_high,
                    estimate.rating.css_class(),
                    estimate.rating.label_ru()
                );
            }
            o.push_str("</tr>");
        }
        o.push_str("</tbody></table></div>");
        o.push_str("<p class=\"small\">Диапазон отражает примерный разброс оценок (±20%). В CPU-зависимых играх (CS2, Dota 2) потолок задаёт процессор, поэтому более мощная видеокарта не даст пропорционального прироста.</p>");
    }
    if main.gpu_mobile {
        o.push_str("<div class=\"callout info\"><strong>Мобильная видеокарта</strong>FPS ноутбука сильно зависит от охлаждения, режима питания и лимита мощности GPU. Оценка не учитывает троттлинг; фактические цифры могут быть ниже, особенно в тонком корпусе.</div>");
    }
    if main.cpu_approx {
        o.push_str("<div class=\"callout info\"><strong>Процессор распознан приблизительно</strong>Модель не найдена в таблице, поэтому производительность CPU оценена по семейству. FPS в играх с упором в процессор может отличаться сильнее обычного.</div>");
    }
    o.push_str("<div class=\"callout warn\"><strong>Это ориентир, а не измерение</strong>Цифры получены по модели GPU/CPU и типовым обзорам, а не запуском игр на этом компьютере. Не учтены трассировка лучей, FSR/DLSS, конкретные настройки памяти, версия драйвера, нагрев и фоновые программы. Для точной проверки запустите встроенный бенчмарк игры или стресс-тест. Прогноз не влияет на итоговую оценку исправности.</div>");
    o.push_str("</section>");
    o
}

fn final_assessment_html(assessment: &FinalAssessment) -> String {
    let mut o = String::from(
        "<section id=\"final\"><h2>Итоговая оценка</h2><p class=\"lead\">Короткий вывод простыми словами: что подтверждено хорошего, что требует внимания и что осталось непроверенным. Это не числовой рейтинг и не гарантия — оценка основана только на собранных данных и ваших отметках о тестах.</p>",
    );
    let _ = write!(
        o,
        "<div class=\"final-verdict {}\">{}<h3>{}</h3><p>{}</p></div>",
        assessment.severity.css_class(),
        badge(assessment.severity),
        e(&assessment.headline),
        e(&assessment.summary)
    );
    o.push_str("<div class=\"assessment-grid\">");
    o.push_str(&assessment_card(
        "good",
        "Что хорошо",
        &assessment.strengths,
        "Подтверждённых хороших пунктов пока нет — выполните доступные проверки.",
    ));
    o.push_str(&assessment_card(
        "bad",
        "Недочёты и риски",
        &assessment.issues,
        "Критичных замечаний и предупреждений не найдено.",
    ));
    o.push_str(&assessment_card(
        "unknown",
        "Не проверено / нет данных",
        &assessment.unchecked,
        "Все запланированные проверки дали данные.",
    ));
    o.push_str(&assessment_card(
        "notes",
        "Примечания",
        &assessment.notes,
        "Дополнительных примечаний нет.",
    ));
    o.push_str("</div>");
    let _ = write!(
        o,
        "<div class=\"recommendation\"><strong>Что делать дальше</strong><p>{}</p></div>",
        e(&assessment.recommendation)
    );
    o.push_str("</section>");
    o
}

fn method_html(diag: &Diagnostics, device: DeviceKind) -> String {
    let mut o = String::new();
    o.push_str(
        "<section id=\"method\"><h2>Методика и честные ограничения</h2><ol class=\"small\">",
    );
    let items = [
        "Программа работает локально и офлайн: не отправляет данные в сеть и не требует установки. Один EXE содержит eframe/egui (OpenGL), WMI, EVT API, nokhwa/MSMF, cpal/WASAPI и sysinfo. рядом должны лежать только необязательные помощники: smartctl.exe и FurMark/HeavyLoad; LibreHardwareMonitor желателен для GPU-датчиков.",
        "S.M.A.R.T. доступен только если найден smartctl.exe. Без прав администратора часть дисков и BitLocker могут быть не видны. WMI-батарея зависит от прошивки: если Design/Full Capacity не отданы, износ не рассчитывается и показывается «не сообщено», а не ноль.",
        "Журналы читаются через Windows Event Log API: System и Application, уровни Critical (1) и Error (2) за последние 30 суток; в System дополнительно учитываются значимые предупреждения (3) — сбросы накопителей Event 129 (stornvme/storahci и другие storage-драйверы), ошибки диска/NTFS и WHEA. Event 129 — сбой дискового стека/SSD, а не RAM; Hyper-V-Hypervisor тоже пишет Event 129, но информационный и по другому поводу, поэтому он исключён. Kernel-Power 41 — признак нештатного завершения, а не однозначный диагноз; TDR/4101 может быть вызван драйвером, перегревом или GPU.",
        "BitLocker читается из WMI MicrosoftVolumeEncryption; на Windows Home/без администратора провайдер может отсутствовать. Статус «не прочитан» не равен «шифрование выключено».",
        "Интерактивные тесты субъективны: программа фиксирует цвета, нажатия, кадры и звук, но не оценивает битые пиксели, оттенки, механику или искажения звука. Камера использует nokhwa/Media Foundation и может быть недоступна из-за шторки, политики конфиденциальности или занятости устройства.",
        "Клавиатура опрашивается через GetAsyncKeyState по VK-кодам. Fn, аппаратные переключатели и некоторые мультимедийные клавиши ОС не представляют. При выключенном NumLock цифровой блок шлёт навигационные VK. PrintScreen/Win могут перехватываться самой Windows.",
        "USB-мониторинг — WMI-опрос Win32_PnPEntity примерно каждые 1,4 с, а не WM_DEVICECHANGE. Он показывает PnP-узлы, включая корневые/составные USB-устройства; очень короткое подключение между опросами может не попасть в журнал.",
        "Для FurMark 2 LaptopCheck запускает сам рендерер furmark.exe с --demo furmark-gl --benchmark и таймером: нагрузка стартует без GO, а по таймеру дерево процессов закрывается автоматически. Для HeavyLoad или старых версий инструмента может понадобиться нажать Start в его окне. Вывод о троттлинге — эвристика по порогам и доступным датчикам, а не сертифицированное измерение. GPU-датчики читаются через WMI LibreHardwareMonitor 0.9.4; в версиях 0.9.5+ WMI удалён производителем.",
        "Отчёт — снимок состояния на момент проверки. Он не заменяет разбор устройства специалистом, проверку истории ремонтов и резервное копирование. Не покупайте устройство только на основании зелёной сводки.",
    ];
    for item in items {
        let _ = write!(o, "<li>{}</li>", e(item));
    }
    o.push_str("</ol>");
    let _ = write!(
        o,
        "<p class=\"small\">Режим проверки: {}. {}</p>",
        device.label_ru(),
        if device == DeviceKind::Desktop {
            "Батарея и износ аккумулятора не оцениваются, веб-камера необязательна."
        } else {
            "Дополнительно оцениваются батарея и встроенная камера."
        }
    );
    let _ = write!(
        o,
        "<p class=\"foot\">LaptopCheck 0.6.0 · Автодиагностика заняла {} мс · Отчёт создан локально · Проверяйте датчики и прошивку: «нет данных» — это не «норма».</p>",
        diag.elapsed_ms
    );
    o.push_str("</section>");
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<Finding> {
        vec![
            Finding::new(Severity::Warn, "S.M.A.R.T. не проверен", "нет smartctl"),
            Finding::new(Severity::Ok, "Батарея в хорошей форме", "износ 8%"),
            Finding::new(Severity::Unknown, "Экран: тест не выполнялся", "нет данных"),
            Finding::new(Severity::Info, "Стресс-тест не запускался", "нет данных"),
        ]
    }

    #[test]
    fn final_assessment_groups_good_bad_unknown_and_notes() {
        let assessment = final_assessment(&sample());
        assert_eq!(assessment.issues, vec!["S.M.A.R.T. не проверен"]);
        assert_eq!(assessment.strengths, vec!["Батарея в хорошей форме"]);
        assert_eq!(assessment.unchecked, vec!["Экран: тест не выполнялся"]);
        assert_eq!(assessment.notes, vec!["Стресс-тест не запускался"]);
        assert_eq!(assessment.severity, Severity::Warn);
        assert!(assessment.recommendation.contains("Покупка возможна"));
    }

    #[test]
    fn critical_issue_wins_over_warnings_and_unchecked_tests() {
        let mut findings = sample();
        findings.push(Finding::new(Severity::Critical, "SMART FAILED", "диск"));
        let assessment = final_assessment(&findings);
        assert_eq!(assessment.severity, Severity::Critical);
        assert!(assessment.recommendation.contains("воздержался от покупки"));
        assert!(assessment
            .issues
            .iter()
            .any(|title| title == "SMART FAILED"));
    }

    #[test]
    fn missing_data_is_not_presented_as_healthy() {
        let findings = vec![Finding::new(
            Severity::Unknown,
            "Камера: тест не выполнялся",
            "",
        )];
        let assessment = final_assessment(&findings);
        assert_eq!(assessment.severity, Severity::Info);
        assert!(assessment.strengths.is_empty());
        assert!(assessment.recommendation.contains("проверка неполная"));
    }

    #[test]
    fn storage_reset_129_is_reported_as_disk_stack_not_ram() {
        let mut diagnostics = Diagnostics::default();
        diagnostics.scanned_at = Some(Local::now());
        diagnostics.events.storage_reset = 60;
        diagnostics.events.scanned_warnings = 60;
        diagnostics.events.relevant = 60;
        let manual = ManualResults::default();
        let stress = StressReport::default();
        let mem = MemReport::default();
        let extras = ReportExtras {
            manual: &manual,
            stress: &stress,
            mem: &mem,
            device: DeviceKind::Laptop,
            usb_devices: &[],
            usb_events: &[],
            usb_error: None,
            usb_started_at: "",
        };
        let findings = build_findings(&diagnostics, &extras);
        let finding = findings
            .iter()
            .find(|f| f.title.contains("Event 129"))
            .expect("Event 129 finding");
        assert_eq!(finding.severity, Severity::Warn);
        assert!(finding.detail.contains("не ошибка оперативной памяти"));
        let assessment = final_assessment(&findings);
        assert!(assessment
            .issues
            .iter()
            .any(|title| title.contains("Сбросы накопителя")));
        assert!(!assessment.unchecked.iter().any(|t| t.contains("129")));
    }

    #[test]
    fn desktop_profile_skips_battery_and_marks_camera_optional() {
        let mut diagnostics = Diagnostics::default();
        diagnostics.scanned_at = Some(Local::now());
        let manual = ManualResults::default();
        let stress = StressReport::default();
        let mem = MemReport::default();
        let mut extras = ReportExtras {
            manual: &manual,
            stress: &stress,
            mem: &mem,
            device: DeviceKind::Desktop,
            usb_devices: &[],
            usb_events: &[],
            usb_error: None,
            usb_started_at: "",
        };
        let findings = build_findings(&diagnostics, &extras);
        assert!(findings
            .iter()
            .any(|f| f.title == "Батарея: проверка не требуется"));
        assert!(findings
            .iter()
            .any(|f| f.title == "Камера: проверка необязательна"));
        assert!(!findings.iter().any(|f| f.title == "Батарея не обнаружена"));

        let html = render(&diagnostics, &extras);
        assert!(html.contains("Тип устройства: Стационарный ПК"));
        assert!(html.contains("Питание стационарного ПК"));
        assert!(html.contains("Режим проверки: Стационарный ПК"));
        assert!(!html.contains("<h3>Батарея и питание</h3>"));
        assert!(!html.contains("<h3>Ноутбук, материнская плата и BIOS</h3>"));

        extras.device = DeviceKind::Laptop;
        let laptop_findings = build_findings(&diagnostics, &extras);
        assert!(laptop_findings
            .iter()
            .any(|f| f.title == "Батарея не обнаружена"));
        let laptop_html = render(&diagnostics, &extras);
        assert!(laptop_html.contains("<h3>Батарея и питание</h3>"));
        assert!(laptop_html.contains("<h3>Ноутбук, материнская плата и BIOS</h3>"));
    }

    #[test]
    fn rendered_report_has_explicit_final_section_and_no_external_urls() {
        let diagnostics = Diagnostics::default();
        let manual = ManualResults::default();
        let stress = StressReport::default();
        let mem = MemReport::default();
        let extras = ReportExtras {
            manual: &manual,
            stress: &stress,
            mem: &mem,
            device: DeviceKind::Laptop,
            usb_devices: &[],
            usb_events: &[],
            usb_error: None,
            usb_started_at: "",
        };
        let html = render(&diagnostics, &extras);
        assert!(html.contains("id=\"final\""));
        assert!(html.contains("Что хорошо"));
        assert!(html.contains("Недочёты и риски"));
        assert!(html.contains("Не проверено / нет данных"));
        assert!(html.contains("Что делать дальше"));
        assert!(!html.contains("http://") && !html.contains("https://"));
        assert!(html.ends_with("</html>"));
    }

    #[test]
    fn installed_gpu_driver_is_positive_but_basic_display_is_critical() {
        let mut diagnostics = Diagnostics::default();
        diagnostics.hardware.video.push(GpuInfo {
            name: "AMD Radeon RX 9070 XT".into(),
            driver_version: Some("32.0.32031.5009".into()),
            status: Some("OK".into()),
            config_error: Some(0),
            ..Default::default()
        });
        let manual = ManualResults::default();
        let stress = StressReport::default();
        let mem = MemReport::default();
        let extras = ReportExtras {
            manual: &manual,
            stress: &stress,
            mem: &mem,
            device: DeviceKind::Laptop,
            usb_devices: &[],
            usb_events: &[],
            usb_error: None,
            usb_started_at: "",
        };
        let findings = build_findings(&diagnostics, &extras);
        let driver = findings
            .iter()
            .find(|f| f.title.starts_with("Драйвер видеоадаптера установлен"))
            .expect("positive driver finding");
        assert_eq!(driver.severity, Severity::Ok);
        assert!(driver.detail.contains("32.0.32031.5009"));

        diagnostics.hardware.video[0].name = "Microsoft Basic Display Adapter".into();
        let findings = build_findings(&diagnostics, &extras);
        assert!(findings.iter().any(|f| {
            f.severity == Severity::Critical
                && f.title == "Проблема с видеоадаптером: Microsoft Basic Display Adapter"
        }));
        assert!(!findings
            .iter()
            .any(|f| f.title.starts_with("Драйвер видеоадаптера установлен")));
    }

    #[test]
    fn performance_section_renders_estimates_for_known_hardware() {
        let mut diagnostics = Diagnostics::default();
        diagnostics.hardware.video.push(GpuInfo {
            name: "AMD Radeon RX 9070 XT".into(),
            driver_version: Some("32.0.32031.5009".into()),
            status: Some("OK".into()),
            config_error: Some(0),
            ..Default::default()
        });
        diagnostics.hardware.cpus.push(CpuInfo {
            name: "AMD Ryzen 7 7700 8-Core Processor".into(),
            ..Default::default()
        });
        diagnostics.hardware.total_ram_bytes = Some(32 * 1024 * 1024 * 1024);
        let manual = ManualResults::default();
        let stress = StressReport::default();
        let mem = MemReport::default();
        let extras = ReportExtras {
            manual: &manual,
            stress: &stress,
            mem: &mem,
            device: DeviceKind::Laptop,
            usb_devices: &[],
            usb_events: &[],
            usb_error: None,
            usb_started_at: "",
        };
        let html = render(&diagnostics, &extras);
        assert!(html.contains("id=\"performance\""));
        assert!(html.contains("Для чего подходит этот компьютер"));
        assert!(html.contains("Cyberpunk 2077"));
        assert!(html.contains("≈ 65–95 FPS"));
        assert!(html.contains("Современные игры 4K"));
        assert!(!html.contains("http://") && !html.contains("https://"));
    }
}
