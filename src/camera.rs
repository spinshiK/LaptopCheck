//! Camera preview worker using nokhwa's native Media Foundation backend.
//! Frames are decoded to RGB, sent to the GUI and (on demand) compressed into
//! a JPEG snapshot for embedding in the HTML report.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use nokhwa::pixel_format::RgbFormat;
use nokhwa::utils::{ApiBackend, CameraIndex, RequestedFormat, RequestedFormatType};
use nokhwa::Camera;

pub struct CameraFrame {
    pub width: usize,
    pub height: usize,
    pub rgb: Vec<u8>,
}

pub enum CameraMsg {
    Info(String),
    Frame(CameraFrame),
    Error(String),
}

pub struct CameraSession {
    stop: Arc<AtomicBool>,
    pub rx: Receiver<CameraMsg>,
    join: Option<JoinHandle<()>>,
}

impl CameraSession {
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for CameraSession {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn start(index: u32) -> CameraSession {
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();
    let worker_stop = stop.clone();
    let join = thread::Builder::new()
        .name("camera-capture".into())
        .spawn(move || worker(index, worker_stop, tx))
        .ok();
    if join.is_none() {
        let (fallback_tx, fallback_rx) = mpsc::channel();
        let _ = fallback_tx.send(CameraMsg::Error(
            "Не удалось создать поток захвата камеры.".into(),
        ));
        return CameraSession {
            stop,
            rx: fallback_rx,
            join: None,
        };
    }
    CameraSession { stop, rx, join }
}

fn worker(index: u32, stop: Arc<AtomicBool>, tx: mpsc::Sender<CameraMsg>) {
    let device_summary = match nokhwa::query(ApiBackend::Auto) {
        Ok(list) => list
            .iter()
            .map(|info| format!("{} [{}]", info.human_name(), info.index()))
            .collect::<Vec<_>>()
            .join("; "),
        Err(error) => format!("перечисление камер недоступно: {error}"),
    };
    let _ = tx.send(CameraMsg::Info(format!(
        "Доступные камеры: {}.",
        if device_summary.is_empty() {
            "не найдены".to_string()
        } else {
            device_summary
        }
    )));

    let requested =
        RequestedFormat::new::<RgbFormat>(RequestedFormatType::AbsoluteHighestFrameRate);
    let mut camera = match Camera::new(CameraIndex::Index(index), requested) {
        Ok(camera) => camera,
        Err(error) => {
            let _ = tx.send(CameraMsg::Error(format!(
                "Камера {index} не открылась: {error}. Проверьте: камера не занята другим приложением; в Windows разрешён доступ к камере (Параметры -> Конфиденциальность -> Камера); на ноутбуке есть физическая шторка/переключатель."
            )));
            return;
        }
    };
    if let Err(error) = camera.open_stream() {
        let _ = tx.send(CameraMsg::Error(format!(
            "Не удалось открыть поток камеры {index}: {error}."
        )));
        return;
    }
    let _ = tx.send(CameraMsg::Info(format!(
        "Поток камеры открыт: {}x{} @ {} кадр/с.",
        camera.resolution().x(),
        camera.resolution().y(),
        camera.frame_rate()
    )));

    let mut consecutive_errors = 0u32;
    while !stop.load(Ordering::SeqCst) {
        match camera.frame() {
            Ok(frame) => match frame.decode_image::<RgbFormat>() {
                Ok(decoded) => {
                    consecutive_errors = 0;
                    let (width, height) = decoded.dimensions();
                    if width > 0 && height > 0 {
                        let _ = tx.send(CameraMsg::Frame(CameraFrame {
                            width: width as usize,
                            height: height as usize,
                            rgb: decoded.into_raw(),
                        }));
                    }
                }
                Err(error) => {
                    consecutive_errors += 1;
                    if consecutive_errors >= 3 {
                        let _ = tx.send(CameraMsg::Error(format!(
                            "Кадр камеры не декодируется: {error}. Возможно, камера отключилась или использует неподдерживаемый формат."
                        )));
                        break;
                    }
                }
            },
            Err(error) => {
                consecutive_errors += 1;
                if consecutive_errors >= 3 {
                    let _ = tx.send(CameraMsg::Error(format!(
                        "Захват кадра камеры не удался: {error}. Устройство отключено или занято другим приложением."
                    )));
                    break;
                }
            }
        }
        // Avoid flooding the UI channel and keep CPU usage modest; a real
        // frame() call usually already blocks until the next camera frame.
        let until = std::time::Instant::now() + Duration::from_millis(45);
        while std::time::Instant::now() < until && !stop.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(10));
        }
    }
    let _ = camera.stop_stream();
}

/// Create a small JPEG suitable for embedding as a data: URL. Returns None if
/// dimensions or buffer length are inconsistent or encoding fails.
pub fn encode_snapshot_jpeg(
    rgb: &[u8],
    width: usize,
    height: usize,
    max_side: u32,
) -> Option<Vec<u8>> {
    let expected = width.checked_mul(height)?.checked_mul(3)?;
    if rgb.len() != expected || width == 0 || height == 0 {
        return None;
    }
    let image = image::RgbImage::from_raw(width as u32, height as u32, rgb.to_vec())?;
    let dynamic = image::DynamicImage::ImageRgb8(image);
    let resized = if dynamic.width() > max_side || dynamic.height() > max_side {
        dynamic.resize(max_side, max_side, image::imageops::FilterType::Triangle)
    } else {
        dynamic
    };
    let mut bytes = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 82);
    encoder.encode_image(&resized).ok()?;
    Some(bytes)
}
