//! Cadeia completa do amp (portada de `annchain.c` + EQ semi-paramétrica).
//! Tudo a 44100 Hz internos; o chamador reamostra se preciso.

/// Biquad genérico (RBJ cookbook).
#[derive(Debug, Clone)]
pub struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

impl Biquad {
    fn setup(&mut self, b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) {
        self.b0 = b0 / a0;
        self.b1 = b1 / a0;
        self.b2 = b2 / a0;
        self.a1 = a1 / a0;
        self.a2 = a2 / a0;
    }

    pub fn reset(&mut self) {
        self.x1 = 0.0;
        self.x2 = 0.0;
        self.y1 = 0.0;
        self.y2 = 0.0;
    }

    pub fn lowshelf(&mut self, freq: f32, gain_db: f32, sr: f32) {
        self.lowshelf_slope(freq, gain_db, 1.0, sr);
    }

    /// Shelf de graves com inclinação explícita: `1.0` é o mais íngreme;
    /// valores menores espalham a transição (mais suaves, sem "bump").
    pub fn lowshelf_slope(&mut self, freq: f32, gain_db: f32, slope: f32, sr: f32) {
        let a = 10.0f32.powf(gain_db / 40.0);
        let w = 2.0 * std::f32::consts::PI * freq / sr;
        let c = w.cos();
        let s = w.sin();
        let slope = slope.max(0.01);
        let alpha = s / 2.0 * ((a + 1.0 / a) * (1.0 / slope - 1.0) + 2.0).sqrt();
        // O `2*sqrt(A)` faz parte da fórmula do shelf (sem ele o filtro fica
        // com um pico ressonante quando o ganho não é 0 dB).
        let k = 2.0 * a.sqrt() * alpha;
        let b0 = a * (a + 1.0 - (a - 1.0) * c + k);
        let b1 = 2.0 * a * (a - 1.0 - (a + 1.0) * c);
        let b2 = a * (a + 1.0 - (a - 1.0) * c - k);
        let a0 = a + 1.0 + (a - 1.0) * c + k;
        let a1 = -2.0 * (a - 1.0 + (a + 1.0) * c);
        let a2 = a + 1.0 + (a - 1.0) * c - k;
        self.setup(b0, b1, b2, a0, a1, a2);
    }

    pub fn highshelf(&mut self, freq: f32, gain_db: f32, sr: f32) {
        self.highshelf_slope(freq, gain_db, 1.0, sr);
    }

    /// Shelf de agudos com inclinação explícita (ver [`Biquad::lowshelf_slope`]).
    pub fn highshelf_slope(&mut self, freq: f32, gain_db: f32, slope: f32, sr: f32) {
        let a = 10.0f32.powf(gain_db / 40.0);
        let w = 2.0 * std::f32::consts::PI * freq / sr;
        let c = w.cos();
        let s = w.sin();
        let slope = slope.max(0.01);
        let alpha = s / 2.0 * ((a + 1.0 / a) * (1.0 / slope - 1.0) + 2.0).sqrt();
        let k = 2.0 * a.sqrt() * alpha;
        let b0 = a * (a + 1.0 + (a - 1.0) * c + k);
        let b1 = -2.0 * a * (a - 1.0 + (a + 1.0) * c);
        let b2 = a * (a + 1.0 + (a - 1.0) * c - k);
        let a0 = a + 1.0 - (a - 1.0) * c + k;
        let a1 = 2.0 * (a - 1.0 - (a + 1.0) * c);
        let a2 = a + 1.0 - (a - 1.0) * c - k;
        self.setup(b0, b1, b2, a0, a1, a2);
    }

    pub fn peak(&mut self, freq: f32, gain_db: f32, q: f32, sr: f32) {
        let a = 10.0f32.powf(gain_db / 40.0);
        let w = 2.0 * std::f32::consts::PI * freq / sr;
        let c = w.cos();
        let alpha = w.sin() / (2.0 * q);
        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * c;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * c;
        let a2 = 1.0 - alpha / a;
        self.setup(b0, b1, b2, a0, a1, a2);
    }

    pub fn lowpass(&mut self, freq: f32, sr: f32) {
        self.lowpass_q(freq, 1.0, sr);
    }

