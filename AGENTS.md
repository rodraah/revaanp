# Revaanp

## General

Amp de guitarra ANN em Rust: DSP amX nativo, app standalone e plugin VST3/CLAP (Linux, Windows e macOS).

Cadeia de processamento: `AMP → IR/EQ → Delay → Reverb`.

- Workspace Rust (MSRV 1.80): `crates/dsp` = amX/DSP, `crates/preset` = JSON presets, `crates/ui` = shared egui UI, `crates/standalone` = eframe/CPAL app, `crates/plugin` = nih-plug VST3/CLAP plugin.
- DSP runs internally at 44.1 kHz; callers handle conversion to/from host or device sample rates. Keep standalone and plugin behavior aligned through the shared `ui` and `dsp` crates.
- `Cargo.lock` is intentionally tracked; `nih-plug` and `nih_plug_egui` are pinned to the same Git revision in the workspace manifest. Preserve both choices unless dependency updates are intended.

## Important files

`TODO.md` - Things yet-to-do. **KEEP UPDATED**.
`SPEC-GERAL.md` - Spec for the APP (mostly done).

## Commands

- Test all crates: `cargo test --workspace` (or focus with `cargo test -p <crate>`).
- Build all crates: `cargo build --workspace`.
- Run standalone: `cargo run -p revaanp-standalone`; select audio input/output, sample rate, and buffer in its initial setup screen.
- Build Linux x86_64 VST3 bundle: `scripts/bundle-vst3.sh`; it writes `target/release/bundled/revaanp-plugin.vst3`. This script hardcodes the Linux x86_64 bundle path; do not treat it as a cross-platform packager.
- VST3 host smoke test (after building the bundle): `cargo run -p revaanp-plugin --example host_smoke --release -- target/release/bundled/revaanp-plugin.vst3`.
