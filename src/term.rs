//! Convierte un [`Frame`] en caracteres y escribe solo lo que cambió.

use crate::sim::Frame;
use std::fmt::Write as _;
use std::io::{self, Write};

pub const CELL_W: usize = 2;
pub const CELL_H: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Style {
    Blocks,
    Ascii,
}

type Rgb = [u8; 3];

#[derive(Clone, Copy, PartialEq, Debug)]
struct Cell {
    ch: char,
    fg: Rgb,
    bg: Option<Rgb>,
}

const BLANK: Cell = Cell {
    ch: ' ',
    fg: [255; 3],
    bg: None,
};

/// Cuadrantes indexados por bits: 1 sup-izq, 2 sup-der, 4 inf-izq, 8 inf-der.
const QUADRANTS: [char; 16] = [
    ' ', '▘', '▝', '▀', '▖', '▌', '▞', '▛', '▗', '▚', '▐', '▜', '▄', '▙', '▟', '█',
];

/// Bit de cada punto braille por (fila, columna).
const BRAILLE: [[u32; 2]; 4] = [[0x01, 0x08], [0x02, 0x10], [0x04, 0x20], [0x40, 0x80]];

pub struct Renderer {
    cols: usize,
    rows: usize,
    style: Style,
    truecolor: bool,
    shown: Vec<Cell>,
    next: Vec<Cell>,
    out: String,
}

impl Renderer {
    pub fn new(cols: usize, rows: usize, style: Style, truecolor: bool) -> Self {
        let mut r = Self {
            cols: 0,
            rows: 0,
            style,
            truecolor,
            shown: vec![],
            next: vec![],
            out: String::new(),
        };
        r.resize(cols, rows);
        r
    }

    /// Tras llamar a esto hay que borrar la pantalla: se asume vacía.
    pub fn resize(&mut self, cols: usize, rows: usize) {
        (self.cols, self.rows) = (cols, rows);
        self.shown = vec![BLANK; cols * rows];
        self.next = vec![BLANK; cols * rows];
    }

    pub fn compose(&mut self, frame: &Frame, hud: Option<&str>) {
        // Profundidad bajo la superficie, para sombrear el manto.
        let mut depth = vec![0.0f32; frame.w];
        for row in 0..self.rows {
            for col in 0..self.cols {
                let mut px = [[0.0f32; CELL_W]; CELL_H];
                for (y, line) in px.iter_mut().enumerate() {
                    for (x, p) in line.iter_mut().enumerate() {
                        let fx = col * CELL_W + x;
                        *p = frame.px[(row * CELL_H + y) * frame.w + fx];
                        if *p > 1.0 {
                            // La densidad aporta textura; la profundidad, sombra.
                            let light = 1.0 - 0.45 * (depth[fx] / 45.0).min(1.0);
                            *p = 1.0 + light * (0.75 + 0.25 * (*p - 1.0));
                            depth[fx] += 1.0;
                        } else {
                            depth[fx] = 0.0;
                        }
                    }
                }
                self.next[row * self.cols + col] = match self.style {
                    Style::Blocks => block_cell(&px),
                    Style::Ascii => ascii_cell(&px),
                };
            }
        }
        if let (Some(text), true) = (hud, self.rows > 0) {
            for (cell, ch) in self.next[..self.cols].iter_mut().zip(text.chars()) {
                *cell = Cell {
                    ch,
                    fg: [150, 190, 240],
                    bg: Some([15, 22, 38]),
                };
            }
        }
    }

    /// Emite las diferencias con lo mostrado, en una actualización atómica.
    pub fn flush(&mut self, to: &mut impl Write) -> io::Result<()> {
        self.out.clear();
        self.out.push_str("\x1b[?2026h");
        let mut colors = None;
        let mut cursor = usize::MAX;
        for i in 0..self.next.len() {
            let cell = self.next[i];
            if cell == self.shown[i] {
                continue;
            }
            // Al final de línea el cursor no pasa solo a la siguiente.
            if cursor != i || i % self.cols == 0 {
                let _ = write!(
                    self.out,
                    "\x1b[{};{}H",
                    i / self.cols + 1,
                    i % self.cols + 1
                );
            }
            if colors != Some((cell.fg, cell.bg)) {
                self.set_colors(cell);
                colors = Some((cell.fg, cell.bg));
            }
            self.out.push(cell.ch);
            cursor = i + 1;
        }
        self.out.push_str("\x1b[0m\x1b[?2026l");
        std::mem::swap(&mut self.shown, &mut self.next);
        to.write_all(self.out.as_bytes())?;
        to.flush()
    }

    fn set_colors(&mut self, cell: Cell) {
        self.out.push_str("\x1b[0;");
        for (code, color) in [(38, Some(cell.fg)), (48, cell.bg)] {
            let Some([r, g, b]) = color else { continue };
            let sep = if code == 48 { ";" } else { "" };
            let _ = if self.truecolor {
                write!(self.out, "{sep}{code};2;{r};{g};{b}")
            } else {
                write!(self.out, "{sep}{code};5;{}", ansi256(r, g, b))
            };
        }
        self.out.push('m');
    }