    /// Low-pass com `Q` explícito. Butterworth de ordem par é a cascata de
    /// seções com Q = 0.5412, 1.3066, … (ver `Drive`).
    pub fn lowpass_q(&mut self, freq: f32, q: f32, sr: f32) {
        let w = 2.0 * std::f32::consts::PI * freq / sr;
        let c = w.cos();
        let alpha = w.sin() / (2.0 * q);
        // RBJ: b0/b2 = (1 - cos)/2 e b1 = 1 - cos (ganho 1 na banda passante).
        let h = 0.5 * (1.0 - c);
        self.setup(h, 2.0 * h, h, 1.0 + alpha, -2.0 * c, 1.0 - alpha);
    }

    pub fn highpass(&mut self, freq: f32, sr: f32) {
        let w = 2.0 * std::f32::consts::PI * freq / sr;
        let c = w.cos();
        let alpha = w.sin() / 2.0;
        // RBJ: b0/b2 = (1 + cos)/2 e b1 = -(1 + cos) (ganho 1 na banda passante).
        let h = 0.5 * (1.0 + c);
        self.setup(h, -2.0 * h, h, 1.0 + alpha, -2.0 * c, 1.0 - alpha);
    }

    pub fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1
            - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }

    /// Ganho (dB) do filtro em `freq` (só em testes: conferir desenho de filtro).
    #[cfg(test)]
    pub fn freq_db(&self, freq: f32, sr: f32) -> f32 {
        let w = 2.0 * std::f32::consts::PI * freq / sr;
        let (c1, s1) = (w.cos(), w.sin());
        let (c2, s2) = ((2.0 * w).cos(), (2.0 * w).sin());
        let nr = self.b0 + self.b1 * c1 + self.b2 * c2;
        let ni = self.b1 * s1 + self.b2 * s2;
        let dr = 1.0 + self.a1 * c1 + self.a2 * c2;
        let di = self.a1 * s1 + self.a2 * s2;
        let num = (nr * nr + ni * ni).sqrt();
        let den = (dr * dr + di * di).sqrt().max(1e-12);
        20.0 * (num / den).log10()
    }
}

impl Default for Biquad {
    fn default() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }
}

/// EQ semi-paramétrica de 3 bandas: low-shelf + peak + high-shelf.
#[derive(Debug, Clone)]
pub struct SemiEq {
    pub low_freq: f32,
    pub low_gain: f32,
    pub mid_freq: f32,
    pub mid_gain: f32,
    pub mid_q: f32,
    pub high_freq: f32,
    pub high_gain: f32,
    ls: Biquad,
    pk: Biquad,
    hs: Biquad,
}

impl Default for SemiEq {
    fn default() -> Self {
        let mut e = Self {
            low_freq: 120.0,
            low_gain: 0.0,
            mid_freq: 800.0,
            mid_gain: 0.0,
            mid_q: 0.7,
            high_freq: 4500.0,
            high_gain: 0.0,
            ls: Biquad::default(),
            pk: Biquad::default(),
            hs: Biquad::default(),
        };
        e.update(44100.0);
        e
    }
}

impl SemiEq {
    /// Inclinação dos shelves de graves/agudos. Menor que 1 = transição mais
    /// larga; o valor máximo (1.0) fica com um "bump" ressonante no corte.
    const SHELF_SLOPE: f32 = 0.5;

    pub fn update(&mut self, sr: f32) {
        self.ls
            .lowshelf_slope(self.low_freq, self.low_gain, Self::SHELF_SLOPE, sr);
        self.pk.peak(self.mid_freq, self.mid_gain, self.mid_q, sr);
        self.hs
            .highshelf_slope(self.high_freq, self.high_gain, Self::SHELF_SLOPE, sr);
    }

    pub fn reset(&mut self) {
        self.ls.reset();
        self.pk.reset();
        self.hs.reset();
    }

    pub fn process(&mut self, x: f32) -> f32 {
        self.hs.process(self.pk.process(self.ls.process(x)))
    }
}

