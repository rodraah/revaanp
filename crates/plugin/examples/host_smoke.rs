//! Smoke test: carrega o bundle VST3 num host real, renderiza offline e valida.
use vst3_host::audio::SignalSource;
use vst3_host::simple;

fn main() {
    let bundle = std::env::args()
        .nth(1)
        .expect("uso: host_smoke <bundle.vst3>");
    let info = simple::get_plugin_info(&bundle).expect("get_plugin_info");
    println!("plugin: {} | vendor: {}", info.name, info.vendor);
    // render offline de 2s com senoide 220 Hz como entrada do efeito.
    let mut plugin = simple::load_plugin_with_settings(&bundle, 44100.0, 512)
        .expect("load_plugin_with_settings");
    let mut source = SignalSource::sine(220.0, 0.5);
    let wav = std::env::temp_dir().join("revaanp-host-smoke.wav");
    simple::render_to_wav_with_input(&mut plugin, 2.0, &[], &mut source, &wav).expect("render");
    let (samples, sr) = vst3_host::read_wav(&wav).expect("read rendered wav");
    let flat: Vec<f32> = samples.iter().flatten().copied().collect();
    let peak = flat.iter().fold(0.0f32, |a, &b| a.max(b.abs()));
    let rms = (flat.iter().map(|x| x * x).sum::<f32>() / flat.len().max(1) as f32).sqrt();
    let finite = flat.iter().all(|x| x.is_finite());
    println!(
        "sr={} amostras={} rms={:.4} pico={:.4} finito={}",
        sr,
        flat.len(),
        rms,
        peak,
        finite
    );
    assert!(finite, "saída com NaN/inf!");
    assert!(rms > 1e-4, "saída silenciosa demais — motor não processou?");
    let _ = std::fs::remove_file(wav);
    println!("SMOKE OK");
}
