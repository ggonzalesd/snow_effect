//! Motor de GPU: orquesta los shaders de `mpm.wgsl`.
//!
//! No necesita ventana: simula con compute shaders y lee de vuelta una imagen
//! de un valor por subpíxel.

use super::{DT, Emitter, Env, Frame, STIR_RADIUS, Sim, flake_brightness};
use crate::rng::Rng;
use bytemuck::{Pod, Zeroable};
use std::num::NonZeroU64;

/// Subpasos por paso de [`DT`]; los limita la velocidad del sonido en la nieve.
const SUBSTEPS: u32 = 20;
const TOP: u32 = 6;
const BOTTOM: u32 = 5;
const WORKGROUP: u32 = 64;
/// Fracción de pantalla que puede llegar a cubrir la nieve posada.
const MAX_FILL: f32 = 0.42;
/// La nieve recién caída es esponjosa: volumen que ocupa respecto al compacto
/// (medido con la prueba `falling_snow_piles_up_at_a_plausible_density`).
const FLUFF: f32 = 1.5;
/// Tope para que una GPU integrada mantenga 60 fps en terminales grandes.
const MAX_PARTICLES: u32 = 250_000;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params {
    waves: [[f32; 4]; 3],
    size: [u32; 2],
    visible_h: u32,
    top: u32,
    stir: [f32; 4],
    stir_radius: f32,
    wind: f32,
    dt: f32,
    shift_y: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Particle {
    pos: [f32; 2],
    vel: [f32; 2],
    c: [f32; 4],
    f: [f32; 4],
    jp: f32,
    rho: f32,
    fall: f32,
    light: f32,
}

/// Buffers cuyo tamaño depende de la pantalla.
struct Screen {
    w: u32,
    h: u32,
    image: wgpu::Buffer,
    readback: wgpu::Buffer,
    bind: wgpu::BindGroup,
}

impl Screen {
    fn grid_h(&self) -> u32 {
        self.h + TOP + BOTTOM
    }
}

pub struct Mpm {
    device: wgpu::Device,
    queue: wgpu::Queue,
    adapter_name: String,
    layout: wgpu::BindGroupLayout,
    params: wgpu::Buffer,
    particles: wgpu::Buffer,
    capacity: u32,
    /// Siguiente hueco del anillo: cuando se llena, los copos nuevos
    /// reemplazan a los más antiguos, que están en el fondo.
    head: u32,
    /// Huecos usados alguna vez; el resto no se procesa.
    used: u32,
    screen: Screen,
    step_particles: wgpu::ComputePipeline,
    step_grid: wgpu::ComputePipeline,
    draw_grid: wgpu::ComputePipeline,
    draw_particles: wgpu::ComputePipeline,
    rebase: wgpu::ComputePipeline,
    emitter: Emitter,
    rng: Rng,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Power {
    Low,
    High,
}

impl Mpm {
    /// Falla si no hay GPU. Los rasterizadores por software (llvmpipe) solo
    /// se aceptan con `allow_software`: son más lentos que el motor de CPU.
    pub fn new(
        w: usize,
        h: usize,
        seed: u64,
        power: Power,
        allow_software: bool,
    ) -> Result<Self, String> {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::VULKAN;
        let instance = wgpu::Instance::new(desc);
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: match power {
                Power::Low => wgpu::PowerPreference::LowPower,
                Power::High => wgpu::PowerPreference::HighPerformance,
            },
            ..Default::default()
        }))
        .map_err(|e| format!("no se encontró una GPU con Vulkan ({e})"))?;
        let info = adapter.get_info();
        if info.device_type == wgpu::DeviceType::Cpu && !allow_software {
            return Err(format!("solo hay Vulkan por software ({})", info.name));
        }
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("snow"),
            required_limits: wgpu::Limits::downlevel_defaults(),
            ..Default::default()
        }))
        .map_err(|e| format!("la GPU rechazó el dispositivo: {e}"))?;

        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("mpm"),
            source: wgpu::ShaderSource::Wgsl(include_str!("mpm.wgsl").into()),
        });
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let storage = wgpu::BufferBindingType::Storage { read_only: false };
        let mut entries = vec![entry(0, wgpu::BufferBindingType::Uniform)];
        entries[0].ty = wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: NonZeroU64::new(size_of::<Params>() as u64),
        };
        entries.extend((1..=4).map(|i| entry(i, storage)));
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mpm"),
            entries: &entries,
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mpm"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let pipeline = |name: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(name),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(name),
                compilation_options: Default::default(),
                cache: None,
            })
        };

        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("params"),
            size: size_of::<Params>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let (w, h) = (w as u32, h as u32);
        let capacity = capacity_for(w, h);
        let particles = particle_buffer(&device, capacity);
        let screen = make_screen(&device, &layout, &params, &particles, w, h);
        Ok(Self {
            step_particles: pipeline("step_particles"),
            step_grid: pipeline("step_grid"),
            draw_grid: pipeline("draw_grid"),
            draw_particles: pipeline("draw_particles"),
            rebase: pipeline("rebase"),
            adapter_name: info.name,
            device,
            queue,
            layout,
            params,
            particles,
            capacity,
            head: 0,
            used: 0,
            screen,
            emitter: Emitter::new(seed),
            rng: Rng::new(seed ^ 0x3B9A),
        })
    }

    fn write_params(&self, env: Option<&Env>, shift_y: f32) {
        let stir = env.and_then(|e| e.stir);
        let params = Params {
            waves: env.map_or([[0.0; 4]; 3], |e| e.wind.waves()),
            size: [self.screen.w, self.screen.grid_h()],
            visible_h: self.screen.h,
            top: TOP,
            stir: stir.map_or([0.0; 4], |s| [s.x, s.y, s.vx, s.vy]),
            stir_radius: if stir.is_some() { STIR_RADIUS } else { 0.0 },
            wind: env.map_or(0.0, |e| e.wind.horizontal()),
            dt: DT / SUBSTEPS as f32,
            shift_y,
        };
        self.queue
            .write_buffer(&self.params, 0, bytemuck::bytes_of(&params));
    }

    /// Ejecuta `passes` en orden, cada uno como (pipeline, elementos).
    fn dispatch(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        passes: &[(&wgpu::ComputePipeline, u32)],
        repeat: u32,
    ) {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_bind_group(0, &self.screen.bind, &[]);
        for _ in 0..repeat {
            for (pipeline, items) in passes {
                pass.set_pipeline(pipeline);
                pass.dispatch_workgroups(items.div_ceil(WORKGROUP), 1, 1);
            }
        }
    }

    fn grid_len(&self) -> u32 {
        self.screen.w * self.screen.grid_h()
    }

    /// Cada copo es un racimo de partículas que cae junto.
    fn spawn(&mut self, env: &Env) {
        let w = self.screen.w as f32;
        for s in self.emitter.emit(self.screen.w as usize, env.intensity) {
            let y = self.rng.range(2.5, 4.0);
            let spread = 0.25 * (s.grains as f32).sqrt();
            let batch: Vec<Particle> = (0..s.grains)
                .map(|_| Particle {
                    pos: [
                        (s.x + self.rng.range(-spread, spread))
                            .rem_euclid(w)
                            .min(w - 1e-3),
                        y + self.rng.range(-spread, spread),
                    ],
                    vel: [env.wind.horizontal(), s.fall],
                    c: [0.0; 4],
                    f: [1.0, 0.0, 0.0, 1.0],
                    jp: 1.0,
                    rho: -1.0,
                    fall: s.fall,
                    light: flake_brightness(s.grains),
                })
                .collect();
            if self.head + s.grains > self.capacity {
                self.head = 0;
            }
            let at = self.head as u64 * size_of::<Particle>() as u64;
            self.queue
                .write_buffer(&self.particles, at, bytemuck::cast_slice(&batch));
            self.head += s.grains;
            self.used = self.used.max(self.head);
        }
    }

    fn read(
        &self,
        src: &wgpu::Buffer,
        dst: &wgpu::Buffer,
        mut encoder: wgpu::CommandEncoder,
    ) -> wgpu::BufferView {
        encoder.copy_buffer_to_buffer(src, 0, dst, 0, dst.size());
        self.queue.submit([encoder.finish()]);
        dst.map_async(wgpu::MapMode::Read, .., |r| r.expect("lectura de la GPU"));
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("la GPU dejó de responder");
        dst.get_mapped_range(..).expect("lectura de la GPU")
    }

    fn encoder(&self) -> wgpu::CommandEncoder {
        self.device.create_command_encoder(&Default::default())
    }
}

