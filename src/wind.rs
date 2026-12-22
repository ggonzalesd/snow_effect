//! Viento: una componente horizontal con ráfagas más turbulencia sin divergencia.
//!
//! La turbulencia es el rotacional de una función de corriente (suma de
//! senos), así que arremolina los copos sin amontonarlos artificialmente.
//! `mpm.wgsl` evalúa la misma fórmula con los parámetros de [`Wind::waves`].

use std::f64::consts::TAU;

/// (kx, ky, amplitud, frecuencia angular)
const WAVES: [(f32, f32, f32, f64); 3] = [
    (0.045, 0.031, 90.0, 0.7),
    (-0.083, 0.059, 45.0, 1.1),
    (0.121, 0.143, 18.0, 1.9),
];

pub struct Wind {
    /// Viento sostenido en subpíxeles/s; positivo hacia la derecha.
    pub base: f32,
    impulse: f32,
    time: f64,
}

impl Wind {
    pub fn new(base: f32) -> Self {
        Self {
            base,
            impulse: 0.0,
            time: 0.0,
        }
    }

    pub fn step(&mut self, dt: f32) {
        self.time += dt as f64;
        self.impulse *= (-dt / 1.5).exp();
    }

    /// Ráfaga puntual en la dirección actual del viento.
    pub fn gust(&mut self) {
        let dir = if self.base < 0.0 { -1.0 } else { 1.0 };
        self.impulse = (self.impulse + dir * 140.0).clamp(-280.0, 280.0);
    }

    /// Componente horizontal común a toda la pantalla.
    pub fn horizontal(&self) -> f32 {
        let t = self.time;
        let lull = (0.6 * (t * 0.31).sin() + 0.4 * (t * 0.83 + 1.3).sin()) as f32;
        self.base * (1.0 + 0.6 * lull) + self.impulse
    }

    /// Ondas `[kx, ky, amplitud, fase]`; la fase se reduce a `[0, 2π)` en f64
    /// para no perder precisión tras horas de ejecución.
    pub fn waves(&self) -> [[f32; 4]; 3] {
        WAVES.map(|(kx, ky, amp, freq)| [kx, ky, amp, ((self.time * freq) % TAU) as f32])
    }
}

/// Velocidad turbulenta en un punto: (∂ψ/∂y, −∂ψ/∂x) con ψ = Σ A·sin(k·p + φ).
pub fn turbulence(waves: &[[f32; 4]; 3], x: f32, y: f32) -> (f32, f32) {
    waves
        .iter()
        .fold((0.0, 0.0), |(u, v), &[kx, ky, amp, phase]| {
            let c = amp * (kx * x + ky * y + phase).cos();
            (u + c * ky, v - c * kx)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turbulence_has_no_divergence() {
        let mut wind = Wind::new(0.0);
        wind.step(12.3);
        let waves = wind.waves();
        let e = 0.05;
        for i in 0..100 {
            let (x, y) = (i as f32 * 3.7, i as f32 * 1.9);
            let du = turbulence(&waves, x + e, y).0 - turbulence(&waves, x - e, y).0;
            let dv = turbulence(&waves, x, y + e).1 - turbulence(&waves, x, y - e).1;
            assert!(((du + dv) / (2.0 * e)).abs() < 0.01);
        }
    }

    #[test]
    fn gust_follows_wind_and_fades() {
        let mut wind = Wind::new(-10.0);
        wind.gust();
        assert!(wind.horizontal() < -100.0);
        (0..600).for_each(|_| wind.step(1.0 / 60.0));
        assert!(wind.horizontal().abs() < 20.0);
    }
}
