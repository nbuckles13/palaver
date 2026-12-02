//! A camera, as Media Foundation has it: a source of samples, read one at a time.
//!
//! A camera gives its pictures in one of many modes (a size, a pace and a way of
//! packing the pixels). The best of them for what is wanted is chosen, and the system
//! is asked to hand its pictures over as NV12, or failing that as YUY2, whatever the
//! camera itself gives: it decodes and converts as needed. Reading waits for the next
//! picture, so a camera is read on a thread of its own, the one that opened it.

use crate::camera::{CameraInfo, Mode, PixelFormat, Want, best_modes, split_nv12, split_yuy2};
use crate::mft::{Started, both, code, failed};
use crate::{Error, nv12_len};
use windows::Win32::Foundation::E_ACCESSDENIED;
use windows::Win32::Media::DirectShow::{CameraControl_Flags_Manual, IAMCameraControl};
use windows::Win32::Media::MediaFoundation::{
    IMF2DBuffer, IMFActivate, IMFAttributes, IMFMediaSource, IMFMediaType, IMFSample,
    IMFSourceReader, MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID, MF_E_NO_MORE_TYPES, MF_MT_FRAME_RATE,
    MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
    MF_SOURCE_READERF_ENDOFSTREAM, MFCreateAttributes, MFCreateMediaType,
    MFCreateSourceReaderFromMediaSource, MFEnumDeviceSources, MFMediaType_Video,
    MFVideoFormat_MJPG, MFVideoFormat_NV12, MFVideoFormat_YUY2,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::core::{GUID, Interface, PWSTR};

/// How many modes a camera is asked for at the most. Cameras list some dozens.
const MOST_MODES: u32 = 512;
/// How many of the best modes are tried before the camera is given up.
const TRIES: usize = 6;
/// How many times in a row a camera may give nothing, without having ended, before
/// it is given up: a gap in its stream, as when it changes how it gives its pictures.
const MOST_GAPS: u32 = 200;

/// The stream of a camera that its pictures come on, as the reader counts streams.
/// The camera setting that says whether exposure may slow the pace (1) or not (0):
/// kernel streaming's `KSPROPERTY_CAMERACONTROL_AUTO_EXPOSURE_PRIORITY`, which the
/// camera control interface passes through by its number.
const EXPOSURE_PRIORITY: i32 = 19;

const fn video() -> u32 {
    // The constant is a negative number that stands for "the first video stream";
    // the reader takes it as the same bits without a sign.
    u32::from_ne_bytes(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0.to_ne_bytes())
}

/// A failure to reach a camera: refused by the system's privacy setting, or otherwise.
fn unreached(what: &str, error: &windows::core::Error) -> Error {
    if error.code() == E_ACCESSDENIED {
        Error::Denied
    } else {
        failed(what, error)
    }
}

fn attributes(room: u32) -> Result<IMFAttributes, Error> {
    let mut made: Option<IMFAttributes> = None;
    // SAFETY: the place for the answer is live for the call.
    unsafe { MFCreateAttributes(&raw mut made, room) }
        .map_err(|error| failed("MFCreateAttributes", &error))?;
    made.ok_or_else(|| Error::Failed(String::from("MFCreateAttributes gave nothing")))
}

/// What a camera is called.
fn name_of(activate: &IMFActivate) -> Option<String> {
    let mut value = PWSTR::null();
    let mut length = 0u32;
    // SAFETY: a call on a live COM object; the key and both places for the answer are
    // live for the call. The string it gives is freed below.
    unsafe {
        activate.GetAllocatedString(
            &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME,
            &raw mut value,
            &raw mut length,
        )
    }
    .ok()?;
    if value.is_null() {
        return None;
    }
    // SAFETY: Media Foundation gave a string ending in a nought at `value`, which is
    // not null and is ours until it is freed below.
    let name = unsafe { value.to_string() }.ok();
    // SAFETY: the string came from `GetAllocatedString`, which says to free it so,
    // and is not used again.
    unsafe { CoTaskMemFree(Some(value.0.cast_const().cast())) };
    name
}

/// Every camera the system has, each with what makes it ready and its name.
fn sources() -> Result<Vec<(IMFActivate, String)>, Error> {
    let asked = attributes(1)?;
    // SAFETY: a call on a live COM object, with a key and a value that live for it.
    unsafe {
        asked.SetGUID(
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        )
    }
    .map_err(|error| failed("asking for cameras", &error))?;
    let mut found: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    // SAFETY: the attributes and both places for the answer are live for the call;
    // the array it gives is freed below.
    unsafe { MFEnumDeviceSources(&asked, &raw mut found, &raw mut count) }
        .map_err(|error| unreached("MFEnumDeviceSources", &error))?;
    if found.is_null() {
        return Ok(Vec::new());
    }
    // SAFETY: Media Foundation gave an array of `count` entries at `found`, which is
    // not null and is ours until it is freed below.
    let entries = unsafe { std::slice::from_raw_parts_mut(found, count as usize) };
    let mut cameras = Vec::new();
    for (place, entry) in entries.iter_mut().enumerate() {
        // Every entry is taken, so that each is released.
        let Some(activate) = entry.take() else {
            continue;
        };
        let name = name_of(&activate).unwrap_or_else(|| format!("camera {}", place + 1));
        cameras.push((activate, name));
    }
    // SAFETY: the array came from `MFEnumDeviceSources`, which says to free it so; its
    // entries have all been taken out.
    unsafe { CoTaskMemFree(Some(found.cast_const().cast())) };
    Ok(cameras)
}

/// The cameras the system has, in its order.
///
/// # Errors
///
/// [`Error::Denied`] if the system does not let this program see them;
/// [`Error::Failed`] if Media Foundation refuses.
pub fn cameras() -> Result<Vec<CameraInfo>, Error> {
    let _started = Started::new()?;
    let names = sources()?
        .into_iter()
        .map(|(_, name)| CameraInfo { name })
        .collect();
    Ok(names)
}

/// The way of packing pixels that a kind of video goes by.
fn format_of(kind: &GUID) -> PixelFormat {
    if *kind == MFVideoFormat_NV12 {
        PixelFormat::Nv12
    } else if *kind == MFVideoFormat_YUY2 {
        PixelFormat::Yuy2
    } else if *kind == MFVideoFormat_MJPG {
        PixelFormat::Mjpeg
    } else {
        // A kind's first four bytes are the letters it goes by.
        PixelFormat::Other(kind.data1.to_le_bytes())
    }
}

/// What a description of video says: its size, its pace and its packing. `None` if it
/// does not say all three.
fn mode_of(media: &IMFMediaType) -> Option<Mode> {
    // SAFETY: calls on a live COM object, with keys that live for each call.
    let (kind, size, pace) = unsafe {
        (
            media.GetGUID(&MF_MT_SUBTYPE).ok()?,
            media.GetUINT64(&MF_MT_FRAME_SIZE).ok()?,
            media.GetUINT64(&MF_MT_FRAME_RATE).ok()?,
        )
    };
    // Each is two numbers in one, the higher first: across and down, and so many
    // pictures in so many seconds.
    let (pictures, seconds) = (pace >> 32, pace & u64::from(u32::MAX));
    let per_second = (pictures + seconds / 2).checked_div(seconds)?;
    Some(Mode {
        width: u32::try_from(size >> 32).ok()?,
        height: u32::try_from(size & u64::from(u32::MAX)).ok()?,
        per_second: u32::try_from(per_second).ok()?,
        format: format_of(&kind),
    })
}

/// An open camera.
pub struct Camera {
    source: IMFMediaSource,
    reader: IMFSourceReader,
    name: String,
    /// How its pictures are handed over: the size and pace of the camera's own mode,
    /// in the packing the system was asked to turn them into.
    mode: Mode,
    /// Every mode the camera has, for whoever wants to know why this one.
    modes: Vec<Mode>,
    /// A picture as it was handed over, kept from one to the next.
    packed: Vec<u8>,
    /// Dropped last: everything above must be released before COM is stopped.
    _started: Started,
}

impl std::fmt::Debug for Camera {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Camera")
            .field("name", &self.name)
            .field("mode", &self.mode)
            .finish_non_exhaustive()
    }
}

