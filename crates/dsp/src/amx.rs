//! Motor amX (ANN) portado 1:1 de `anndsp.c` (RE de AnnLab.exe).
//! Gerações AM2/AM3/AM4/AM5, arquivos legacy + crus + LMT estrutural.
//! Nativo a 44100 Hz. Sem dependências.
use std::fmt;

const C_LN2: f32 = f32::from_bits(0x3f317218);
const C_2: f32 = 2.0;
const C_ENV: f32 = f32::from_bits(0xc184e08b); // -16.6096401
const C_OUTG: f32 = f32::from_bits(0x24e69595); // 1e-16 (só warmup!)
const C_K: f32 = f32::from_bits(0x3a6de156);
const C_B0: f32 = f32::from_bits(0x3f7fe8aa);
const C_B1: f32 = f32::from_bits(0xbf7fe8aa);
const C_B2: f32 = f32::from_bits(0xbf7fd155);
const LMT_MARK: u32 = 0x544D4C; // "LMT"

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gen {
    Am2,
    Am3,
    Am4,
    Am5,
}

#[derive(Debug, Clone)]
pub enum LoadError {
    TooSmall,
    BadMagic(u32),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::TooSmall => write!(f, "arquivo pequeno demais"),
            LoadError::BadMagic(m) => write!(f, "mágica inválida ({:#x})", m),
        }
    }
}

impl std::error::Error for LoadError {}

// dot-17 na ordem exata do binário (1403b4f00): 16,15,1,0,2..14
fn dot17(d: &[f32], ao: usize, bo: usize) -> f32 {
    let a = &d[ao..ao + 17];
    let b = &d[bo..bo + 17];
    let mut s = a[0x10] * b[0x10] + a[0xf] * b[0xf] + a[1] * b[1] + a[0] * b[0];
    for i in 2..=0xe {
        s += a[i] * b[i];
    }
    s
}

// dot-16 na ordem exata (1403b4ff0): 15,14,1,0,2..13
fn dot16(d: &[f32], ao: usize, bo: usize) -> f32 {
    let a = &d[ao..ao + 16];
    let b = &d[bo..bo + 16];
    let mut s = a[0xf] * b[0xf] + a[0xe] * b[0xe] + a[1] * b[1] + a[0] * b[0];
    for i in 2..=0xd {
        s += a[i] * b[i];
    }
    s
}

// banco FIR deslizante (1403b49f0): out[i] = dot_len(hist, coeff+stride*i)
fn fir_bank(
    d: &mut [f32],
    out: usize,
    coeff: usize,
    hist: &[f32; 17],
    len: usize,
    count: usize,
    stride: usize,
) {
    for i in 0..count {
        let mut s = 0.0f32;
        for j in 0..len {
            s += hist[j] * d[coeff + stride * i + j];
        }
        d[out + i] = s;
    }
}

#[inline]
fn sig01(v: f32) -> f32 {
    ((v * 0.5).tanh() + 1.0) * 0.5
}

// asinh via log2/sqrt como no binário
fn x_asinh(x: f32) -> f32 {
    let r = (x * x + 1.0).sqrt();
    if (x.to_bits() & 0x8000_0000) == 0 {
        (r + x).log2() * C_LN2
    } else {
        (r - x).log2() * (-C_LN2)
    }
}

// offsets do núcleo em floats (bytes/4 do original)
const O_HIST: usize = 0xdc0 / 4; // 17: histórico + x
const O_DLY: usize = 0xe04 / 4; // 16: delay/recorrência
const O_X: usize = 0xe00 / 4;
const O_FRET: usize = 0xcc0 / 4;
const O_NA: usize = 0xd00 / 4; // 9+7
const O_NB: usize = 0xd24 / 4; // 7
const O_NC: usize = 0xd40 / 4; // 10+6
const O_ND: usize = 0xd68 / 4; // 6
const O_NE: usize = 0xd80 / 4; // 10 (sobrepõe states RNN)
const O_NF: usize = 0xda8 / 4; // 6
const O_RNNW: usize = 0xc80 / 4;
const O_RNNS: usize = 0xd80 / 4;
const O_BIAS: usize = 0xec8 / 4;
const LUT_LEN: usize = 0xFC8 / 4;

