//! revaanp-dsp: motor amX + IR + efeitos. Puro Rust, sem dependências.
//! `Model` carrega `.amXData` (header de 60 B validado) e payloads crus.
pub mod amx;
pub mod chain;
pub mod fx;
pub mod tuner;

pub use amx::{Gen, Header, HeaderWarning, LoadError, Model};
pub use chain::{Ambience, CabParams, Chain, Lane, UtilParams};
pub use fx::{
    Biquad, Comp, Delay, Drive, Flavour, Gate, Ir, Reverb, Room, RoomMode, RoomSize, SemiEq,
};

/// Taxa nativa do motor amX.
pub const ENGINE_SR: f32 = 44100.0;

/// Teto de taps de uma IR no motor: 4096 @ 44,1 kHz ≈ 92,9 ms.
///
/// O convolver é FIR direto (custo linear em taps × amostra × via), então o
/// teto é o que limita a CPU. IRs de gabinete decaem bem antes disso — o que
/// fica acima é cauda abaixo de ~-90 dB. `Ir::set` aplica o limite; os
/// chamadores também truncam para guardar só o que o motor usa.
pub const MAX_IR_TAPS: usize = 4096;

/// Nível (relativo ao pico) abaixo do qual a cauda final da IR é silêncio.
///
/// -90 dB é conservador de propósito: IRs reais trazem ruído de sala até
/// -72…-80 dB, que **não** é silêncio e não pode sumir. O corte só age em
/// arquivos com cauda realmente silenciosa (zero-padding, exportações longas).
pub const IR_TAIL_DB: f32 = -90.0;

