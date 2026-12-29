//! Windows Event Log reader using the native EvtQuery/EvtNext/EvtRender API.
//! System: Critical/Error events plus selected Warning-level storage/WHEA
//! events (Event 129 resets are warnings, not errors). Application: only
//! Critical/Error, to avoid an even noisier unrelated backlog.

use chrono::{DateTime, Local, TimeZone, Utc};
use windows::core::PCWSTR;
use windows::Win32::System::EventLog::{
    EvtClose, EvtNext, EvtQuery, EvtQueryChannelPath, EvtQueryReverseDirection, EvtRender,
    EvtRenderEventXml, EVT_HANDLE,
};

use crate::model::{EventCategory, EventReport, LogEvent};

const XPATH_ERRORS: &str =
    "*[System[(Level=1 or Level=2) and TimeCreated[timediff(@SystemTime) <= 2592000000]]]";
const XPATH_ERRORS_AND_WARNINGS: &str =
    "*[System[(Level=1 or Level=2 or Level=3) and TimeCreated[timediff(@SystemTime) <= 2592000000]]]";
const CHANNELS: [(&str, bool); 2] = [("System", true), ("Application", false)];
const MAX_PER_CHANNEL: usize = 5000;
const MAX_REPORTED_EVENTS: usize = 160;

struct EventHandle(EVT_HANDLE);

