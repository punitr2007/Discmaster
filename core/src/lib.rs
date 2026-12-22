//! DiscMaster core: optical disc image parsing and ffmpeg-driven conversion jobs.
//!
//! Every long operation takes a [`job::Job`], which carries the progress channel and
//! the cancel flag shared by the CLI and the GUI.

pub mod cdda;
pub mod convert;
pub mod cue;
pub mod data;
pub mod drives;
pub mod dvd;
pub mod error;
#[cfg(feature = "fake-drive")]
pub mod fake_drive;
pub mod ffmpeg;
pub mod files;
pub mod job;
pub mod launcher;
pub mod map;
#[cfg(not(windows))]
mod raw_cd;
mod raw_track;
pub mod rip;
pub mod sector;
pub mod toc;
pub mod wav;
#[cfg(windows)]
mod win;

pub use error::{Error, Result};
pub use job::{Job, ProgressEvent};
