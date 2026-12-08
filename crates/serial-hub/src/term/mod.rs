//! Terminal: core (alacritty_terminal), key mapping, colors, egui widget.

pub mod core;
pub mod keys;
pub mod palette;
pub mod view;

#[cfg(test)]
mod replay;
#[cfg(test)]
mod view_tests;
