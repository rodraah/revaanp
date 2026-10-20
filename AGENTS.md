# Revaanp

Guitar amp with an ANN (amX) engine in pure Rust: native DSP, standalone app (eframe/CPAL), and VST3/CLAP plugin (nih-plug). Current focus is Linux; Windows/macOS later. Signal chain: `gate → comp → drive → AMP(amX) → EQ → CAB(IR+cuts+room) → delay → reverb` (mono/stereo core, ambience always stereo). It is a guitar rig, not a plugin suite.

## Start here

1. Read `TODO.md` (the user's work queue) and `SPEC-GERAL.md` (app spec).
2. For UI work, `docs/UI.md` is authoritative: brief (§1–4), phase plan (§5), egui pitfalls (§6), known bugs/decisions (§7).
3. Every crate states its contract in its `//!` header (`crates/plugin`, `crates/dsp/src/chain.rs`, `crates/standalone/src/audio.rs`, `crates/ui`). Read it before changing the crate and update it in the same commit.
4. **Get user approval before any commit.** Do not commit on your own.

## Non-negotiables

1. **Ask before committing.** The user reviews every change before it reaches git.
2. **Never `git add` or delete local assets** (`Matchless.am3`, `Matchless.am3Data`, and future standalone amps/IRs). They only enter the repo when the user asks for the factory-presets task. `docs/img/*.png` are FigCraft exports — regenerate them with the command in `docs/UI.md`; do not hand-edit.
3. **`Cargo.lock` is intentionally tracked** (reproducible app/plugin builds). Do not regenerate it or upgrade dependencies unless that is the goal. `nih_plug` and `nih_plug_egui` are pinned to the **same** Git revision in the workspace manifest.
4. **The DSP engine runs fixed at 44100 Hz** (`revaanp_dsp::ENGINE_SR`). Host/device may run at any rate: callers resample (linear interpolation with per-channel state, in both plugin and standalone). Do not move the rate into the `Chain` or remove the resampler.
5. **Mono core, stereo ambience.** The `stereo` flag only opens two amp/IR lanes; delay/reverb are a single stereo ambience. Keep standalone and plugin aligned through the `ui`/`dsp` crates — divergent behavior between them is a bug.
6. **In the plugin, nih-plug params are the source of truth for knobs** (automation + host save). The UI edits `Rig.current`; the editor syncs `current` ↔ params every frame. Do not push plugin UI state to the DSP via `sync_dsp`.
7. **Nothing blocks the audio thread.** In the plugin use `try_lock` on the `Rig`; in the standalone the UI talks to the engine via `CmdQueue`; `reset()` does not allocate. Do not introduce `Mutex::lock` or allocation on the audio path.
8. **The editor must never overwrite the project's restored state** (regression fixed in `a3dc1e5`). The editor snapshot is exactly what prevents it; do not remove it.

## Run and observe

- Standalone (GUI): `cargo run -p revaanp-standalone` — reconnects the last audio config or opens the setup screen.
- Headless: `cargo run -p revaanp-standalone -- --list-devices` lists hosts/devices/rates; `cargo run -p revaanp-standalone -- --smoke-test 300` connects the default devices, plays the test tone, and prints counters (`in_drop`, `in_hold`, `resync`, `err`). Use these to diagnose audio without opening a window.
- UI only: `cargo run -p revaanp-standalone --example preview_ui` opens the UI directly (skips setup) and closes after 8 s; use it for visual inspection during the redesign.
- VST3 bundle (Linux x86_64): `scripts/bundle-vst3.sh` → `target/release/bundled/revaanp-plugin.vst3`. The script hardcodes this path; it is not a cross-platform packager.
- Plugin smoke test (after building the bundle): `cargo run -p revaanp-plugin --example host_smoke --release -- target/release/bundled/revaanp-plugin.vst3`. It loads the bundle in a real host, validates 44.1–192 kHz, blocks larger than declared, and state save/load; prints `SMOKE OK`.
- Install on Linux: `cp -a target/release/bundled/revaanp-plugin.vst3 ~/.vst3/`. The `.so` also exports CLAP: copy it to `~/.clap/revaanp.clap`.

## Tests and verification

- Green gate: `cargo test --workspace` passes, and `cargo clippy --workspace --all-targets` gains no new warnings. The baseline already has dozens of pre-existing warnings (mostly in `crates/dsp/src/amx.rs`); cleaning them is welcome but not required for unrelated work.
- One crate: `cargo test -p revaanp-dsp`. One test: `cargo test -p revaanp-ui pedais_chegam_no_dsp`.
- **Do not run repo-wide `cargo fmt`** — the code is not rustfmt-clean and you would reformat unrelated files. Format only what you touch, in the local style.
- There is no CI: none of the above is enforced by automation; the user is the review.
- Tests **must never** touch `~/.config/com.revaanp/…`: use `Rig::empty_for_tests()` / `PresetStore::empty()` and temporary directories. `Rig::new()`, `PresetStore::new()`, and `RecentStore::new()` read/write the user's config.
- `rust-version = "1.89"` is the lockfile's real floor (`uuid` via `zbus` → `rfd` requires 1.89; `image` and `time` require 1.88), not a symbolic number. To lower it, test with the older toolchain and adjust the lock; the code itself already uses `f32::from_bits` in `const` (1.83).

## Code map

- `crates/dsp` — amX engine (`amx.rs`, 1:1 port of `anndsp.c`), effects (`fx.rs`), and the chain (`chain.rs`). No dependencies; test here first.
- `crates/preset` — serializable `Preset` + `PresetStore` (factory in memory, user on disk) + `RecentStore` (recent amps/IRs). JSON under `config_dir()/presets`.
- `crates/ui` — `Rig` (state, `sync_dsp`, undo/redo) and `show(ctx, rig)`, shared by the standalone and the plugin editor; `style.rs` (palette/typography) and `icons.rs`.
- `crates/standalone` — eframe/CPAL app: `audio.rs` (streams, SPSC ring, resampling), `config.rs` (`audio.json`), `app.rs`.
- `crates/plugin` — nih-plug params + egui editor; `DawState` persists what the framework does not (amp/IR paths + bytes, preset metadata).
- The legacy C code (AnnLab/anndsp) is **not part of the build**; `amx.rs` is the port.

### When adding a parameter

Mirror it across layers: `Preset` (field + `Default` + `#[serde(default)]` so old presets stay valid), `Rig::sync_dsp` in `crates/ui`, and in the plugin `RevaanpParams` (field + `Default` + `BlockVals`/`apply_params_to_dsp` + `push_to_params`). Factory presets when it makes sense. Only non-parameter state (paths, blobs) goes in `DawState`.

### UI (egui 0.31)

- Use `style::fonte_forte(ctx, ..)`, never the font family directly: fonts only apply on the next pass and epaint panics. `docs/UI.md` §6 lists the other pitfalls.
- When you finish a phase, update the "Estado" column of the table in `docs/UI.md` §5 in the same commit.

## Conventions

- Comments, docs (`//!`), test names, and UI strings are in Portuguese; exception: labels that mirror the control/param (`Low`, `Mid`, `High`, `Flavour`). Do not translate what is already in the file's language.
- Commit messages follow the history: `feat:`, `fix(plugin):`, `docs(ui):`, `feat(dsp):` — scope in parentheses when useful.
- `TODO.md` is written by the user in an informal tone; edit it item by item (remove what is resolved, add the new item), and do not rewrite the document.
- The workspace license is MIT; bundled fonts are OFL (`crates/ui/assets/fonts/OFL.txt`). When adding third-party assets, include the license.

## Updating this file

- Update `TODO.md` in the same commit that resolves or discovers an item (the file's own rule).
- Keep `docs/UI.md` §5 in sync with the code.
- Verifiable facts here (`ENGINE_SR`, parameter list, UI phases) change: if they do, update this file.

Verified against ed2fd5e on 2026-10-19.