impl Drop for EventHandle {
    fn drop(&mut self) {
        // EvtClose closes both query result sets and individual event handles.
        unsafe {
            let _ = EvtClose(self.0);
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn collect() -> EventReport {
    let until = Utc::now();
    let since = until - chrono::Duration::days(30);
    let mut report = EventReport {
        since: Some(since),
        until: Some(until),
        ..EventReport::default()
    };

    for (channel, include_warnings) in CHANNELS {
        report.channels.push(channel.to_string());
        let outcome = unsafe { read_channel(channel, include_warnings) };
        match outcome {
            Ok((truncated, events)) => {
                report.truncated |= truncated;
                for event in events {
                    if event.level == 3 {
                        report.scanned_warnings += 1;
                    } else {
                        report.scanned += 1;
                        report.critical_or_error += 1;
                    }
                    match event.category {
                        EventCategory::KernelPower => report.kernel_power_41 += 1,
                        EventCategory::StorageReset => report.storage_reset += 1,
                        EventCategory::VideoDriver => report.video_driver += 1,
                        EventCategory::Hardware => report.hardware += 1,
                        EventCategory::UnexpectedShutdown => report.unexpected_shutdown += 1,
                        EventCategory::BugCheck => report.bugcheck += 1,
                        EventCategory::Disk => report.disk += 1,
                        EventCategory::Other => report.other += 1,
                    }
                    report.events.push(event);
                }
            }
            Err(error) => report.errors.push(format!(
                "Журнал {channel}: {error}. Возможно, требуется запуск от администратора."
            )),
        }
    }

    report.relevant = report.kernel_power_41
        + report.storage_reset
        + report.video_driver
        + report.hardware
        + report.unexpected_shutdown
        + report.bugcheck
        + report.disk;
    // Keep the diagnostic profile front and centre. A noisy Application log
    // can contain hundreds of unrelated errors; show only the 30 newest of
    // those, never at the cost of hiding Kernel-Power/video/WHEA/disk events.
    report.events.sort_by(|a, b| {
        category_priority(a.category)
            .cmp(&category_priority(b.category))
            .then_with(|| b.time_utc.cmp(&a.time_utc))
    });
    let mut kept = Vec::new();
    let mut other_kept = 0usize;
    for event in report.events.drain(..) {
        if event.category == EventCategory::Other {
            if other_kept >= 30 {
                report.truncated = true;
                continue;
            }
            other_kept += 1;
        }
        if kept.len() >= MAX_REPORTED_EVENTS {
            report.truncated = true;
            break;
        }
        kept.push(event);
    }
    report.events = kept;
    report
}

fn category_priority(category: EventCategory) -> u8 {
    match category {
        EventCategory::KernelPower => 0,
        EventCategory::StorageReset => 1,
        EventCategory::VideoDriver => 2,
        EventCategory::Hardware => 3,
        EventCategory::BugCheck => 4,
        EventCategory::Disk => 5,
        EventCategory::UnexpectedShutdown => 6,
        EventCategory::Other => 7,
    }
}

/// Returns (truncated, accepted events). `include_warnings` is used only for
/// the System channel: Warning-level records are accepted only when they are
/// storage resets, disk/NTFS warnings or WHEA-corrected hardware warnings.
unsafe fn read_channel(
    channel: &str,
    include_warnings: bool,
) -> Result<(bool, Vec<LogEvent>), String> {
    let path = wide(channel);
    let query = wide(if include_warnings {
        XPATH_ERRORS_AND_WARNINGS
    } else {
        XPATH_ERRORS
    });
    let flags = EvtQueryChannelPath.0 | EvtQueryReverseDirection.0;
    let query_handle =
        unsafe { EvtQuery(None, PCWSTR(path.as_ptr()), PCWSTR(query.as_ptr()), flags) }
            .map_err(|error| format!("EvtQuery: {error}"))?;
    let query_handle = EventHandle(query_handle);

    let mut accepted = 0usize;
    let mut truncated = false;
    let mut events = Vec::new();
    'outer: loop {
        let mut handles = [0isize; 32];
        let mut returned = 0u32;
        let next = unsafe { EvtNext(query_handle.0, &mut handles, 5000, 0, &mut returned) };
        if let Err(error) = next {
            // ERROR_NO_MORE_ITEMS = 259 -> HRESULT_FROM_WIN32 = 0x80070103.
            if error.code().0 as u32 != 0x8007_0103 {
                return Err(format!("EvtNext: {error}"));
            }
            break;
        }
        if returned == 0 {
            break;
        }
        for raw in handles.iter().take(returned as usize) {
            let event_handle = EventHandle(EVT_HANDLE(*raw));
            match unsafe { render_xml(event_handle.0) } {
                Ok(xml) => match parse_event_xml(&xml, channel) {
                    Ok(Some(mut event)) => {
                        if event.level == 0 || event.level > 3 {
                            continue;
                        }
                        if event.level == 3 && !warning_event_in_profile(&event) {
                            continue;
                        }
                        // Defence in depth: the XPath already filters by time.
                        if event
                            .time_utc
                            .map_or(true, |time| time >= Utc::now() - chrono::Duration::days(30))
                        {
                            if event.local_time.is_empty() {
                                event.local_time = event
                                    .time_utc
                                    .and_then(|t| Local.timestamp_opt(t.timestamp(), 0).single())
                                    .map(|t| t.format("%d.%m.%Y %H:%M:%S").to_string())
                                    .unwrap_or_default();
                            }
                            if accepted >= MAX_PER_CHANNEL {
                                truncated = true;
                                break 'outer;
                            }
                            accepted += 1;
                            events.push(event);
                        }
                    }
                    Ok(None) => {}
                    Err(_) => {
                        // A malformed vendor XML record must not hide all other events.
                    }
                },
                Err(error) => return Err(format!("EvtRender: {error}")),
            }
        }
    }
    Ok((truncated, events))
}

unsafe fn render_xml(handle: EVT_HANDLE) -> Result<String, String> {
    let mut used = 0u32;
    let mut property_count = 0u32;
    // First call asks for the required byte count. ERROR_INSUFFICIENT_BUFFER is expected.
    let _ = unsafe {
        EvtRender(
            None,
            handle,
            EvtRenderEventXml.0,
            0,
            None,
            &mut used,
            &mut property_count,
        )
    };
    if used == 0 {
        return Err("EvtRender не сообщил размер XML".into());
    }
    let mut buffer = vec![0u16; (used as usize + 1) / 2 + 1];
    let mut used_second = 0u32;
    let mut props_second = 0u32;
    unsafe {
        EvtRender(
            None,
            handle,
            EvtRenderEventXml.0,
            (buffer.len() * 2) as u32,
            Some(buffer.as_mut_ptr() as *mut core::ffi::c_void),
            &mut used_second,
            &mut props_second,
        )
    }
    .map_err(|error| format!("{error}"))?;
    let chars = (used_second as usize / 2).min(buffer.len());
    let text = String::from_utf16_lossy(&buffer[..chars]);
    Ok(text.trim_end_matches('\0').to_string())
}

fn child<'a>(node: roxmltree::Node<'a, 'a>, name: &str) -> Option<roxmltree::Node<'a, 'a>> {
    node.children()
        .find(|child| child.is_element() && child.tag_name().name() == name)
}

fn parse_time(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text.trim())
        .ok()
        .map(|time| time.with_timezone(&Utc))
}

