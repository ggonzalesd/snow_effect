//! Nieve en la terminal con física simulada.
//!
//! Las simulaciones trabajan en *subpíxeles*: cada celda de la terminal tiene
//! 2×4, que salen casi cuadrados. La terminal solo sabe dibujar [`sim::Frame`].

pub mod cli;
pub mod rng;
pub mod sim;
pub mod term;
pub mod wind;