/// Produto interno do convolver.
///
/// `as_chunks` com acumuladores independentes deixa o LLVM vetorizar (FMA) em
/// vez de manter uma cadeia de dependência serial: no teto de
/// [`MAX_IR_TAPS`](crate::MAX_IR_TAPS) é ~5× o laço escalar anterior. A ordem
/// da soma muda, então o resultado difere do ingênuo na casa de 1e-5 absoluto
/// (f32); o resto (`n % 16`) sai no segundo elemento da tupla.
#[inline]
fn dot(a: &[f32], b: &[f32]) -> f32 {
    debug_assert_eq!(a.len(), b.len());
    const N: usize = 16;
    let (ca, ra) = a.as_chunks::<N>();
    let (cb, rb) = b.as_chunks::<N>();
    let mut acc = [0.0f32; N];
    for (x, y) in ca.iter().zip(cb) {
        for k in 0..N {
            acc[k] += x[k] * y[k];
        }
    }
    let mut s = 0.0f32;
    for v in acc {
        s += v;
    }
    for (x, y) in ra.iter().zip(rb) {
        s += x * y;
    }
    s
}

/// Convolver FIR direto (IRs curtos de gabinete).
///
/// Coeficientes guardados na ordem reversa + histórico em buffer duplo: cada
/// amostra é escrita em `w` e `w + n`, então a janela das últimas `n` amostras
/// fica contígua (`buf[w + 1 ..= w + n]`) e o produto interno roda num laço
/// vetorizável, sem índice circular. A cada `n` amostras a metade superior é
/// copiada p/ a inferior (custo amortizado de 1 cópia por amostra).
///
/// O custo é linear em `n`: [`set`](Self::set) descarta o que passar de
/// [`MAX_IR_TAPS`](crate::MAX_IR_TAPS) e a cauda silenciosa.
#[derive(Debug, Clone, Default)]
pub struct Ir {
    /// Taps em ordem reversa (`rh[k] = h[n-1-k]`), alinhados com a janela.
    rh: Vec<f32>,
    /// Histórico duplicado (2n).
    buf: Vec<f32>,
    /// Próximo índice de escrita em `0..n`.
    w: usize,
}

impl Ir {
    pub fn set(&mut self, taps: &[f32]) {
        let taps = &taps[..taps.len().min(crate::MAX_IR_TAPS)];
        let taps = &taps[..crate::trim_ir_tail(taps)];
        self.rh = taps.iter().rev().copied().collect();
        self.buf = vec![0.0; 2 * taps.len()];
        self.w = 0;
    }

    pub fn len(&self) -> usize {
        self.rh.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rh.is_empty()
    }

    pub fn reset(&mut self) {
        for s in self.buf.iter_mut() {
            *s = 0.0;
        }
        self.w = 0;
    }

    pub fn process(&mut self, x: f32) -> f32 {
        let n = self.rh.len();
        if n == 0 {
            return x;
        }
        self.buf[self.w] = x;
        self.buf[self.w + n] = x;
        let s = dot(&self.buf[self.w + 1..self.w + 1 + n], &self.rh);
        self.w += 1;
        if self.w == n {
            self.buf.copy_within(n..2 * n, 0);
            self.w = 0;
        }
        s
    }
}

/// Delay com sincronismo, ping-pong, timbre e tap.
#[derive(Debug, Clone)]
pub struct Delay {
    pub on: bool,
    pub sync: bool, // true = tempo em colcheias do BPM; false = ms livres
    pub pingpong: bool,
    pub time_ms: f32, // modo livre
    pub beats: f32,   // modo sync (em batidas; 1 = semínima)
    pub feedback: f32,
    pub mix: f32,
    pub tone: f32, // 0 = escuro .. 1 = claro (lowpass nas repetições)
    buf_l: Vec<f32>,
    buf_r: Vec<f32>,
    w: usize,
    lp_l: Biquad,
    lp_r: Biquad,
    sr: f32,
    bpm: f32,
}

impl Delay {
    pub fn new() -> Self {
        let mut d = Self {
            on: false,
            sync: false,
            pingpong: false,
            time_ms: 300.0,
            beats: 1.0,
            feedback: 0.3,
            mix: 0.3,
            tone: 0.7,
            buf_l: vec![0.0; 88200],
            buf_r: vec![0.0; 88200],
            w: 0,
            lp_l: Biquad::default(),
            lp_r: Biquad::default(),
            sr: 44100.0,
            bpm: 120.0,
        };
        d.update_tone();
        d
    }

    pub fn set_sr(&mut self, sr: f32) {
        self.sr = sr;
        let n = (sr * 2.0) as usize;
        self.buf_l.resize(n, 0.0);
        self.buf_r.resize(n, 0.0);
        self.w %= n.max(1);
        self.update_tone();
    }

