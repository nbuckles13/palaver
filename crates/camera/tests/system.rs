//! What this crate says of the machine it runs on.
//!
//! It asks the system itself, which on Windows starts Media Foundation and can take a
//! second on a machine that has not done so before: a test of two parts, not of one.

use palaver_camera::{Camera, CameraError, names};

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
