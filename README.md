# Revaanp

Amp de guitarra ANN em Rust: DSP amX nativo, app standalone e plugin VST3/CLAP.
O MVP foca Linux e na cadeia `AMP → IR/EQ → Delay → Reverb`.

## Estado

- DSP AM2/AM3/AM4/AM5 portado para Rust em `crates/dsp`.
- Presets JSON de usuário/fábrica em `crates/preset`.
- UI egui compartilhada em `crates/ui`.
- Standalone CPAL/eframe em `crates/standalone`.
- Plugin VST3/CLAP nih-plug em `crates/plugin`.
- O C legado não faz parte do build; a dependência nih-plug é fixada por revisão Git.

## Build e testes

```sh
cargo test --workspace
cargo build --workspace
cargo run -p revaanp-standalone
```

O standalone abre primeiro a tela de configuração de áudio. Escolha entrada,
saída, taxa e buffer antes de conectar. CPAL usa os dispositivos ALSA/Pulse/
PipeWire disponíveis no sistema.

## VST3 / CLAP no Linux

```sh
scripts/bundle-vst3.sh
mkdir -p ~/.vst3
cp -a target/release/bundled/revaanp-plugin.vst3 ~/.vst3/
```

O `.so` também exporta CLAP; para instalar esse formato, copie-o para
`~/.clap/revaanp.clap` (bundle CLAP no Linux é o próprio arquivo).

O build plugin/standalone mantém a UI egui 0.31 compartilhada. O DSP amX roda
internamente a 44.1 kHz; o plugin e o standalone convertem para a taxa do host.

## Smoke test VST3

O exemplo usa `vst3-host` como dependência de desenvolvimento, carrega o bundle,
renderiza 2 s de senoide e valida saída finita/não-silenciosa:

```sh
cargo run -p revaanp-plugin --example host_smoke --release -- \
  target/release/bundled/revaanp-plugin.vst3
```

## Próximas etapas

O Tap Tempo define o tempo manual do Delay com dois toques (150–3000 ms).
O MVP não inclui transpose, tags, busca avançada de presets nem edição/automação
de todos os parâmetros na interface do host. O plugin foi validado pelo smoke
test e requer confirmação visual/sonora em DAWs Linux e depois macOS/Windows.
