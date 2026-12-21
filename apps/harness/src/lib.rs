//! A participant with a sound card.
//!
//! [`voice::Voice`] joins a call to a microphone and a speaker, with the speaker keeping
//! time; [`live::Live`] runs one on a thread of its own against the system's devices.
//! The program in `main.rs` is a call from the command line; the window comes next.

pub mod check;
pub mod details;
pub mod folds;
pub mod history;
pub mod lab;
pub mod live;
pub mod pages;
pub mod picture;
pub mod png;
pub mod session;
pub mod settings;
pub mod show;
pub mod ui;
pub mod voice;
pub mod words;
