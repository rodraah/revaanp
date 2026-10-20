//! Cadeia completa: núcleo mono (gate -> pedais (comp -> drive) -> amp(amX) ->
//! EQ -> cab(IR+cortes+room)) + ambiência estéreo (delay -> reverb). Motor amX
//! fixo a 44100 Hz; o chamador reamostra se preciso.
//!
//! O núcleo pode rodar em uma via (padrão, entrada somada) ou duas (modo
//! estéreo: L e R por vias separadas). A ambiência é sempre estéreo e única,
//! então delay/reverb continuam abrindo mesmo com o núcleo em mono.
use crate::amx::Model;
use crate::fx::{Biquad, Comp, Delay, Drive, Gate, Ir, Reverb, Room, RoomSize, SemiEq};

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

/// Núcleo de uma via (mono). No modo estéreo há duas.
pub struct Lane {
    /// Pedais pré-amp (entre o gate e o ganho do amp).
    pub comp: Comp,
    pub drive: Drive,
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
    pub gate: Gate,
}

impl Lane {
    pub fn new() -> Self {
        Self {
            comp: Comp::new(),
            drive: Drive::new(),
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
            gate: Gate::default(),
        }
    }

    pub fn reset(&mut self) {
        if let Some(a) = self.amp.as_mut() {
            a.reset();
        }
        self.comp.reset();
        self.drive.reset();
        self.eq.reset();
        self.ir.reset();
        self.cab_lp.reset();
        self.cab_hp.reset();
        self.room.reset();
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

    /// Processa um quadro do núcleo (mono). Ganho/limiter de saída ficam no
    /// [`Chain`], depois da ambiência.
    pub fn process(&mut self, x: f32, u: &UtilParams, cab: &CabParams) -> f32 {
        let mut y = x * 10.0f32.powf(u.input_db / 20.0);
        self.gate.threshold_db = u.gate_thr;
        y = self.gate.process(y);
        // Pedais pré-amp: compressor e drive veem a guitarra depois do gate
        // (o gate limpa o ruído antes de qualquer ganho).
        y = self.comp.process(y);
        y = self.drive.process(y);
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
        y
    }
}

/// Ambiência estéreo (fora do núcleo mono): delay -> reverb.
pub struct Ambience {
    pub delay: Delay,
    pub reverb: Reverb,
}

impl Ambience {
    pub fn new() -> Self {
        Self {
            delay: Delay::new(),
            reverb: Reverb::new(),
        }
    }

    pub fn reset(&mut self) {
        self.delay.reset();
        self.reverb.reset();
    }

    pub fn set_sr(&mut self, sr: f32) {
        self.delay.set_sr(sr);
        self.reverb.set_sr(sr);
    }

    pub fn process(&mut self, l: f32, r: f32) -> (f32, f32) {
        let (l, r) = self.delay.process((l, r));
        self.reverb.process((l, r))
    }
}

/// Cadeia (1 ou 2 vias no núcleo + ambiência estéreo).
pub struct Chain {
    pub lanes: [Lane; 2],
    pub util: UtilParams,
    pub cab: CabParams,
    pub amb: Ambience,
}

impl Chain {
    pub fn new() -> Self {
        Self {
            lanes: [Lane::new(), Lane::new()],
            util: UtilParams::default(),
            cab: CabParams::default(),
            amb: Ambience::new(),
        }
    }

    pub fn reset(&mut self) {
        for l in self.lanes.iter_mut() {
            l.reset();
        }
        self.amb.reset();
    }

    /// Atualiza taxa de amostragem (filtros dependentes). Motor amX segue 44100.
    pub fn set_sr(&mut self, sr: f32) {
        for l in self.lanes.iter_mut() {
            l.comp.set_sr(sr);
            l.drive.set_sr(sr);
            l.eq.update(sr);
            let (lo, hi) = (l.cab_lo, l.cab_hi);
            l.update_cab_filters(lo, hi, sr);
        }
        self.amb.set_sr(sr);
    }

    /// Processa um quadro estéreo.
    pub fn process(&mut self, l: f32, r: f32) -> (f32, f32) {
        let (a, b) = if self.util.stereo {
            let a = self.lanes[0].process(l, &self.util, &self.cab);
            let b = self.lanes[1].process(r, &self.util, &self.cab);
            (a, b)
        } else {
            let y = self.lanes[0].process(0.5 * (l + r), &self.util, &self.cab);
            (y, y)
        };
        let (a, b) = self.amb.process(a, b);
        let g = 10.0f32.powf(self.util.output_db / 20.0);
        ((a * g).tanh(), (b * g).tanh())
    }
}