/// Comprimento útil de uma IR: descarta a cauda final abaixo de [`IR_TAIL_DB`]
/// relativo ao pico, mantendo o começo intacto (o alinhamento não muda).
///
/// IR toda zerada devolve o tamanho original: virar fatia vazia seria bypass,
/// ou seja, trocar silêncio por passagem direta.
pub fn trim_ir_tail(taps: &[f32]) -> usize {
    let peak = taps.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    if peak == 0.0 {
        return taps.len();
    }
    let thr = peak * 10f32.powf(IR_TAIL_DB / 20.0);
    let mut n = taps.len();
    while n > 0 && taps[n - 1].abs() <= thr {
        n -= 1;
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put_f32(b: &mut [u8], off: usize, value: f32) {
        b[off..off + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn blob_am2() -> Vec<u8> {
        // .am2Data sintético: header válido + payload determinístico
        let mut b = vec![0u8; 6204];
        b[0..4].copy_from_slice(b"AM2\0");
        b[18] = 100; // mix
        b[19] = 100; // level
        b[20] = 60; // gain_max
        b[21] = 30; // gain_min
        for (i, v) in [100.0f32, -6.0, 6.0, 2000.0, -6.0, 6.0, 4000.0, -6.0, 6.0]
            .iter()
            .enumerate()
        {
            put_f32(&mut b, 24 + 4 * i, *v);
        }
        // payload: rampa senoidal determinística
        for i in 0..1536 {
            let v = ((i as f32) * 0.013).sin() * 0.4;
            put_f32(&mut b, 60 + 4 * i, v);
        }
        b
    }

    fn blob_am4() -> Vec<u8> {
        let mut b = vec![0u8; 7868];
        b[0..4].copy_from_slice(b"AM4\0");
        b[18] = 100;
        b[19] = 100;
        b[20] = 60;
        b[21] = 30;
        for (i, v) in [100.0f32, -6.0, 6.0, 2000.0, -6.0, 6.0, 4000.0, -6.0, 6.0]
            .iter()
            .enumerate()
        {
            put_f32(&mut b, 24 + 4 * i, *v);
        }
        b
    }

    #[test]
    fn parse_ok() {
        let m = Model::load_amxdata(&blob_am2()).unwrap();
        assert_eq!(m.generation(), Gen::Am2);
        assert_eq!(m.mix(), 100);
        assert_eq!(m.level(), 100);
        assert_eq!(m.gain_min(), 30);
        assert_eq!(m.gain_max(), 60);
        assert_eq!(m.name_str(), "");
        assert!(!m.magic_repaired());
        assert!(m.warnings().contains(&HeaderWarning::EmptyName));
    }

    #[test]
    fn bad_magic() {
        let mut b = blob_am2();
        b[0..4].copy_from_slice(&[0xff; 4]);
        assert!(matches!(
            Model::load_amxdata(&b),
            Err(LoadError::BadMagic(_))
        ));
    }

    #[test]
    fn header_de_14_bytes_e_campos() {
        let mut b = blob_am2();
        b[4..13].copy_from_slice(b"DarkGlass");
        b[19] = 130;
        b[20] = 80;
        b[21] = 30;
        let m = Model::load_amxdata(&b).unwrap();
        assert_eq!(m.name_str(), "DarkGlass");
        assert_eq!(&m.name()[..9], b"DarkGlass");
        assert_eq!(m.level(), 130);
        assert_eq!(m.gain_max(), 80);
        assert_eq!(m.gain_min(), 30);
        assert_eq!(
            m.bands(),
            &[100.0, -6.0, 6.0, 2000.0, -6.0, 6.0, 4000.0, -6.0, 6.0]
        );
    }

    #[test]
    fn magic_corrompido_do_am2converter_carrega_como_am2() {
        let mut b = blob_am2();
        b[0] = 0;
        b[1] = 0;
        b[2] = 0x32;
        b[3] = 0;
        let mut reparado = Model::load_amxdata(&b).unwrap();
        assert_eq!(reparado.generation(), Gen::Am2);
        assert!(reparado.magic_repaired());
        assert!(reparado
            .warnings()
            .contains(&HeaderWarning::RepairedMagic));

        let mut limpo = Model::load_amxdata(&blob_am2()).unwrap();
        for i in 0..1000 {
            let x = (i as f32 * 0.02).sin() * 0.3;
            assert_eq!(limpo.process(x), reparado.process(x));
        }
    }

    #[test]
    fn magic_danificado_2f0b_carrega_como_am2() {
        let mut b = blob_am2();
        b[0] = 0x2f;
        b[1] = 0x0b;
        let m = Model::load_amxdata(&b).unwrap();
        assert_eq!(m.generation(), Gen::Am2);
        assert!(m.magic_repaired());
    }

    #[test]
    fn am3_usa_o_mesmo_payload_de_am2() {
        let mut b = blob_am2();
        b[2] = b'3';
        let m = Model::load_amxdata(&b).unwrap();
        assert_eq!(m.generation(), Gen::Am3);
        assert_eq!(m.mix(), 100);
    }

    #[test]
    fn load_raw_usa_header_padrao() {
        let b = blob_am2();
        let m = Model::load_raw(&b[60..], Gen::Am2).unwrap();
        assert_eq!(m.generation(), Gen::Am2);
        assert_eq!(m.header(), &Header::default());
        assert!(!m.header().present);
        assert!(!m.header_eq_active());
        assert_eq!(m.header_gain_db(), 0.0);
        assert_eq!(m.name_str(), "");
    }

    #[test]
    fn rejeita_tamanho_errado() {
        let mut b = blob_am2();
        b.truncate(6200);
        assert!(matches!(
            Model::load_amxdata(&b),
            Err(LoadError::BadSize { .. })
        ));
    }

    #[test]
    fn rejeita_reservado_nao_zero() {
        let mut b = blob_am2();
        b[22] = 1;
        assert!(matches!(
            Model::load_amxdata(&b),
            Err(LoadError::BadReserved(_))
        ));
    }

    #[test]
    fn rejeita_mix_acima_de_100() {
        let mut b = blob_am2();
        b[18] = 101;
        assert!(matches!(
            Model::load_amxdata(&b),
            Err(LoadError::BadMix(101))
        ));
    }

    #[test]
    fn rejeita_gain_min_maior_que_max() {
        let mut b = blob_am2();
        b[20] = 30;
        b[21] = 60;
        assert!(matches!(
            Model::load_amxdata(&b),
            Err(LoadError::BadGainRange { min: 60, max: 30 })
        ));
    }

    #[test]
    fn rejeita_eq_fora_da_faixa() {
        let mut b = blob_am2();
        put_f32(&mut b, 24, 0.0);
        assert!(matches!(
            Model::load_amxdata(&b),
            Err(LoadError::BadEqFreq { band: 1, .. })
        ));

        let mut b = blob_am2();
        put_f32(&mut b, 28, 10.0);
        put_f32(&mut b, 32, -10.0);
        assert!(matches!(
            Model::load_amxdata(&b),
            Err(LoadError::BadEqRange { band: 1, .. })
        ));
    }

    #[test]
    fn sanitiza_nome_invalido() {
        let mut b = blob_am2();
        b[4..18].fill(b'A');
        let m = Model::load_amxdata(&b).unwrap();
        assert_eq!(m.name_str(), "");
        assert!(m.warnings().contains(&HeaderWarning::InvalidName));

        let mut b = blob_am2();
        b[4] = 0x01;
        let m = Model::load_amxdata(&b).unwrap();
        assert_eq!(m.name_str(), "");
        assert!(m.warnings().contains(&HeaderWarning::InvalidName));
    }

    #[test]
    fn eq_simetrico_nao_altera_o_audio() {
        let mut b = blob_am2();
        b[20] = 50;
        b[21] = 50;
        let m = Model::load_amxdata(&b).unwrap();
        assert!(!m.header_eq_active());
        assert_eq!(m.header_gain_db(), 0.0);
        assert_eq!(m.header().eq_correction(), None);

        let mut raw = Model::load_raw(&blob_am2()[60..], Gen::Am2).unwrap();
        let mut com_header = m;
        for i in 0..2000 {
            let x = (i as f32 * 0.01).sin() * 0.2;
            assert_eq!(raw.process(x), com_header.process(x));
        }
    }

    #[test]
    fn eq_assimetrico_usa_o_centro_da_faixa() {
        let mut b = blob_am2();
        b[20] = 50;
        b[21] = 50;
        for (i, v) in [
            100.0f32, -24.0, 6.0, 2000.0, -6.0, 6.0, 4000.0, -24.0, 6.0,
        ]
        .iter()
        .enumerate()
        {
            put_f32(&mut b, 24 + 4 * i, *v);
        }
        let mut m = Model::load_amxdata(&b).unwrap();
        assert!(m.header_eq_active());
        assert_eq!(
            m.header().eq_correction(),
            Some([100.0, -9.0, 2000.0, 0.0, 4000.0, -9.0])
        );

        let mut simetrico = blob_am2();
        simetrico[20] = 50;
        simetrico[21] = 50;
        let mut simetrico = Model::load_amxdata(&simetrico).unwrap();
        let mut diferenca = 0.0f32;
        for i in 0..2000 {
            let x = (i as f32 * 0.01).sin() * 0.2;
            diferenca += (m.process(x) - simetrico.process(x)).abs();
        }
        assert!(diferenca > 0.01, "EQ assimétrico não alterou o áudio");
    }

    #[test]
    fn ganho_do_header_usa_o_centro_da_faixa() {
        let mut b = blob_am2();
        b[20] = 60; // gain_max
        b[21] = 30; // gain_min
        let m = Model::load_amxdata(&b).unwrap();
        assert!((m.header_gain_db() + 2.4).abs() < 1e-5);

        b[20] = 80;
        b[21] = 30;
        let m = Model::load_amxdata(&b).unwrap();
        assert!((m.header_gain_db() - 2.4).abs() < 1e-5);

        b[20] = 60;
        b[21] = 40;
        let m = Model::load_amxdata(&b).unwrap();
        assert_eq!(m.header_gain_db(), 0.0);
    }

    #[test]
    fn rejeita_payload_nao_finito_ou_absurdo() {
        let mut b = blob_am2();
        put_f32(&mut b, 60, f32::NAN);
        assert!(matches!(
            Model::load_amxdata(&b),
            Err(LoadError::BadPayload { .. })
        ));

        let mut b = blob_am2();
        put_f32(&mut b, 60, 2048.0);
        assert!(matches!(
            Model::load_amxdata(&b),
            Err(LoadError::PayloadTooLarge { .. })
        ));
    }

    #[test]
    fn detecta_lmt_de_am2() {
        let mut b = blob_am2();
        b.extend_from_slice(b"LMT\0");
        for _ in 0..16 {
            b.extend_from_slice(&0.0f32.to_le_bytes());
        }
        let m = Model::load_amxdata(&b).unwrap();
        assert!(m.is_lmt());
        assert!(m.warnings().contains(&HeaderWarning::LmtPresent));
    }

    #[test]
    fn detecta_lmt_de_am4_no_offset_certo() {
        let base = blob_am4();
        let m = Model::load_amxdata(&base).unwrap();
        assert_eq!(m.generation(), Gen::Am4);
        assert!(!m.is_lmt());

        let mut b = base;
        b.extend_from_slice(b"LMT\0");
        for _ in 0..16 {
            b.extend_from_slice(&0.0f32.to_le_bytes());
        }
        let m = Model::load_amxdata(&b).unwrap();
        assert!(m.is_lmt());
        assert!(m.warnings().contains(&HeaderWarning::LmtPresent));
    }

    #[test]
    fn lmt_sem_marcador_e_rejeitado() {
        let mut b = blob_am2();
        b.extend_from_slice(b"XXX\0");
        for _ in 0..16 {
            b.extend_from_slice(&0.0f32.to_le_bytes());
        }
        assert!(matches!(
            Model::load_amxdata(&b),
            Err(LoadError::LmtIncomplete)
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
        // O DC congelado é o núcleo cru do último sample de warmup; num
        // modelo sintético ele pode deixar um offset inaudível (~-89 dBFS).
        assert!(peak < 1e-4, "silêncio não assentou: {}", peak);
    }

    #[test]
    fn chain_smoke() {
        let mut c = Chain::new();
        c.lanes[0].amp = Model::load_amxdata(&blob_am2()).ok();
        for i in 0..2000 {
            let x = (i as f32 * 0.02).sin() * 0.3;
            let (l, r) = c.process(x, 0.0);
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
        let (l, _) = c.process(0.05, 0.05);
        assert!((l - 0.05f32.tanh()).abs() < 1e-4, "l={l}");
        // +20 dB: ~10× na entrada.
        c.lanes[0].amp_gain_db = 20.0;
        c.lanes[0].amp_level_db = 0.0;
        let (l, _) = c.process(0.005, 0.005);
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
            c.amb.delay.on = false;
            c.amb.reverb.on = false;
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
                let (y, _) = c.process(x, x);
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

    /// `predelay_ms = 0` não pode atrasar a reverb (antes lia a amostra mais
    /// antiga do buffer e criava um atraso escondido de ~250 ms).
    #[test]
    fn reverb_predelay_zero_responde_rapido() {
        let mut r = Reverb::new();
        r.on = true;
        r.mix = 1.0;
        r.decay = 0.0;
        let mut first = None;
        for i in 0..3000 {
            let x = if i == 0 { 1.0 } else { 0.0 };
            let (l, _) = r.process((x, x));
            if l.abs() > 1e-6 && first.is_none() {
                first = Some(i);
            }
        }
        let f = first.expect("reverb não respondeu");
        assert!(f < 1200, "pré-delay 0 ms atrasou a reverb: 1º eco em {f}");
    }

    /// Modo estéreo: cada via segue só o seu canal (núcleo em duas vias).
    #[test]
    fn modo_estereo_processa_vias_separadas() {
        let mut c = Chain::new();
        c.util.stereo = true;
        c.cab.on = false;
        c.lanes[0].amp_on = false;
        c.lanes[1].amp_on = false;
        c.amb.delay.on = false;
        c.amb.reverb.on = false;
        let (l, r) = c.process(0.5, -0.5);
        assert!((l - 0.5f32.tanh()).abs() < 1e-4, "l={l}");
        assert!((r + 0.5f32.tanh()).abs() < 1e-4, "r={r}");
    }

    /// Modo mono por padrão: o núcleo soma L+R (uma via) mas a ambiência
    /// continua abrindo — é o que separa "amp/IR mono" de "tudo mono".
    #[test]
    fn cadeia_mono_mantem_ambiencia_estereo() {
        let mut c = Chain::new();
        c.cab.on = false;
        c.lanes[0].amp_on = false;
        c.amb.delay.on = false;
        c.amb.reverb.on = true;
        c.amb.reverb.mix = 1.0;
        let mut dif = 0.0f32;
        for i in 0..8000 {
            let x = (i as f32 * 0.05).sin() * 0.3; // entrada mono
            let (l, r) = c.process(x, x);
            if i > 2000 {
                dif = dif.max((l - r).abs());
            }
        }
        assert!(dif > 1e-3, "ambiência mono demais: dif={dif}");
    }

    /// Sem efeitos ligados, o núcleo mono duplica o canal: nada de estéreo
    /// inventado pelo caminho.
    #[test]
    fn cadeia_mono_sem_efeitos_duplica() {
        let mut c = Chain::new();
        c.cab.on = false;
        c.lanes[0].amp_on = false;
        c.amb.delay.on = false;
        c.amb.reverb.on = false;
        for i in 0..1000 {
            let x = (i as f32 * 0.05).sin() * 0.3;
            let (l, r) = c.process(x, x);
            assert_eq!(l, r);
        }
    }

    /// Ping-pong precisa abrir com fonte mono. Antes, o mesmo sinal entrava nos
    /// dois buffers e a troca de lados não tinha efeito.
    #[test]
    fn pingpong_abre_com_fonte_mono() {
        let mut d = Delay::new();
        d.on = true;
        d.pingpong = true;
        d.mix = 1.0;
        d.feedback = 0.5;
        d.set_sr(ENGINE_SR);
        let mut dif = 0.0f32;
        for i in 0..40000 {
            let x = if i == 0 { 1.0 } else { 0.0 };
            let (l, r) = d.process((x, x));
            dif = dif.max((l - r).abs());
        }
        assert!(dif > 1e-3, "ping-pong não abriu: dif={dif}");
    }

    // ---------------- pedais pré-amp (comp + drive) ----------------

    /// Magnitude (dB) da DFT na frequência `freq`, pelo método de Goertzel.
    fn bin_db(s: &[f32], freq: f32, sr: f32) -> f32 {
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (i, v) in s.iter().enumerate() {
            let t = 2.0 * std::f64::consts::PI * freq as f64 * i as f64 / sr as f64;
            re += *v as f64 * t.cos();
            im -= *v as f64 * t.sin();
        }
        let m = (re * re + im * im).sqrt() / s.len() as f64;
        (20.0 * m.max(1e-12).log10()) as f32
    }

    fn sine(i: usize, freq: f32, amp: f32) -> f32 {
        amp * (2.0 * std::f32::consts::PI * freq * i as f32 / ENGINE_SR).sin()
    }

    fn rms(s: &[f32]) -> f32 {
        (s.iter().map(|v| (*v as f64) * (*v as f64)).sum::<f64>() / s.len() as f64).sqrt() as f32
    }

    /// Desligados, os pedais não podem tocar no sinal (nem em silêncio).
    #[test]
    fn pedais_desligados_sao_bypass() {
        let mut c = Comp::new();
        let mut d = Drive::new();
        for x in [0.0f32, 0.25, -0.5, 1.0] {
            assert_eq!(c.process(x), x);
            assert_eq!(d.process(x), x);
        }
    }

    /// O compressor precisa segurar os picos e o `Level` devolver o volume.
    #[test]
    fn comp_segura_picos_e_o_level_devolve_o_nivel() {
        fn peak_with(amount: f32, level_db: f32) -> f32 {
            let mut c = Comp::new();
            c.on = true;
            c.amount = amount;
            c.level_db = level_db;
            let mut p = 0.0f32;
            for i in 0..22050 {
                let y = c.process(sine(i, 220.0, 0.6));
                if i > 8000 {
                    p = p.max(y.abs());
                }
            }
            p
        }
        let clean = 0.6;
        let p0 = peak_with(1.0, 0.0);
        let gr_db = 20.0 * (clean / p0).log10();
        assert!(gr_db > 3.0, "redução de pico de só {gr_db:.1} dB");
        // `Level` é ganho puro por cima do automático.
        let p6 = peak_with(1.0, 6.0);
        let d_db = 20.0 * (p6 / p0).log10();
        assert!(
            (d_db - 6.0).abs() < 0.5,
            "level não devolveu o nível: {d_db} dB"
        );
        // No mínimo o controle quase não comprime.
        let light = 20.0 * (clean / peak_with(0.0, 0.0)).log10();
        assert!(light < 1.5, "amount 0 comprimindo demais: {light} dB");
    }

    /// O compressor tem que ser perceptível já no meio do knob (antes o
    /// `amount` só agia nos picos mais altos e a compensação mascarava).
    #[test]
    fn comp_no_meio_do_knob_ja_comprime() {
        let mut c = Comp::new();
        c.on = true;
        c.amount = 0.35;
        let mut p = 0.0f32;
        for i in 0..22050 {
            let y = c.process(sine(i, 220.0, 0.6));
            if i > 8000 {
                p = p.max(y.abs());
            }
        }
        let gr = 20.0 * (0.6 / p).log10();
        // Alvo do ajuste: audível já no meio do knob, mas sem esmagar o ataque.
        assert!(
            (2.0..4.0).contains(&gr),
            "compressor fora do alvo no meio do knob: {gr:.1} dB"
        );
    }

    // ---------------- invariantes dos filtros ----------------
    //
    // Estes testes existem por causa de um bug real: a fórmula do shelf estava
    // sem o fator `2*sqrt(A)` e um Low de +15 dB virava um pico de +19,5 dB em
    // 82 Hz com um vale de −5,7 dB em 200 Hz. Testar só "o som mudou" não
    // pega isso; testar a forma da resposta, sim.

    /// Frequências de 10 Hz a 20 kHz (espaçamento logarítmico).
    fn sweep() -> Vec<f32> {
        (0..=60)
            .map(|i| 10.0 * 2000.0f32.powf(i as f32 / 60.0))
            .collect()
    }

    /// Ganho medido de verdade, processando uma senoide pelo filtro.
    fn measured_gain_db(mut bq: Biquad, freq: f32) -> f32 {
        let mut s = Vec::new();
        for i in 0..44100 {
            s.push(bq.process(sine(i, freq, 0.25)));
        }
        let input = 0.25 / std::f32::consts::SQRT_2;
        // 8820 amostras = 200 ciclos de 1 kHz (sem descontinuidade na janela).
        20.0 * (rms(&s[8820..]) / input).log10()
    }

    /// Shelf nenhum pode ressonar: a resposta fica sempre entre 0 dB e o ganho
    /// pedido, é monotônica e passa por metade do ganho em `f0`.
    #[test]
    fn shelves_nao_ressoam() {
        for f0 in [80.0f32, 120.0, 400.0, 4500.0] {
            for g in [-15.0f32, -6.0, 6.0, 15.0] {
                for slope in [0.5f32, 1.0] {
                    let mut low = Biquad::default();
                    low.lowshelf_slope(f0, g, slope, ENGINE_SR);
                    let (lo, hi) = (g.min(0.0) - 0.2, g.max(0.0) + 0.2);
                    // Boost desce de `g` até 0; corte sobe de `g` até 0.
                    let dir = if g > 0.0 { -1.0 } else { 1.0 };
                    let mut prev = -dir * f32::INFINITY;
                    for f in sweep() {
                        let db = low.freq_db(f, ENGINE_SR);
                        assert!(
                            db >= lo && db <= hi,
                            "low shelf {g} dB @ {f0} Hz (slope {slope}): {db:.1} dB em {f} Hz"
                        );
                        assert!(
                            db * dir >= prev * dir - 0.1,
                            "low shelf não monotônico: {prev:.1} → {db:.1} dB em {f} Hz"
                        );
                        prev = db;
                    }
                    let half = low.freq_db(f0, ENGINE_SR);
                    assert!(
                        (half - g / 2.0).abs() < 0.5,
                        "meia-ganho em {f0} Hz: {half}"
                    );
                    assert!((low.freq_db(10.0, ENGINE_SR) - g).abs() < 0.7);
                    assert!(low.freq_db(20000.0, ENGINE_SR).abs() < 0.7);

                    let mut high = Biquad::default();
                    high.highshelf_slope(f0, g, slope, ENGINE_SR);
                    // Boost sobe de 0 até `g`; corte desce de 0 até `g`.
                    let dir = if g > 0.0 { 1.0 } else { -1.0 };
                    let mut prev = -dir * f32::INFINITY;
                    for f in sweep() {
                        let db = high.freq_db(f, ENGINE_SR);
                        assert!(
                            db >= lo && db <= hi,
                            "high shelf {g} dB @ {f0} Hz (slope {slope}): {db:.1} dB em {f} Hz"
                        );
                        assert!(
                            db * dir >= prev * dir - 0.1,
                            "high shelf não monotônico: {prev:.1} → {db:.1} dB em {f} Hz"
                        );
                        prev = db;
                    }
                    assert!((high.freq_db(f0, ENGINE_SR) - g / 2.0).abs() < 0.5);
                    assert!(high.freq_db(10.0, ENGINE_SR).abs() < 0.7);
                    assert!((high.freq_db(20000.0, ENGINE_SR) - g).abs() < 0.7);
                }
            }
        }
    }

    /// Um `peak` bate o ganho pedido no centro e não passa disso em nenhum
    /// ponto (sem pico extra) — é o que garante o Q do Mid do amp.
    #[test]
    fn peak_bate_com_o_ganho_do_centro() {
        for f0 in [200.0f32, 1000.0, 5000.0] {
            for g in [-15.0f32, -6.0, 6.0, 15.0] {
                for q in [0.3f32, 0.9, 4.0] {
                    let mut bq = Biquad::default();
                    bq.peak(f0, g, q, ENGINE_SR);
                    let center = bq.freq_db(f0, ENGINE_SR);
                    assert!((center - g).abs() < 0.1, "peak {g} dB @ {f0}: {center}");
                    let (lo, hi) = (g.min(0.0) - 0.15, g.max(0.0) + 0.15);
                    for f in sweep() {
                        let db = bq.freq_db(f, ENGINE_SR);
                        assert!(
                            db >= lo && db <= hi,
                            "peak {g} dB @ {f0} Q {q}: {db} em {f}"
                        );
                    }
                }
            }
        }
    }

    /// Low/high-pass de 2ª ordem no desenho esperado.
    #[test]
    fn lowpass_e_highpass_batem_com_o_desenho() {
        // Butterworth (Q = 0,707): 0 dB no extremo passante, −3 dB em `f0`.
        let mut lp = Biquad::default();
        lp.lowpass_q(1000.0, std::f32::consts::FRAC_1_SQRT_2, ENGINE_SR);
        assert!(lp.freq_db(10.0, ENGINE_SR).abs() < 0.05);
        assert!((lp.freq_db(1000.0, ENGINE_SR) + 3.0).abs() < 0.1);
        assert!(lp.freq_db(20000.0, ENGINE_SR) < -40.0);
        assert!(sweep().iter().all(|f| lp.freq_db(*f, ENGINE_SR) <= 0.01));

        // O `highpass`/`lowpass` sem Q explícito usam Q = 1 (levemente
        // ressonante, +1,25 dB no pico): 0 dB em `f0`, não −3 dB.
        let mut hp = Biquad::default();
        hp.highpass(100.0, ENGINE_SR);
        assert!(hp.freq_db(100.0, ENGINE_SR).abs() < 0.05);
        assert!(hp.freq_db(20000.0, ENGINE_SR).abs() < 0.05);
        assert!(hp.freq_db(5.0, ENGINE_SR) < -40.0);
        assert!(sweep().iter().all(|f| hp.freq_db(*f, ENGINE_SR) <= 1.3));
    }

    /// A resposta analítica (`freq_db`) tem que bater com o filtro rodando de
    /// verdade. Sem isso, um coeficiente errado passa despercebido nos testes.
    #[test]
    fn freq_db_bate_com_o_filtro_real() {
        let mut lowshelf = Biquad::default();
        lowshelf.lowshelf_slope(120.0, 9.0, 0.5, ENGINE_SR);
        let mut highshelf = Biquad::default();
        highshelf.highshelf_slope(4500.0, 9.0, 1.0, ENGINE_SR);
        let mut peak = Biquad::default();
        peak.peak(800.0, 9.0, 1.0, ENGINE_SR);
        let mut lowpass = Biquad::default();
        lowpass.lowpass_q(1000.0, 0.5412, ENGINE_SR);
        let mut highpass = Biquad::default();
        highpass.highpass(100.0, ENGINE_SR);

        for bq in [lowshelf, highshelf, peak, lowpass, highpass] {
            for f in [200.0f32, 1000.0, 4000.0] {
                let analytic = bq.freq_db(f, ENGINE_SR);
                let measured = measured_gain_db(bq.clone(), f);
                assert!(
                    (measured - analytic).abs() < 0.15,
                    "freq_db não bate: analítico {analytic:.2} dB, medido {measured:.2} dB em {f} Hz"
                );
            }
        }
    }

    /// Os shelves de graves/agudos do EQ do amp precisam ser largos: com a
    /// inclinação máxima a transição fica "bump" ressonante perto do corte.
    #[test]
    fn eq_do_amp_usa_shelves_suaves() {
        let mut low = Biquad::default();
        low.lowshelf_slope(120.0, 15.0, 0.5, ENGINE_SR);
        let db: Vec<f32> = [50.0, 82.0, 120.0, 200.0, 400.0]
            .iter()
            .map(|f| low.freq_db(*f, ENGINE_SR))
            .collect();
        assert!(db[3] > 3.0, "low shelf estreito demais: {db:?}");
        assert!(db.iter().all(|d| *d <= 15.5), "shelf com pico: {db:?}");
        assert!(
            db.windows(2).all(|w| w[0] >= w[1]),
            "resposta do low shelf não é monotônica: {db:?}"
        );

        let mut high = Biquad::default();
        high.highshelf_slope(4500.0, 15.0, 0.5, ENGINE_SR);
        let at2k = high.freq_db(2000.0, ENGINE_SR);
        assert!(at2k < 13.5, "high shelf estreito demais: {at2k:.1} dB");
        assert!(high.freq_db(8000.0, ENGINE_SR) < 15.5);
    }

    /// Os pedais rodam **depois** do gate: um sinal abaixo do limiar continua
    /// mudo, mesmo com o compressor levantando o nível (a compensação
    /// automática passaria do limiar se o gate viesse depois).
    #[test]
    fn pedais_rodam_depois_do_gate() {
        let mut c = Chain::new();
        c.cab.on = false;
        c.lanes[0].amp_on = false;
        c.amb.delay.on = false;
        c.amb.reverb.on = false;
        c.util.gate_thr = -42.0;
        c.lanes[0].comp.on = true;
        c.lanes[0].comp.amount = 1.0;
        let mut p = 0.0f32;
        for i in 0..20000 {
            let x = sine(i, 220.0, 0.0032); // ~-50 dBFS
            let (l, _) = c.process(x, x);
            p = p.max(l.abs());
        }
        assert!(p < 1e-6, "gate antes dos pedais: saiu {p}");
    }

    /// O drive tem que saturar (harmônicos) e o volume escalar a saída.
    #[test]
    fn drive_satura_e_o_volume_escala() {
        let mut d = Drive::new();
        d.on = true;
        d.gain = 0.8;
        d.set_tone(1.0);
        let mut s = Vec::new();
        for i in 0..44100 {
            s.push(d.process(sine(i, 440.0, 0.3)));
        }
        let tail = &s[8820..];
        let h1 = bin_db(tail, 440.0, ENGINE_SR);
        let h3 = bin_db(tail, 1320.0, ENGINE_SR);
        assert!(h3 - h1 > -20.0, "drive limpo demais: h1={h1} h3={h3}");

        let base = rms(tail);
        let mut louder = Drive::new();
        louder.on = true;
        louder.gain = 0.8;
        louder.set_tone(1.0);
        louder.volume_db = 6.0;
        let mut s2 = Vec::new();
        for i in 0..44100 {
            s2.push(louder.process(sine(i, 440.0, 0.3)));
        }
        let d_db = 20.0 * (rms(&s2[8820..]) / base).log10();
        assert!((d_db - 6.0).abs() < 0.5, "volume não escalou: {d_db} dB");
    }

    /// O `Screamer` clipa assimétrico: mais 2º harmônico que o `Transparent`.
    #[test]
    fn screamer_gera_harmonicos_pares() {
        fn h2(flavour: Flavour) -> f32 {
            let mut d = Drive::new();
            d.on = true;
            d.gain = 0.8;
            d.set_tone(1.0);
            d.flavour = flavour;
            let mut s = Vec::new();
            for i in 0..44100 {
                s.push(d.process(sine(i, 440.0, 0.3)));
            }
            let tail = &s[8820..];
            bin_db(tail, 880.0, ENGINE_SR) - bin_db(tail, 440.0, ENGINE_SR)
        }
        let (tr, sc) = (h2(Flavour::Transparent), h2(Flavour::Screamer));
        assert!(
            sc - tr > 20.0,
            "screamer sem harmônicos pares: transparent={tr} screamer={sc}"
        );
    }

    /// O corte de graves de cada flavour tem que ser suave: o `Screamer` não
    /// pode sumir com o corpo (antes era um highpass de 720 Hz) e o
    /// `Transparent` só leva um leve corte.
    #[test]
    fn drive_grave_suave_por_flavour() {
        fn gain_db(flavour: Flavour, freq: f32) -> f32 {
            let mut d = Drive::new();
            d.on = true;
            d.gain = 0.0; // sem drive o clip é praticamente linear
            d.set_tone(1.0);
            d.flavour = flavour;
            let mut s = Vec::new();
            for i in 0..44100 {
                s.push(d.process(sine(i, freq, 0.1)));
            }
            let input = 0.1 / std::f32::consts::SQRT_2;
            20.0 * (rms(&s[8820..]) / input).log10()
        }
        // 82 Hz = corda mais grave (E2).
        let sc = gain_db(Flavour::Screamer, 82.0);
        let tr = gain_db(Flavour::Transparent, 82.0);
        assert!(
            (-8.0..=-2.0).contains(&sc),
            "screamer tirando graves demais: {sc} dB"
        );
        assert!(
            (-5.0..=-1.0).contains(&tr),
            "transparent com graves demais: {tr} dB"
        );
        // Em 440 Hz (A4) os dois já estão praticamente planos.
        assert!(gain_db(Flavour::Screamer, 440.0) > -2.5);
        assert!(gain_db(Flavour::Transparent, 440.0) > -0.5);
    }

    /// O oversampling 2× existe para não devolver aliasing das notas agudas.
    #[test]
    fn drive_oversampling_reduz_alias() {
        const F0: f32 = 7000.0;
        let gain_db = 18.0;
        let g = 2f32.powf(gain_db * 0.166_096_4);
        // Referência: o mesmo caminho clipando na taxa base.
        let mut lp = Biquad::default();
        lp.lowpass_q(8000.0, std::f32::consts::FRAC_1_SQRT_2, ENGINE_SR);
        let mut dc = Biquad::default();
        dc.highpass(20.0, ENGINE_SR);
        let mut naive = Vec::new();
        let mut d = Drive::new();
        d.on = true;
        d.gain = 1.0; // → +18 dB (máximo do `Transparent`)
        d.set_tone(1.0);
        let mut over = Vec::new();
        for i in 0..88200 {
            let x = sine(i, F0, 0.3);
            naive.push(dc.process(lp.process((x * g).tanh())));
            over.push(d.process(x));
        }
        // 2ª metade (o filtro já assentou) e bins exatos sobre 1 s.
        let n = 44100;
        let (na, ov) = (&naive[n..], &over[n..]);
        for alias in [2100.0, 4900.0, 9100.0, 11900.0, 16100.0] {
            let (a, b) = (bin_db(na, alias, ENGINE_SR), bin_db(ov, alias, ENGINE_SR));
            assert!(a - b > 15.0, "alias em {alias} Hz: naive={a} drive={b}");
        }
    }

    /// Sinal de 7 kHz no Drive passa sem perder o fundamental (o oversampling
    /// não pode virar um filtro audível no sinal útil).
    #[test]
    fn drive_preserva_o_fundamental() {
        let mut d = Drive::new();
        d.on = true;
        d.gain = 0.0; // sem drive: só o caminho de oversampling
        d.set_tone(1.0);
        let mut s = Vec::new();
        for i in 0..44100 {
            s.push(d.process(sine(i, 7000.0, 0.3)));
        }
        // amp/2 (bin de seno) − 1.8 dB do low-pass de timbre em 8 kHz − 0.25 dB
        // do tanh suave.
        let db = bin_db(&s[8820..], 7000.0, ENGINE_SR);
        assert!((db - (-18.5)).abs() < 1.0, "fundamental de 7k: {db} dB");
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

    /// O convolver nunca passa de [`MAX_IR_TAPS`]: o resto da IR é descartado
    /// (é o que mantém a CPU limitada). A resposta usada tem que ser o começo
    /// da IR, sem realinhamento.
    #[test]
    fn ir_trunca_acima_do_teto() {
        let taps: Vec<f32> = (0..MAX_IR_TAPS + 1000).map(|i| i as f32).collect();
        let mut ir = Ir::default();
        ir.set(&taps);
        assert_eq!(ir.len(), MAX_IR_TAPS);
        for i in 0..=MAX_IR_TAPS {
            let x = if i == 0 { 1.0 } else { 0.0 };
            let y = ir.process(x);
            let esperado = if i < MAX_IR_TAPS { i as f32 } else { 0.0 };
            assert!((y - esperado).abs() < 1e-3, "tap {i}: {y} != {esperado}");
        }
    }

    /// Cauda final abaixo de -90 dB (relativo ao pico) é descartada: o começo
    /// fica no lugar (alinhamento intacto) e o som não muda — o que saiu era
    /// silêncio.
    #[test]
    fn ir_corta_cauda_silenciosa() {
        let taps = [0.0f32, 1.0, 0.5, 1e-6, 0.0, 0.0];
        assert_eq!(trim_ir_tail(&taps), 3);
        let mut ir = Ir::default();
        ir.set(&taps);
        assert_eq!(ir.len(), 3);
        // Impulso: a resposta é o começo da IR, sem deslocamento.
        assert_eq!(ir.process(1.0), 0.0);
        assert_eq!(ir.process(0.0), 1.0);
        assert_eq!(ir.process(0.0), 0.5);
        assert_eq!(ir.process(0.0), 0.0);
    }

    /// Cauda acima do limiar é sinal de verdade e fica.
    #[test]
    fn ir_preserva_cauda_acima_do_limiar() {
        let taps = [0.5f32, 1e-4, 2e-4];
        assert_eq!(trim_ir_tail(&taps), 3);
    }

    /// IR toda zerada não pode virar fatia vazia: vazio é bypass no `Ir`, e
    /// trocar silêncio por passagem direta mudaria o som.
    #[test]
    fn ir_toda_zerada_continua_muda() {
        let taps = [0.0f32; 64];
        assert_eq!(trim_ir_tail(&taps), 64);
        let mut ir = Ir::default();
        ir.set(&taps);
        assert_eq!(ir.len(), 64);
        assert_eq!(ir.process(0.7), 0.0);
    }

    /// A otimização do produto interno (`chunks_exact` + acumuladores
    /// independentes) muda a ordem da soma. Tem que continuar batendo com a
    /// referência em f64 em todos os restos de chunk (n % 16) e ao longo de
    /// vários envolvimentos do buffer.
    #[test]
    fn ir_bate_com_referencia_f64_em_varios_tamanhos() {
        for n in 0..=40 {
            let taps: Vec<f32> = (0..n).map(|i| ((i as f32) * 0.73).sin() * 0.4).collect();
            let mut ir = Ir::default();
            ir.set(&taps);
            let mut hist = vec![0.0f64; n.max(1)];
            let mut pos = 0usize;
            for i in 0..(n * 3 + 40) {
                let x = ((i as f32) * 0.11).sin() * 0.5;
                let y = ir.process(x);
                if n == 0 {
                    assert_eq!(y, x);
                    continue;
                }
                hist[pos] = x as f64;
                let mut esperado = 0.0f64;
                let mut p = pos;
                for t in &taps {
                    esperado += *t as f64 * hist[p];
                    p = if p > 0 { p - 1 } else { n - 1 };
                }
                assert!(
                    (y as f64 - esperado).abs() < 1e-5,
                    "n={n} i={i}: {y} != {esperado}"
                );
                pos = (pos + 1) % n;
            }
        }
    }
}
