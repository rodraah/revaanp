//! Motor amX (ANN) portado 1:1 de `anndsp.c` (RE de AnnLab.exe).
//! Gerações AM2/AM3/AM4/AM5, arquivos legacy + crus + LMT estrutural.
//! O header de 60 B do `.amXData` é lido e validado (ver `Header`).
//! Nativo a 44100 Hz. Sem dependências externas.
use crate::fx::SemiEq;
use crate::ENGINE_SR;
use std::fmt;

const C_LN2: f32 = f32::from_bits(0x3f317218);
const C_2: f32 = 2.0;
const C_ENV: f32 = f32::from_bits(0xc184e08b); // -16.6096401
const C_OUTG: f32 = f32::from_bits(0x24e69595); // 1e-16 (só warmup!)
const C_K: f32 = f32::from_bits(0x3a6de156);
const C_B0: f32 = f32::from_bits(0x3f7fe8aa);
const C_B1: f32 = f32::from_bits(0xbf7fe8aa);
const C_B2: f32 = f32::from_bits(0xbf7fd155);
const LMT_MARK: u32 = 0x0054_4D4C; // "LMT\0"

const MAGIC_AM2: u32 = 0x0032_4D41;
const MAGIC_AM3: u32 = 0x0033_4D41;
const MAGIC_AM4: u32 = 0x0034_4D41;
const MAGIC_AM5: u32 = 0x0035_4D41;

const AM2_AM3_PAYLOAD: usize = 1536;
const AM4_PAYLOAD: usize = 1952;
const AM5_MIN_PAYLOAD: usize = 2976;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gen {
    Am2,
    Am3,
    Am4,
    Am5,
}

/// Header de 60 B do container `.amXData` (60 B + payload f32 LE).
///
/// Layout derivado do `am2manager` (Apache-2.0) e da spec de engenharia
/// reversa do BlackBox: magic (4), nome (14), mix/level/gain_max/gain_min,
/// reservado (2) e três bandas de EQ `(freq, gain_min, gain_max)` (36).
#[derive(Debug, Clone, PartialEq)]
pub struct Header {
    /// `false` para o header sintético de um payload cru (sem `.amXData`).
    pub present: bool,
    pub name: [u8; 14],
    pub mix: u8,
    pub level: u8,
    pub gain_max: u8,
    pub gain_min: u8,
    /// Três bandas: `(freq, gain_min, gain_max)` por banda.
    pub bands: [f32; 9],
    pub warnings: Vec<HeaderWarning>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderWarning {
    /// Mágica danificada (ex.: `00 00 32 00` do `am2converter`).
    RepairedMagic,
    /// Nome vazio (a UI normalmente usa o nome do arquivo).
    EmptyName,
    /// Nome sem NUL/ASCII imprimível; foi sanitizado para vazio.
    InvalidName,
    /// Bytes não-zero depois do terminador do nome.
    NameTrailingBytes,
    /// A faixa de ganho da banda (1-based) não inclui 0 dB.
    EqRangeDoesNotBracketZero(usize),
    /// As três frequências de EQ não estão em ordem crescente.
    EqFrequenciesNotAscending,
    /// O bloco de runtime `LMT` está presente.
    LmtPresent,
}

impl Default for Header {
    fn default() -> Self {
        Self {
            present: false,
            name: [0; 14],
            mix: 100,
            level: 100,
            gain_max: 60,
            gain_min: 30,
            bands: [100.0, -6.0, 6.0, 1000.0, -6.0, 6.0, 4000.0, -6.0, 6.0],
            warnings: Vec::new(),
        }
    }
}

impl Header {
    /// Nome embutido, cortado no primeiro NUL.
    pub fn name_str(&self) -> &str {
        let end = self
            .name
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(self.name.len());
        std::str::from_utf8(&self.name[..end]).unwrap_or("")
    }

    pub fn magic_repaired(&self) -> bool {
        self.warnings.contains(&HeaderWarning::RepairedMagic)
    }

    /// Correção de EQ derivada do header.
    ///
    /// Se todas as bandas são simétricas (`min == -max`), o EQ já está
    /// equilibrado e não há correção (`None`). Caso contrário, devolve
    /// `[freq_low, gain_low, freq_mid, gain_mid, freq_high, gain_high]`,
    /// aplicando o centro de cada faixa como timbre de referência.
    pub fn eq_correction(&self) -> Option<[f32; 6]> {
        if !self.present {
            return None;
        }
        let mut any_asymmetric = false;
        let mut out = [0.0f32; 6];
        for band in 0..3 {
            let freq = self.bands[3 * band];
            let min = self.bands[3 * band + 1];
            let max = self.bands[3 * band + 2];
            if (min + max).abs() > 0.01 {
                any_asymmetric = true;
            }
            out[2 * band] = freq;
            out[2 * band + 1] = 0.5 * (min + max);
        }
        any_asymmetric.then_some(out)
    }

