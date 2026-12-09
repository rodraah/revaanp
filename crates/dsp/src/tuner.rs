//! Afinador (YIN) do sinal de entrada.
//!
//! Analisa uma janela de [`WINDOW`] amostras a [`ENGINE_SR`] a cada [`HOP`]
//! amostras (~23 ms) e devolve frequência + confiança. Vive **fora** do
//! [`Chain`](crate::Chain): o host alimenta o sinal de entrada (pré-FX) e
//! publica a leitura para a UI — o áudio nunca depende do afinador.
//!
//! Faixa 70–1400 Hz (E2 ≈ 82 Hz até F6 ≈ 1397 Hz), A4 = 440 Hz. Janela em
//! silêncio (abaixo de [`SILENCE_DB`]) devolve `hz = 0`: sem leitura, nunca
//! uma nota falsa. Depois do [`Tuner::new`] nada aloca; `push` pode rodar no
//! callback de áudio.

use crate::ENGINE_SR;

/// Janela de análise (2048 @ 44,1 kHz ≈ 46 ms).
pub const WINDOW: usize = 2048;
/// Salto entre análises (1024 @ 44,1 kHz ≈ 23 ms → ~43 leituras/s; a janela de
/// 46 ms é que dá precisão, o salto só define o ritmo de atualização).
pub const HOP: usize = 1024;

/// Decimação só da análise: 44,1 kHz → 22,05 kHz. O YIN é O(janela × atraso);
/// a meia taxa corta o custo pela metade e a interpolação parabólica ainda
/// entrega frações de cent até o braço todo (testado em E6). Decimar mais que
/// isso (1/4) enviesa a leitura acima de ~600 Hz, onde o atraso fica com
/// poucas amostras.
const DECIM: usize = 2;
const SR_ANALISE: f32 = ENGINE_SR / DECIM as f32;
const FRAME: usize = (WINDOW - 8) / DECIM;
/// Filtro triangular da decimação; soma 1 (ganho DC unitário, para o limiar de
/// silêncio medir o nível de entrada, não o do filtro).
const PESOS: [f32; 8] = [
    1.0 / 20.0,
    2.0 / 20.0,
    3.0 / 20.0,
    4.0 / 20.0,
    4.0 / 20.0,
    3.0 / 20.0,
    2.0 / 20.0,
    1.0 / 20.0,
];
/// Menor frequência detectada (E2 ≈ 82,4 Hz, com folga).
pub const MIN_HZ: f32 = 70.0;
/// Maior frequência detectada.
pub const MAX_HZ: f32 = 1400.0;
/// Abaixo disto a janela é silêncio (`-60 dBFS`).
pub const SILENCE_DB: f32 = -60.0;
/// Limiar de periodicidade do YIN (abaixo = candidato a período).
const LIMIAR: f32 = 0.15;
/// Confiança mínima para publicar uma nota (1 = periódico perfeito).
const CONF_MIN: f32 = 0.5;

/// Leitura do afinador.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reading {
    /// Frequência detectada em Hz; `0` = sem sinal periódico.
    pub hz: f32,
    /// Confiança 0..1 (1 − aperiodicidade do YIN).
    pub conf: f32,
}

impl Default for Reading {
    fn default() -> Self {
        Self { hz: 0.0, conf: 0.0 }
    }
}

impl Reading {
    /// Há nota para mostrar?
    pub fn voiced(&self) -> bool {
        self.hz > 0.0
    }

    /// Empacota em `u64` para publicar entre o áudio e a UI num único átomo
    /// (sem rasgo entre `hz` e `conf`).
    pub fn encode(self) -> u64 {
        ((self.hz.to_bits() as u64) << 32) | self.conf.to_bits() as u64
    }

    /// Desempacota o que [`encode`](Self::encode) publicou.
    pub fn decode(v: u64) -> Self {
        Self {
            hz: f32::from_bits((v >> 32) as u32),
            conf: f32::from_bits(v as u32),
        }
    }
}