fn capacity_for(w: u32, h: u32) -> u32 {
    // Cuatro partículas por subpíxel compacto, más un margen para lo que cae.
    ((w * h) as f32 * 4.0 * MAX_FILL / FLUFF + w as f32 * 16.0).min(MAX_PARTICLES as f32) as u32
}

fn particle_buffer(device: &wgpu::Device, capacity: u32) -> wgpu::Buffer {
    // wgpu inicializa a cero, y jp = 0 significa «no existe».
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("particles"),
        size: capacity as u64 * size_of::<Particle>() as u64,
        usage: wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::COPY_DST
            | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    })
}

fn make_screen(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    params: &wgpu::Buffer,
    particles: &wgpu::Buffer,
    w: u32,
    h: u32,
) -> Screen {
    let buffer = |label, size: u32, usage| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: size as u64,
            usage,
            mapped_at_creation: false,
        })
    };
    let nodes = w * (h + TOP + BOTTOM);
    let accum = buffer("accum", nodes * 12, wgpu::BufferUsages::STORAGE);
    let grid = buffer("nodes", nodes * 16, wgpu::BufferUsages::STORAGE);
    let image = buffer(
        "image",
        w * h * 4,
        wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
    );
    let readback = buffer(
        "readback",
        w * h * 4,
        wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
    );
    let bound = [params, particles, &accum, &grid, &image];
    let entries: Vec<_> = (0..)
        .zip(bound)
        .map(|(binding, b)| wgpu::BindGroupEntry {
            binding,
            resource: b.as_entire_binding(),
        })
        .collect();
    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("mpm"),
        layout,
        entries: &entries,
    });
    Screen {
        w,
        h,
        image,
        readback,
        bind,
    }
}