fn collect_leaf_data(node: roxmltree::Node<'_, '_>, data: &mut Vec<(String, String)>) {
    for child in node.children().filter(|n| n.is_element()) {
        if child.children().any(|n| n.is_element()) {
            collect_leaf_data(child, data);
        } else {
            let value = child.text().unwrap_or("").trim();
            if !value.is_empty() && data.len() < 24 {
                data.push((child.tag_name().name().to_string(), shorten(value, 220)));
            }
        }
    }
}

fn parse_event_xml(xml: &str, channel: &str) -> Result<Option<LogEvent>, String> {
    let document = roxmltree::Document::parse(xml).map_err(|error| error.to_string())?;
    let root = document.root_element();
    if root.tag_name().name() != "Event" {
        return Ok(None);
    }
    let Some(system) = child(root, "System") else {
        return Ok(None);
    };

    let mut provider = String::new();
    let mut id = 0u32;
    let mut level = 0u8;
    let mut time_utc = None;
    let mut computer = String::new();
    for node in system.children().filter(|n| n.is_element()) {
        match node.tag_name().name() {
            "Provider" => {
                provider = node.attribute("Name").unwrap_or("").to_string();
            }
            "EventID" => {
                id = node.text().unwrap_or("").trim().parse::<u32>().unwrap_or(0);
            }
            "Level" => {
                level = node.text().unwrap_or("").trim().parse::<u8>().unwrap_or(0);
            }
            "TimeCreated" => {
                time_utc = node.attribute("SystemTime").and_then(parse_time);
            }
            "Computer" => computer = node.text().unwrap_or("").trim().to_string(),
            _ => {}
        }
    }
    if id == 0 {
        return Ok(None);
    }

    let mut data: Vec<(String, String)> = Vec::new();
    if let Some(event_data) = child(root, "EventData") {
        let mut anonymous = 0usize;
        for item in event_data.children().filter(|n| n.is_element()) {
            let value = item.text().unwrap_or("").trim();
            if value.is_empty() {
                continue;
            }
            anonymous += 1;
            let name = item
                .attribute("Name")
                .map(str::to_string)
                .unwrap_or_else(|| format!("Data{anonymous}"));
            data.push((name, shorten(value, 220)));
        }
    }
    if let Some(user_data) = child(root, "UserData") {
        collect_leaf_data(user_data, &mut data);
    }
    if !computer.is_empty() {
        data.push(("Компьютер".into(), computer));
    }

    let category = classify_event(&provider, id);
    let summary = describe_event(category, &provider, id, &data);
    let local_time = time_utc
        .and_then(|time| Local.timestamp_opt(time.timestamp(), 0).single())
        .map(|time| time.format("%d.%m.%Y %H:%M:%S").to_string())
        .unwrap_or_default();

    Ok(Some(LogEvent {
        time_utc,
        local_time,
        channel: channel.to_string(),
        provider,
        id,
        level,
        category,
        summary,
        details: data,
    }))
}

fn is_storage_driver_provider(lower: &str) -> bool {
    lower == "disk"
        || lower == "ntfs"
        || lower.contains("stor")
        || lower.contains("nvme")
        || lower.contains("ahci")
        || lower.contains("iastor")
        || lower.contains("sata")
        || lower.contains("raid")
        || lower.contains("msahci")
        || lower.contains("arcsas")
        || lower.contains("megasr")
        || lower.contains("mvsata")
        || lower.contains("mv91")
}

/// Warning-level records are intentionally limited to the diagnostic profile.
/// Level 3 System warnings are a huge class; unrelated ones must not drown the
/// report or inflate the "relevant events" count.
fn warning_event_in_profile(event: &LogEvent) -> bool {
    matches!(
        event.category,
        EventCategory::StorageReset | EventCategory::Hardware | EventCategory::Disk
    )
}