    fn update_tone(&mut self) {
        // 800 Hz .. 12 kHz conforme o timbre
        let f = 800.0 + self.tone * (12000.0 - 800.0);
        self.lp_l.lowpass(f, self.sr);
        self.lp_r.lowpass(f, self.sr);
    }

    pub fn set_tone(&mut self, t: f32) {
        self.tone = t.clamp(0.0, 1.0);
        self.update_tone();
    }

    pub fn set_bpm(&mut self, bpm: f32) {
        if bpm.is_finite() && bpm > 20.0 && bpm < 400.0 {
            self.bpm = bpm;
        }
    }

    fn tap(&self) -> usize {
        let ms = if self.sync {
            60000.0 * self.beats / self.bpm.max(1.0)
        } else {
            self.time_ms
        };
        let mut dt = (ms * self.sr / 1000.0) as usize;
        let n = self.buf_l.len();
        if dt >= n {
            dt = n - 1;
        }
        dt
    }

    pub fn reset(&mut self) {
        for s in self.buf_l.iter_mut() {
            *s = 0.0;
        }
        for s in self.buf_r.iter_mut() {
            *s = 0.0;
        }
        self.w = 0;
        self.lp_l.reset();
        self.lp_r.reset();
    }

    /// Tap tempo: informa instante (em amostras @sr); retorna BPM estimado.
    pub fn tap_tempo(&mut self, now_samples: u64) -> f32 {
        use std::cell::Cell;
        thread_local! {
            static LAST: Cell<u64> = const { Cell::new(0) };
        }
        let last = LAST.get();
        LAST.set(now_samples);
        if last > 0 && now_samples > last {
            let dt = (now_samples - last) as f32 / self.sr;
            if dt > 0.15 && dt < 3.0 {
                self.bpm = 60.0 / dt;
            }
        }
        self.bpm
    }

    /// Processa um quadro estéreo. Retorna (l, r).
    pub fn process(&mut self, x: (f32, f32)) -> (f32, f32) {
        if !self.on {
            return x;
        }
        let n = self.buf_l.len();
        let dt = self.tap();
        let rp = (self.w + n - dt) % n;
        let mut wl = self.buf_l[rp];
        let mut wr = self.buf_r[rp];
        if self.pingpong {
            std::mem::swap(&mut wl, &mut wr);
        }
        wl = self.lp_l.process(wl);
        wr = self.lp_r.process(wr);
        // Ping-pong: a entrada entra só de um lado. Com fonte mono, alimentar os
        // dois buffers deixa-os idênticos e o ping-pong não abre nada.
        let (il, ir) = if self.pingpong {
            (0.5 * (x.0 + x.1), 0.0)
        } else {
            (x.0, x.1)
        };
        self.buf_l[self.w] = il + wl * self.feedback;
        self.buf_r[self.w] = ir + wr * self.feedback;
        self.w = (self.w + 1) % n;
        (
            x.0 * (1.0 - self.mix) + wl * self.mix,
            x.1 * (1.0 - self.mix) + wr * self.mix,
        )
    }
}

/// Reverb Hall/Plate (Schroeder/Freeverb-like) + pré-delay + cortes.
///
/// Estéreo: duas bancadas de combs/allpass, com espalhamento de 23 amostras
/// entre L e R (receita do Freeverb). É o que abre a ambiência mesmo quando a
/// fonte é mono.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoomMode {
    Hall,
    Plate,
}

#[derive(Debug, Clone)]
pub struct Reverb {
    pub on: bool,
    pub mode: RoomMode,
    pub mix: f32,
    pub predelay_ms: f32,
    pub decay: f32, // 0..1 feedback dos combs
    pub lowcut: f32,
    pub highcut: f32,
    /// [canal][comb] e [canal][allpass].
    comb: [[Vec<f32>; 4]; 2],
    ci: [[usize; 4]; 2],
    allp: [[Vec<f32>; 2]; 2],
    ai: [[usize; 2]; 2],
    pre: Vec<f32>,
    pre_w: usize,
    lp: [Biquad; 2],
    hp: [Biquad; 2],
    sr: f32,
}

impl Reverb {
    /// Espalhamento L/R das bancadas (mesmo valor do Freeverb).
    const SPREAD: usize = 23;

