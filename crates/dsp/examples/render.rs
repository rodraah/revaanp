//! Renderiza sweep senoidal p/ comparar com o anncli (C).
use revaanp_dsp::Model;
use std::io::Write;

fn load_any(p: &str) -> Model {
    let b = std::fs::read(p).expect("ler arquivo");
    match Model::load_amxdata(&b) {
        Ok(m) => m,
        Err(_) => Model::load_raw(&b, guess(p)).expect("raw"),
    }
}

fn guess(p: &str) -> revaanp_dsp::Gen {
    use revaanp_dsp::Gen;
    if p.ends_with(".am3") {
        Gen::Am3
    } else if p.ends_with(".am4") {
        Gen::Am4
    } else {
        Gen::Am2
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let secs: f32 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(2.0);
    let mut m = load_any(&args[1]);
    let n = (44100.0 * secs) as usize;
    let mut out = String::new();
    for i in 0..n {
        let f = 20.0 + (20000.0 - 20.0) * i as f32 / n as f32;
        let x = 0.5 * (2.0 * std::f32::consts::PI * f * i as f32 / 44100.0).sin();
        let y = m.process(x);
        out.push_str(&format!("{:.9e}\n", y));
    }
    let mut f = std::fs::File::create(&args[2]).unwrap();
    f.write_all(out.as_bytes()).unwrap();
}