fn classify_event(provider: &str, id: u32) -> EventCategory {
    let lower = provider.to_ascii_lowercase();
    if id == 41 && lower.contains("kernel-power") {
        return EventCategory::KernelPower;
    }
    // Event 129 is emitted by storage miniport drivers (stornvme, storahci,
    // Intel/AMD SATA drivers, ...) at Warning level: "Reset to device,
    // \Device\RaidPortN, was issued." Hyper-V-Hypervisor also uses ID 129,
    // but at Information level and for a completely different event; the
    // provider check below keeps it out.
    if id == 129 && is_storage_driver_provider(&lower) {
        return EventCategory::StorageReset;
    }
    if id == 4101
        || lower == "display"
        || lower.contains("nvlddmkm")
        || lower.contains("amdkmdag")
        || lower.contains("amdkmdap")
        || lower.contains("igfx")
        || lower.contains("intelkmd")
        || lower.contains("dxgkrnl")
        || lower.contains("dxgmms")
    {
        return EventCategory::VideoDriver;
    }
    if lower.contains("whea-logger") {
        return EventCategory::Hardware;
    }
    if id == 6008 && lower == "eventlog" {
        return EventCategory::UnexpectedShutdown;
    }
    if id == 1001 && (lower.contains("bugcheck") || lower.contains("wer-systemerrorreporting")) {
        return EventCategory::BugCheck;
    }
    if is_storage_driver_provider(&lower) || lower.contains("microsoft-windows-ntfs") {
        return EventCategory::Disk;
    }
    EventCategory::Other
}

fn data_value<'a>(data: &'a [(String, String)], name: &str) -> Option<&'a str> {
    data.iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn parse_numeric(text: &str) -> Option<u64> {
    let trimmed = text.trim();
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16).ok()
    } else {
        trimmed.parse::<u64>().ok()
    }
}

fn describe_event(
    category: EventCategory,
    provider: &str,
    id: u32,
    data: &[(String, String)],
) -> String {
    match category {
        EventCategory::KernelPower => {
            let bugcheck = data_value(data, "BugcheckCode").and_then(parse_numeric).unwrap_or(0);
            if bugcheck != 0 {
                format!(
                    "Kernel-Power 41: внезапное завершение работы; указан BugcheckCode 0x{bugcheck:X} — вероятен BSOD или сбой драйвера."
                )
            } else {
                "Kernel-Power 41: система не завершила работу штатно. BugcheckCode=0 — обычно пропадание питания, зависание или принудительное выключение, а не обязательно BSOD.".into()
            }
        }
        EventCategory::StorageReset => format!(
            "Сброс накопителя (Event ID 129, {provider}): драйвер/контроллер сбросил устройство после таймаута. Это сбой дискового стека или SSD, а не ошибка RAM. Частые сбросы указывают на прошивку/драйвер NVMe или SATA, настройки питания/ASPM, перегрев, плохой контакт или проблему накопителя/слота."
        ),
        EventCategory::VideoDriver => {
            if id == 4101 {
                "Драйвер видеоадаптера перестал отвечать и был восстановлен Windows (TDR, событие 4101).".into()
            } else {
                format!("Сбой видеодрайвера {provider}, событие {id}: возможен TDR или ошибка драйвера/GPU.")
            }
        }
        EventCategory::Hardware => match id {
            17 => "WHEA: исправленная аппаратная ошибка PCI Express.".into(),
            18 => "WHEA: фатальная аппаратная ошибка процессора/шины.".into(),
            19 => "WHEA: исправленная аппаратная ошибка (CPU/память/шина).".into(),
            47 => "WHEA: сообщение о аппаратной ошибке (часто память или PCIe).".into(),
            _ => format!("WHEA-Logger: аппаратная ошибка, событие {id}."),
        },
        EventCategory::UnexpectedShutdown => {
            "EventLog 6008: предыдущее завершение работы было неожиданным.".into()
        }
        EventCategory::BugCheck => {
            let code = data_value(data, "param1")
                .or_else(|| data_value(data, "BugcheckCode"))
                .and_then(parse_numeric);
            match code {
                Some(code) if code != 0 => format!("BugCheck 1001: синий экран, код 0x{code:X}."),
                _ => "BugCheck 1001: Windows зафиксировала синий экран (BSOD).".into(),
            }
        }
        EventCategory::Disk => match (provider.to_ascii_lowercase().as_str(), id) {
            ("disk", 7) => "Диск: ошибка блока (bad block) при обращении.".into(),
            ("disk", 51) => "Диск: ошибка ввода-вывода при подкачке/чтении.".into(),
            ("disk", 153) => "Диск: операция ввода-вывода повторена после ошибки.".into(),
            ("ntfs", 55) => "NTFS: повреждена структура файловой системы на томе.".into(),
            ("ntfs", 57) => "NTFS: не удалось сохранить транзакцию в журнал тома.".into(),
            ("ntfs", 98) => "NTFS: ошибка тома при вводе-выводе.".into(),
            _ => format!("Ошибка диска/файловой системы: {provider}, событие {id}."),
        },
        EventCategory::Other => format!(
            "Прочая критическая ошибка/ошибка: {provider}, Event ID {id}. Это не входит в профиль Kernel-Power/видео/диск, но может быть важно."
        ),
    }
}

