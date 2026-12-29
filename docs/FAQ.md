# Frequently asked questions

## Is LaptopCheck free?

Yes. The source code is MIT licensed; official builds are available on the [Releases page](https://github.com/spinshiK/LaptopCheck/releases/latest).

## Does it send data anywhere?

No. The application has no network code, no telemetry and no auto-update. Reports are saved locally and can include device names and serial numbers — share them deliberately.

## Do I need to install anything?

No. Use `LaptopCheck-0.6.0-onefile.exe`; it unpacks its helpers into `%LOCALAPPDATA%\LaptopCheck\bundle` on first launch. The portable ZIP is already unpacked and better suited to a USB drive.

## Why does Windows show “Unknown publisher”?

The EXE is not signed with a paid code-signing certificate. Click **More info → Run anyway**. Some corporate policies block unsigned binaries regardless of the publisher.

## Is there a virus?

The source code is public, the release includes SHA-256 checksums, and the program works offline. The portable bundle also contains well-known third-party tools (FurMark, LibreHardwareMonitor, memtest_vulkan, smartctl) with their licenses and hashes in [`third_party/README.md`](../third_party/README.md). You can build the main EXE yourself from source.

## Laptop or desktop: which profile should I choose?

Choose the profile that matches the device you are checking. The first scan auto-detects it from the battery; if a laptop battery driver is missing, auto-detection may say “Desktop PC”, so switch it manually in the sidebar. The profile changes battery checks, camera guidance, the inspection plan and default test durations.

## Which tests should I run on a used laptop?

The Summary tab contains a timed inspection plan. A practical minimum: run the screen, keyboard, USB, audio and camera interactive tests; run a 3–5 minute FurMark stress test; run CPU and RAM checks for 1–3 minutes and VRAM for 5–6 minutes. Then save the HTML report.

## Does the built-in RAM test check all of my memory?

No. It checks a dedicated block of up to 2 GiB. It is a quick screen for errors, not a replacement for a long MemTest86 run.

## Can it check the power supply or the battery under load?

It can show battery design/full capacity, wear, charge and AC status, and it can show system stability under a stress test. It cannot load-test a desktop PSU in isolation or certify a battery's runtime. Check connectors, fans, temperatures and any abnormal shutdowns manually.

## Why is CPU temperature shown as “n/a”?

LibreHardwareMonitor 0.9.4 may not expose a CPU temperature sensor on some newer platforms. LaptopCheck rejects implausibly low ACPI readings and shows “n/a” instead of a false low temperature. GPU sensors usually continue to work.

## What should I do if a test reports errors?

Repeat the test and check cooling, power and driver updates. For RAM or VRAM errors, do not ignore them: return the device to stock clocks/voltages, update the BIOS/driver, or use a longer dedicated test. The report is a reason to investigate, not a diagnosis.

## How do I build it myself?

With Rust 1.95 or newer:

```powershell
git clone https://github.com/spinshiK/LaptopCheck.git
cd LaptopCheck
cargo test --locked
cargo build --release --locked
```

The executable will be in `target\release\laptop-check.exe`. See the [README](../README.md#build-from-source) for details.

## Can I add a translation?

Yes. Translation files or UI string tables are a welcome pull request; the current UI is Russian, while the README and quick start have English versions. Please keep the program offline and avoid adding telemetry or network dependencies.

## How do I report a bug?

Open an [issue](https://github.com/spinshiK/LaptopCheck/issues) with Windows version, LaptopCheck version, what you clicked, what you expected and what happened. Attach the saved HTML report only if you are comfortable sharing device names and serial numbers.
