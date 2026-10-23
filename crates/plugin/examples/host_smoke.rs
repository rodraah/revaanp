//! Smoke test: carrega o bundle VST3 num host real, renderiza offline e valida.
//!
//! Além do render a 44100 Hz, varre outras taxas (o motor é fixo em 44100 e o
//! plugin reamostra) e um bloco **maior** que o declarado pelo host — regressão
//! do ruído fora de 44.1 kHz.
use vst3_host::audio::SignalSource;
use vst3_host::{simple, AudioBuffers, InputSource, Plugin};

const FREQ: f64 = 220.0;
const AMP: f32 = 0.5;

/// Renderiza `secs` segundos alimentando um seno (bloco de `block` amostras)
/// e devolve o canal 0.
fn render(plugin: &mut Plugin, secs: f64, block: usize, source: &mut SignalSource) -> Vec<f32> {
    plugin.start_processing().expect("start_processing");
    let sr = plugin.sample_rate();
    let in_ch = plugin.info().audio_inputs.max(1) as usize;
    let out_ch = plugin.output_channel_count().max(1);
    let total = (secs * sr) as usize;
    let mut out = Vec::with_capacity(total);
    while out.len() < total {
        let frames = block.min(total - out.len());
        let mut buf = AudioBuffers::new(in_ch, out_ch, frames, sr);
        source.fill(&mut buf.inputs, frames, sr);
        plugin.process_audio(&mut buf).expect("process_audio");
        out.extend_from_slice(&buf.outputs[0][..frames]);
    }
    plugin.stop_processing().expect("stop_processing");
    out
}

/// (rms_total, rms_sinal_220Hz, thd+n) ignorando o primeiro décimo de segundo.
/// O ajuste seno/cosseno separa o tom de qualquer ruído/distorção adicionada.
fn analyze(out: &[f32], sr: f64) -> (f32, f32, f32) {
    let skip = ((0.1 * sr) as usize).min(out.len());
    let y = &out[skip..];
    let n = y.len() as f64;
    let w = std::f64::consts::TAU * FREQ / sr;
    let (mut sa, mut sb, mut s2) = (0.0f64, 0.0f64, 0.0f64);
    for (i, &v) in y.iter().enumerate() {
        let t = i as f64 * w;
        sa += v as f64 * t.sin();
        sb += v as f64 * t.cos();
        s2 += (v as f64) * (v as f64);
    }
    let a = 2.0 * sa / n;
    let b = 2.0 * sb / n;
    let sig = 0.5 * (a * a + b * b);
    let tot = s2 / n;
    let noise = (tot - sig).max(0.0);
    (
        tot.sqrt() as f32,
        sig.sqrt() as f32,
        (noise / sig.max(1e-20)).sqrt() as f32,
    )
}

fn probe(label: &str, bundle: &str, sr: f64, declared: usize, block: usize, secs: f64) -> f32 {
    let mut plugin = simple::load_plugin_with_settings(bundle, sr, declared)
        .unwrap_or_else(|e| panic!("{label}: load_plugin_with_settings: {e}"));
    let mut source = SignalSource::sine(FREQ as f32, AMP);
    let out = render(&mut plugin, secs, block, &mut source);
    let finite = out.iter().all(|x| x.is_finite());
    let (rms, sig, thdn) = analyze(&out, sr);
    println!(
        "{label:<34} sr={sr:>7.0} declarado={declared:>5} bloco={block:>5} rms={rms:.4} sinal={sig:.4} thd+n={:.1}% finito={finite}",
        thdn * 100.0
    );
    assert!(finite, "{label}: saída com NaN/inf");
    assert!(sig > 1e-3, "{label}: tom ausente (motor não processou?)");
    thdn
}

/// Estado do projeto: o que o DAW salva ao fechar (`save_state`) tem que voltar
/// (`load_state`) — os params nih e o campo `#[persist]` com amp/IR/preset.
fn check_state(bundle: &str) {
    let mut a = simple::load_plugin_with_settings(bundle, 44100.0, 512).expect("load A");
    let params = a.get_parameters().expect("get_parameters");
    let alvos: Vec<(u32, String, f64)> = params
        .iter()
        .filter(|p| {
            p.name == "Input"
                || p.name == "Output"
                || p.name == "Amp"
                || p.name == "Amp gain"
                || p.name == "Stereo"
        })
        .map(|p| {
            (
                p.id,
                p.name.clone(),
                if p.name == "Stereo" || p.name == "Amp" {
                    0.0
                } else {
                    0.85
                },
            )
        })
        .collect();
    assert!(alvos.len() >= 4, "params do smoke test não encontrados");
    for (id, _, v) in &alvos {
        a.set_parameter(*id, *v).expect("set_parameter");
    }

    let state = a.save_state().expect("save_state");
    assert!(
        state
            .windows(b"reva_state".len())
            .any(|w| w == b"reva_state"),
        "estado salvo sem o campo persistido (amp/IR/preset)"
    );

    let mut b = simple::load_plugin_with_settings(bundle, 44100.0, 512).expect("load B");
    b.load_state(&state).expect("load_state");
    for (id, name, want) in &alvos {
        let got = b.get_parameter(*id).expect("get_parameter");
        assert!(
            (got - want).abs() < 1e-6,
            "{name}: salvo {want:.4}, reaberto {got:.4}"
        );
    }
    println!(
        "estado                             {} params salvos/restaurados ({} bytes)",
        alvos.len(),
        state.len()
    );
}

fn main() {
    let bundle = std::env::args()
        .nth(1)
        .expect("uso: host_smoke <bundle.vst3>");
    let info = simple::get_plugin_info(&bundle).expect("get_plugin_info");
    println!("plugin: {} | vendor: {}", info.name, info.vendor);

    check_state(&bundle);

    // 1) Taxas variadas com o bloco declarado = usado (caso normal do host).
    let mut pior = 0.0f32;
    for &sr in &[44100.0, 48000.0, 88200.0, 96000.0, 192000.0] {
        pior = pior.max(probe("taxa", &bundle, sr, 512, 512, 1.0));
    }

    // 2) Bloco maior que o declarado (o host pode exceder o anunciado): com o
    //    motor reamostrado o scratch precisa acompanhar.
    let mut pior_grande = 0.0f32;
    for &(declared, block) in &[(64usize, 1024usize), (1, 512), (512, 2048)] {
        pior_grande = pior_grande.max(probe(
            "bloco grande",
            &bundle,
            48000.0,
            declared,
            block,
            1.0,
        ));
    }

    println!(
        "pior thd+n: taxa={:.1}% bloco-grande={:.1}%",
        pior * 100.0,
        pior_grande * 100.0
    );
    assert!(
        pior < 0.05,
        "ruído em alguma taxa: thd+n={:.1}%",
        pior * 100.0
    );
    assert!(
        pior_grande < 0.05,
        "ruído com bloco maior que o declarado: thd+n={:.1}%",
        pior_grande * 100.0
    );
    println!("SMOKE OK");
}