fn shorten(text: &str, max_chars: usize) -> String {
    let mut result: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        result.push('…');
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_key_events() {
        assert_eq!(
            classify_event("Microsoft-Windows-Kernel-Power", 41),
            EventCategory::KernelPower
        );
        assert_eq!(classify_event("Display", 4101), EventCategory::VideoDriver);
        assert_eq!(classify_event("nvlddmkm", 13), EventCategory::VideoDriver);
        assert_eq!(
            classify_event("Microsoft-Windows-WHEA-Logger", 17),
            EventCategory::Hardware
        );
        assert_eq!(classify_event("disk", 7), EventCategory::Disk);
    }

    #[test]
    fn parses_event_xml() {
        let xml = r#"<Event xmlns="http://schemas.microsoft.com/win/2004/08/events/event">
          <System><Provider Name="Microsoft-Windows-Kernel-Power"/><EventID>41</EventID>
          <Level>1</Level><TimeCreated SystemTime="2026-12-20T10:20:30.1234567Z"/>
          <Computer>TEST-PC</Computer></System>
          <EventData><Data Name="BugcheckCode">0</Data><Data Name="PowerButtonTimestamp">0</Data></EventData>
        </Event>"#;
        let event = parse_event_xml(xml, "System").unwrap().unwrap();
        assert_eq!(event.id, 41);
        assert_eq!(event.category, EventCategory::KernelPower);
        assert_eq!(event.provider, "Microsoft-Windows-Kernel-Power");
        assert!(event.summary.contains("BugcheckCode=0"));
        assert!(event.time_utc.is_some());
    }

    #[test]
    fn classifies_storage_reset_129_but_not_hyperv_129() {
        assert_eq!(classify_event("stornvme", 129), EventCategory::StorageReset);
        assert_eq!(classify_event("storahci", 129), EventCategory::StorageReset);
        assert_eq!(classify_event("iaStorAC", 129), EventCategory::StorageReset);
        assert_eq!(classify_event("stornvme", 11), EventCategory::Disk);
        assert_ne!(
            classify_event("Microsoft-Windows-Hyper-V-Hypervisor", 129),
            EventCategory::StorageReset
        );
    }

    #[test]
    fn warning_filter_keeps_only_storage_and_whea_profile() {
        let mut event = parse_event_xml(
            r#"<Event><System><Provider Name="stornvme"/><EventID>129</EventID>
               <Level>3</Level><TimeCreated SystemTime="2026-12-21T00:41:10.0000000Z"/></System>
               <EventData><Data Name="param1">\Device\RaidPort1</Data></EventData></Event>"#,
            "System",
        )
        .unwrap()
        .unwrap();
        assert_eq!(event.level, 3);
        assert_eq!(event.category, EventCategory::StorageReset);
        assert!(event.summary.contains("не ошибка RAM"));
        assert!(warning_event_in_profile(&event));

        event.category = EventCategory::VideoDriver;
        assert!(!warning_event_in_profile(&event));
        event.category = EventCategory::Disk;
        assert!(warning_event_in_profile(&event));
        event.category = EventCategory::Hardware;
        assert!(warning_event_in_profile(&event));
        event.category = EventCategory::Other;
        assert!(!warning_event_in_profile(&event));
    }

    #[test]
    fn unknown_zero_timestamp_is_not_a_panic() {
        let xml = r#"<Event><System><Provider Name="X"/><EventID>999</EventID><Level>2</Level></System></Event>"#;
        let event = parse_event_xml(xml, "Application").unwrap().unwrap();
        assert_eq!(event.category, EventCategory::Other);
        assert!(event.time_utc.is_none());
    }

    #[test]
    fn numeric_helper_understands_hex() {
        assert_eq!(parse_numeric("0x1A"), Some(26));
        assert_eq!(parse_numeric("42"), Some(42));
        assert_eq!(parse_numeric("nope"), None);
    }
}
