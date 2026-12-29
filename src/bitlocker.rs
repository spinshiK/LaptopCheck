//! BitLocker status from the MicrosoftVolumeEncryption WMI provider.

use wmi::{AuthLevel, WMIConnection};

use crate::model::{BitLockerReport, BitLockerVolume};
use crate::util::{wstr, wu64, WmiRow};

const NAMESPACE: &str = "ROOT\\CIMV2\\Security\\MicrosoftVolumeEncryption";

pub fn collect() -> BitLockerReport {
    let mut out = BitLockerReport::default();
    let con = match WMIConnection::with_namespace_path(NAMESPACE) {
        Ok(con) => con,
        Err(error) => {
            out.errors.push(format!(
                "WMI {NAMESPACE} недоступен: {error}. На Windows Home / без компонента BitLocker проверка статуса может быть недоступна."
            ));
            return out;
        }
    };
    // Win32_EncryptableVolume requires packet privacy on some systems.
    if let Err(error) = con.set_proxy_blanket(AuthLevel::PktPrivacy) {
        out.notes.push(format!(
            "Не удалось включить PktPrivacy для WMI BitLocker: {error}"
        ));
    }

    let rows = con
        .raw_query::<WmiRow>(
            "SELECT DeviceID, DriveLetter, MountPoint, VolumeType, ProtectionStatus, ConversionStatus, EncryptionMethod, EncryptionPercentage, LockStatus FROM Win32_EncryptableVolume",
        )
        .or_else(|error| {
            out.errors.push(format!(
                "Win32_EncryptableVolume: {error}. Для чтения статуса BitLocker обычно нужны права администратора."
            ));
            Err(error)
        });
    let Ok(rows) = rows else {
        return out;
    };

    for row in &rows {
        let protection = wu64(row, "ProtectionStatus").unwrap_or(2) as u32;
        let conversion = wu64(row, "ConversionStatus").unwrap_or(0) as u32;
        let method = wu64(row, "EncryptionMethod").unwrap_or(0) as u32;
        let lock = wu64(row, "LockStatus").unwrap_or(0) as u32;
        let volume_type = wu64(row, "VolumeType").unwrap_or(0) as u32;
        out.volumes.push(BitLockerVolume {
            drive_letter: wstr(row, "DriveLetter"),
            mount_point: wstr(row, "MountPoint").or_else(|| wstr(row, "DeviceID")),
            volume_type: volume_type_name(volume_type),
            protection_status: protection_status_name(protection),
            conversion_status: conversion_status_name(conversion),
            encryption_method: encryption_method_name(method),
            encryption_percent: wu64(row, "EncryptionPercentage").map(|v| v as f64),
            lock_status: match lock {
                0 => "разблокирован".into(),
                1 => "заблокирован".into(),
                _ => format!("код {lock}"),
            },
        });
    }
    if out.volumes.is_empty() {
        out.notes.push(
            "Провайдер BitLocker не вернул томов. Если на ноутбуке используется шифрование, проверьте статус вручную: manage-bde -status (от администратора)."
                .into(),
        );
    }
    out
}

fn protection_status_name(value: u32) -> String {
    match value {
        0 => "Выключена (OFF)".into(),
        1 => "Включена (ON)".into(),
        2 => "Неизвестно".into(),
        other => format!("код {other}"),
    }
}

fn conversion_status_name(value: u32) -> String {
    match value {
        0 => "Полностью расшифрован".into(),
        1 => "Полностью зашифрован".into(),
        2 => "Идёт шифрование".into(),
        3 => "Идёт расшифровка".into(),
        4 => "Шифрование приостановлено".into(),
        5 => "Расшифровка приостановлена".into(),
        other => format!("код {other}"),
    }
}

fn encryption_method_name(value: u32) -> String {
    match value {
        0 => "Нет".into(),
        1 => "AES-128 с диффузором".into(),
        2 => "AES-256 с диффузором".into(),
        3 => "AES-128".into(),
        4 => "AES-256".into(),
        5 => "Аппаратное шифрование".into(),
        6 => "XTS-AES-128".into(),
        7 => "XTS-AES-256".into(),
        other => format!("метод {other}"),
    }
}

fn volume_type_name(value: u32) -> String {
    match value {
        0 => "Неизвестный тип".into(),
        1 => "Системный (ОС)".into(),
        2 => "Фиксированный диск".into(),
        3 => "Съёмный носитель".into(),
        other => format!("тип {other}"),
    }
}
