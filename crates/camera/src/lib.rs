//! The camera: whatever the system has for one, behind the pipeline's pictures.
//!
//! As the sound crate is for the microphone and the speaker, so that what is underneath
//! can change. Today that is Media Foundation on Windows (in `palaver-mf`, which holds
//! the unsafe code for it); on the other systems there is no camera yet, and opening
//! one says so.
//!
//! A [`Camera`] is opened in the best of its modes for what is wanted and then read,
//! one picture at a time. Reading waits for the next picture, so a camera is read on
//! a thread of its own, the one that opened it.

use palaver_media::picture::{Picture, Size};
use palaver_mf::camera::Want;
pub use palaver_mf::camera::{Mode, PixelFormat};

/// Why there is no camera, or no picture from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CameraError {
    /// Cameras are not yet read on this system.
    Unsupported,
    /// There is no camera.
    None,
    /// The system does not let this program use the camera.
    Denied,
    /// The camera would not start, or stopped, in the system's own words.
    Failed(String),
}

impl std::fmt::Display for CameraError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported => f.write_str("cameras are not yet read on this system"),
            Self::None => f.write_str("no camera was found"),
            Self::Denied => f.write_str("the system does not let this program use the camera"),
            Self::Failed(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for CameraError {}

impl From<palaver_mf::Error> for CameraError {
    fn from(error: palaver_mf::Error) -> Self {
        match error {
            palaver_mf::Error::Unsupported => Self::Unsupported,
            palaver_mf::Error::NoCamera => Self::None,
            palaver_mf::Error::Denied => Self::Denied,
            other => Self::Failed(other.to_string()),
        }
    }
}

/// The names of the cameras the system has, in its order.
///
/// # Errors
///
/// [`CameraError::Unsupported`] on a system whose cameras are not yet read;
/// [`CameraError::Denied`] or [`CameraError::Failed`] if they cannot be listed.
pub fn names() -> Result<Vec<String>, CameraError> {
    let cameras = palaver_mf::cameras()?;
    Ok(cameras.into_iter().map(|camera| camera.name).collect())
}

/// An open camera.
#[derive(Debug)]
pub struct Camera {
    inner: palaver_mf::Camera,
    size: Size,
}

impl Camera {
    /// Open the system's first camera, in the best of its modes for pictures `width`
    /// by `height`, `per_second` a second: that size if it has it, or the nearest
    /// below. It must be read on the thread that opens it.
    ///
    /// # Errors
    ///
    /// [`CameraError::None`] if there is no camera; [`CameraError::Denied`] if the
    /// system keeps it from this program; [`CameraError::Unsupported`] on a system
    /// whose cameras are not yet read; [`CameraError::Failed`] if it will not start.
    pub fn open(width: u32, height: u32, per_second: u32) -> Result<Self, CameraError> {
        Self::open_named(None, width, height, per_second)
    }

    /// As [`Camera::open`], of the camera the system calls `name`: the first of that
    /// name, where several have it. `None` is the system's first camera.
    ///
    /// # Errors
    ///
    /// As [`Camera::open`]; [`CameraError::None`] also if no camera has that name.
    pub fn open_named(
        name: Option<&str>,
        width: u32,
        height: u32,
        per_second: u32,
    ) -> Result<Self, CameraError> {
        let want = Want {
            width,
            height,
            per_second,
        };
        let place = match name {
            Some(name) => names()?
                .iter()
                .position(|other| other == name)
                .ok_or(CameraError::None)?,
            None => 0,
        };
        let inner = palaver_mf::Camera::open(place, want)?;
        let mode = inner.mode();
        let size = Size::new(mode.width, mode.height).ok_or_else(|| {
            CameraError::Failed(format!("a camera whose pictures are {mode} cannot be used"))
        })?;
        Ok(Self { inner, size })
    }

    /// What the system calls it.
    #[must_use]
    #[cfg_attr(
        not(windows),
        expect(
            clippy::missing_const_for_fn,
            reason = "where there is a camera to ask, this is not a constant"
        )
    )]
    pub fn name(&self) -> &str {
        self.inner.name()
    }

    /// How large its pictures are.
    #[must_use]
    pub const fn size(&self) -> Size {
        self.size
    }

    /// How its pictures are handed over: their size and pace, and their packing.
    #[must_use]
    pub const fn mode(&self) -> Mode {
        self.inner.mode()
    }

    /// Every mode the camera has.
    #[must_use]
    #[cfg_attr(
        not(windows),
        expect(
            clippy::missing_const_for_fn,
            reason = "where there is a camera to ask, this is not a constant"
        )
    )]
    pub fn modes(&self) -> &[Mode] {
        self.inner.modes()
    }

    /// Say whether the camera is to keep the pace of its mode whatever the light, at
    /// the cost of a darker picture in a dim room (`held`), or may slow down for a
    /// brighter one, as most cameras come. `false` if it has no such setting.
    #[must_use]
    #[cfg_attr(
        not(windows),
        expect(
            clippy::missing_const_for_fn,
            reason = "where there is a camera to ask, this is not a constant"
        )
    )]
    pub fn hold_pace(&self, held: bool) -> bool {
        self.inner.hold_pace(held)
    }

    /// Wait for the next picture. `None` if the camera has ended: it was unplugged,
    /// or taken away.
    ///
    /// # Errors
    ///
    /// [`CameraError::Failed`] if the camera fails, or gives nothing for too long.
    pub fn next_picture(&mut self) -> Result<Option<Picture>, CameraError> {
        let mut picture = Picture::black(self.size);
        let (mut luma, mut blue, mut red) = (Vec::new(), Vec::new(), Vec::new());
        if !self.inner.read(&mut luma, &mut blue, &mut red)? {
            return Ok(None);
        }
        let planes = picture.planes();
        let fits = planes.luma.len() == luma.len()
            && planes.blue.len() == blue.len()
            && planes.red.len() == red.len();
        if !fits {
            return Err(CameraError::Failed(String::from(
                "the camera gave a picture of another size than it said",
            )));
        }
        planes.luma.copy_from_slice(&luma);
        planes.blue.copy_from_slice(&blue);
        planes.red.copy_from_slice(&red);
        Ok(Some(picture))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_system_without_cameras_says_so_and_does_not_fail_otherwise() {
        // Whatever this machine is: its cameras are listed, or it says that it
        // cannot, and no camera is opened to find out.
        match names() {
            Ok(_) | Err(CameraError::Unsupported | CameraError::Denied) => {}
            Err(error) => panic!("{error}"),
        }
        if !cfg!(windows) {
            assert_eq!(names(), Err(CameraError::Unsupported));
            assert_eq!(
                Camera::open(1280, 720, 30).err(),
                Some(CameraError::Unsupported)
            );
        }
    }

    #[test]
    fn what_the_wrapper_says_is_said_in_this_crate_s_words() {
        use palaver_mf::Error;
        assert_eq!(CameraError::from(Error::NoCamera), CameraError::None);
        assert_eq!(CameraError::from(Error::Denied), CameraError::Denied);
        assert_eq!(
            CameraError::from(Error::Unsupported),
            CameraError::Unsupported
        );
        assert_eq!(
            CameraError::from(Error::Failed(String::from("it broke"))).to_string(),
            "it broke"
        );
    }
}
