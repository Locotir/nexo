//! Running slash commands, setup, models and themes.

mod commands;
mod doctor;
mod settings;

#[cfg(all(test, unix))]
pub(super) use doctor::doctor_probe;