/// Detector de afinação. Um por motor (mono: soma L+R na entrada).
#[derive(Debug, Clone)]
pub struct Tuner {
    /// Anel da janela (ordem cronológica só depois da cópia p/ `snap`).
    buf: Vec<f32>,
    pos: usize,
    /// Amostras acumuladas desde o `reset` (satura em `WINDOW`).
    filled: usize,
    /// Amostras desde a última análise.
    hop: usize,
    /// Janela linear usada pela análise (evita índice circular no laço quente).
    snap: Vec<f32>,
    /// Janela decimada a [`SR_ANALISE`] onde o YIN roda.
    dec: Vec<f32>,
    /// Função de diferença/CMNDF do YIN, reutilizada entre análises.
    d: Vec<f32>,
    reading: Reading,
}

impl Default for Tuner {
    fn default() -> Self {
        Self::new()
    }
}

impl Tuner {
    pub fn new() -> Self {
        let tau_max = tau_max();
        Self {
            buf: vec![0.0; WINDOW],
            pos: 0,
            filled: 0,
            hop: 0,
            snap: vec![0.0; WINDOW],
            dec: vec![0.0; FRAME],
            d: vec![0.0; tau_max + 2],
            reading: Reading::default(),
        }
    }

    /// Zera a janela e a leitura (troca de dispositivo, reset do host).
    pub fn reset(&mut self) {
        self.buf.fill(0.0);
        self.snap.fill(0.0);
        self.dec.fill(0.0);
        self.pos = 0;
        self.filled = 0;
        self.hop = 0;
        self.reading = Reading::default();
    }

    /// Leitura mais recente (a mesma publicada no último [`Tuner::push`]).
    pub fn reading(&self) -> Reading {
        self.reading
    }

    /// Alimenta uma amostra de entrada. Devolve a leitura quando uma nova
    /// análise fecha (a cada [`HOP`] amostras, com a janela cheia).
    pub fn push(&mut self, x: f32) -> Option<Reading> {
        self.buf[self.pos] = x;
        self.pos = (self.pos + 1) % WINDOW;
        self.filled = (self.filled + 1).min(WINDOW);
        self.hop += 1;
        if self.hop < HOP || self.filled < WINDOW {
            return None;
        }
        self.hop = 0;
        // Cronológica: `pos` aponta para a amostra mais antiga.
        let (a, b) = self.buf.split_at(self.pos);
        self.snap[..b.len()].copy_from_slice(b);
        self.snap[b.len()..].copy_from_slice(a);
        self.reading = self.analyze();
        Some(self.reading)
    }