const D1: [usize; 7] = [
    0x264 / 4,
    0x2a8 / 4,
    0x2ec / 4,
    0x330 / 4,
    0x374 / 4,
    0x3b8 / 4,
    0x3fc / 4,
];
const D2: [usize; 6] = [
    0x6e8 / 4,
    0x72c / 4,
    0x770 / 4,
    0x7b4 / 4,
    0x7f8 / 4,
    0x83c / 4,
];
const D3: [usize; 6] = [
    0xb00 / 4,
    0xb40 / 4,
    0xb80 / 4,
    0xbc0 / 4,
    0xc00 / 4,
    0xc40 / 4,
];

fn getf(f: &[f32], i: usize) -> f32 {
    if i < f.len() {
        f[i]
    } else {
        0.0
    }
}

/// Construtor LUT (1403b4b00). `base` = índice da janela no payload.
/// `extra`: true p/ AM4/AM5 (param_3=1), false p/ AM2/AM3.
/// Janelas verificadas instrução por instrução no assembly.
fn lut_build(d: &mut [f32], f: &[f32], base: usize, extra: bool) {
    for v in d.iter_mut() {
        *v = 0.0;
    }
    for i in 0..16 {
        let l = 17 * i;
        for k in 0..16 {
            d[l + k] = getf(f, base + 0x30 + 16 * i + k);
            d[0x110 + 17 * i + k] = getf(f, base + 0x130 + 16 * i + k);
            d[0x220 + 16 * i + k] = getf(f, base + 0x230 + 16 * i + k);
        }
        d[l + 16] = getf(f, base + i);
        d[0x120 + 17 * i] = getf(f, base + 0x10 + i);
        d[0x320 + i] = getf(f, base + 0x20 + i);
        d[0x330 + i] = getf(f, base + 0x330 + i);
        if extra {
            d[0x3A2 + i] = getf(f, base + 0x340 + i);
            d[0x3B2 + i] = getf(f, base + 0x350 + i);
            d[0x3C2 + i] = getf(f, base + 0x360 + i);
            d[0x3D2 + i] = getf(f, base + 0x370 + i);
            d[0x392 + i] = getf(f, base + 0x390 + i);
            d[0x3E2 + i] = getf(f, base + 0x380 + i);
        }
    }
}

