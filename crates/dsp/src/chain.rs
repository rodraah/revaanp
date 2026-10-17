//! Cadeia completa: gate -> amp(amX) -> EQ -> cab(IR+room) -> delay -> reverb.
//! Motor amX fixo a 44100 Hz; o chamador reamostra se preciso.
use crate::amx::Model;
use crate::fx::{Biquad, Delay, Gate, Ir, Reverb, Room, RoomSize, SemiEq};

/// Parâmetros de utilidade (barra inferior). gate_thr em dB (-80 = off).
#[derive(Debug, Clone)]
pub struct UtilParams {
    pub input_db: f32,
    pub output_db: f32,
    pub gate_thr: f32,
    pub stereo: bool,
}

impl Default for UtilParams {
    fn default() -> Self {
        Self {
            input_db: 0.0,
            output_db: 0.0,
            gate_thr: -80.0,
            stereo: false,
        }
    }
}

/// Parâmetros do gabinete.
#[derive(Debug, Clone)]
pub struct CabParams {
    pub on: bool,
    pub level_db: f32,
    pub lowcut: f32,
    pub highcut: f32,
    pub room_send: f32,
    pub room_size: RoomSize,
}

impl Default for CabParams {
    fn default() -> Self {
        Self {
            on: true,
            level_db: 0.0,
            lowcut: 0.0,
            highcut: 20000.0,
            room_send: 0.0,
            room_size: RoomSize::Medium,
        }
    }
}

/// Uma via completa (mono). No modo estéreo há duas.
pub struct Lane {
    pub amp: Option<Model>,
    pub amp_on: bool,
    /// Ganho de entrada do módulo amp (dB), antes do modelo amX.
    pub amp_gain_db: f32,
    /// Volume de saída do módulo amp (dB), depois da EQ.
    pub amp_level_db: f32,
    pub eq: SemiEq,
    pub ir: Ir,
    pub ir_level: f32,
    cab_lo: f32,
    cab_hi: f32,
    pub cab_lp: Biquad,
    pub cab_hp: Biquad,
    pub room: Room,
    pub delay: Delay,
    pub reverb: Reverb,
    pub gate: Gate,
}

impl Lane {
    pub fn new() -> Self {
        Self {
            amp: None,
            amp_on: true,
            amp_gain_db: 0.0,
            amp_level_db: 0.0,
            eq: SemiEq::default(),
            ir: Ir::default(),
            ir_level: 1.0,
            cab_lo: 0.0,
            cab_hi: 20000.0,
            cab_lp: Biquad::default(),
            cab_hp: Biquad::default(),
            room: Room::new(),
            delay: Delay::new(),
            reverb: Reverb::new(),
            gate: Gate::default(),
        }
    }

    pub fn reset(&mut self) {
        if let Some(a) = self.amp.as_mut() {
            a.reset();
        }
        self.eq.reset();
        self.ir.reset();
        self.cab_lp.reset();
        self.cab_hp.reset();
        self.room.reset();
        self.delay.reset();
        self.reverb.reset();
        self.gate.reset();
    }

    pub fn update_cab_filters(&mut self, lowcut: f32, highcut: f32, sr: f32) {
        self.cab_lo = lowcut;
        self.cab_hi = highcut;
        if highcut < 20000.0 && highcut > 50.0 {
            self.cab_lp.lowpass(highcut, sr);
        }
        if lowcut > 0.0 {
            self.cab_hp.highpass(lowcut, sr);
        }
        // bypass por ganho unitário quando desligados é feito no process
    }

    pub fn process(&mut self, x: f32, u: &UtilParams, cab: &CabParams, sr: f32) -> f32 {
        let _ = sr;
        let mut y = x * 10.0f32.powf(u.input_db / 20.0);
        self.gate.threshold_db = u.gate_thr;
        y = self.gate.process(y);
        // Ganho do amp antes do modelo (drive) e nível depois da EQ.
        y *= 10.0f32.powf(self.amp_gain_db / 20.0);
        if self.amp_on {
            if let Some(a) = self.amp.as_mut() {
                y = a.process(y);
            }
        }
        y = self.eq.process(y);
        y *= 10.0f32.powf(self.amp_level_db / 20.0);
        if cab.on {
            y = self.ir.process(y);
            if cab.highcut < 20000.0 {
                y = self.cab_lp.process(y);
            }
            if cab.lowcut > 0.0 {
                y = self.cab_hp.process(y);
            }
            y *= 10.0f32.powf(cab.level_db / 20.0) * self.ir_level;
            y += self.room.process(y);
        }
        let (dl, _) = self.delay.process((y, y));
        y = dl;
        y = self.reverb.process(y);
        (y * 10.0f32.powf(u.output_db / 20.0)).tanh()
    }
}

/// Cadeia (1 ou 2 vias).
pub struct Chain {
    pub lanes: [Lane; 2],
    pub util: UtilParams,
    pub cab: CabParams,
}

impl Chain {
    pub fn new() -> Self {
        Self {
            lanes: [Lane::new(), Lane::new()],
            util: UtilParams::default(),
            cab: CabParams::default(),
        }
    }

    pub fn reset(&mut self) {
        for l in self.lanes.iter_mut() {
            l.reset();
        }
    }

    /// Atualiza taxa de amostragem (filtros dependentes). Motor amX segue 44100.
    pub fn set_sr(&mut self, sr: f32) {
        for l in self.lanes.iter_mut() {
            l.eq.update(sr);
            let (lo, hi) = (l.cab_lo, l.cab_hi);
            l.update_cab_filters(lo, hi, sr);
            l.delay.set_sr(sr);
            l.reverb.set_sr(sr);
        }
    }

    /// Processa um quadro. `sr` informa filtros que dependem da taxa.
    pub fn process(&mut self, l: f32, r: f32, sr: f32) -> (f32, f32) {
        if self.util.stereo {
            let a = self.lanes[0].process(l, &self.util, &self.cab, sr);
            let b = self.lanes[1].process(r, &self.util, &self.cab, sr);
            (a, b)
        } else {
            let m = 0.5 * (l + r);
            let y = self.lanes[0].process(m, &self.util, &self.cab, sr);
            (y, y)
        }
    }
}
