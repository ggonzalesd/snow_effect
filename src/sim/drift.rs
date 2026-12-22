//! Motor de CPU: copos con arrastre sobre un manto de altura por columna.
//!
//! El manto respeta un ángulo de reposo: si una columna sobresale demasiado,
//! la nieve resbala a las vecinas. El viento fuerte levanta nieve ya posada.

use super::{DT, Emitter, Env, Frame, STIR_RADIUS, Sim, flake_brightness};
use crate::rng::Rng;
use crate::wind::turbulence;

/// Desnivel máximo estable entre columnas vecinas (tan ≈ 39°).
const REPOSE: f32 = 0.8;
/// Altura media máxima, como fracción de la pantalla.
const MAX_FILL: f32 = 0.45;
/// Tiempo de respuesta de un copo al viento, en segundos.
const DRAG_TIME: f32 = 0.3;
/// Viento a partir del cual se levanta nieve del suelo.
const EROSION_WIND: f32 = 60.0;

struct Flake {
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    fall: f32,
    grains: u32,
}

pub struct Drift {
    w: usize,
    h: usize,
    flakes: Vec<Flake>,
    /// Altura del manto por columna, en subpíxeles.
    heights: Vec<f32>,
    emitter: Emitter,
    rng: Rng,
}

impl Drift {
    pub fn new(w: usize, h: usize, seed: u64) -> Self {
        Self {
            w,
            h,
            flakes: Vec::new(),
            heights: vec![0.0; w],
            emitter: Emitter::new(seed),
            rng: Rng::new(seed ^ 0xD21F),
        }
    }

    /// Nieve total: posada más la que está en el aire.
    pub fn mass(&self) -> f32 {
        let air: u32 = self.flakes.iter().map(|f| f.grains).sum();
        self.heights.iter().sum::<f32>() + air as f32 / 4.0
    }

    pub fn heights(&self) -> &[f32] {
        &self.heights
    }

    fn move_flakes(&mut self, env: &Env) {
        let waves = env.wind.waves();
        let wind = env.wind.horizontal();
        let follow = 1.0 - (-DT / DRAG_TIME).exp();
        let (w, h) = (self.w, self.h as f32);
        let heights = &mut self.heights;
        self.flakes.retain_mut(|f| {
            let (tx, ty) = turbulence(&waves, f.x, f.y);
            f.vx += (wind + tx - f.vx) * follow;
            f.vy += (f.fall + ty - f.vy) * follow;
            if let Some(s) = env.stir {
                let d2 = (f.x - s.x).powi(2) + (f.y - s.y).powi(2);
                if d2 < STIR_RADIUS * STIR_RADIUS {
                    f.vx = s.vx;
                    f.vy = s.vy;
                }
            }
            f.x = wrap(f.x + f.vx * DT, w);
            f.y = (f.y + f.vy * DT).max(-4.0);
            let col = f.x as usize;
            if f.y < h - heights[col] {
                return true;
            }
            heights[col] += f.grains as f32 / 4.0;
            false
        });
    }

    /// Avalanchas: mueve el exceso de pendiente a la columna vecina.
    fn settle(&mut self) {
        for _ in 0..4 {
            for i in 0..self.w {
                let j = (i + 1) % self.w;
                let diff = self.heights[i] - self.heights[j];
                let excess = diff.abs() - REPOSE;
                if excess > 0.0 {
                    let flow = (excess * 0.25).copysign(diff);
                    self.heights[i] -= flow;
                    self.heights[j] += flow;
                }
            }
        }
    }

    /// El viento arranca granos de la superficie y los devuelve al aire.
    fn erode(&mut self, wind: f32) {
        let force = (wind.abs() - EROSION_WIND) / 100.0;
        if force <= 0.0 {
            return;
        }
        let tries = (self.w as f32 * force * 0.05).ceil() as usize;
        for _ in 0..tries {
            let col = (self.rng.unit() * self.w as f32) as usize;
            if self.heights[col] < 1.0 {
                continue;
            }
            self.heights[col] -= 0.25;
            self.flakes.push(Flake {
                x: col as f32 + 0.5,
                y: self.h as f32 - self.heights[col] - 1.5,
                vx: wind * 0.5,
                vy: -self.rng.range(20.0, 60.0),
                fall: 15.0,
                grains: 1,
            });
        }
    }

    /// El ratón cava en el manto y lanza lo que saca.
    fn dig(&mut self, env: &Env) {
        let Some(s) = env.stir else { return };
        let r = STIR_RADIUS as i32;
        for dx in -r..=r {
            let col = (s.x as i32 + dx).rem_euclid(self.w as i32) as usize;
            let reach = ((r * r - dx * dx) as f32).sqrt();
            let keep = (self.h as f32 - s.y - reach).max(0.0);
            let mut quarters = ((self.heights[col] - keep).max(0.0) * 4.0).min(8.0) as u32;
            self.heights[col] -= quarters as f32 / 4.0;
            while quarters > 0 {
                let grains = quarters.min(4);
                quarters -= grains;
                self.flakes.push(Flake {
                    x: col as f32 + 0.5,
                    y: self.h as f32 - self.heights[col] - 1.5,
                    vx: s.vx * 0.6 + self.rng.range(-15.0, 15.0),
                    vy: s.vy * 0.6 - self.rng.range(20.0, 70.0),
                    fall: 20.0,
                    grains,
                });
            }
        }
    }