    pub fn new() -> Self {
        let mut r = Self {
            on: false,
            mode: RoomMode::Hall,
            mix: 0.2,
            predelay_ms: 0.0,
            decay: 0.84,
            lowcut: 0.0,
            highcut: 20000.0,
            comb: Default::default(),
            ci: [[0; 4]; 2],
            allp: Default::default(),
            ai: [[0; 2]; 2],
            pre: vec![0.0; 2048],
            pre_w: 0,
            lp: [Biquad::default(), Biquad::default()],
            hp: [Biquad::default(), Biquad::default()],
            sr: 44100.0,
        };
        r.setup();
        r
    }

    fn setup(&mut self) {
        // Hall: combs longos; Plate: mais curtos e densos
        let (cl, al): ([usize; 4], [usize; 2]) = match self.mode {
            RoomMode::Hall => ([1116, 1188, 1277, 1356], [556, 441]),
            RoomMode::Plate => ([673, 707, 773, 839], [347, 309]),
        };
        for c in 0..2 {
            let sp = c * Self::SPREAD;
            for i in 0..4 {
                self.comb[c][i] = vec![0.0; cl[i] + sp];
                self.ci[c][i] = 0;
            }
            for i in 0..2 {
                self.allp[c][i] = vec![0.0; al[i] + sp];
                self.ai[c][i] = 0;
            }
        }
        let pn = (250.0 * self.sr / 1000.0) as usize;
        self.pre = vec![0.0; pn.max(1)];
        self.pre_w = 0;
        for c in 0..2 {
            self.lp[c].lowpass(self.highcut.max(100.0), self.sr);
            if self.lowcut > 0.0 {
                self.hp[c].highpass(self.lowcut, self.sr);
            }
        }
    }

    pub fn set_sr(&mut self, sr: f32) {
        self.sr = sr;
        self.setup();
    }

    /// Recalcula só os cortes (sem realocar; seguro p/ chamar todo frame).
    pub fn update_filters(&mut self) {
        for c in 0..2 {
            self.lp[c].lowpass(self.highcut.max(100.0), self.sr);
            if self.lowcut > 0.0 {
                self.hp[c].highpass(self.lowcut, self.sr);
            }
        }
    }

    pub fn reset(&mut self) {
        self.setup();
    }

    /// Processa um quadro estéreo (a soma mono alimenta as duas bancadas).
    pub fn process(&mut self, x: (f32, f32)) -> (f32, f32) {
        if !self.on {
            return x;
        }
        // pré-delay (escreve antes de ler: com 0 ms a amostra sai na hora)
        let m = 0.5 * (x.0 + x.1);
        let pn = self.pre.len();
        let y = if pn > 1 {
            self.pre[self.pre_w] = m;
            let d = ((self.predelay_ms * self.sr / 1000.0) as usize).min(pn - 1);
            let rp = (self.pre_w + pn - d) % pn;
            self.pre_w = (self.pre_w + 1) % pn;
            self.pre[rp]
        } else {
            m
        };
        let mut wet = [0.0f32; 2];
        for c in 0..2 {
            let mut o = 0.0f32;
            for i in 0..4 {
                let n = self.comb[c][i].len();
                let v = self.comb[c][i][self.ci[c][i]];
                self.comb[c][i][self.ci[c][i]] = y + v * self.decay;
                o += v;
                self.ci[c][i] = (self.ci[c][i] + 1) % n;
            }
            for i in 0..2 {
                let n = self.allp[c][i].len();
                let v = self.allp[c][i][self.ai[c][i]];
                let nv = o + v * 0.5;
                self.allp[c][i][self.ai[c][i]] = nv;
                o = v - nv * 0.5;
                self.ai[c][i] = (self.ai[c][i] + 1) % n;
            }
            let mut w = o * 0.25;
            w = self.lp[c].process(w);
            if self.lowcut > 0.0 {
                w = self.hp[c].process(w);
            }
            wet[c] = w;
        }
        (
            x.0 * (1.0 - self.mix) + wet[0] * self.mix,
            x.1 * (1.0 - self.mix) + wet[1] * self.mix,
        )
    }
}

/// Ambiência de sala do Cab (envio + Small/Medium/Large).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoomSize {
    Small,
    Medium,
    Large,
}

#[derive(Debug, Clone)]
pub struct Room {
    pub send: f32, // 0..1
    pub size: RoomSize,
    comb: [Vec<f32>; 3],
    ci: [usize; 3],
}

