# LaptopCheck

[**English**](README.md) | [Русский](README.ru.md)

**Portable diagnostics for Windows laptops and desktop PCs — no installation, no telemetry, fully offline.**

[![Latest release](https://img.shields.io/badge/release-0.6.0-2ea44f?style=flat-square)](https://github.com/spinshiK/LaptopCheck/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue?style=flat-square)](LICENSE)
[![Platform](https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D6?style=flat-square)](#requirements)

![LaptopCheck main window](docs/assets/screenshots/main-summary.png)

## Download

| File | What it is |
|---|---|
| **[LaptopCheck-0.6.0-onefile.exe](https://github.com/spinshiK/LaptopCheck/releases/latest/download/LaptopCheck-0.6.0-onefile.exe)** | One file, ~44.5 MiB. The easiest option: download, double-click, use. On first launch it unpacks the bundled helpers into `%LOCALAPPDATA%\LaptopCheck\bundle`. |
| **[LaptopCheck-0.6.0-portable.zip](https://github.com/spinshiK/LaptopCheck/releases/latest/download/LaptopCheck-0.6.0-portable.zip)** | Full portable bundle, ~70 MiB, made for a USB drive. Extract the whole archive and run `LaptopCheck.exe`. Includes FurMark, LibreHardwareMonitor, `memtest_vulkan`, `smartctl`, licenses, guides and source. |
| [LaptopCheck-0.6.0-source.zip](https://github.com/spinshiK/LaptopCheck/releases/latest/download/LaptopCheck-0.6.0-source.zip) | Source code, `Cargo.toml`, `Cargo.lock`, README, docs and licenses. |
| [SHA256SUMS.txt](https://github.com/spinshiK/LaptopCheck/releases/latest/download/SHA256SUMS.txt) | Checksums for the release files. |

**New here?** Read the **[English quick start](docs/QUICKSTART.en.md)** or the Russian **[quick start](https://github.com/spinshiK/LaptopCheck/blob/main/docs/QUICKSTART.md)**.

> **Windows SmartScreen:** the executable is not code-signed, so Windows may show “Unknown publisher”. Choose **More info → Run anyway**. The app is open source, works offline and does not send data anywhere.

## What it does

LaptopCheck is a single native GUI for checking a used laptop or desktop PC before buying it, or for a quick health check of your own machine. It is built with Rust, `eframe`/`egui` and Windows APIs; there is no browser engine and no network code.

- **Choose Laptop or Desktop.** The profile is auto-detected from the battery on the first scan and can be changed in the sidebar. The profile adapts battery checks, camera guidance, the inspection plan and default test durations.
- **Hardware inventory.** CPU, RAM modules, GPUs, monitors/EDID, motherboard, BIOS, Windows version, batteries.
- **Storage and battery.** S.M.A.R.T. health, temperature, power-on hours, TBW and NVMe wear indicators; battery design/full charge capacity, wear and cycles.
- **Windows event logs and BitLocker.** Kernel-Power 41, WHEA, TDR/4101, BugCheck, disk/NTFS errors and storage resets over 30 days.
- **Interactive tests.** Fullscreen pixel test, keyboard matrix, USB hot-plug monitoring, stereo audio signal and camera preview.
- **Stress test.** FurMark 2 starts automatically and closes by timer; temperatures, clocks, power and throttling are logged to CSV.
- **CPU, RAM and VRAM checks.** Built-in multithreaded CPU arithmetic self-test and a RAM pattern test; VRAM via the free, zlib-licensed `memtest_vulkan`. No EULA, no manual clicks.
- **HTML report.** A self-contained offline report with findings, test results, system details and your manual test notes. CSS and the camera snapshot are embedded; there are no external links in the report.
- **Performance forecast.** Estimated FPS for popular games and a task-suitability summary based on the detected CPU/GPU/RAM (an estimate, not a benchmark).

### Laptop and desktop profiles

- **Laptop:** battery wear and autonomy, camera in the inspection plan; default stress test 3 minutes, CPU/RAM/VRAM 1 minute.
- **Desktop:** battery section hidden, a “Power” tile instead of battery in the summary, camera marked optional; default stress test 5 minutes, CPU/RAM/VRAM 3 minutes.
- The profile is auto-detected from the presence of a battery. If a laptop battery driver is missing, wrong detection is possible — just click the other profile.

## Quick start

1. Download the one-file EXE or the portable ZIP (extract it **completely** first).
2. Run `LaptopCheck.exe`. Click **“Run as administrator”** in the top bar if you want S.M.A.R.T., temperatures and BitLocker to be available.
3. Wait for the automatic scan to finish.
4. Select **Laptop** or **Desktop PC** in the sidebar if the automatic choice is wrong.
5. Follow the tabs: Summary, Performance, Hardware, Storage, Issues, Tests, Stress test, CPU & memory.
6. Click **“Save HTML report”** and keep the standalone report.

The application UI is currently in Russian. The [English quick start](docs/QUICKSTART.en.md) explains every step; the Russian UI labels are shown in parentheses there.

## What is checked

| Area | What you get |
|---|---|
| Summary | Verdict, findings grouped into confirmed / needs attention / not checked, and a step-by-step inspection plan. |
| Performance | Estimated FPS at Full HD / 2K / 4K and a description of suitable workloads. |
| Hardware | WMI, EDID and sysinfo inventory; unavailable fields are marked “not reported”, never treated as zero. |
| Storage | Physical disks, S.M.A.R.T. JSON, NVMe wear/TBW, battery design vs full capacity (laptop profile). |
| Hidden issues | System/Application events for 30 days plus BitLocker status. |
| Tests | Screen colors, every key, USB ports, audio signal, camera. |
| Stress test | FurMark 2 auto-run, CSV telemetry, LHM 0.9.4 WMI sensors, throttling heuristics. |
| CPU & memory | CPU xorshift64/float self-test, RAM patterns, memtest_vulkan VRAM test with clear pass/fail results. |
| Report | Offline HTML with findings, manual test results, system data, telemetry summary and limitations. |

![CPU, RAM and VRAM checks](docs/assets/screenshots/memory-tests.png)

## Requirements

- Windows 10 or 11, **x64**.
- No installation; the one-file build extracts about 70 MiB on first run, the portable ZIP needs about 100 MiB.
- Administrator rights are recommended (not required for CPU/RAM/VRAM checks): S.M.A.R.T. on some disks, temperatures, BitLocker and LibreHardwareMonitor need elevation.
- An internet connection is only needed to download the release. The application itself works offline.
- A Vulkan-capable GPU driver for the `memtest_vulkan` VRAM test.

## Limitations and honest notes

- “No data” means the value could not be read; it is not a clean bill of health.
- The built-in RAM test checks a dedicated block of up to 2 GiB, not all physical RAM. It is a quick screen, not a replacement for a long MemTest86 run.
- The CPU check detects arithmetic errors but is not a certification of stability.
- The VRAM test is more useful at 5–6 minutes; a 1-minute run is a quick check.
- Stress-test throttling detection is a heuristic based on available sensors. LHM 0.9.4 may not expose a CPU temperature on some platforms; it is shown as “n/a” rather than a false low value.
- Auto-detection of the device type relies on battery presence and can be wrong if a battery driver is missing.
- The app is a diagnostic assistant, not a repair estimate or a specialist's conclusion.
- The EXE is unsigned. SmartScreen may warn; some corporate policies may block unsigned binaries.
- The UI is Russian-only at the moment; English documentation covers the same workflow.

## Privacy and security

- No network code, no telemetry, no auto-update, no accounts.
- Reports are created locally and contain device names, serial numbers and configuration details. Share them deliberately.
- Third-party helpers are unmodified official binaries; versions, sources, hashes and license texts are listed in [`third_party/README.md`](third_party/README.md) and included in the portable bundle.

## Build from source

Tested with Rust 1.100.1 on `x86_64-pc-windows-gnu`; `Cargo.toml` declares Rust 1.95+.

```powershell
git clone https://github.com/spinshiK/LaptopCheck.git
cd LaptopCheck
cargo test --locked
cargo build --release --locked
```

The executable is written to `target\release\laptop-check.exe`. For an unattended self-test build:

```powershell
cargo build --release --features selftest
```

The portable helper tools (FurMark, LibreHardwareMonitor, `memtest_vulkan`, `smartctl`) are not stored in the source repository; download the portable ZIP release if you need them next to the executable. The live ignored test expects `memtest_vulkan` at `../.tools/downloads/memtest_vulkan-v0.5.0.exe` relative to the project.

## Repository layout

```text
src/                 Rust source (GUI, collectors, tests, report)
docs/QUICKSTART.en.md  English quick start
docs/QUICKSTART.md     Russian quick start (included in the portable bundle)
docs/FAQ.md            English FAQ
docs/index.html        GitHub Pages landing page
docs/assets/           Screenshots and social preview
third_party/           Third-party notices and full license texts
README.ru.md           Russian README
```

## FAQ

See [docs/FAQ.md](docs/FAQ.md). Short answers:

- **Is it free?** Yes, MIT.
- **Does it send data anywhere?** No network code; reports stay local.
- **Can I put it on a USB drive?** Yes — use the portable ZIP so the helpers stay next to the EXE.
- **Does it require installation?** No. The one-file build extracts helpers to `%LOCALAPPDATA%\LaptopCheck\bundle`.
- **Is it a replacement for MemTest86 / OCCT / a repair shop?** No. It is a fast screening and reporting tool.

## Contributing

Issues and pull requests are welcome. Please keep changes focused, run `cargo test --locked` and `cargo fmt --all -- --check`, and avoid adding telemetry or network dependencies.

## Credits and license

LaptopCheck itself is **MIT licensed** — see [LICENSE](LICENSE).

Third-party components:

- **FurMark 2.11.0.4** — Geeks3D, proprietary EULA (unmodified official binaries).
- **LibreHardwareMonitor 0.9.4** — MPL-2.0 (last version with WMI).
- **smartmontools 7.5** — GPL-2.0.
- **memtest_vulkan 0.5.0** — zlib.

Full notices, source links and binary hashes: [third_party/README.md](third_party/README.md).

If LaptopCheck helps you, a **star** on GitHub helps other people find it. For questions and bug reports, open an [issue](https://github.com/spinshiK/LaptopCheck/issues).