    /// YIN sobre `snap`: diferença, CMNDF, primeiro vale abaixo do limiar e
    /// interpolação parabólica do período.
    fn analyze(&mut self) -> Reading {
        // Decima a janela (filtro triangular de 8 taps) antes do YIN.
        for (j, y) in self.dec.iter_mut().enumerate() {
            let s = &self.snap[DECIM * j..DECIM * j + 8];
            let mut acc = 0.0f32;
            for (w, v) in PESOS.iter().zip(s) {
                acc += w * v;
            }
            *y = acc;
        }
        let x = &self.dec;
        let n = FRAME;
        let mut e = 0.0f32;
        for &s in x {
            e += s * s;
        }
        let level_db = 20.0 * (e / n as f32).sqrt().max(1e-9).log10();
        if level_db < SILENCE_DB {
            return Reading::default();
        }
        let tmin = tau_min();
        let tmax = tau_max();
        let d = &mut self.d[..=tmax];
        for tau in 1..=tmax {
            let mut sum = 0.0f32;
            for (p, q) in x[..n - tau].iter().zip(&x[tau..]) {
                let t = p - q;
                sum += t * t;
            }
            d[tau] = sum;
        }
        // CMNDF in-place: d[tau] vira d'[tau] (diferença normalizada).
        let mut cum = 0.0f32;
        let mut vales = 0usize;
        let mut melhor = 1.0f32;
        let mut melhor_tau = 0usize;
        for (tau, slot) in d.iter_mut().enumerate().take(tmax + 1).skip(1) {
            cum += *slot;
            let cm = if cum > 0.0 {
                *slot * tau as f32 / cum
            } else {
                1.0
            };
            *slot = cm;
            if tau >= tmin {
                if vales == 0 && cm < LIMIAR {
                    vales = tau;
                }
                if cm < melhor {
                    melhor = cm;
                    melhor_tau = tau;
                }
            }
        }
        // Sem vale abaixo do limiar: usa o mínimo global, mas só publica se
        // ainda houver periodicidade suficiente (ruído não vira "nota").
        let mut tau = if vales > 0 { vales } else { melhor_tau };
        if tau == 0 {
            return Reading::default();
        }
        while tau + 1 < d.len() && d[tau + 1] < d[tau] {
            tau += 1;
        }
        let conf = 1.0 - d[tau];
        if vales == 0 && conf < CONF_MIN {
            return Reading::default();
        }
        // Parábola nos três pontos em volta do vale (precisão sub-amostra).
        let (mut lo, mut hi) = (tau - 1, tau + 1);
        lo = lo.max(1);
        hi = hi.min(tmax);
        let (a, b, c) = (d[lo], d[tau], d[hi]);
        let curv = a - 2.0 * b + c;
        let frac = if curv.abs() > 1e-12 {
            (0.5 * (a - c) / curv).clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let tau_f = tau as f32 + frac;
        let hz = SR_ANALISE / tau_f;
        if !(MIN_HZ..=MAX_HZ).contains(&hz) {
            return Reading::default();
        }
        Reading { hz, conf }
    }
}

fn tau_min() -> usize {
    (SR_ANALISE / MAX_HZ).floor() as usize
}

fn tau_max() -> usize {
    ((SR_ANALISE / MIN_HZ).ceil() as usize).min(FRAME / 2)
}

/// Nota musical mais próxima de `hz` (A4 = 440 Hz, dó central = C4).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Note {
    /// Nome com sustenido (`"C"`, `"C#"`, …).
    pub name: &'static str,
    pub octave: i32,
    /// Desvio da nota em cents (−50..+50; positivo = acima).
    pub cents: f32,
}

const NOMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

/// Nota mais próxima, ou `None` fora da faixa audível de afinação.
pub fn note_from_hz(hz: f32) -> Option<Note> {
    if !hz.is_finite() || !(25.0..=4000.0).contains(&hz) {
        return None;
    }
    let midi = 69.0 + 12.0 * (hz / 440.0).log2();
    let arred = midi.round();
    let idx = arred as i32;
    let cents = (midi - arred) * 100.0;
    Some(Note {
        name: NOMES[idx.rem_euclid(12) as usize],
        octave: idx.div_euclid(12) - 1,
        cents,
    })
}
#[cfg(test)]
mod tests {
    use super::*;

    /// Roda o afinador numa senoide e devolve a última leitura.
    fn leitura(freq: f32, amp: f32, harm: &[(f32, f32)]) -> Reading {
        let mut t = Tuner::new();
        let mut r = Reading::default();
        let n = WINDOW + 4 * HOP;
        for i in 0..n {
            let ph = i as f32 * freq / ENGINE_SR;
            let mut x = amp * (ph * std::f32::consts::TAU).sin();
            for &(mult, a) in harm {
                x += a * (ph * mult * std::f32::consts::TAU).sin();
            }
            if let Some(l) = t.push(x) {
                r = l;
            }
        }
        r
    }

    fn cents(hz: f32, alvo: f32) -> f32 {
        1200.0 * (hz / alvo).log2()
    }

    /// As seis cordas da guitarra em afinação padrão são lidas com erro
    /// desprezível (menos de 2 cents).
    #[test]
    fn afina_as_seis_cordas() {
        for (hz, nome) in [
            (82.4069, "E2"),
            (110.0, "A2"),
            (146.8324, "D3"),
            (195.9977, "G3"),
            (246.9417, "B3"),
            (329.6276, "E4"),
        ] {
            let r = leitura(hz, 0.2, &[]);
            assert!(r.voiced(), "{nome}: sem leitura");
            let d = cents(r.hz, hz);
            assert!(d.abs() < 2.0, "{nome}: {:.3} Hz ({d:+.2} cents)", r.hz);
        }
    }

