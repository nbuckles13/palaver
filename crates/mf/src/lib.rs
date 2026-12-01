//! A safe wrapper over a Media Foundation H.264 encoder: on Windows, the encoder a
//! machine's graphics hardware provides.
//!
//! This is the one crate that talks to Media Foundation, and so the one crate that may
//! use `unsafe` for it. Nothing unsafe leaves it: every COM object is owned by a type
//! here and released on drop, every buffer is copied in or out under its lock, and
//! every failure becomes an [`Error`]. On any other system the crate holds no unsafe
//! code and no encoder: [`H264Encoder::new`] says [`Error::Unsupported`].
//!
//! The encoder is given pictures as three planes (brightness, and colour for every two
//! by two pixels, as cameras and codecs keep them) and gives back whole coded frames as
//! an Annex B byte stream, with the parameter sets ahead of each key frame. A hardware
//! encoder may hold a picture back: what comes out of one call may be the frame of the
//! picture before.
//!
//! Modelled on the Media Foundation backend of `moq-video` (MIT or Apache-2.0).
#![cfg_attr(
    windows,
    expect(
        unsafe_code,
        reason = "this crate is the wrapper over Media Foundation, a COM library"
    )
)]

use core::fmt;

pub mod camera;
#[cfg(windows)]
mod capture;
#[cfg(windows)]
mod mft;

#[cfg(windows)]
pub use capture::{Camera, cameras};
#[cfg(windows)]
pub use mft::H264Encoder;

/// What an encoder is made for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// In pixels; both must be even.
    pub width: u32,
    pub height: u32,
    /// How many pictures a second it will be given.
    pub per_second: u32,
    /// The rate to aim for, in bits a second.
    pub bitrate: u32,
    /// A key frame by itself this often, in pictures; `None` for only when asked.
    pub key_every: Option<u32>,
    /// Whether an encoder that runs on the processor will do where there is none on
    /// the graphics hardware. For tests: the application has a software encoder of its
    /// own to fall back on.
    pub software_too: bool,
}

