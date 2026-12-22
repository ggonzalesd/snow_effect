use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers, MouseEventKind};
use crossterm::{cursor, execute, terminal};
use snow_effect::cli::{self, Command, INTENSITY_LIMIT, Mode, Options, WIND_LIMIT};
use snow_effect::sim::drift::Drift;
use snow_effect::sim::{DT, Env, Frame, Sim, Stir};
use snow_effect::term::{CELL_H, CELL_W, Renderer};
use snow_effect::wind::Wind;
use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

fn main() -> ExitCode {
    let result = match cli::parse(lexopt::Parser::from_env()) {
        Ok(Command::Help) => write!(io::stdout(), "{}", cli::HELP).map_err(|e| e.to_string()),
        Ok(Command::Version) => writeln!(io::stdout(), "snoweffect {}", env!("CARGO_PKG_VERSION"))
            .map_err(|e| e.to_string()),
        Ok(Command::Run(o)) if o.snapshot.is_some() => snapshot(&o),
        Ok(Command::Run(o)) => interactive(&o),
        Err(e) => Err(format!("{e}\nPrueba «snoweffect --help».")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("snoweffect: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(feature = "gpu")]
fn make_mpm(o: &Options, w: usize, h: usize, seed: u64) -> Result<Box<dyn Sim>, String> {
    use snow_effect::sim::mpm::{Mpm, Power};
    let power = if o.high_power {
        Power::High
    } else {
        Power::Low
    };
    // Pedir «mpm» a mano acepta Vulkan por software; «auto» no.
    Ok(Box::new(Mpm::new(w, h, seed, power, o.mode == Mode::Mpm)?))
}

#[cfg(not(feature = "gpu"))]
fn make_mpm(_: &Options, _: usize, _: usize, _: u64) -> Result<Box<dyn Sim>, String> {
    Err("este binario se compiló sin soporte de GPU".into())
}

fn make_sim(o: &Options, w: usize, h: usize, seed: u64) -> Result<Box<dyn Sim>, String> {
    let drift = || Box::new(Drift::new(w, h, seed)) as Box<dyn Sim>;
    match o.mode {
        Mode::Drift => Ok(drift()),
        Mode::Mpm => make_mpm(o, w, h, seed),
        Mode::Auto => Ok(make_mpm(o, w, h, seed).unwrap_or_else(|_| drift())),
    }
}

fn seed_of(o: &Options) -> u64 {
    o.seed.unwrap_or_else(|| {
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos() as u64)
    })
}

fn snapshot(o: &Options) -> Result<(), String> {
    let (cols, rows) = o.size;
    let (w, h) = (cols * CELL_W, rows * CELL_H);
    let mut sim = make_sim(o, w, h, seed_of(o))?;
    let mut env = Env {
        wind: Wind::new(o.wind),
        intensity: o.intensity,
        stir: None,
    };
    let mut frame = Frame::new(w, h);
    let mut renderer = Renderer::new(cols, rows, o.style, true);
    let steps = (o.snapshot.unwrap_or(0.0) / DT) as usize;
    let start = Instant::now();
    for i in 1..=steps {
        env.wind.step(DT);
        sim.step(&env);
        // Leer de vez en cuando evita encolar trabajo sin límite en la GPU.
        if i % 30 == 0 {
            sim.draw(&mut frame);
        }
    }
    sim.draw(&mut frame);
    let spent = start.elapsed().as_secs_f32();
    renderer.compose(&frame, None);
    io::stdout()
        .write_all(renderer.to_text().as_bytes())
        .map_err(|e| e.to_string())?;
    eprintln!(
        "{}: {steps} pasos, {:.2} ms/paso",
        sim.name(),
        spent * 1000.0 / steps.max(1) as f32
    );
    Ok(())
}

/// Deja la terminal como estaba al salir, también si hay un `panic`.
struct Screen;

impl Screen {
    fn enter() -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        let guard = Self;
        execute!(
            io::stdout(),
            terminal::EnterAlternateScreen,
            cursor::Hide,
            event::EnableMouseCapture,
            terminal::Clear(terminal::ClearType::All)
        )?;
        let default = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            Self::restore();
            default(info);
        }));
        Ok(guard)
    }

    fn restore() {
        let _ = execute!(
            io::stdout(),
            event::DisableMouseCapture,
            cursor::Show,
            terminal::LeaveAlternateScreen
        );
        let _ = terminal::disable_raw_mode();
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        Self::restore();
    }
}