    /// El cuadro como texto plano, sin colores.
    pub fn to_text(&self) -> String {
        let mut s = String::new();
        for line in self.next.chunks(self.cols.max(1)) {
            let line: String = line.iter().map(|c| c.ch).collect();
            s.push_str(line.trim_end());
            s.push('\n');
        }
        s
    }
}

/// Rampa de grises de la paleta de 256 colores (232 a 255).
fn ansi256(r: u8, g: u8, b: u8) -> u32 {
    let luma = (r as u32 * 2 + g as u32 * 5 + b as u32) / 8;
    232 + (luma.saturating_sub(8) / 10).min(23)
}

/// De azul en sombra a blanco.
fn snow_color(light: f32) -> Rgb {
    // Con pocos tonos, un cambio imperceptible no obliga a redibujar la celda.
    let t = (light.clamp(0.0, 1.0) * 20.0).round() / 20.0;
    let mix = |a: f32, b: f32| (a + (b - a) * t) as u8;
    [mix(45.0, 252.0), mix(65.0, 253.0), mix(110.0, 255.0)]
}

fn mean_solid(px: &[[f32; CELL_W]]) -> f32 {
    let (sum, n) = px
        .iter()
        .flatten()
        .filter(|p| **p > 1.0)
        .fold((0.0, 0), |(s, n), p| (s + p - 1.0, n + 1));
    if n == 0 { 0.0 } else { sum / n as f32 }
}

fn count(px: &[[f32; CELL_W]; CELL_H], test: impl Fn(f32) -> bool) -> usize {
    px.iter().flatten().filter(|p| test(**p)).count()
}

fn block_cell(px: &[[f32; CELL_W]; CELL_H]) -> Cell {
    let solid = count(px, |p| p > 1.0);
    if solid == 8 {
        // Media celda por color duplica la resolución vertical del sombreado.
        return Cell {
            ch: '▀',
            fg: snow_color(mean_solid(&px[..2])),
            bg: Some(snow_color(mean_solid(&px[2..]))),
        };
    }
    if solid >= 3 {
        let mut bits = 0;
        for (y, line) in px.iter().enumerate() {
            for (x, p) in line.iter().enumerate() {
                if *p > 1.0 {
                    bits |= 1 << (y / 2 * 2 + x);
                }
            }
        }
        return Cell {
            ch: QUADRANTS[bits],
            fg: snow_color(mean_solid(px)),
            bg: None,
        };
    }
    let mut dots = 0;
    let mut light = 0.0f32;
    for (line, bits) in px.iter().zip(BRAILLE) {
        for (p, bit) in line.iter().zip(bits) {
            if *p > 0.0 {
                dots |= bit;
                light = light.max(if *p > 1.0 { *p - 1.0 } else { *p });
            }
        }
    }
    if dots == 0 {
        return BLANK;
    }
    Cell {
        ch: char::from_u32(0x2800 + dots).unwrap_or(' '),
        fg: snow_color(light),
        bg: None,
    }
}

fn ascii_cell(px: &[[f32; CELL_W]; CELL_H]) -> Cell {
    let solid = count(px, |p| p > 1.0);
    if solid > 0 {
        let ch = if solid >= 5 { '#' } else { ':' };
        return Cell {
            ch,
            fg: snow_color(mean_solid(px)),
            bg: None,
        };
    }
    let light = px.iter().flatten().fold(0.0f32, |a, b| a.max(*b));
    match light {
        0.0 => BLANK,
        l => Cell {
            ch: if l > 0.7 { '*' } else { '.' },
            fg: snow_color(l),
            bg: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(w: usize, h: usize, set: &[(usize, usize, f32)]) -> Frame {
        let mut f = Frame::new(w, h);
        set.iter().for_each(|&(x, y, v)| f.px[y * w + x] = v);
        f
    }

    #[test]
    fn maps_subpixels_to_glyphs() {
        let mut r = Renderer::new(3, 1, Style::Blocks, true);
        // Un copo arriba a la izquierda, una mitad inferior y una celda llena.
        let mut set = vec![
            (0, 0, 0.9),
            (2, 2, 2.0),
            (3, 2, 2.0),
            (2, 3, 2.0),
            (3, 3, 2.0),
        ];
        for y in 0..4 {
            set.extend([(4, y, 2.0), (5, y, 2.0)]);
        }
        r.compose(&frame(6, 4, &set), None);
        assert_eq!(r.to_text(), "⠁▄▀\n");
    }

    #[test]
    fn only_writes_changes() {
        let mut r = Renderer::new(10, 2, Style::Ascii, true);
        let f = frame(20, 8, &[(4, 5, 1.0)]);
        let mut out = Vec::new();
        r.compose(&f, None);
        r.flush(&mut out).unwrap();
        assert!(String::from_utf8(out).unwrap().contains("\x1b[2;3H"));
        let mut out = Vec::new();
        r.compose(&f, None);
        r.flush(&mut out).unwrap();
        assert_eq!(out, b"\x1b[?2026h\x1b[0m\x1b[?2026l");
    }
}