/// Núcleo (1403b3a00). Retorna fRet. `flag` = +0xe44.
fn lut_core(d: &mut [f32], x: f32, flag: bool) -> f32 {
    for i in 0..16 {
        d[O_HIST + i] = d[O_DLY + i];
    }
    d[O_X] = x;
    let mut hist = [0.0f32; 17];
    hist.copy_from_slice(&d[O_HIST..O_HIST + 17]);
    let fret = dot16(d, O_DLY, O_FRET);
    // camada 1: 9 FIR + 7 dots
    fir_bank(d, O_NA, 0, &hist, 17, 9, 17);
    for k in 0..7 {
        d[O_NB + k] = dot17(d, O_HIST, D1[k]);
    }
    if flag {
        for k in 0..9 {
            d[O_NA + k] += d[0x3C2 + k] + d[0x392 + k];
        }
        for k in 0..7 {
            d[O_NB + k] += d[0x3C2 + 9 + k] + d[0x392 + 9 + k];
        }
    }
    for k in 0..16 {
        d[O_NA + k] = sig01(d[O_NA + k]);
    }
    // camada 2: 10 FIR + 6 dots
    fir_bank(d, O_NC, 0x440 / 4, &hist, 17, 10, 17);
    for k in 0..6 {
        d[O_ND + k] = dot17(d, O_HIST, D2[k]);
    }
    if flag {
        for k in 0..10 {
            d[O_NC + k] += d[0x3D2 + k] + d[0x3A2 + k];
        }
        for k in 0..6 {
            d[O_ND + k] += d[0x3D2 + 10 + k] + d[0x3A2 + 10 + k];
        }
    }
    for k in 0..16 {
        d[O_NC + k] = sig01(d[O_NC + k]);
    }
    // camada 3: 10 FIR(len16) + 6 dots(16)
    fir_bank(d, O_NE, 0x880 / 4, &hist, 16, 10, 16);
    for k in 0..6 {
        d[O_NF + k] = dot16(d, O_HIST, D3[k]);
    }
    if flag {
        for k in 0..10 {
            d[O_NE + k] += d[0x3E2 + k];
        }
        for k in 0..6 {
            d[O_NF + k] += d[0x3E2 + 10 + k];
        }
    }
    // RNN 16u (2×8): h=tanh(H1*st + x*W + b); st=h; acc=(acc-h)*leak+h
    for pass in 0..2 {
        let o = pass * 8;
        for k in 0..8 {
            let u = o + k;
            let h = (d[O_NA + u] * d[O_RNNS + u] + x * d[O_RNNW + u] + d[O_BIAS + u]).tanh();
            d[O_RNNS + u] = h;
            let a = d[O_DLY + u];
            d[O_DLY + u] = (a - h) * d[O_NC + u] + h;
        }
    }
    fret
}

fn bq_run(c: &[f32; 3], st: &mut [f32; 2], x: f32) -> f32 {
    let y = x * c[0] + st[0] * c[1] - st[1] * c[2];
    st[0] = x;
    st[1] = y;
    y
}

fn fir_run(h: &[f32], st: &mut Vec<f32>, pos: &mut usize, x: f32) -> f32 {
    if h.is_empty() {
        return x;
    }
    let n = h.len();
    st[*pos] = x;
    *pos = (*pos + 1) % n;
    let mut s = 0.0f32;
    let mut p = *pos;
    for t in h {
        p = if p > 0 { p - 1 } else { n - 1 };
        s += t * st[p];
    }
    s
}