fn interactive(o: &Options) -> Result<(), String> {
    if !io::stdout().is_terminal() || !io::stdin().is_terminal() {
        return Err("hace falta una terminal; usa --snapshot para imprimir un cuadro".into());
    }
    let quit = Arc::new(AtomicBool::new(false));
    for signal in [
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
        signal_hook::consts::SIGINT,
    ] {
        signal_hook::flag::register(signal, quit.clone()).map_err(|e| e.to_string())?;
    }
    let (cols, rows) = terminal::size().map_err(|e| e.to_string())?;
    // La GPU se prepara antes de tocar la pantalla: los drivers pueden
    // escribir avisos en stderr.
    let mut app = App::new(o, cols as usize, rows as usize)?;
    let _screen = Screen::enter().map_err(|e| e.to_string())?;
    app.run(&quit).map_err(|e| e.to_string())
}

struct App<'a> {
    options: &'a Options,
    seed: u64,
    sim: Box<dyn Sim>,
    on_gpu: bool,
    env: Env,
    frame: Frame,
    renderer: Renderer,
    cols: usize,
    rows: usize,
    paused: bool,
    hud: bool,
    notice: Option<(String, Instant)>,
    drag: Option<Drag>,
}

/// Última posición conocida del ratón mientras se arrastra.
struct Drag {
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    at: Instant,
}

impl<'a> App<'a> {
    fn new(options: &'a Options, cols: usize, rows: usize) -> Result<Self, String> {
        let (cols, rows) = (cols.max(1), rows.max(1));
        let (w, h) = (cols * CELL_W, rows * CELL_H);
        let seed = seed_of(options);
        let sim = make_sim(options, w, h, seed)?;
        let truecolor = std::env::var("COLORTERM").is_ok_and(|v| v == "truecolor" || v == "24bit");
        Ok(Self {
            options,
            seed,
            on_gpu: sim.name().starts_with("mpm"),
            sim,
            env: Env {
                wind: Wind::new(options.wind),
                intensity: options.intensity,
                stir: None,
            },
            frame: Frame::new(w, h),
            renderer: Renderer::new(cols, rows, options.style, truecolor),
            cols,
            rows,
            paused: false,
            hud: false,
            notice: Some(("h: ayuda   q: salir".into(), Instant::now())),
            drag: None,
        })
    }

