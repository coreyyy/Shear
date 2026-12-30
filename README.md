<p align="center">
  <img src="docs/assets/shear-logo.webp" alt="Shear" width="112" height="112">
</p>

<h1 align="center">Shear</h1>

<p align="center">
  Fast, native video and audio cutter for Windows 11.<br>
  <a href="https://github.com/coreyyy/Shear/releases">Download</a> ·
  <a href="#performance">Performance</a> ·
  <a href="#build-from-source">Build</a>
</p>

<p align="center">
  <img src="docs/screenshots/shear-demo-preview.webp" alt="Shear trims a cable-car video to eight seconds and exports it without re-encoding." width="860">
</p>

Shear is a native Rust and [GPUI](https://www.gpui.rs/) app for cutting and merging video and audio without re-encoding, inspired by [LosslessCut](https://github.com/mifi/lossless-cut).

## What it does

- Cut and trim video and audio losslessly, without re-encoding
- Switch to GPU re-encode when you need frame-exact cuts or a target file size cap
- Crop the video while re-encoding by dragging a box, picking a shape like 16:9, or typing a ratio or size
- Split clips, merge multiple files, and import chapters
- Open audio files directly in a waveform view (MP3, FLAC, WAV, M4A, Opus)
- Change speed, rotate 90 degrees, toggle individual tracks, strip metadata, and grab frame PNGs

Supports `.mp4`, `.mkv`, `.mov`, `.ts`, `.m2ts`, `.webm`, `.avi`, `.m4v`, `.mp3`, `.flac`, `.wav`, `.m4a`, and `.opus`.

## Install

Grab the latest build from [Releases](https://github.com/coreyyy/Shear/releases):

- **Installer.** Run `Shear-Setup-x64.exe` (per-user install, no admin required).
- **Portable.** Extract `Shear-windows-x64-portable.zip` and run `shear.exe`.

Requires Windows 11 x64 with a Direct3D 11 GPU. Everything else is bundled—no separate FFmpeg or VC++ Redistributable install needed.

Shear works offline and collects no data. It contacts GitHub only to look for a newer version, when you click **Check for updates** in Settings or turn on the automatic check there. It never downloads or installs updates by itself. See the [privacy policy](CODE_SIGNING_POLICY.md#privacy-policy).

## Performance

Measured against LosslessCut 3.70.2 on a 60 s 1080p60 clip (5-run medians):

| Metric | Shear vs LosslessCut |
| :--- | :--- |
| Install footprint | **90% smaller** |
| RAM with a clip open | **75% less** |
| Startup CPU (first 6 s) | **62% less** |
| Launch to visible window | **36% faster** |

Lossless exports also run **97% faster** than Windows' built-in re-encoding trimmer (`MediaComposition`) with bit-exact output.

## Build from source

**Prerequisites:**

- **Windows 11 x64** with **Visual Studio C++ Build Tools** (Desktop development with C++, including the **Windows 10/11 SDK**)
- **Rust** via `rustup` (pins `1.100.1` from `rust-toolchain.toml`) and **PowerShell 7** (`pwsh`)
- **WSL 2** (or Linux) to cross-compile the LGPL media DLLs
- *Optional:* **Inno Setup 6** (for `-BuildSetup`) and `ffmpeg` on `PATH` (for golden fixture tests)

Build the media DLLs from Linux or WSL 2:

<details>
<summary>Ubuntu / Debian build packages</summary>

```bash
sudo apt-get update && sudo apt-get install -y \
  cmake nasm pkg-config python3-venv python3-pip g++ make \
  autoconf automake libtool m4 patch unzip bison flex gperf \
  ca-certificates curl git xz-utils
```

</details>

```bash
./scripts/build-media-lgpl.sh .local-media
```

From an **x64 Native Tools Command Prompt** (or a shell with `cl.exe` on `PATH`), run tests and stage a local release bundle into `dist\Shear-x64`:

```powershell
cargo test --workspace
pwsh -NoProfile -File installer\stage-release.ps1
```

Pass `-BuildSetup` to `installer\stage-release.ps1` if Inno Setup 6 is installed and you want `Shear-Setup-x64.exe`.

## License

[MIT License](LICENSE). Do whatever you want with it.