    /// Al llegar al tope, el manto se asienta en vez de tapar la pantalla.
    fn compact(&mut self) {
        let max = MAX_FILL * self.h as f32 * self.w as f32;
        let total: f32 = self.heights.iter().sum();
        if total > max {
            self.heights.iter_mut().for_each(|h| *h *= max / total);
        }
    }
}

fn wrap(x: f32, w: usize) -> f32 {
    let x = x.rem_euclid(w as f32);
    // `rem_euclid` puede redondear hasta el propio divisor.
    if x >= w as f32 { 0.0 } else { x }
}

impl Sim for Drift {
    fn name(&self) -> String {
        "drift · CPU".into()
    }

    fn resize(&mut self, w: usize, h: usize) {
        let dy = h as f32 - self.h as f32;
        self.flakes.retain_mut(|f| {
            f.y += dy;
            f.x < w as f32 && f.y > -4.0
        });
        self.heights.resize(w, 0.0);
        (self.w, self.h) = (w, h);
    }

    fn step(&mut self, env: &Env) {
        for s in self.emitter.emit(self.w, env.intensity) {
            self.flakes.push(Flake {
                x: s.x,
                y: -2.0,
                vx: env.wind.horizontal(),
                vy: s.fall,
                fall: s.fall,
                grains: s.grains,
            });
        }
        self.erode(env.wind.horizontal());
        self.dig(env);
        self.move_flakes(env);
        self.settle();
        self.compact();
    }

    fn draw(&mut self, frame: &mut Frame) {
        frame.px.fill(0.0);
        for f in &self.flakes {
            if f.y >= 0.0 && (f.y as usize) < frame.h {
                let px = &mut frame.px[f.y as usize * frame.w + f.x as usize];
                *px = px.max(flake_brightness(f.grains));
            }
        }
        for (col, height) in self.heights.iter().enumerate() {
            let top = frame.h - (height.round() as usize).min(frame.h);
            for y in top..frame.h {
                frame.px[y * frame.w + col] = 2.0;
            }
        }
    }

    fn clear(&mut self) {
        self.flakes.clear();
        self.heights.fill(0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wind::Wind;

    fn env(wind: f32, intensity: f32) -> Env {
        Env {
            wind: Wind::new(wind),
            intensity,
            stir: None,
        }
    }

    fn run(sim: &mut Drift, env: &mut Env, seconds: f32) {
        for _ in 0..(seconds / DT) as usize {
            env.wind.step(DT);
            sim.step(env);
        }
    }

    #[test]
    fn mass_is_conserved_through_wind_and_digging() {
        let mut sim = Drift::new(120, 80, 1);
        let mut e = env(20.0, 2.0);
        run(&mut sim, &mut e, 30.0);
        e.intensity = 0.0;
        e.wind.gust();
        e.stir = Some(crate::sim::Stir {
            x: 2.0,
            y: 76.0,
            vx: 50.0,
            vy: -40.0,
        });
        let before = sim.mass();
        assert!(before > 100.0);
        run(&mut sim, &mut e, 5.0);
        assert!((sim.mass() - before).abs() < before * 1e-3);
    }

    #[test]
    fn a_tower_collapses_to_the_angle_of_repose() {
        let mut sim = Drift::new(100, 100, 1);
        sim.heights[0] = 90.0;
        run(&mut sim, &mut env(0.0, 0.0), 60.0);
        for i in 0..100 {
            let step = (sim.heights[i] - sim.heights[(i + 1) % 100]).abs();
            assert!(step < REPOSE + 0.05, "pendiente {step} en {i}");
        }
        assert!((sim.mass() - 90.0).abs() < 0.1);
        assert!(sim.heights[0] > 5.0, "debe quedar un montículo");
    }

    #[test]
    fn snow_never_fills_the_screen() {
        let mut sim = Drift::new(40, 24, 3);
        run(&mut sim, &mut env(0.0, 20.0), 60.0);
        let mean = sim.heights.iter().sum::<f32>() / 40.0;
        assert!((mean - MAX_FILL * 24.0).abs() < 0.5);
    }

    #[test]
    fn survives_resizing_down_to_one_cell() {
        let mut sim = Drift::new(80, 96, 4);
        let mut e = env(150.0, 5.0);
        for (w, h) in [(80, 96), (2, 4), (300, 40), (10, 200)] {
            sim.resize(w, h);
            run(&mut sim, &mut e, 3.0);
            sim.draw(&mut Frame::new(w, h));
        }
    }
}