impl Camera {
    /// Open the camera at `place` in the system's order, in the best of its modes for
    /// `want`. It must be read on the thread that opens it.
    ///
    /// # Errors
    ///
    /// [`Error::NoCamera`] if there is none at `place`; [`Error::Denied`] if the
    /// system does not let this program use it; [`Error::Failed`] if it cannot be
    /// started, or has no mode that can be read, with what was tried.
    pub fn open(place: usize, want: Want) -> Result<Self, Error> {
        let started = Started::new()?;
        let (activate, name) = sources()?.into_iter().nth(place).ok_or(Error::NoCamera)?;
        // SAFETY: a call on a live COM object, which makes the camera it stands for.
        let source: IMFMediaSource = unsafe { activate.ActivateObject() }
            .map_err(|error| unreached("starting the camera", &error))?;
        let opened = Self::read_by(&source, want);
        match opened {
            Ok((reader, mode, modes)) => Ok(Self {
                source,
                reader,
                name,
                mode,
                modes,
                packed: Vec::new(),
                _started: started,
            }),
            Err(error) => {
                // SAFETY: a call on a live COM object; a camera that is not shut
                // down may stay switched on.
                let _ = unsafe { source.Shutdown() };
                Err(error)
            }
        }
    }

    /// A reader over `source`, set to the best of its modes for `want` that the
    /// system can hand over in a packing read here; with that mode, and all of them.
    fn read_by(
        source: &IMFMediaSource,
        want: Want,
    ) -> Result<(IMFSourceReader, Mode, Vec<Mode>), Error> {
        // The system may decode and convert on the way: a camera's own packing is
        // often JPEG, and what is read here is NV12 or YUY2.
        let asked = attributes(1)?;
        // SAFETY: a call on a live COM object, with a key that lives for the call.
        unsafe { asked.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1) }
            .map_err(|error| failed("asking for conversion", &error))?;
        // SAFETY: both arguments are live COM objects.
        let reader = unsafe { MFCreateSourceReaderFromMediaSource(source, &asked) }
            .map_err(|error| unreached("reading the camera", &error))?;