    /// Offset de ganho derivado do centro de `gain_min..gain_max`,
    /// mapeado de 0..100 para -24..+24 dB (50 = 0 dB).
    pub fn gain_correction_db(&self) -> f32 {
        if !self.present {
            return 0.0;
        }
        let mid = 0.5 * (self.gain_min as f32 + self.gain_max as f32);
        (mid - 50.0) * (48.0 / 100.0)
    }

    fn parse(bytes: &[u8], repaired: bool) -> Result<Self, LoadError> {
        let mut name = [0u8; 14];
        name.copy_from_slice(&bytes[4..18]);
        let mut warnings = Vec::new();
        let nul = name.iter().position(|&b| b == 0);
        let valid_name = nul.is_some_and(|nul| {
            name[..nul]
                .iter()
                .all(|&b| (0x20..=0x7e).contains(&b))
        });
        let nul = if valid_name {
            nul.unwrap_or(0)
        } else {
            // Nome é só metadado: sanitiza em vez de recusar a captura.
            name = [0; 14];
            warnings.push(HeaderWarning::InvalidName);
            0
        };

        let mix = bytes[18];
        let level = bytes[19];
        let gain_max = bytes[20];
        let gain_min = bytes[21];
        if mix > 100 {
            return Err(LoadError::BadMix(mix));
        }
        if gain_min > gain_max {
            return Err(LoadError::BadGainRange {
                min: gain_min,
                max: gain_max,
            });
        }
        if bytes[22] != 0 || bytes[23] != 0 {
            return Err(LoadError::BadReserved([bytes[22], bytes[23]]));
        }

        let mut bands = [0.0f32; 9];
        for (i, band) in bands.iter_mut().enumerate() {
            *band = read_f32(bytes, 24 + 4 * i);
        }
        for band in 0..3 {
            let freq = bands[3 * band];
            let min = bands[3 * band + 1];
            let max = bands[3 * band + 2];
            if !freq.is_finite() || freq <= 0.0 || freq >= 22050.0 {
                return Err(LoadError::BadEqFreq {
                    band: band + 1,
                    freq,
                });
            }
            if !min.is_finite() || !max.is_finite() || min > max {
                return Err(LoadError::BadEqRange {
                    band: band + 1,
                    min,
                    max,
                });
            }
        }

        if repaired {
            warnings.push(HeaderWarning::RepairedMagic);
        }
        if valid_name && nul == 0 {
            warnings.push(HeaderWarning::EmptyName);
        }
        if valid_name && name[nul + 1..].iter().any(|&b| b != 0) {
            warnings.push(HeaderWarning::NameTrailingBytes);
        }
        for band in 0..3 {
            if bands[3 * band + 1] > 0.0 || bands[3 * band + 2] < 0.0 {
                warnings.push(HeaderWarning::EqRangeDoesNotBracketZero(band + 1));
            }
        }
        if !(bands[0] < bands[3] && bands[3] < bands[6]) {
            warnings.push(HeaderWarning::EqFrequenciesNotAscending);
        }

        Ok(Self {
            present: true,
            name,
            mix,
            level,
            gain_max,
            gain_min,
            bands,
            warnings,
        })
    }
}

impl fmt::Display for HeaderWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RepairedMagic => write!(f, "mágica corrigida (header danificado)"),
            Self::EmptyName => write!(f, "nome vazio"),
            Self::InvalidName => write!(f, "nome inválido; sanitizado para vazio"),
            Self::NameTrailingBytes => write!(f, "bytes após o terminador do nome"),
            Self::EqRangeDoesNotBracketZero(band) => {
                write!(f, "faixa de ganho da banda {band} não inclui 0 dB")
            }
            Self::EqFrequenciesNotAscending => write!(f, "frequências de EQ fora de ordem"),
            Self::LmtPresent => write!(f, "bloco LMT de runtime presente"),
        }
    }
}