impl Sim for Mpm {
    fn name(&self) -> String {
        format!("mpm · {}", self.adapter_name)
    }

    fn resize(&mut self, w: usize, h: usize) {
        let (w, h) = (w as u32, h as u32);
        if (w, h) == (self.screen.w, self.screen.h) {
            return;
        }
        let shift = h as f32 - self.screen.h as f32;
        let capacity = capacity_for(w, h);
        if capacity != self.capacity {
            // Conserva las partículas más recientes, desenrollando el anillo.
            let size = size_of::<Particle>() as u64;
            let new = particle_buffer(&self.device, capacity);
            let mut encoder = self.encoder();
            let recent = self.head.min(capacity);
            let older = (capacity - recent).min(self.used.saturating_sub(self.head));
            if older > 0 {
                let from = (self.used - older) as u64 * size;
                encoder.copy_buffer_to_buffer(&self.particles, from, &new, 0, older as u64 * size);
            }
            if recent > 0 {
                let from = (self.head - recent) as u64 * size;
                encoder.copy_buffer_to_buffer(
                    &self.particles,
                    from,
                    &new,
                    older as u64 * size,
                    recent as u64 * size,
                );
            }
            self.queue.submit([encoder.finish()]);
            self.particles = new;
            self.capacity = capacity;
            self.used = older + recent;
            self.head = self.used % capacity;
        }
        self.screen = make_screen(
            &self.device,
            &self.layout,
            &self.params,
            &self.particles,
            w,
            h,
        );
        self.write_params(None, shift);
        let mut encoder = self.encoder();
        self.dispatch(&mut encoder, &[(&self.rebase, self.used)], 1);
        self.queue.submit([encoder.finish()]);
    }

    fn step(&mut self, env: &Env) {
        self.spawn(env);
        self.write_params(Some(env), 0.0);
        let mut encoder = self.encoder();
        let passes = [
            (&self.step_particles, self.used),
            (&self.step_grid, self.grid_len()),
        ];
        self.dispatch(&mut encoder, &passes, SUBSTEPS);
        self.queue.submit([encoder.finish()]);
    }

    fn draw(&mut self, frame: &mut Frame) {
        let mut encoder = self.encoder();
        let passes = [
            (&self.draw_grid, self.screen.w * self.screen.h),
            (&self.draw_particles, self.used),
        ];
        self.dispatch(&mut encoder, &passes, 1);
        let view = self.read(&self.screen.image, &self.screen.readback, encoder);
        for (px, v) in frame
            .px
            .iter_mut()
            .zip(bytemuck::cast_slice::<u8, u32>(&view))
        {
            *px = *v as f32 / 65536.0;
        }
        drop(view);
        self.screen.readback.unmap();
    }