        let mut native = Vec::new();
        for index in 0..MOST_MODES {
            // SAFETY: a call on a live COM object; past the last mode it says so.
            match unsafe { reader.GetNativeMediaType(video(), index) } {
                Ok(media) => native.push(media),
                Err(error) if error.code() == MF_E_NO_MORE_TYPES => break,
                Err(error) => return Err(unreached("listing the camera's modes", &error)),
            }
        }
        // Those that say what they are, each with its place among all of them.
        let said: Vec<(usize, Mode)> = native
            .iter()
            .enumerate()
            .filter_map(|(place, media)| mode_of(media).map(|mode| (place, mode)))
            .collect();
        let modes: Vec<Mode> = said.iter().map(|(_, mode)| *mode).collect();

        let mut refused = Vec::new();
        for best in best_modes(&modes, want).into_iter().take(TRIES) {
            let Some((place, mode)) = said.get(best).copied() else {
                continue;
            };
            let Some(media) = native.get(place) else {
                continue;
            };
            match Self::set(&reader, media, mode) {
                Ok(handed) => return Ok((reader, handed, modes)),
                Err(why) => refused.push(format!("{mode}: {why}")),
            }
        }
        if refused.is_empty() {
            return Err(Error::Failed(format!(
                "the camera has no mode that can be used, of {} listed",
                native.len()
            )));
        }
        Err(Error::Failed(format!(
            "the camera could not be read in any of the modes tried ({})",
            refused.join("; ")
        )))
    }

    /// Set the camera to one of its own modes, and have its pictures handed over as
    /// NV12, or failing that as YUY2. Returns how they are then handed over.
    fn set(reader: &IMFSourceReader, native: &IMFMediaType, mode: Mode) -> Result<Mode, Error> {
        // SAFETY: a call on live COM objects, with no reserved pointer.
        unsafe { reader.SetCurrentMediaType(video(), None, native) }
            .map_err(|error| failed("the camera refused the mode", &error))?;
        let mut last = None;
        for (kind, format) in [
            (MFVideoFormat_NV12, PixelFormat::Nv12),
            (MFVideoFormat_YUY2, PixelFormat::Yuy2),
        ] {
            // SAFETY: a plain call that makes an empty description.
            let media = unsafe { MFCreateMediaType() }
                .map_err(|error| failed("MFCreateMediaType", &error))?;
            // SAFETY: calls on live COM objects, with keys and values that live for
            // each; the size is said so that the picture is not made another.
            let set = unsafe {
                media
                    .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                    .and_then(|()| media.SetGUID(&MF_MT_SUBTYPE, &raw const kind))
                    .and_then(|()| {
                        media.SetUINT64(&MF_MT_FRAME_SIZE, both(mode.width, mode.height))
                    })
                    .and_then(|()| reader.SetCurrentMediaType(video(), None, &media))
            };
            match set {
                Ok(()) => {
                    // What is handed over is what the reader now says, not what was
                    // asked: its size is believed over the camera's.
                    // SAFETY: a call on a live COM object.
                    let now = unsafe { reader.GetCurrentMediaType(video()) }
                        .map_err(|error| failed("what the camera now gives", &error))?;
                    let handed = mode_of(&now).map_or(Mode { format, ..mode }, |now| Mode {
                        per_second: mode.per_second,
                        ..now
                    });
                    if handed.format == format && nv12_len(handed.width, handed.height).is_some() {
                        return Ok(handed);
                    }
                    last = Some(Error::Failed(format!(
                        "it would be handed over as {handed}"
                    )));
                }
                Err(error) => last = Some(failed(&format!("no {format} of it"), &error)),
            }
        }
        Err(last.unwrap_or(Error::NoCamera))
    }

    /// What the system calls it.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// How its pictures are handed over: their size and pace, and their packing.
    #[must_use]
    pub const fn mode(&self) -> Mode {
        self.mode
    }

    /// Every mode the camera has.
    #[must_use]
    pub fn modes(&self) -> &[Mode] {
        &self.modes
    }

    /// Say whether the camera is to keep the pace of its mode whatever the light
    /// (`held`), or may slow down in a dim room to lengthen its exposure, which gives
    /// a brighter picture and fewer of them, and is how most cameras come. `false` if
    /// the camera has no such setting, or will not change it.
    #[must_use]
    pub fn hold_pace(&self, held: bool) -> bool {
        let Ok(control) = self.source.cast::<IAMCameraControl>() else {
            return false;
        };
        let manual = CameraControl_Flags_Manual.0;
        // SAFETY: a call on a live COM object, with plain numbers.
        unsafe { control.Set(EXPOSURE_PRIORITY, i32::from(!held), manual) }.is_ok()
    }

    /// Wait for the next picture and put it in the three planes, each made the size
    /// it must be. `false` if the camera has ended: it was unplugged, or taken away.
    ///
    /// # Errors
    ///
    /// [`Error::Failed`] if the camera fails, or hands over something that is not a
    /// picture of its size; [`Error::TimedOut`] if it gives nothing for too long.
    pub fn read(
        &mut self,
        luma: &mut Vec<u8>,
        blue: &mut Vec<u8>,
        red: &mut Vec<u8>,
    ) -> Result<bool, Error> {
        for _ in 0..MOST_GAPS {
            let mut flags = 0u32;
            let mut sample: Option<IMFSample> = None;
            // SAFETY: a call on a live COM object; the places for the flags and the
            // sample are live for the call, which waits for the next picture.
            unsafe {
                self.reader.ReadSample(
                    video(),
                    0,
                    None,
                    Some(&raw mut flags),
                    None,
                    Some(&raw mut sample),
                )
            }
            .map_err(|error| unreached("reading a picture", &error))?;
            if flags & code(MF_SOURCE_READERF_ENDOFSTREAM.0) != 0 {
                return Ok(false);
            }
            // Nothing, and not the end: a gap in the stream. The next is waited for.
            let Some(sample) = sample else {
                continue;
            };
            self.unpack(&sample)?;
            let size = (self.mode.width, self.mode.height);
            let split = match self.mode.format {
                PixelFormat::Yuy2 => split_yuy2(&self.packed, size, luma, blue, red),
                _ => split_nv12(&self.packed, size, luma, blue, red),
            };
            if !split {
                return Err(Error::Failed(format!(
                    "the camera handed over {} bytes, which is not a picture {}",
                    self.packed.len(),
                    self.mode
                )));
            }
            return Ok(true);
        }
        Err(Error::TimedOut)
    }

    /// Copy the bytes of a sample into `self.packed`, row after row with nothing
    /// between: a buffer may keep its rows further apart than they are wide.
    fn unpack(&mut self, sample: &IMFSample) -> Result<(), Error> {
        // SAFETY: a call on a live COM object.
        let buffer = unsafe { sample.ConvertToContiguousBuffer() }
            .map_err(|error| failed("gathering a picture", &error))?;
        if let Ok(rows) = buffer.cast::<IMF2DBuffer>() {
            // SAFETY: a call on a live COM object.
            let length = unsafe { rows.GetContiguousLength() }
                .map_err(|error| failed("measuring a picture", &error))?;
            self.packed.resize(length as usize, 0);
            // SAFETY: a call on a live COM object, which fills the slice it is given
            // and no more; the slice is as long as the object said it needs.
            return unsafe { rows.ContiguousCopyTo(&mut self.packed) }
                .map_err(|error| failed("copying a picture", &error));
        }
        let mut from: *mut u8 = std::ptr::null_mut();
        let mut length = 0u32;
        // SAFETY: a call on a live COM object; the places for the pointer and the
        // length live for the call. The buffer stays locked until `Unlock` below.
        unsafe { buffer.Lock(&raw mut from, None, Some(&raw mut length)) }
            .map_err(|error| failed("locking a picture", &error))?;
        self.packed.clear();
        if !from.is_null() {
            // SAFETY: the buffer is locked and says it holds `length` bytes at `from`,
            // which nothing writes while the lock is held; they are copied out before
            // it is given back.
            let bytes = unsafe { std::slice::from_raw_parts(from, length as usize) };
            self.packed.extend_from_slice(bytes);
        }
        // SAFETY: a call on a live COM object, giving back the lock taken above.
        let _ = unsafe { buffer.Unlock() };
        Ok(())
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        // Shut down, and not only let go: a camera whose source lingers stays
        // switched on, its light with it.
        // SAFETY: a call on a live COM object.
        let _ = unsafe { self.source.Shutdown() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};

    /// A window's own thread has COM started in the other way before anything here
    /// runs. The cameras are listed there all the same.
    #[test]
    fn cameras_are_listed_on_a_thread_that_started_com_another_way() {
        let listed = std::thread::spawn(|| {
            // SAFETY: called with no reserved pointer, on a thread of this test's own.
            let begun = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            assert!(begun.is_ok(), "{begun:?}");
            let listed = cameras();
            // SAFETY: balances the `CoInitializeEx` that succeeded just above.
            unsafe { CoUninitialize() };
            listed
        })
        .join();
        assert!(
            matches!(listed, Ok(Ok(_) | Err(Error::Denied))),
            "{listed:?}"
        );
    }

    /// Whatever cameras this machine has can be listed, and asking for one that is
    /// not there says so. No camera is opened: that would switch one on.
    #[test]
    fn cameras_are_listed_and_one_that_is_not_there_is_not_opened() {
        let found = match cameras() {
            Ok(found) => found,
            // A machine that keeps cameras from programs has nothing to test.
            Err(Error::Denied) => return,
            Err(error) => panic!("{error}"),
        };
        eprintln!("{} cameras", found.len());
        let want = Want {
            width: 1280,
            height: 720,
            per_second: 30,
        };
        let beyond = Camera::open(found.len() + 3, want);
        assert_eq!(beyond.err(), Some(Error::NoCamera));
    }
}