impl Room {
    pub fn new() -> Self {
        let mut r = Self {
            send: 0.0,
            size: RoomSize::Medium,
            comb: Default::default(),
            ci: [0; 3],
        };
        r.setup();
        r
    }

    fn setup(&mut self) {
        let base: [usize; 3] = match self.size {
            RoomSize::Small => [311, 389, 457],
            RoomSize::Medium => [587, 761, 907],
            RoomSize::Large => [1061, 1297, 1559],
        };
        for i in 0..3 {
            self.comb[i] = vec![0.0; base[i]];
            self.ci[i] = 0;
        }
    }

    pub fn set_size(&mut self, s: RoomSize) {
        self.size = s;
        self.setup();
    }

    pub fn reset(&mut self) {
        self.setup();
    }

    pub fn process(&mut self, x: f32) -> f32 {
        if self.send <= 0.001 {
            return 0.0;
        }
        let fb = 0.72;
        let mut o = 0.0;
        for i in 0..3 {
            let n = self.comb[i].len();
            let v = self.comb[i][self.ci[i]];
            self.comb[i][self.ci[i]] = x + v * fb;
            o += v;
            self.ci[i] = (self.ci[i] + 1) % n;
        }
        o * (1.0 / 3.0) * self.send
    }
}

/// Gate/expansor simples pré-amp. Limiar em dB (-80 = off).
#[derive(Debug, Clone)]
pub struct Gate {
    pub threshold_db: f32,
    env: f32,
}

impl Default for Gate {
    fn default() -> Self {
        Self {
            threshold_db: -80.0,
            env: 0.0,
        }
    }
}

impl Gate {
    pub fn process(&mut self, x: f32) -> f32 {
        if self.threshold_db <= -79.0 {
            return x;
        }
        let thr = 10.0f32.powf(self.threshold_db / 20.0);
        let a = x.abs();
        self.env += (if a > self.env { 0.01 } else { 0.0001 }) * (a - self.env);
        if self.env < thr {
            0.0
        } else {
            x
        }
    }

    pub fn reset(&mut self) {
        self.env = 0.0;
    }
}

/// Compressor de pedal (detector de pico, joelho suave).
///
/// Dois comandos só: `amount` move limiar (−10 → −32 dB) e razão (2:1 → 11:1)
/// juntos, e `level_db` compensa o volume. Attack/release fixos (12/150 ms),
/// que é o comportamento esperado de um comp de guitarra: segura o acorde sem
/// bombear e sem achatar o ataque da palhetada. Metade da compensação de
/// volume é automática, para subir o `amount` não sumir com o sinal.
#[derive(Debug, Clone)]
pub struct Comp {
    pub on: bool,
    /// 0..1 — quantidade de compressão.
    pub amount: f32,
    /// Ganho de compensação (dB) somado ao automático.
    pub level_db: f32,
    env: f32,
    atk: f32,
    rel: f32,
}

impl Comp {
    /// Joelho suave (dB).
    const KNEE: f32 = 6.0;
    /// Tempo de ataque (s).
    const ATTACK: f32 = 0.012;
    /// Tempo de release (s).
    const RELEASE: f32 = 0.150;
    /// log2(10)/20: multiplica dB para cair em potências de 2.
    const DB2: f32 = 0.166_096_4;

    pub fn new() -> Self {
        let mut c = Self {
            on: false,
            amount: 0.35,
            level_db: 0.0,
            env: 0.0,
            atk: 0.0,
            rel: 0.0,
        };
        c.set_sr(44100.0);
        c
    }

    pub fn set_sr(&mut self, sr: f32) {
        self.atk = 1.0 - (-1.0 / (Self::ATTACK * sr)).exp();
        self.rel = 1.0 - (-1.0 / (Self::RELEASE * sr)).exp();
    }

    pub fn reset(&mut self) {
        self.env = 0.0;
    }

