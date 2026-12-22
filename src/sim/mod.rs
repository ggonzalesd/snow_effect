//! Motores de simulación intercambiables.

pub mod drift;
#[cfg(feature = "gpu")]
pub mod mpm;

use crate::rng::Rng;
use crate::wind::Wind;

/// Paso de tiempo fijo de todas las simulaciones.
pub const DT: f32 = 1.0 / 60.0;

/// Copos por segundo y por columna de subpíxeles con intensidad 1.
const FLAKES_PER_COLUMN: f32 = 0.25;

/// Imagen en subpíxeles. Cada valor es:
/// `0` vacío, `(0, 1]` copo en el aire (brillo), `(1, 2]` nieve posada.
pub struct Frame {
    pub w: usize,
    pub h: usize,
    pub px: Vec<f32>,
}

impl Frame {
    pub fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            px: vec![0.0; w * h],
        }
    }
}

/// Arrastre del ratón, en subpíxeles y subpíxeles/s.
#[derive(Clone, Copy)]
pub struct Stir {
    pub x: f32,
    pub y: f32,
    pub vx: f32,
    pub vy: f32,
}

pub const STIR_RADIUS: f32 = 9.0;

pub struct Env {
    pub wind: Wind,
    /// Multiplicador de copos emitidos.
    pub intensity: f32,
    pub stir: Option<Stir>,
}

pub trait Sim {
    fn name(&self) -> String;
    /// Cambia el tamaño conservando la nieve; el suelo sigue siendo el suelo.
    fn resize(&mut self, w: usize, h: usize);
    fn step(&mut self, env: &Env);
    fn draw(&mut self, frame: &mut Frame);
    fn clear(&mut self);
}

/// Decide cuántos copos nacen en cada paso y cómo son.
struct Emitter {
    rng: Rng,
    pending: f32,
}

struct Seed {
    x: f32,
    /// Tamaño: subpíxeles de nieve que aporta, por cuatro (1 a 6).
    grains: u32,
    /// Velocidad terminal en subpíxeles/s.
    fall: f32,
}

impl Emitter {
    fn new(seed: u64) -> Self {
        Self {
            rng: Rng::new(seed),
            pending: 0.0,
        }
    }

    fn emit(&mut self, w: usize, intensity: f32) -> Vec<Seed> {
        self.pending += FLAKES_PER_COLUMN * w as f32 * intensity * DT;
        let n = self.pending as usize;
        self.pending -= n as f32;
        (0..n)
            .map(|_| {
                let grains = 1 + (self.rng.unit() * 6.0) as u32;
                Seed {
                    x: self.rng.range(0.0, w as f32),
                    grains,
                    // Los copos grandes caen más rápido.
                    fall: 14.0 + 3.0 * grains as f32 + self.rng.range(-3.0, 3.0),
                }
            })
            .collect()
    }
}

/// Brillo de un copo según su tamaño: los pequeños parecen lejanos.
fn flake_brightness(grains: u32) -> f32 {
    0.4 + 0.1 * grains as f32
}