#[derive(Debug, Clone)]
pub enum LoadError {
    TooSmall,
    BadMagic(u32),
    BadSize {
        gen: Gen,
        len: usize,
    },
    BadReserved([u8; 2]),
    BadMix(u8),
    BadGainRange {
        min: u8,
        max: u8,
    },
    BadEqFreq {
        band: usize,
        freq: f32,
    },
    BadEqRange {
        band: usize,
        min: f32,
        max: f32,
    },
    BadPayload {
        index: usize,
    },
    PayloadTooLarge {
        index: usize,
        value: f32,
    },
    LmtIncomplete,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::TooSmall => write!(f, "arquivo pequeno demais"),
            LoadError::BadMagic(m) => write!(f, "mágica inválida ({m:#010x})"),
            LoadError::BadSize { gen, len } => {
                write!(f, "tamanho inválido para {gen:?}: {len} bytes")
            }
            LoadError::BadReserved(r) => {
                write!(f, "reservado diferente de 00 00 ({:02x} {:02x})", r[0], r[1])
            }
            LoadError::BadMix(m) => write!(f, "mix fora de 0..=100 ({m})"),
            LoadError::BadGainRange { min, max } => {
                write!(f, "gain_min ({min}) > gain_max ({max})")
            }
            LoadError::BadEqFreq { band, freq } => {
                write!(f, "frequência inválida na banda {band}: {freq}")
            }
            LoadError::BadEqRange { band, min, max } => {
                write!(f, "faixa de ganho inválida na banda {band}: [{min}, {max}]")
            }
            LoadError::BadPayload { index } => {
                write!(f, "payload não finito no índice {index}")
            }
            LoadError::PayloadTooLarge { index, value } => {
                write!(f, "peso fora de |w| < 1024 no índice {index}: {value}")
            }
            LoadError::LmtIncomplete => write!(f, "bloco LMT incompleto ou inválido"),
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
        if extra {
            // Grupos extras do AM4/AM5, na ordem exata do original:
            // 0x330 -> 0x392, 0x340 -> 0x3A2, ..., 0x380 -> 0x3E2,
            // e o grupo 0x390 vai para o FRET (0x330).
            d[0x392 + i] = getf(f, base + 0x330 + i);
            d[0x3A2 + i] = getf(f, base + 0x340 + i);
            d[0x3B2 + i] = getf(f, base + 0x350 + i);
            d[0x3C2 + i] = getf(f, base + 0x360 + i);
            d[0x3D2 + i] = getf(f, base + 0x370 + i);
            d[0x3E2 + i] = getf(f, base + 0x380 + i);
            d[0x330 + i] = getf(f, base + 0x390 + i);
        } else {
            d[0x330 + i] = getf(f, base + 0x330 + i);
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
    header: Header,
    /// EQ corretivo derivado do header (só quando há faixa assimétrica).
    header_eq: Option<SemiEq>,
    /// Offset de ganho derivado de `gain_min..gain_max`.
    header_gain_db: f32,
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
    fn from_payload(gen: Gen, payload: &[f32], header: Header, raw: &[u8]) -> Self {
        let mut m = Model {
            gen,
            header,
            header_eq: None,
            header_gain_db: 0.0,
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
                apply_lmt(&mut m, raw, 6204);
            }
            Gen::Am4 => {
                // 512-tap FIR + GRU de 928 params + 512-tap FIR.
                // GRU começa no float 512 do payload (0x83c no arquivo =
                // 60 + 4×512); 497 = 512 - 15 contava o header duas vezes.
                lut_build(&mut m.lut, payload, 512, true);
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
                apply_lmt(&mut m, raw, 7868);
            }
            Gen::Am5 => {
                // LUT 1009, FIRB 1952 (offset do LMT ainda não confirmado)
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
                apply_lmt(&mut m, raw, 4096);
            }
        }
        // Sugestões do header: aplica o centro da faixa só quando ela é
        // assimétrica. Faixas simétricas deixam o áudio intacto.
        m.header_gain_db = m.header.gain_correction_db();
        if let Some(c) = m.header.eq_correction() {
            let mut eq = SemiEq::default();
            eq.low_freq = c[0];
            eq.low_gain = c[1];
            eq.mid_freq = c[2];
            eq.mid_gain = c[3];
            eq.high_freq = c[4];
            eq.high_gain = c[5];
            eq.update(ENGINE_SR);
            m.header_eq = Some(eq);
        }
        m
    }