    pub fn process(&mut self, x: f32) -> f32 {
        if !self.on {
            return x;
        }
        let a = self.amount.clamp(0.0, 1.0);
        let thr_db = -10.0 - 22.0 * a;
        let ratio = 2.0 + 9.0 * a;
        // Envelope de pico (attack quando sobe, release quando desce).
        let level = x.abs();
        let k = if level > self.env { self.atk } else { self.rel };
        self.env += k * (level - self.env);
        let e_db = 6.020_6 * self.env.max(1e-9).log2();
        let over = e_db - thr_db;
        let slope = 1.0 / ratio - 1.0; // < 0
        let g_db = if over <= -0.5 * Self::KNEE {
            0.0
        } else if over >= 0.5 * Self::KNEE {
            over * slope
        } else {
            slope * (over + 0.5 * Self::KNEE).powi(2) / (2.0 * Self::KNEE)
        };
        // Meia compensação automática; a outra metade fica no `level_db`.
        let auto_db = 0.5 * (-thr_db) * (1.0 - 1.0 / ratio);
        x * ((g_db + auto_db + self.level_db) * Self::DB2).exp2()
    }
}

impl Default for Comp {
    fn default() -> Self {
        Self::new()
    }
}

/// Caráter do drive (controle "Flavour").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Flavour {
    /// Drive transparente, clip simétrico e pouca compressão (estilo Morning
    /// Glory): mantém os graves e o ataque.
    #[default]
    Transparent,
    /// Tube-screamer: corta graves antes do clip e satura o lado negativo
    /// antes do positivo — harmônicos pares e médios na frente.
    Screamer,
}

/// Overdrive com 2× oversampling.
///
/// `ganho → (corte de graves no Screamer) → clip em 2× → timbre (low-pass) →
/// DC block → volume`. O oversampling existe porque clipar a 44.1 kHz gera
/// aliasing audível nas notas agudas; são filtros **IIR**, então não há
/// latência adicionada (só deslocamento de fase), e nada muda no alinhamento
/// com o delay/reverb.
#[derive(Debug, Clone)]
pub struct Drive {
    pub on: bool,
    /// 0..1 — pré-ganho (0 → +18 dB no `Transparent`, +24 dB no `Screamer`).
    pub gain: f32,
    /// 0..1 — timbre (800 Hz → 8 kHz). Mudar exige [`Drive::set_tone`].
    tone: f32,
    pub volume_db: f32,
    pub flavour: Flavour,
    /// Corte de graves suave antes do clip (só no `Screamer`).
    pre_shelf: Biquad,
    /// Corte de graves suave depois do clip (só no `Transparent`).
    post_shelf: Biquad,
    /// Anti-imagem (subida) e anti-alias (descida), em `sr * 2`.
    up: [Biquad; 2],
    down: [Biquad; 2],
    tone_lp: Biquad,
    dc: Biquad,
    sr: f32,
}

impl Drive {
    /// Pré-ganho no máximo do controle (dB). O `Transparent` é um overdrive
    /// de ganho baixo, por isso vai menos longe que o `Screamer`.
    const TRANSPARENT_MAX_GAIN_DB: f32 = 18.0;
    const SCREAMER_MAX_GAIN_DB: f32 = 24.0;
    /// Corte de graves do tube-screamer: um shelf suave no lugar do highpass
    /// de 720 Hz, que tirava corpo demais do som. Inclinação abaixo de 1 para
    /// não deixar a transição com aquele "honk" ressonante nos médios.
    const SCREAMER_SHELF_HZ: f32 = 380.0;
    const SCREAMER_SHELF_DB: f32 = -4.5;
    const SCREAMER_SHELF_SLOPE: f32 = 0.6;
    /// O `Transparent` não filtra antes do clip; só um shelf leve depois, para
    /// não ficar com graves demais.
    const TRANSPARENT_SHELF_HZ: f32 = 120.0;
    const TRANSPARENT_SHELF_DB: f32 = -3.0;
    const TONE_MIN: f32 = 800.0;
    const TONE_MAX: f32 = 8000.0;
    /// Corte dos filtros de oversampling.
    const AA_CUT: f32 = 18000.0;
    /// DC block (o clip assimétrico desloca o sinal).
    const DC_CUT: f32 = 20.0;
    /// Q das seções do Butterworth de 4ª ordem.
    const SECTIONS: [f32; 2] = [0.5412, 1.3066];
    const DB2: f32 = 0.166_096_4;

    pub fn new() -> Self {
        let mut d = Self {
            on: false,
            gain: 0.5,
            tone: 0.6,
            volume_db: 0.0,
            flavour: Flavour::Transparent,
            pre_shelf: Biquad::default(),
            post_shelf: Biquad::default(),
            up: [Biquad::default(), Biquad::default()],
            down: [Biquad::default(), Biquad::default()],
            tone_lp: Biquad::default(),
            dc: Biquad::default(),
            sr: 44100.0,
        };
        d.set_sr(44100.0);
        d
    }