fn read_u32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn read_f32(b: &[u8], o: usize) -> f32 {
    f32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

#[derive(Clone)]
pub struct Model {
    gen: Gen,
    name: [u8; 8],
    bands: [f32; 9],
    lut: Vec<f32>,
    lutflag: bool,
    pre_h: Vec<f32>,
    pre_s: Vec<f32>,
    pre_p: usize,
    post_h: Vec<f32>,
    post_s: Vec<f32>,
    post_p: usize,
    bq_c: [f32; 3],
    bq_s: [f32; 2],
    count: u32,
    dc: f32,
    skip_env: bool,
    do_tanh: bool,
    lmt: bool,
}

impl Model {
    fn from_payload(gen: Gen, payload: &[f32], name: [u8; 8], bands: [f32; 9], raw: &[u8]) -> Self {
        let mut m = Model {
            gen,
            name,
            bands,
            lut: vec![0.0; LUT_LEN],
            lutflag: gen == Gen::Am4 || gen == Gen::Am5,
            pre_h: Vec::new(),
            pre_s: Vec::new(),
            pre_p: 0,
            post_h: Vec::new(),
            post_s: Vec::new(),
            post_p: 0,
            bq_c: [C_B0, C_B1, C_B2],
            bq_s: [0.0; 2],
            count: 0x44e,
            dc: 0.0,
            skip_env: false,
            do_tanh: gen == Gen::Am5,
            lmt: false,
        };
        match gen {
            Gen::Am2 | Gen::Am3 => {
                // janelas em floats do payload: LUT 256, FIRB 1088,
                // SPEC 1344/1408/1472, LMT? byte 6204 do arquivo
                lut_build(&mut m.lut, payload, 256, false);
                let mut taps = [0.0f32; 64];
                for b in [1344usize, 1408, 1472] {
                    for i in 0..64 {
                        taps[i] += getf(payload, b + (63 - i));
                    }
                }
                m.pre_h = taps.to_vec();
                m.pre_s = vec![0.0; 64];
                let mut tb = vec![0.0f32; 256];
                for k in 0..4 {
                    for i in 0..64 {
                        tb[64 * k + i] = getf(payload, 1088 + 64 * k + (63 - i));
                    }
                }
                m.post_h = tb;
                m.post_s = vec![0.0; 256];
                if raw.len() > 6204 + 4 && read_u32(raw, 6204) == LMT_MARK {
                    m.lmt = true;
                    m.skip_env = true;
                    let mut bf = [0.0f32; 16];
                    for i in 0..16 {
                        bf[i] = read_f32(raw, 6208 + 4 * i);
                    }
                    m.dc = dot16v(&m.lut[0xcc0 / 4..], &bf);
                    for i in 0..16 {
                        m.lut[O_DLY + i] = bf[i];
                    }
                }
            }
            Gen::Am4 => {
                // LUT 497, FIRB 1440, LMT? byte 2048 (+bias 2052)
                lut_build(&mut m.lut, payload, 497, true);
                let mut pre = vec![0.0f32; 512];
                for k in 0..8 {
                    for i in 0..64 {
                        pre[64 * k + i] = getf(payload, 64 * k + (63 - i));
                    }
                }
                m.pre_h = pre;
                m.pre_s = vec![0.0; 512];
                let mut post = vec![0.0f32; 512];
                for k in 0..8 {
                    for i in 0..64 {
                        post[64 * k + i] = getf(payload, 1440 + 64 * k + (63 - i));
                    }
                }
                m.post_h = post;
                m.post_s = vec![0.0; 512];
                if raw.len() > 2048 + 4 && read_u32(raw, 2048) == LMT_MARK {
                    m.lmt = true;
                    m.skip_env = true;
                    let mut bf = [0.0f32; 16];
                    for i in 0..16 {
                        bf[i] = read_f32(raw, 2052 + 4 * i);
                    }
                    m.dc = dot16v(&m.lut[0xcc0 / 4..], &bf);
                    for i in 0..16 {
                        m.lut[O_DLY + i] = bf[i];
                    }
                }
            }
            Gen::Am5 => {
                // LUT 1009, FIRB 1952, LMT? byte 4096 (+bias 4100)
                lut_build(&mut m.lut, payload, 1009, true);
                let mut pre = vec![0.0f32; 1024];
                for k in 0..16 {
                    for i in 0..64 {
                        pre[64 * k + i] = getf(payload, 64 * k + (63 - i));
                    }
                }
                m.pre_h = pre;
                m.pre_s = vec![0.0; 1024];
                let mut post = vec![0.0f32; 1024];
                for k in 0..16 {
                    for i in 0..64 {
                        post[64 * k + i] = getf(payload, 1952 + 64 * k + (63 - i));
                    }
                }
                m.post_h = post;
                m.post_s = vec![0.0; 1024];
                if raw.len() > 4096 + 4 && read_u32(raw, 4096) == LMT_MARK {
                    m.lmt = true;
                    m.skip_env = true;
                    let mut bf = [0.0f32; 16];
                    for i in 0..16 {
                        bf[i] = read_f32(raw, 4100 + 4 * i);
                    }
                    m.dc = dot16v(&m.lut[0xcc0 / 4..], &bf);
                    for i in 0..16 {
                        m.lut[O_DLY + i] = bf[i];
                    }
                }
            }
        }
        m
    }

    /// Carrega `.amXData` (header 60 B + payload f32 LE).
    pub fn load_amxdata(bytes: &[u8]) -> Result<Self, LoadError> {
        if bytes.len() < 64 {
            return Err(LoadError::TooSmall);
        }
        let magic = read_u32(bytes, 0);
        let gen = match magic {
            0x324D41 => Gen::Am2,
            0x334D41 => Gen::Am3,
            0x344D41 => Gen::Am4,
            0x354D41 => Gen::Am5,
            m => return Err(LoadError::BadMagic(m)),
        };
        let mut name = [0u8; 8];
        name.copy_from_slice(&bytes[4..12]);
        let mut bands = [0.0f32; 9];
        for i in 0..9 {
            bands[i] = read_f32(bytes, 24 + 4 * i);
        }
        let nf = (bytes.len() - 60) / 4;
        let mut payload = vec![0.0f32; nf];
        for i in 0..nf {
            payload[i] = read_f32(bytes, 60 + 4 * i);
        }
        Ok(Self::from_payload(gen, &payload, name, bands, bytes))
    }

    /// Carrega cru sem header (formato do pedal). Geração explícita.
    pub fn load_raw(bytes: &[u8], gen: Gen) -> Result<Self, LoadError> {
        if bytes.len() < 64 {
            return Err(LoadError::TooSmall);
        }
        let nf = bytes.len() / 4;
        let mut payload = vec![0.0f32; nf];
        for i in 0..nf {
            payload[i] = read_f32(bytes, 4 * i);
        }
        Ok(Self::from_payload(
            gen,
            &payload,
            [0; 8],
            [100.0, -6.0, 6.0, 1000.0, -6.0, 6.0, 4000.0, -6.0, 6.0],
            &[],
        ))
    }

    /// 1 amostra @44100 Hz.
    pub fn process(&mut self, x: f32) -> f32 {
        let v = fir_run(&self.pre_h, &mut self.pre_s, &mut self.pre_p, x);
        let w = match self.gen {
            Gen::Am2 | Gen::Am3 => x_asinh(v),
            _ => v,
        };
        let y = if !self.skip_env {
            if self.count > 0 {
                // warmup: saída atenuada p/ assentar estados (×1e-16)
                let ww = w + C_2.powf((1.0 - self.count as f32 * C_K) * C_ENV);
                self.count -= 1;
                let y = lut_core(&mut self.lut, ww, self.lutflag) * C_OUTG;
                self.dc = y;
                y
            } else {
                // regime: núcleo cru menos DC congelado (SEM o ganho)
                lut_core(&mut self.lut, w, self.lutflag) - self.dc
            }
        } else {
            lut_core(&mut self.lut, w, self.lutflag) - self.dc
        };
        let y = if self.do_tanh { y.tanh() } else { y };
        let y = bq_run(&self.bq_c, &mut self.bq_s, y);
        fir_run(&self.post_h, &mut self.post_s, &mut self.post_p, y)
    }

    pub fn reset(&mut self) {
        for i in 0..16 {
            self.lut[O_HIST + i] = 0.0;
            self.lut[O_DLY + i] = 0.0;
        }
        self.lut[O_X] = 0.0;
        for i in 0..16 {
            self.lut[0xd80 / 4 + i] = 0.0;
        }
        for s in self.pre_s.iter_mut() {
            *s = 0.0;
        }
        for s in self.post_s.iter_mut() {
            *s = 0.0;
        }
        self.pre_p = 0;
        self.post_p = 0;
        self.bq_s = [0.0; 2];
        self.count = 0x44e;
        self.dc = 0.0;
    }

    pub fn generation(&self) -> Gen {
        self.gen
    }

    pub fn name(&self) -> &[u8; 8] {
        &self.name
    }

    pub fn bands(&self) -> &[f32; 9] {
        &self.bands
    }

    pub fn is_lmt(&self) -> bool {
        self.lmt
    }
}

fn dot16v(a: &[f32], b: &[f32]) -> f32 {
    let mut s = a[0xf] * b[0xf] + a[0xe] * b[0xe] + a[1] * b[1] + a[0] * b[0];
    for i in 2..=0xd {
        s += a[i] * b[i];
    }
    s
}