    /// Carrega `.amXData` (header 60 B + payload f32 LE).
    pub fn load_amxdata(bytes: &[u8]) -> Result<Self, LoadError> {
        if bytes.len() < 60 {
            return Err(LoadError::TooSmall);
        }
        let (gen, repaired) = parse_magic(bytes)?;
        let nf = data_payload_floats(gen, bytes.len())?;
        let header = Header::parse(bytes, repaired)?;
        validate_lmt(gen, bytes)?;

        let mut payload = Vec::with_capacity(nf);
        for i in 0..nf {
            let value = read_f32(bytes, 60 + 4 * i);
            validate_weight(value, i)?;
            payload.push(value);
        }
        Ok(Self::from_payload(gen, &payload, header, bytes))
    }

    /// Carrega cru sem header (formato do pedal). Geração explícita.
    pub fn load_raw(bytes: &[u8], gen: Gen) -> Result<Self, LoadError> {
        if bytes.len() < 64 {
            return Err(LoadError::TooSmall);
        }
        let nf = raw_payload_floats(gen, bytes.len())?;
        let mut payload = Vec::with_capacity(nf);
        for i in 0..nf {
            let value = read_f32(bytes, 4 * i);
            validate_weight(value, i)?;
            payload.push(value);
        }
        Ok(Self::from_payload(
            gen,
            &payload,
            Header::default(),
            &[],
        ))
    }

    /// 1 amostra @44100 Hz.
    pub fn process(&mut self, x: f32) -> f32 {
        let x = x * 10.0f32.powf(self.header_gain_db / 20.0);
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
                let core = lut_core(&mut self.lut, ww, self.lutflag);
                // O original guarda o valor CRU do último sample de warmup
                // como DC; só a saída do warmup é multiplicada por C_OUTG.
                self.dc = core;
                core * C_OUTG
            } else {
                // regime: núcleo cru menos DC congelado (SEM o ganho)
                lut_core(&mut self.lut, w, self.lutflag) - self.dc
            }
        } else {
            lut_core(&mut self.lut, w, self.lutflag) - self.dc
        };
        let y = if self.do_tanh { y.tanh() } else { y };
        let y = bq_run(&self.bq_c, &mut self.bq_s, y);
        let y = fir_run(&self.post_h, &mut self.post_s, &mut self.post_p, y);
        if let Some(eq) = self.header_eq.as_mut() {
            eq.process(y)
        } else {
            y
        }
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
        if let Some(eq) = self.header_eq.as_mut() {
            eq.reset();
        }
    }

    pub fn generation(&self) -> Gen {
        self.gen
    }

    pub fn header(&self) -> &Header {
        &self.header
    }

    pub fn name(&self) -> &[u8; 14] {
        &self.header.name
    }

    pub fn name_str(&self) -> &str {
        self.header.name_str()
    }

    pub fn bands(&self) -> &[f32; 9] {
        &self.header.bands
    }

    pub fn mix(&self) -> u8 {
        self.header.mix
    }

    pub fn level(&self) -> u8 {
        self.header.level
    }

    pub fn gain_min(&self) -> u8 {
        self.header.gain_min
    }

    pub fn gain_max(&self) -> u8 {
        self.header.gain_max
    }

    pub fn warnings(&self) -> &[HeaderWarning] {
        &self.header.warnings
    }

    pub fn magic_repaired(&self) -> bool {
        self.header.magic_repaired()
    }

    /// EQ corretivo do header está ativo (alguma faixa assimétrica).
    pub fn header_eq_active(&self) -> bool {
        self.header_eq.is_some()
    }

    /// Offset de ganho aplicado antes do modelo (dB).
    pub fn header_gain_db(&self) -> f32 {
        self.header_gain_db
    }

    pub fn is_lmt(&self) -> bool {
        self.lmt
    }
}

fn parse_magic(bytes: &[u8]) -> Result<(Gen, bool), LoadError> {
    let magic = read_u32(bytes, 0);
    match magic {
        MAGIC_AM2 => Ok((Gen::Am2, false)),
        MAGIC_AM3 => Ok((Gen::Am3, false)),
        MAGIC_AM4 => Ok((Gen::Am4, false)),
        MAGIC_AM5 => Ok((Gen::Am5, false)),
        _ => {
            // Mágica danificada pelo `am2converter` (ex.: `00 00 32 00`):
            // o byte 2 preserva o dígito da geração e o byte 3 é NUL.
            if bytes[3] == 0 && bytes[2].is_ascii_digit() {
                let gen = match bytes.len() {
                    6204 | 6272 => Gen::Am2,
                    7868 | 7936 => Gen::Am4,
                    len if len >= 60 + 4 * AM5_MIN_PAYLOAD => Gen::Am5,
                    _ => return Err(LoadError::BadMagic(magic)),
                };
                Ok((gen, true))
            } else {
                Err(LoadError::BadMagic(magic))
            }
        }
    }
}