    pub fn set_sr(&mut self, sr: f32) {
        self.sr = sr;
        let osr = sr * 2.0;
        let cut = Self::AA_CUT.min(osr * 0.45);
        for (i, q) in Self::SECTIONS.iter().enumerate() {
            self.up[i].lowpass_q(cut, *q, osr);
            self.down[i].lowpass_q(cut, *q, osr);
        }
        self.update_filters();
    }

    /// Recalcula os filtros de timbre/DC (seguro para chamar todo frame).
    fn update_filters(&mut self) {
        self.pre_shelf.lowshelf_slope(
            Self::SCREAMER_SHELF_HZ,
            Self::SCREAMER_SHELF_DB,
            Self::SCREAMER_SHELF_SLOPE,
            self.sr,
        );
        self.post_shelf.lowshelf(
            Self::TRANSPARENT_SHELF_HZ,
            Self::TRANSPARENT_SHELF_DB,
            self.sr,
        );
        let f = Self::TONE_MIN + self.tone.clamp(0.0, 1.0) * (Self::TONE_MAX - Self::TONE_MIN);
        self.tone_lp
            .lowpass_q(f, std::f32::consts::FRAC_1_SQRT_2, self.sr);
        self.dc.highpass(Self::DC_CUT, self.sr);
    }

    pub fn tone(&self) -> f32 {
        self.tone
    }

    /// Timbre (0 = 800 Hz … 1 = 8 kHz) — recalcula o filtro na hora.
    pub fn set_tone(&mut self, t: f32) {
        let t = t.clamp(0.0, 1.0);
        if t != self.tone {
            self.tone = t;
            self.update_filters();
        }
    }

    pub fn reset(&mut self) {
        self.pre_shelf.reset();
        self.post_shelf.reset();
        for f in self.up.iter_mut().chain(self.down.iter_mut()) {
            f.reset();
        }
        self.tone_lp.reset();
        self.dc.reset();
    }

    pub fn process(&mut self, x: f32) -> f32 {
        if !self.on {
            return x;
        }
        let mut y = x;
        let max_gain_db = match self.flavour {
            Flavour::Transparent => Self::TRANSPARENT_MAX_GAIN_DB,
            Flavour::Screamer => Self::SCREAMER_MAX_GAIN_DB,
        };
        if self.flavour == Flavour::Screamer {
            y = self.pre_shelf.process(y);
        }
        y *= (self.gain.clamp(0.0, 1.0) * max_gain_db * Self::DB2).exp2();
        // 2× para cima: insere um zero e filtra (o fator 2 dobra o nível, que
        // o zero inserido tinha pela metade).
        let a = cascade(&mut self.up, y * 2.0);
        let b = cascade(&mut self.up, 0.0);
        // Filtra as duas amostras (estado do filtro contínuo) e fica com a
        // segunda na decimação.
        let _ = cascade(&mut self.down, clip(a, self.flavour));
        let mut y = cascade(&mut self.down, clip(b, self.flavour));
        y = self.tone_lp.process(y);
        if self.flavour == Flavour::Transparent {
            y = self.post_shelf.process(y);
        }
        y = self.dc.process(y);
        y * (self.volume_db * Self::DB2).exp2()
    }
}

impl Default for Drive {
    fn default() -> Self {
        Self::new()
    }
}

/// Passa por uma cascata de biquads (Butterworth de 4ª ordem, 2 seções).
#[inline]
fn cascade(fs: &mut [Biquad; 2], x: f32) -> f32 {
    let mut y = x;
    for f in fs.iter_mut() {
        y = f.process(y);
    }
    y
}

/// Clip do drive. O `Screamer` é assimétrico de propósito: o lado negativo
/// satura antes, o que gera harmônicos pares (o caráter "válvula").
#[inline]
fn clip(x: f32, flavour: Flavour) -> f32 {
    match flavour {
        Flavour::Transparent => x.tanh(),
        Flavour::Screamer => {
            if x >= 0.0 {
                x.tanh()
            } else {
                0.7 * (x / 0.7).tanh()
            }
        }
    }
}
