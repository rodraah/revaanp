//! revaanp-dsp: motor amX + IR + efeitos. Puro Rust, sem dependências.
pub mod amx;
pub mod chain;
pub mod fx;

pub use amx::{Gen, LoadError, Model};
pub use chain::{CabParams, Chain, Lane, UtilParams};
pub use fx::{Biquad, Delay, Gate, Ir, Reverb, Room, RoomMode, RoomSize, SemiEq};

/// Taxa nativa do motor amX.
pub const ENGINE_SR: f32 = 44100.0;

#[cfg(test)]
mod tests {
    use super::*;

    fn blob_am2() -> Vec<u8> {
        // .am2Data sintético: mágica AM2 + payload determinístico
        let mut b = vec![0u8; 6204];
        b[0] = 0x41;
        b[1] = 0x4D;
        b[2] = 0x32;
        // payload: rampa senoidal determinística
        for i in 0..1536 {
            let v = ((i as f32) * 0.013).sin() * 0.4;
            b[60 + 4 * i..60 + 4 * i + 4].copy_from_slice(&v.to_le_bytes());
        }
        b
    }

    #[test]
    fn parse_ok() {
        let m = Model::load_amxdata(&blob_am2()).unwrap();
        assert_eq!(m.generation(), Gen::Am2);
    }

    #[test]
    fn bad_magic() {
        let mut b = blob_am2();
        b[0] = 0xFF;
        assert!(matches!(
            Model::load_amxdata(&b),
            Err(LoadError::BadMagic(_))
        ));
    }

    #[test]
    fn process_finite_and_deterministic() {
        let mut a = Model::load_amxdata(&blob_am2()).unwrap();
        let mut b = Model::load_amxdata(&blob_am2()).unwrap();
        for i in 0..5000 {
            let x = (i as f32 * 0.01).sin() * 0.5;
            let ya = a.process(x);
            let yb = b.process(x);
            assert!(ya.is_finite(), "NaN/inf em {}", i);
            assert_eq!(ya, yb, "não-determinístico em {}", i);
        }
    }

    #[test]
    fn silence_settles() {
        let mut m = Model::load_amxdata(&blob_am2()).unwrap();
        for _ in 0..3000 {
            m.process(0.0);
        }
        let mut peak: f32 = 0.0;
        for _ in 0..22050 {
            let y = m.process(0.0);
            peak = peak.max(y.abs());
        }
        assert!(peak < 1e-6, "silêncio não assentou: {}", peak);
    }

    #[test]
    fn chain_smoke() {
        let mut c = Chain::new();
        c.lanes[0].amp = Model::load_amxdata(&blob_am2()).ok();
        for i in 0..2000 {
            let x = (i as f32 * 0.02).sin() * 0.3;
            let (l, r) = c.process(x, 0.0, 44100.0);
            assert!(l.is_finite() && r.is_finite());
        }
    }

    #[test]
    fn amp_gain_and_level_db() {
        // Cab desligado ⇒ sem IR/room; ganho e nível do amp escalam o sinal.
        let mut c = Chain::new();
        c.cab.on = false;
        c.lanes[0].amp_on = false;
        // +6 dB antes, -6 dB depois: ganho líquido unitário.
        c.lanes[0].amp_gain_db = 6.0;
        c.lanes[0].amp_level_db = -6.0;
        let (l, _) = c.process(0.05, 0.05, 44100.0);
        assert!((l - 0.05f32.tanh()).abs() < 1e-4, "l={l}");
        // +20 dB: ~10× na entrada.
        c.lanes[0].amp_gain_db = 20.0;
        c.lanes[0].amp_level_db = 0.0;
        let (l, _) = c.process(0.005, 0.005, 44100.0);
        assert!((l - 0.05f32.tanh()).abs() < 1e-3, "l={l}");
    }

    #[test]
    fn biquad_cortes_com_ganho_unitario() {
        // Low-pass: DC unitário.
        let mut lp = Biquad::default();
        lp.lowpass(1000.0, 44100.0);
        let mut y = 0.0;
        for _ in 0..4000 {
            y = lp.process(1.0);
        }
        assert!((y - 1.0).abs() < 1e-3, "low-pass DC={y}");

        // High-pass: Nyquist (alternância) unitário.
        let mut hp = Biquad::default();
        hp.highpass(1000.0, 44100.0);
        for i in 0..4000 {
            y = hp.process(if i % 2 == 0 { 1.0 } else { -1.0 });
        }
        assert!((y.abs() - 1.0).abs() < 1e-2, "high-pass Nyquist={y}");
    }

    #[test]
    fn cortes_do_cab_nao_aumentam_o_nivel() {
        // Ruído branco pela cadeia (amp desligado): engatar low/high-cut só
        // pode tirar energia — nunca somar (bug de ganho 2x nos biquads).
        fn rms(lo: f32, hi: f32) -> f32 {
            let mut c = Chain::new();
            c.lanes[0].amp_on = false;
            c.lanes[0].delay.on = false;
            c.lanes[0].reverb.on = false;
            c.cab.on = true;
            c.cab.room_send = 0.0;
            c.lanes[0].update_cab_filters(lo, hi, ENGINE_SR);
            let mut rng = 0x2545F4914F6CDD1Du64;
            let (mut acc, mut n) = (0.0f64, 0usize);
            let total = 44100;
            for i in 0..total {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                let x = 0.1 * ((rng >> 40) as f32 / 8388608.0 - 1.0);
                let (y, _) = c.process(x, x, ENGINE_SR);
                if i > total / 2 {
                    acc += (y as f64) * (y as f64);
                    n += 1;
                }
            }
            (acc / n as f64).sqrt() as f32
        }
        let base = rms(0.0, 20000.0);
        for &(lo, hi) in &[
            (0.0, 12000.0),
            (0.0, 8000.0),
            (80.0, 20000.0),
            (300.0, 20000.0),
        ] {
            let db = 20.0 * (rms(lo, hi) / base).log10();
            assert!(db <= 0.2, "low-cut={lo} high-cut={hi}: {db:+.2} dB");
        }
    }

    #[test]
    fn ir_convolution_matches_naive() {
        let taps: Vec<f32> = (0..37).map(|i| ((i as f32) * 0.7).sin() * 0.3).collect();
        let n = taps.len();
        let mut ir = Ir::default();
        ir.set(&taps);
        // Referência: FIR circular ingênuo, ao longo de vários envolvimentos.
        let mut state = vec![0.0f32; n];
        let mut pos = 0;
        for i in 0..500 {
            let x = ((i as f32) * 0.13).sin() * 0.5;
            let y = ir.process(x);
            state[pos] = x;
            let mut expect = 0.0f32;
            let mut p = pos;
            for t in &taps {
                expect += t * state[p];
                p = if p > 0 { p - 1 } else { n - 1 };
            }
            assert!(
                (y - expect).abs() < 1e-4,
                "i={i} y={y} esperado={expect}"
            );
            pos = (pos + 1) % n;
        }
    }

    #[test]
    fn ir_impulse_response() {
        let mut ir = Ir::default();
        ir.set(&[0.5, 0.25, 0.125]);
        assert_eq!(ir.process(1.0), 0.5);
        assert_eq!(ir.process(0.0), 0.25);
        assert_eq!(ir.process(0.0), 0.125);
        assert_eq!(ir.process(0.0), 0.0);
        // Vazio = bypass.
        ir.set(&[]);
        assert_eq!(ir.process(0.3), 0.3);
    }
}