    fn clear(&mut self) {
        let mut encoder = self.encoder();
        encoder.clear_buffer(&self.particles, 0, None);
        self.queue.submit([encoder.finish()]);
        self.head = 0;
        self.used = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wind::Wind;

    /// `None` en máquinas sin Vulkan: las pruebas de GPU se omiten con aviso,
    /// salvo con `SNOW_REQUIRE_GPU` (en CI), para que no pasen en falso.
    fn sim(w: usize, h: usize) -> Option<Mpm> {
        match Mpm::new(w, h, 7, Power::Low, true) {
            Ok(sim) => Some(sim),
            Err(e) if std::env::var_os("SNOW_REQUIRE_GPU").is_some() => panic!("{e}"),
            Err(e) => {
                eprintln!("OMITIDA: {e}");
                None
            }
        }
    }

    fn alive(sim: &Mpm) -> Vec<Particle> {
        let dst = sim.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: sim.particles.size(),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let view = sim.read(&sim.particles, &dst, sim.encoder());
        let all: Vec<Particle> = bytemuck::cast_slice(&view).to_vec();
        all.into_iter().filter(|p| p.jp != 0.0).collect()
    }

    /// Coloca un bloque de nieve apoyado en el suelo.
    fn place_block(sim: &mut Mpm, x0: f32, width: usize, height: usize) {
        let floor = (sim.screen.h + TOP) as f32 - 0.5;
        let block: Vec<Particle> = (0..width * height * 4)
            .map(|i| {
                let (col, row) = (i % (width * 2), i / (width * 2));
                Particle {
                    pos: [x0 + col as f32 * 0.5, floor - row as f32 * 0.5],
                    vel: [0.0; 2],
                    c: [0.0; 4],
                    f: [1.0, 0.0, 0.0, 1.0],
                    jp: 1.0,
                    rho: -1.0,
                    fall: 20.0,
                    light: 1.0,
                }
            })
            .collect();
        assert!(block.len() as u32 <= sim.capacity);
        sim.queue
            .write_buffer(&sim.particles, 0, bytemuck::cast_slice(&block));
        sim.head = block.len() as u32;
        sim.used = sim.head;
    }

    fn run(sim: &mut Mpm, env: &mut Env, seconds: f32) {
        for _ in 0..(seconds / DT) as usize {
            env.wind.step(DT);
            sim.step(env);
        }
    }

    fn env(wind: f32, intensity: f32) -> Env {
        Env {
            wind: Wind::new(wind),
            intensity,
            stir: None,
        }
    }

    #[test]
    fn a_block_stands_without_exploding_or_vanishing() {
        let Some(mut sim) = sim(120, 80) else { return };
        place_block(&mut sim, 40.0, 40, 24);
        run(&mut sim, &mut env(0.0, 0.0), 5.0);
        let ps = alive(&sim);
        assert_eq!(ps.len(), 40 * 24 * 4);
        assert!(
            ps.iter()
                .all(|p| p.pos.iter().chain(&p.vel).all(|v| v.is_finite()))
        );
        let speed = ps.iter().map(|p| p.vel[0].hypot(p.vel[1])).sum::<f32>() / ps.len() as f32;
        assert!(speed < 3.0, "no reposa: {speed}");
        let floor = (sim.screen.h + TOP) as f32;
        let mean = ps.iter().map(|p| floor - p.pos[1]).sum::<f32>() / ps.len() as f32;
        // La altura media de un bloque de 24 es 12; la nieve se compacta algo.
        assert!((7.0..13.0).contains(&mean), "altura media {mean}");
    }

    #[test]
    fn falling_snow_piles_up_at_a_plausible_density() {
        let Some(mut sim) = sim(80, 80) else { return };
        let mut e = env(8.0, 8.0);
        run(&mut sim, &mut e, 20.0);
        e.intensity = 0.0;
        run(&mut sim, &mut e, 12.0);
        let mut frame = Frame::new(80, 80);
        sim.draw(&mut frame);
        let solid = frame.px.iter().filter(|p| **p > 1.0).count() as f32;
        let ideal = alive(&sim).len() as f32 / 4.0;
        assert!(ideal > 1000.0);
        let ratio = solid / ideal;
        assert!(
            (ratio - FLUFF).abs() < 0.3,
            "ocupa {ratio} veces lo compacto"
        );
    }

    #[test]
    fn a_full_ring_keeps_the_sky_open() {
        let Some(mut sim) = sim(80, 80) else { return };
        run(&mut sim, &mut env(8.0, 20.0), 40.0);
        assert_eq!(sim.used, sim.capacity, "el anillo debe haberse llenado");
        let mut frame = Frame::new(80, 80);
        sim.draw(&mut frame);
        let solid = frame.px.iter().filter(|p| **p > 1.0).count() as f32 / 6400.0;
        assert!((0.3..0.6).contains(&solid), "cubre {solid} de la pantalla");
    }

    #[test]
    fn resizing_keeps_snow_on_the_floor() {
        let Some(mut sim) = sim(120, 80) else { return };
        place_block(&mut sim, 30.0, 40, 16);
        run(&mut sim, &mut env(0.0, 0.0), 1.0);
        for (w, h) in [(120, 120), (100, 60)] {
            sim.resize(w, h);
            run(&mut sim, &mut env(0.0, 0.0), 1.0);
            let ps = alive(&sim);
            assert_eq!(ps.len(), 40 * 16 * 4, "a {w}x{h}");
            let low = ps.iter().map(|p| p.pos[1]).fold(0.0, f32::max);
            assert!(
                (low - (h as f32 + TOP as f32)).abs() < 2.0,
                "suelo en {low}"
            );
        }
        sim.resize(2, 4);
        run(&mut sim, &mut env(50.0, 1.0), 1.0);
        sim.draw(&mut Frame::new(2, 4));
    }
}
