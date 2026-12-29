//! Short stereo test signal through the default WASAPI output device.
//! First 0.85 s: 440 Hz on both channels; then left 660 Hz, right 880 Hz.

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig};

#[derive(Clone, Debug)]
pub struct AudioOutcome {
    pub device: String,
    pub seconds: f32,
}

pub fn play_test() -> Result<AudioOutcome, String> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| "Устройство воспроизведения по умолчанию не найдено (нет динамиков/наушников или отключён аудиослужба).".to_string())?;
    let device_name = device
        .description()
        .map(|description| description.name().to_string())
        .unwrap_or_else(|_| device.to_string());
    let supported = device
        .default_output_config()
        .map_err(|error| format!("Не удалось получить формат вывода по умолчанию: {error}"))?;
    let sample_format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let error_slot = Arc::new(Mutex::new(None::<String>));

    let stream = match sample_format {
        SampleFormat::F32 => build_stream::<f32>(&device, config, error_slot.clone()),
        SampleFormat::F64 => build_stream::<f64>(&device, config, error_slot.clone()),
        SampleFormat::I8 => build_stream::<i8>(&device, config, error_slot.clone()),
        SampleFormat::I16 => build_stream::<i16>(&device, config, error_slot.clone()),
        SampleFormat::I32 => build_stream::<i32>(&device, config, error_slot.clone()),
        SampleFormat::I64 => build_stream::<i64>(&device, config, error_slot.clone()),
        SampleFormat::U8 => build_stream::<u8>(&device, config, error_slot.clone()),
        SampleFormat::U16 => build_stream::<u16>(&device, config, error_slot.clone()),
        SampleFormat::U32 => build_stream::<u32>(&device, config, error_slot.clone()),
        SampleFormat::U64 => build_stream::<u64>(&device, config, error_slot.clone()),
        other => {
            return Err(format!(
                "Аудиоустройство использует формат {other:?}, который этот простой тест не поддерживает. Выберите в Windows формат 16/24/32 бит PCM или обратитесь к системному звуку."
            ));
        }
    };
    let stream = stream.map_err(|error| format!("Не удалось запустить аудиопоток: {error}"))?;

    // Keep the stream alive for the full signal, then let Drop stop it.
    thread::sleep(Duration::from_millis(1900));
    drop(stream);
    if let Some(error) = error_slot.lock().ok().and_then(|slot| slot.clone()) {
        return Err(format!("Ошибка воспроизведения: {error}"));
    }
    Ok(AudioOutcome {
        device: device_name,
        seconds: 1.75,
    })
}

fn build_stream<T>(
    device: &cpal::Device,
    config: StreamConfig,
    error_slot: Arc<Mutex<Option<String>>>,
) -> Result<Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = config.channels as usize;
    let sample_rate = config.sample_rate as f32;
    let mut frame_clock = 0u64;
    let stream_result = device.build_output_stream(
        config,
        move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
            write_tone(data, channels, sample_rate, &mut frame_clock);
        },
        move |error| {
            if let Ok(mut slot) = error_slot.lock() {
                *slot = Some(error.to_string());
            }
        },
        None,
    );
    let stream = stream_result.map_err(|error| error.to_string())?;
    stream.play().map_err(|error| error.to_string())?;
    Ok(stream)
}

fn write_tone<T>(output: &mut [T], channels: usize, sample_rate: f32, frame_clock: &mut u64)
where
    T: Sample + FromSample<f32>,
{
    if channels == 0 || sample_rate <= 0.0 {
        return;
    }
    for frame in output.chunks_mut(channels) {
        let t = *frame_clock as f32 / sample_rate;
        *frame_clock = frame_clock.saturating_add(1);

        // Overall fade and a short zero crossing at the frequency switch.
        let fade_in = (t / 0.025).clamp(0.0, 1.0);
        let fade_out = ((1.75 - t) / 0.05).clamp(0.0, 1.0);
        let switch_fade = ((t - 0.85).abs() / 0.015).clamp(0.0, 1.0);
        let envelope = 0.22 * fade_in * fade_out * switch_fade;
        let (left_hz, right_hz) = if t < 0.85 {
            (440.0, 440.0)
        } else {
            (660.0, 880.0)
        };
        let tau = std::f32::consts::TAU;
        let left = envelope * (tau * left_hz * t).sin();
        let right = envelope * (tau * right_hz * t).sin();
        for (channel, sample) in frame.iter_mut().enumerate() {
            let value = match channel {
                0 => left,
                1 => right,
                _ => left,
            };
            *sample = T::from_sample(value);
        }
    }
}