    /// Desvio de +10 cents tem que aparecer como +10 (sinal e magnitude).
    #[test]
    fn le_desvio_em_cents() {
        let alvo = 110.0;
        let desafinada = alvo * 2f32.powf(10.0 / 1200.0);
        let r = leitura(desafinada, 0.2, &[]);
        assert!(r.voiced());
        let d = cents(r.hz, alvo);
        assert!((d - 10.0).abs() < 2.0, "leitura {d:+.2} cents");
    }

    /// Fundamental fraca com harmônicos fortes continua sendo a nota (é o
    /// caso da guitarra no captador do braço).
    #[test]
    fn harmônicos_nao_trocam_a_oitava() {
        let r = leitura(110.0, 0.05, &[(2.0, 0.3), (3.0, 0.2), (4.0, 0.1)]);
        assert!(r.voiced());
        assert!(
            (cents(r.hz, 110.0)).abs() < 3.0,
            "leitura {:.2} Hz (esperado 110)",
            r.hz
        );
    }

    /// Silêncio e ruído não produzem nota (nada de corda "fantasma").
    #[test]
    fn silencio_e_ruido_nao_viram_nota() {
        let mut t = Tuner::new();
        assert_eq!(t.push(0.0), None);
        for _ in 0..WINDOW + HOP {
            t.push(0.0);
        }
        assert!(!t.reading().voiced());

        // Ruído determinístico a −40 dBFS.
        let mut seed = 0x1234_5678u32;
        let mut r = Reading::default();
        for _ in 0..WINDOW + 4 * HOP {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let x = (seed >> 9) as f32 / (1u32 << 23) as f32 - 1.0;
            if let Some(l) = t.push(0.01 * x) {
                r = l;
            }
        }
        assert!(!r.voiced(), "ruído virou nota: {:.2} Hz", r.hz);
    }

    /// Antes de encher a janela, não há leitura nenhuma.
    #[test]
    fn janela_incompleta_nao_le() {
        let mut t = Tuner::new();
        let mut got = None;
        for i in 0..WINDOW - 1 {
            got = t.push((i as f32 * 0.1).sin());
        }
        assert_eq!(got, None);
        assert!(!t.reading().voiced());
    }

    /// Reset zera a leitura e a janela (troca de dispositivo).
    #[test]
    fn reset_zera_leitura() {
        let mut t = Tuner::new();
        for i in 0..WINDOW + HOP {
            t.push((i as f32 * 0.05).sin() * 0.3);
        }
        t.reset();
        assert!(!t.reading().voiced());
        assert_eq!(t.push(0.0), None);
    }

    /// Nome/octava/cents da nota mais próxima (A4 = 440 Hz, C4 = 261,63 Hz).
    #[test]
    fn nota_mais_proxima() {
        let a = note_from_hz(440.0).unwrap();
        assert_eq!((a.name, a.octave), ("A", 4));
        assert!(a.cents.abs() < 0.01);

        let e2 = note_from_hz(82.4069).unwrap();
        assert_eq!((e2.name, e2.octave), ("E", 2));

        let c4 = note_from_hz(261.6256).unwrap();
        assert_eq!((c4.name, c4.octave), ("C", 4));

        // Um semitom acima de A4 é A#4, não B4.
        let sustenido = note_from_hz(440.0 * 2f32.powf(1.0 / 12.0)).unwrap();
        assert_eq!((sustenido.name, sustenido.octave), ("A#", 4));
        assert!(sustenido.cents.abs() < 0.01);

        // 10 cents abaixo de A4.
        let baixo = note_from_hz(440.0 * 2f32.powf(-10.0 / 1200.0)).unwrap();
        assert!((baixo.cents + 10.0).abs() < 0.5, "{:+.2}", baixo.cents);

        // Fora da faixa (ou lixo) não há nota.
        assert!(note_from_hz(0.0).is_none());
        assert!(note_from_hz(-100.0).is_none());
        assert!(note_from_hz(f32::NAN).is_none());
    }

    /// A publicação entre áudio e UI é um `u64` só: nada de rasgo de `f32`.
    #[test]
    fn leitura_empacota_ida_e_volta() {
        let r = Reading {
            hz: 110.0,
            conf: 0.87,
        };
        assert_eq!(Reading::decode(r.encode()), r);
        assert_eq!(
            Reading::decode(Reading::default().encode()),
            Reading::default()
        );
    }
}
