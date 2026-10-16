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
}
