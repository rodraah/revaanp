<div align="center">

# Revaanp

### A guitar rig, built in Rust.

Native amX neural amp engine · Standalone app · VST3 / CLAP

![Rust 1.89+](https://img.shields.io/badge/Rust-1.89%2B-orange?logo=rust&logoColor=white)
![Linux](https://img.shields.io/badge/target-Linux-informational?logo=linux&logoColor=white)
![VST3](https://img.shields.io/badge/plugin-VST3-blue)
![CLAP](https://img.shields.io/badge/plugin-CLAP-blueviolet)
![Work in progress](https://img.shields.io/badge/status-work%20in%20progress-yellow)

</div>

Revaanp is a complete guitar signal chain, not a collection of separate effect
plugins. It combines an amX amp engine ported to native Rust with a standalone
application and a shared plugin interface.

> **Work in progress:** Linux is the current development target. Windows and
> macOS are not supported yet; the interface and effect processing are still
> evolving.

## At a glance

```text
GATE → COMP → DRIVE → AMP (amX) → EQ → CAB (IR) → DELAY → REVERB
```

The amp and cabinet core runs in mono by default, with an optional pair of
stereo lanes. Delay and reverb form a shared stereo ambience stage.

| Section | What’s inside |
|---|---|
| **Preamp** | Noise gate, compressor, Transparent and Screamer drive |
| **Amp** | Native AM2–AM5 amX engine, gain, semi-parametric three-band EQ |
| **Cabinet** | WAV impulse responses, low/high cuts, room ambience |
| **Effects** | Tempo-synced or free delay, ping-pong, Hall and Plate reverb |
| **Utility** | Tuner, input/output levels, mono/stereo, undo/redo, amp/IR lock |
| **Presets** | Three built-in starting points and user presets stored as JSON |

Built-in presets don’t include amp models or cabinet IRs. Load compatible files
from your system to complete the rig.

## Get started

### Requirements

- Rust 1.89 or newer
- Linux: ALSA development files (for example, `libasound2-dev` on Debian or
  Ubuntu)
- An audio device supported by CPAL

From the repository root, build and test the workspace:

```sh
cargo test --workspace
cargo build --workspace
```

Run the standalone app:

```sh
cargo run -p revaanp-standalone
```

On first launch, select an input, output, sample rate, and buffer size. The app
saves this audio setup and attempts to reuse it next time.

### Audio diagnostics

List available devices and rates:

```sh
cargo run -p revaanp-standalone -- --list-devices
```

Run a headless audio smoke test (duration in milliseconds):

```sh
cargo run -p revaanp-standalone -- --smoke-test 300
```

Preview the shared UI without connecting to audio devices:

```sh
cargo run -p revaanp-standalone --example preview_ui
```

The preview uses an empty test rig and closes after eight seconds.

## VST3 and CLAP on Linux

The bundling script targets Linux x86_64. Build and install the VST3 bundle:

```sh
scripts/bundle-vst3.sh
mkdir -p ~/.vst3
cp -a target/release/bundled/revaanp-plugin.vst3 ~/.vst3/
```

The plugin library also exports CLAP:

```sh
mkdir -p ~/.clap
cp target/release/librevaanp_plugin.so ~/.clap/revaanp.clap
```

The DSP engine always runs at 44.1 kHz. The standalone and plugin resample
between that rate and the audio device or host rate.

To run the host-based plugin smoke test after building the VST3 bundle:

```sh
cargo run -p revaanp-plugin --example host_smoke --release -- \
  target/release/bundled/revaanp-plugin.vst3
```

It checks rendering at 44.1, 48, 88.2, 96, and 192 kHz, oversized audio blocks,
and project state save/load. Success is reported as `SMOKE OK`.

## Under the hood

| Crate | Role |
|---|---|
| `crates/dsp` | amX engine, effects, tuner, and signal chain |
| `crates/preset` | Preset model and storage |
| `crates/ui` | Shared interface and rig state |
| `crates/standalone` | Desktop app and audio I/O |
| `crates/plugin` | VST3/CLAP plugin and host integration |

More on the interface direction and implementation plan: [`docs/UI.md`](docs/UI.md).

## Data and current limitations

On Linux, audio setup, recent files, and user presets are stored under
`~/.config/revaanp/`. Amp models and IRs are loaded from files on your system.
The standalone currently remembers its audio setup, but not the full rig
between sessions.

The project is licensed under MIT. Bundled IBM Plex fonts are separately
licensed under the SIL Open Font License; see
[`crates/ui/assets/fonts/OFL.txt`](crates/ui/assets/fonts/OFL.txt).