fn data_payload_floats(gen: Gen, len: usize) -> Result<usize, LoadError> {
    match gen {
        Gen::Am2 | Gen::Am3 => match len {
            6204 | 6272 => Ok(AM2_AM3_PAYLOAD),
            _ => Err(LoadError::BadSize { gen, len }),
        },
        Gen::Am4 => match len {
            7868 | 7936 => Ok(AM4_PAYLOAD),
            _ => Err(LoadError::BadSize { gen, len }),
        },
        Gen::Am5 => {
            let min = 60 + 4 * AM5_MIN_PAYLOAD;
            if len >= min && (len - 60).is_multiple_of(4) {
                Ok((len - 60) / 4)
            } else {
                Err(LoadError::BadSize { gen, len })
            }
        }
    }
}

fn raw_payload_floats(gen: Gen, len: usize) -> Result<usize, LoadError> {
    match gen {
        Gen::Am2 | Gen::Am3 => {
            if len == 4 * AM2_AM3_PAYLOAD {
                Ok(AM2_AM3_PAYLOAD)
            } else {
                Err(LoadError::BadSize { gen, len })
            }
        }
        Gen::Am4 => {
            if len == 4 * AM4_PAYLOAD {
                Ok(AM4_PAYLOAD)
            } else {
                Err(LoadError::BadSize { gen, len })
            }
        }
        Gen::Am5 => {
            let min = 4 * AM5_MIN_PAYLOAD;
            if len >= min && len.is_multiple_of(4) {
                Ok(len / 4)
            } else {
                Err(LoadError::BadSize { gen, len })
            }
        }
    }
}

fn validate_weight(value: f32, index: usize) -> Result<(), LoadError> {
    if !value.is_finite() {
        return Err(LoadError::BadPayload { index });
    }
    if value.abs() >= 1024.0 {
        return Err(LoadError::PayloadTooLarge { index, value });
    }
    Ok(())
}

fn validate_lmt(gen: Gen, bytes: &[u8]) -> Result<(), LoadError> {
    let offset = match gen {
        Gen::Am2 | Gen::Am3 if bytes.len() == 6272 => Some(6204),
        Gen::Am4 if bytes.len() == 7936 => Some(7868),
        _ => None,
    };
    if let Some(offset) = offset {
        if read_u32(bytes, offset) != LMT_MARK {
            return Err(LoadError::LmtIncomplete);
        }
        for i in 0..16 {
            if !read_f32(bytes, offset + 4 + 4 * i).is_finite() {
                return Err(LoadError::LmtIncomplete);
            }
        }
    }
    Ok(())
}

fn apply_lmt(m: &mut Model, raw: &[u8], offset: usize) {
    if raw.len() < offset + 4 + 4 * 16 || read_u32(raw, offset) != LMT_MARK {
        return;
    }
    let mut bf = [0.0f32; 16];
    for (i, value) in bf.iter_mut().enumerate() {
        *value = read_f32(raw, offset + 4 + 4 * i);
    }
    m.lmt = true;
    m.skip_env = true;
    m.dc = dot16v(&m.lut[0xcc0 / 4..], &bf);
    for (i, value) in bf.iter().enumerate() {
        m.lut[O_DLY + i] = *value;
    }
    m.header.warnings.push(HeaderWarning::LmtPresent);
}

fn dot16v(a: &[f32], b: &[f32]) -> f32 {
    let mut s = a[0xf] * b[0xf] + a[0xe] * b[0xe] + a[1] * b[1] + a[0] * b[0];
    for i in 2..=0xd {
        s += a[i] * b[i];
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn am4_comeca_no_float_512() {
        let mut f = vec![0.0f32; AM4_PAYLOAD];
        for (i, v) in f.iter_mut().enumerate() {
            *v = i as f32;
        }
        // Passa pelo ramo AM4 de `from_payload`: se a base voltar para 497,
        // a primeira matriz lê o fim do FIR pré e estes valores mudam.
        let m = Model::from_payload(Gen::Am4, &f, Header::default(), &[]);
        assert_eq!(m.lut[0], 560.0);
        // O grupo 0x390 do AM4 vai para o FRET (0x330), e o 0x330 antigo
        // alimenta as biases extras da primeira camada (0x392).
        assert_eq!(m.lut[0x330], 1424.0);
        assert_eq!(m.lut[0x392], 1328.0);
        assert_eq!(m.lut[0x3A2], 1344.0);
        assert_eq!(m.lut[0x3E2], 1408.0);
    }
}