/// Why there is no encoder, or it gave nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// This system has no Media Foundation.
    Unsupported,
    /// No encoder of the kind asked for is installed.
    NoEncoder,
    /// There is no camera, or not the one asked for.
    NoCamera,
    /// The system does not let this program use the camera.
    Denied,
    /// The picture's planes are not the size the encoder was made for.
    Size,
    /// The encoder did not ask for the next picture in time.
    TimedOut,
    /// Media Foundation refused, in its own words.
    Failed(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported => f.write_str("this system has no Media Foundation"),
            Self::NoEncoder => f.write_str("no such encoder is installed"),
            Self::NoCamera => f.write_str("no camera was found"),
            Self::Denied => f.write_str("the system does not let this program use the camera"),
            Self::Size => f.write_str("a picture of another size than the encoder was made for"),
            Self::TimedOut => f.write_str("the encoder did not ask for the next picture"),
            Self::Failed(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for Error {}

/// How many bytes a picture `width` by `height` takes as NV12: brightness for every
/// pixel, then one pair of colour values for every two by two. `None` if either measure
/// is odd or nought.
#[must_use]
pub fn nv12_len(width: u32, height: u32) -> Option<usize> {
    if width == 0 || height == 0 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
        return None;
    }
    let pixels = (width as usize).checked_mul(height as usize)?;
    pixels.checked_add(pixels / 2)
}

/// Write three planes as NV12 into `out`, which must be [`nv12_len`] long.
///
/// Brightness goes in as it is, then the two colour planes woven together. `false`,
/// and nothing written that matters, if any of them is not the size `out` calls for.
pub fn weave_nv12(luma: &[u8], blue: &[u8], red: &[u8], out: &mut [u8]) -> bool {
    let Some((y_out, colour_out)) = out.split_at_mut_checked(luma.len()) else {
        return false;
    };
    let pairs = colour_out.len() / 2;
    if luma.len() != pairs.saturating_mul(4) || blue.len() != pairs || red.len() != pairs {
        return false;
    }
    y_out.copy_from_slice(luma);
    for ((pair, b), r) in colour_out.chunks_exact_mut(2).zip(blue).zip(red) {
        if let [first, second] = pair {
            *first = *b;
            *second = *r;
        }
    }
    true
}

/// Whether a coded frame, as an Annex B byte stream, is a key frame: it holds a slice
/// that can be decoded with nothing before it (an IDR slice).
#[must_use]
pub fn is_key_frame(annex_b: &[u8]) -> bool {
    // Every unit follows a start code, 00 00 01; its kind is the low five bits of the
    // byte after.
    annex_b
        .windows(4)
        .any(|at| matches!(at, [0, 0, 1, kind] if kind & 0x1f == 5))
}

/// The encoder there is on a system without Media Foundation: none.
#[cfg(not(windows))]
#[derive(Debug)]
pub struct H264Encoder {
    never: core::convert::Infallible,
}

#[cfg(not(windows))]
impl H264Encoder {
    /// There is none to make.
    ///
    /// # Errors
    ///
    /// Always [`Error::Unsupported`].
    pub const fn new(_config: Config) -> Result<Self, Error> {
        Err(Error::Unsupported)
    }

    /// Whether it runs on the graphics hardware.
    #[must_use]
    pub const fn is_hardware(&self) -> bool {
        match self.never {}
    }

    /// Make the next frame a key frame.
    pub const fn ask_for_key(&mut self) {
        match self.never {}
    }

    /// Code one picture.
    ///
    /// # Errors
    ///
    /// Never: there is no such encoder.
    pub const fn encode(
        &mut self,
        _luma: &[u8],
        _blue: &[u8],
        _red: &[u8],
        _out: &mut Vec<u8>,
    ) -> Result<bool, Error> {
        match self.never {}
    }
}

/// The cameras there are on a system without Media Foundation: none that can be asked
/// for here.
///
/// # Errors
///
/// Always [`Error::Unsupported`].
#[cfg(not(windows))]
pub const fn cameras() -> Result<Vec<camera::CameraInfo>, Error> {
    Err(Error::Unsupported)
}

/// The camera there is on a system without Media Foundation: none.
#[cfg(not(windows))]
#[derive(Debug)]
pub struct Camera {
    never: core::convert::Infallible,
}

#[cfg(not(windows))]
impl Camera {
    /// There is none to open.
    ///
    /// # Errors
    ///
    /// Always [`Error::Unsupported`].
    pub const fn open(_place: usize, _want: camera::Want) -> Result<Self, Error> {
        Err(Error::Unsupported)
    }

    /// What the system calls it.
    #[must_use]
    pub const fn name(&self) -> &str {
        match self.never {}
    }

    /// How it gives its pictures.
    #[must_use]
    pub const fn mode(&self) -> camera::Mode {
        match self.never {}
    }

    /// Every way it could.
    #[must_use]
    pub const fn modes(&self) -> &[camera::Mode] {
        match self.never {}
    }

    /// Say whether it is to keep its pace whatever the light.
    #[must_use]
    pub const fn hold_pace(&self, _held: bool) -> bool {
        match self.never {}
    }

    /// Wait for the next picture.
    ///
    /// # Errors
    ///
    /// Never: there is no such camera.
    pub const fn read(
        &mut self,
        _luma: &mut Vec<u8>,
        _blue: &mut Vec<u8>,
        _red: &mut Vec<u8>,
    ) -> Result<bool, Error> {
        match self.never {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nv12_is_brightness_then_the_colours_woven_together() {
        assert_eq!(nv12_len(4, 2), Some(12));
        assert_eq!(nv12_len(1280, 720), Some(1_382_400));
        assert_eq!(nv12_len(5, 2), None);
        assert_eq!(nv12_len(4, 0), None);
        let luma = [1, 2, 3, 4, 5, 6, 7, 8];
        let (blue, red) = ([10, 11], [20, 21]);
        let mut out = [0u8; 12];
        assert!(weave_nv12(&luma, &blue, &red, &mut out));
        assert_eq!(out, [1, 2, 3, 4, 5, 6, 7, 8, 10, 20, 11, 21]);
        // Planes of another size are refused.
        assert!(!weave_nv12(&luma, &blue[..1], &red, &mut out));
        assert!(!weave_nv12(&luma[..4], &blue, &red, &mut out));
        assert!(!weave_nv12(&luma, &blue, &red, &mut out[..10]));
    }

    #[test]
    fn a_key_frame_is_told_by_its_slices() {
        // Parameter sets (kinds 7 and 8), then an IDR slice (kind 5).
        let key = [0, 0, 0, 1, 0x67, 9, 0, 0, 1, 0x68, 9, 0, 0, 1, 0x65, 9];
        assert!(is_key_frame(&key));
        // A slice that needs what came before (kind 1).
        let delta = [0, 0, 0, 1, 0x41, 9, 9, 9];
        assert!(!is_key_frame(&delta));
        assert!(!is_key_frame(&[]));
        assert!(!is_key_frame(&[0, 0, 1]));
    }

    #[cfg(not(windows))]
    #[test]
    fn off_windows_there_is_no_encoder() {
        let config = Config {
            width: 320,
            height: 180,
            per_second: 30,
            bitrate: 150_000,
            key_every: None,
            software_too: true,
        };
        assert_eq!(H264Encoder::new(config).err(), Some(Error::Unsupported));
        assert_eq!(cameras(), Err(Error::Unsupported));
        let want = camera::Want {
            width: 1280,
            height: 720,
            per_second: 30,
        };
        assert_eq!(Camera::open(0, want).err(), Some(Error::Unsupported));
    }
}
