//! Opciones de línea de comandos.

use crate::term::Style;
use lexopt::prelude::*;

pub const HELP: &str = "\
snoweffect: nieve en la terminal con física simulada

Uso: snoweffect [opciones]

  -m, --mode <auto|mpm|drift>   motor: mpm (GPU), drift (CPU) o auto [auto]
  -w, --wind <n>                viento, negativo hacia la izquierda [12]
  -i, --intensity <n>           cantidad de nieve, de 0 a 20 [1]
  -s, --style <blocks|ascii>    caracteres a usar [blocks]
  -f, --fps <n>                 cuadros por segundo, de 1 a 240 [60]
      --gpu <low|high>          GPU integrada o dedicada [low]
      --seed <n>                semilla, para repetir una nevada
      --snapshot <segundos>     simula sin pantalla, imprime el resultado y sale
      --size <COLxFIL>          tamaño para --snapshot [80x24]
  -h, --help                    esta ayuda
  -V, --version                 versión

Teclas:
  ← →      viento             ↑ ↓      cantidad de nieve
  espacio  ráfaga             ratón    arrastra para remover la nieve
  m        cambiar de motor   r        empezar de cero
  p        pausa              h        mostrar u ocultar la barra
  q, Esc   salir
";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Auto,
    Mpm,
    Drift,
}

#[derive(Debug)]
pub struct Options {
    pub mode: Mode,
    pub wind: f32,
    pub intensity: f32,
    pub style: Style,
    pub fps: u32,
    pub high_power: bool,
    pub seed: Option<u64>,
    pub snapshot: Option<f32>,
    pub size: (usize, usize),
}

#[derive(Debug)]
pub enum Command {
    Run(Options),
    Help,
    Version,
}

pub const WIND_LIMIT: f32 = 200.0;
pub const INTENSITY_LIMIT: f32 = 20.0;

pub fn parse(mut args: lexopt::Parser) -> Result<Command, lexopt::Error> {
    let mut o = Options {
        mode: Mode::Auto,
        wind: 12.0,
        intensity: 1.0,
        style: Style::Blocks,
        fps: 60,
        high_power: false,
        seed: None,
        snapshot: None,
        size: (80, 24),
    };
    while let Some(arg) = args.next()? {
        match arg {
            Short('m') | Long("mode") => {
                o.mode = args.value()?.parse_with(|s| match s {
                    "auto" => Ok(Mode::Auto),
                    "mpm" => Ok(Mode::Mpm),
                    "drift" => Ok(Mode::Drift),
                    _ => Err("se esperaba auto, mpm o drift"),
                })?
            }
            Short('w') | Long("wind") => o.wind = number(args.value()?, -WIND_LIMIT, WIND_LIMIT)?,
            Short('i') | Long("intensity") => {
                o.intensity = number(args.value()?, 0.0, INTENSITY_LIMIT)?
            }
            Short('s') | Long("style") => {
                o.style = args.value()?.parse_with(|s| match s {
                    "blocks" => Ok(Style::Blocks),
                    "ascii" => Ok(Style::Ascii),
                    _ => Err("se esperaba blocks o ascii"),
                })?
            }
            Short('f') | Long("fps") => o.fps = number(args.value()?, 1.0, 240.0)? as u32,
            Long("gpu") => {
                o.high_power = args.value()?.parse_with(|s| match s {
                    "low" => Ok(false),
                    "high" => Ok(true),
                    _ => Err("se esperaba low o high"),
                })?
            }
            Long("seed") => o.seed = Some(args.value()?.parse()?),
            Long("snapshot") => o.snapshot = Some(number(args.value()?, 0.0, 86400.0)?),
            Long("size") => {
                o.size = args.value()?.parse_with(|s| {
                    s.split_once('x')
                        .and_then(|(c, r)| Some((c.parse().ok()?, r.parse().ok()?)))
                        .filter(|(c, r)| (1..=1000).contains(c) && (1..=1000).contains(r))
                        .ok_or("se esperaba algo como 80x24, hasta 1000x1000")
                })?
            }
            Short('h') | Long("help") => return Ok(Command::Help),
            Short('V') | Long("version") => return Ok(Command::Version),
            _ => return Err(arg.unexpected()),
        }
    }
    Ok(Command::Run(o))
}

fn number(value: std::ffi::OsString, lo: f32, hi: f32) -> Result<f32, lexopt::Error> {
    value.parse_with(|s| {
        s.parse::<f32>()
            .ok()
            .filter(|v| (lo..=hi).contains(v))
            .ok_or_else(|| format!("se esperaba un número entre {lo} y {hi}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[&str]) -> Result<Command, lexopt::Error> {
        parse(lexopt::Parser::from_args(args))
    }

    #[test]
    fn parses_options() {
        let Ok(Command::Run(o)) = run(&["-m", "drift", "--wind=-30", "--size", "100x30"]) else {
            panic!()
        };
        assert_eq!((o.mode, o.wind, o.size), (Mode::Drift, -30.0, (100, 30)));
    }

    #[test]
    fn rejects_bad_values() {
        for bad in [
            &["-w", "nan"][..],
            &["-f", "0"],
            &["-i", "99"],
            &["--size", "0x5"],
            &["-m", "x"],
            &["foo"],
        ] {
            assert!(run(bad).is_err(), "{bad:?}");
        }
    }
}
