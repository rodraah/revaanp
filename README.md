# Revaanp

Revaanp is a guitar rig written in pure Rust: a native amX (ANN) amp engine, a
standalone live app (CPAL + eframe/egui), and a VST3/CLAP plugin (nih-plug). It
is one complete guitar chain, not a suite of separate plugins. Linux is the
current target; Windows and macOS are planned.

Signal flow:

```
gate → comp → drive → AMP (amX) → EQ → CAB (IR + cuts + room) → delay → reverb
```

The amp/IR core is mono by default; stereo mode opens two independent lanes.
The ambience stage (delay and reverb) is always stereo.

## Features

- **Amp engine:** amX models AM2–AM5 ported to Rust in `crates/dsp`. The legacy
  C code is not part of the build.
- **Gate and pre-amp pedals:** noise gate, compressor (amount and level, with
  fixed attack/release tuned for guitar), and drive with Transparent and
  Screamer flavours.
- **Amp:** gain, 3-band semi-parametric EQ, and output level.
- **Cab:** IR loader, low-cut/high-cut, and a post-cab room ambience send with
  Small, Medium, and Large room sizes.
- **Delay:** free or tempo-synced time (the plugin follows the host BPM; the
  standalone keeps its own tempo), ping-pong, feedback, mix, tone, and tap
  tempo (150–3000 ms).
- **Reverb:** Hall and Plate modes with mix, predelay, decay, and low/high cuts.
- **Utility bar:** input and output levels, gate threshold, mono/stereo, a
  tuner (note and cents, pre-FX), undo/redo, and Lock amp/IR (keeps the current
  amp and IR when changing presets).
- **Presets:** three built-in factory presets plus user presets stored as JSON
  on disk, with save, save as, delete, favorite, and previous/next. Factory
  presets are protected and ship without amp or IR files.
- **Recent files:** the last five amps and the last five IRs are remembered
  across sessions and can be recalled from the Amp and Cab screens.
- **Shared UI:** the standalone app and the plugin editor use the same egui 0.31
  interface (`crates/ui`).
- **Standalone:** remembers the audio setup (devices, rate, buffer) and
  reconnects on startup. Input and output may use different devices.
- **Plugin:** knob and switch parameters are exposed to the host for automation
  and project recall; amp/IR paths and file data live in the plugin's extra
  state.

## Repository layout

| Crate | Responsibility |
|---|---|
| `crates/dsp` | amX engine, effects, and the full chain. No external dependencies. |
| `crates/preset` | `Preset`, factory/user `PresetStore`, and `RecentStore`. |
| `crates/ui` | `Rig` state and the shared `show(ctx, rig)` egui UI. |
| `crates/standalone` | eframe/CPAL app: device setup, streams, lock-free ring, resampling. |
| `crates/plugin` | nih-plug VST3/CLAP parameters and egui editor. |

## Build and test

Requires Rust 1.89 or newer (the workspace `rust-version`). `Cargo.lock` is
tracked for reproducible builds.

```sh
cargo test --workspace
cargo build --workspace
cargo run -p revaanp-standalone
```

On first launch the standalone opens the audio setup screen: choose input,
output, sample rate, and buffer size, then connect. Later launches reuse the
saved configuration. CPAL uses the ALSA, PulseAudio, or PipeWire devices
available on the system.

Headless diagnostics:

```sh
cargo run -p revaanp-standalone -- --list-devices
cargo run -p revaanp-standalone -- --smoke-test 300
```

`--list-devices` prints hosts, devices, and supported rates. `--smoke-test
[ms]` connects the default devices, plays the test tone, and reports
`in_drop`, `in_hold`, `resync`, and `err` — useful for audio troubleshooting
without opening a window.

To inspect the shared UI without touching the audio setup or your
configuration:

```sh
cargo run -p revaanp-standalone --example preview_ui
```

It opens an empty test rig and closes after 8 seconds.

## VST3 / CLAP on Linux

```sh
scripts/bundle-vst3.sh
mkdir -p ~/.vst3
cp -a target/release/bundled/revaanp-plugin.vst3 ~/.vst3/
```

The generated `.so` also exports CLAP. To install that format, copy it to
`~/.clap/revaanp.clap` (on Linux the CLAP bundle is the file itself).

The plugin and standalone share the same egui 0.31 UI. The DSP engine always
runs at 44.1 kHz (`ENGINE_SR`); the plugin and standalone resample to and from
the host/device rate with linear interpolation and per-channel state.

On Linux, user presets, the audio setup, and the recent-files list live under
`~/.config/revaanp/` (`presets/*.json`, `audio.json`, `recent.json`).

## Plugin smoke test

With the VST3 bundle built, the `host_smoke` example loads it in a real host
and validates rendering at 44.1, 48, 88.2, 96, and 192 kHz, blocks larger than
the declared buffer size, and state save/load:

```sh
cargo run -p revaanp-plugin --example host_smoke --release -- \
  target/release/bundled/revaanp-plugin.vst3
```

It prints `SMOKE OK` on success.

## Roadmap

- Remember the current rig (amp, IR, and preset) between standalone sessions;
  the audio setup already persists.
- Transpose (−12 to +12 semitones).
- Factory preset content and a fuller preset browser (tags and search).
- UI revamp; the phase plan and design notes are in `docs/UI.md`. The current
  UI is tab-based.
- Effect quality pass on delay, reverb, and drive.
- Visual and audio confirmation in Linux DAWs; the plugin is currently
  validated by the host smoke test.

## License

MIT. Bundled fonts are licensed under the SIL Open Font License; see
`crates/ui/assets/fonts/OFL.txt`.