    fn run(&mut self, quit: &AtomicBool) -> io::Result<()> {
        let mut out = io::stdout().lock();
        let interval = Duration::from_secs_f32(1.0 / self.options.fps as f32);
        let mut last = Instant::now();
        let mut owed = 0.0f32;
        let mut fps = self.options.fps as f32;
        while !quit.load(Ordering::Relaxed) {
            let deadline = last + interval;
            // Atiende eventos hasta que toque el siguiente cuadro.
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                match event::poll(left) {
                    Ok(true) => {
                        if self.handle(event::read()?, &mut out)? {
                            return Ok(());
                        }
                    }
                    Ok(false) => break,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => break,
                    Err(e) => return Err(e),
                }
                if Instant::now() >= deadline {
                    break;
                }
            }
            let elapsed = last.elapsed().as_secs_f32();
            last = Instant::now();
            fps += (1.0 / elapsed.max(1e-4) - fps) * 0.05;

            if !self.paused {
                // Si el equipo no da abasto, la nieve va más lenta en vez de
                // acumular retraso.
                let cap = (elapsed.min(1.0 / self.options.fps as f32) / DT)
                    .ceil()
                    .max(1.0)
                    + 1.0;
                owed = (owed + elapsed).min(cap * DT);
                self.env.stir = self.stir();
                while owed >= DT {
                    self.env.wind.step(DT);
                    self.sim.step(&self.env);
                    owed -= DT;
                }
            }
            self.sim.draw(&mut self.frame);
            let hud = self.hud_text(fps);
            self.renderer.compose(&self.frame, hud.as_deref());
            self.renderer.flush(&mut out)?;
        }
        Ok(())
    }

    fn stir(&mut self) -> Option<Stir> {
        let d = self.drag.as_mut()?;
        // Sin movimiento reciente, la mano está quieta pero sigue ahí.
        if d.at.elapsed() > Duration::from_millis(80) {
            (d.vx, d.vy) = (0.0, 0.0);
        }
        Some(Stir {
            x: d.x,
            y: d.y,
            vx: d.vx,
            vy: d.vy,
        })
    }

    fn hud_text(&self, fps: f32) -> Option<String> {
        if let Some((text, at)) = &self.notice
            && at.elapsed() < Duration::from_secs(4)
        {
            return Some(format!(" {text} "));
        }
        self.hud.then(|| {
            format!(
                " {} │ {fps:.0} fps │ ←→ viento {:.0} │ ↑↓ nieve {:.2} │ espacio ráfaga │ ratón remover │ m motor │ r reiniciar │ p pausa │ q salir ",
                self.sim.name(),
                self.env.wind.base,
                self.env.intensity,
            )
        })
    }

    fn say(&mut self, text: String) {
        self.notice = Some((text, Instant::now()));
    }

    /// Devuelve `true` para salir.
    fn handle(&mut self, event: Event, out: &mut impl Write) -> io::Result<bool> {
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                match key.code {
                    KeyCode::Char('c') if ctrl => return Ok(true),
                    KeyCode::Char('q' | 'Q') | KeyCode::Esc => return Ok(true),
                    KeyCode::Left => self.change_wind(-6.0),
                    KeyCode::Right => self.change_wind(6.0),
                    KeyCode::Up => self.change_intensity(1.25),
                    KeyCode::Down => self.change_intensity(0.8),
                    KeyCode::Char(' ') => self.env.wind.gust(),
                    KeyCode::Char('m') => self.switch_engine(),
                    KeyCode::Char('r') => self.sim.clear(),
                    KeyCode::Char('p') => self.paused = !self.paused,
                    KeyCode::Char('h') => {
                        self.hud = !self.hud;
                        self.notice = None;
                    }
                    _ => {}
                }
            }
            Event::Mouse(m) => {
                let x = (m.column as f32 + 0.5) * CELL_W as f32;
                let y = (m.row as f32 + 0.5) * CELL_H as f32;
                match m.kind {
                    MouseEventKind::Down(_) => {
                        self.drag = Some(Drag {
                            x,
                            y,
                            vx: 0.0,
                            vy: 0.0,
                            at: Instant::now(),
                        })
                    }
                    MouseEventKind::Drag(_) => {
                        if let Some(d) = &mut self.drag {
                            let dt = d.at.elapsed().as_secs_f32().max(DT);
                            let speed =
                                |from: f32, to: f32| ((to - from) / dt).clamp(-300.0, 300.0);
                            (d.vx, d.vy) = (speed(d.x, x), speed(d.y, y));
                            (d.x, d.y, d.at) = (x, y, Instant::now());
                        }
                    }
                    MouseEventKind::Up(_) => self.drag = None,
                    _ => {}
                }
            }
            Event::Resize(cols, rows) => {
                (self.cols, self.rows) = (cols.max(1) as usize, rows.max(1) as usize);
                let (w, h) = (self.cols * CELL_W, self.rows * CELL_H);
                self.sim.resize(w, h);
                self.frame = Frame::new(w, h);
                self.renderer.resize(self.cols, self.rows);
                execute!(out, terminal::Clear(terminal::ClearType::All))?;
            }
            _ => {}
        }
        Ok(false)
    }

    fn change_wind(&mut self, by: f32) {
        self.env.wind.base = (self.env.wind.base + by).clamp(-WIND_LIMIT, WIND_LIMIT);
        self.say(format!("viento {:.0}", self.env.wind.base));
    }

    fn change_intensity(&mut self, by: f32) {
        self.env.intensity = (self.env.intensity * by).clamp(0.05, INTENSITY_LIMIT);
        self.say(format!("nieve {:.2}", self.env.intensity));
    }

    fn switch_engine(&mut self) {
        let (w, h) = (self.frame.w, self.frame.h);
        if self.on_gpu {
            self.sim = Box::new(Drift::new(w, h, self.seed));
        } else {
            match make_mpm(self.options, w, h, self.seed) {
                Ok(sim) => self.sim = sim,
                Err(e) => return self.say(e),
            }
        }
        self.on_gpu = !self.on_gpu;
        self.say(self.sim.name());
    }
}
