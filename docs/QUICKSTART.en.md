# LaptopCheck: quick start

A short guide for checking a Windows laptop or desktop PC without installing anything.

## Requirements

- Windows 10 or 11, 64-bit (`x64`).
- About 100 MiB of free space; the one-file build also needs about 70 MiB for unpacked helpers on first launch.
- Internet is only needed to download the release. The program works offline and sends no data.
- Administrator rights are recommended for S.M.A.R.T., temperature sensors and BitLocker.
- A Vulkan-capable graphics driver for the VRAM test.

The application UI is currently in Russian. The English labels below are followed by the Russian text you will see on screen.

## Option 1: one file (easiest)

1. Download [`LaptopCheck-0.6.0-onefile.exe`](https://github.com/spinshiK/LaptopCheck/releases/latest/download/LaptopCheck-0.6.0-onefile.exe).
2. Double-click it. On first launch it unpacks the bundled helpers into `%LOCALAPPDATA%\LaptopCheck\bundle`; this takes a few seconds.
3. If Windows SmartScreen says “Unknown publisher”, click **More info** → **Run anyway**. The EXE is not code-signed.
4. Wait for the automatic scan, then start checking.

You can keep this single file on a USB drive or on the desktop. Later launches use the already unpacked copy.

## Option 2: portable bundle for a USB drive

1. Download [`LaptopCheck-0.6.0-portable.zip`](https://github.com/spinshiK/LaptopCheck/releases/latest/download/LaptopCheck-0.6.0-portable.zip).
2. Extract the **entire** archive into its own folder, for example `E:\LaptopCheck\`. Do not run the EXE from inside the ZIP viewer.
3. Run `LaptopCheck.exe` from that folder. Do not move the EXE away from `FurMark`, `LibreHardwareMonitor` and `MemoryTests`.

This version includes all helper tools, licenses, `ПРОЧТИ_МЕНЯ.txt` and the source archive.

## First launch

1. Click **«Запустить от администратора»** (Run as administrator) in the top bar and confirm the Windows prompt. LaptopCheck restarts elevated.
2. Wait for **«Диагностика обновлена»** (Diagnostics updated).
3. In the left sidebar under **«ТИП УСТРОЙСТВА»** (Device type), choose **«Ноутбук»** (Laptop) or **«Стационарный ПК»** (Desktop PC). On the first scan, the type is auto-detected from the battery; the caption under the buttons says whether it was detected automatically or selected manually.
4. If auto-detection is wrong (for example, a laptop with no battery driver), click the correct type. Battery checks, camera guidance, the inspection plan and default test durations adapt.

## What to check

- **«Сводка»** (Summary) — verdict, findings and the step-by-step inspection plan.
- **«Производительность»** (Performance) — estimated FPS in popular games and suitable workloads. This is a hardware-model estimate, not a measured benchmark.
- **«Железо»** (Hardware) — model, serial numbers, CPU, RAM, GPU, monitor.
- **«Диски и батарея»** (Storage and battery; **«Диски и питание»** on desktop) — S.M.A.R.T. health, NVMe wear, and battery health for laptops.
- **«Скрытые ошибки»** (Hidden issues) — 30 days of Windows events and BitLocker status.
- **«Тесты»** (Tests) — screen colors, every key, USB ports, audio and camera. The camera is optional on desktop PCs.
- **«Стресс-тест»** (Stress test) — FurMark 2 starts automatically and closes by timer. Watch temperatures and make sure there are no reboots. Defaults: 3 minutes for a laptop, 5 minutes for a desktop.
- **«CPU и память»** (CPU and memory) — automatic CPU, RAM and VRAM checks. Defaults: 1 minute for a laptop, 3 minutes for a desktop. For VRAM, 5 minutes is recommended.

## Save the report

Click **«Сохранить HTML-отчёт»** (Save HTML report). The report is self-contained: CSS and the camera snapshot are embedded, it opens without internet, and it can be kept on a USB drive or sent to a seller.

## Important limitations

- “No data” means the value could not be read; it does not mean the device is healthy.
- The built-in RAM test checks a dedicated block of up to 2 GiB, not all physical memory. For suspected faulty RAM modules, use a long MemTest86 run.
- The CPU check detects arithmetic errors but is not a long stability certification.
- For VRAM, 5–6 minutes and an up-to-date Vulkan driver are recommended.
- LaptopCheck is a diagnostic assistant, not a guarantee against hidden defects or a specialist's conclusion.
- The EXE is unsigned. If an organization blocks unsigned programs, launching it may be blocked by policy.

More details and limitations: [English README](../README.md) · [Russian README](../README.ru.md).
