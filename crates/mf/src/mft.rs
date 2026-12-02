//! The encoder, as Media Foundation has it: a transform (an MFT) that takes samples of
//! NV12 and gives samples of H.264.
//!
//! A hardware encoder is asynchronous: it says by events when it wants a picture and
//! when it has a frame. An encoder that runs on the processor is synchronous: it is
//! given a picture and asked for what it has. Both are driven here, from the one thread
//! that made the encoder.

use crate::{Config, Error, nv12_len, weave_nv12};
use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, VARIANT_TRUE};
use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVEncMPVGOPSize,
    CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVLowLatencyMode, ICodecAPI, IMFActivate,
    IMFMediaBuffer, IMFMediaEvent, IMFMediaEventGenerator, IMFMediaType, IMFSample, IMFTransform,
    METransformHaveOutput, METransformNeedInput, MF_E_NO_EVENTS_AVAILABLE,
    MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_EVENT_FLAG_NO_WAIT,
    MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
    MF_MT_MPEG2_PROFILE, MF_MT_SUBTYPE, MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_YUV_MATRIX,
    MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video, MFNominalRange_16_235, MFSTARTUP_FULL,
    MFShutdown, MFStartup, MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG, MFT_ENUM_FLAG_HARDWARE,
    MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
    MFT_REGISTER_TYPE_INFO, MFTEnumEx, MFVideoFormat_H264, MFVideoFormat_NV12,
    MFVideoInterlace_Progressive, MFVideoTransferMatrix_BT601, eAVEncCommonRateControlMode_CBR,
    eAVEncH264VProfile_Main,
};
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::Variant::{VARIANT, VT_BOOL, VT_UI4};
use windows::core::{GUID, Interface};

/// Media Foundation counts time in units of 100 ns.
const TICKS_A_SECOND: i64 = 10_000_000;
/// How long the encoder is given to ask for the next picture before it is given up.
const PATIENCE: Duration = Duration::from_millis(500);
/// How long a frame is waited for after a picture is given: an encoder that has not
/// made it by then is holding it back, and gives it with the next.
const A_FRAME: Duration = Duration::from_millis(60);
/// How long to rest between two looks for an event.
const REST: Duration = Duration::from_micros(300);

pub fn failed(what: &str, error: &windows::core::Error) -> Error {
    Error::Failed(format!("{what}: {error}"))
}

/// A constant of Media Foundation's as the unsigned number an attribute takes.
pub fn code(value: i32) -> u32 {
    u32::try_from(value).unwrap_or_default()
}

/// Two numbers in one, the higher first: how Media Foundation writes a size and a rate.
pub fn both(high: u32, low: u32) -> u64 {
    (u64::from(high) << 32) | u64::from(low)
}

/// COM and Media Foundation, started for this thread and stopped when dropped.
pub struct Started {
    com: bool,
    media_foundation: bool,
}

impl Started {
    pub fn new() -> Result<Self, Error> {
        // SAFETY: called with no reserved pointer, as documented; a thread that has
        // already been initialised answers with a success code.
        let begun = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        // A thread that something else started COM on in the other way (a window's
        // own thread is one) has COM all the same: it is used as it is, and not
        // stopped here, since it was not started here.
        let com = begun != RPC_E_CHANGED_MODE;
        if com {
            begun
                .ok()
                .map_err(|error| failed("CoInitializeEx", &error))?;
        }
        // From here the drop balances what was begun.
        let mut started = Self {
            com,
            media_foundation: false,
        };
        // SAFETY: a plain call with constants; balanced by `MFShutdown` on drop.
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }
            .map_err(|error| failed("MFStartup", &error))?;
        started.media_foundation = true;
        Ok(started)
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        if self.media_foundation {
            // SAFETY: balances the `MFStartup` that succeeded.
            let _ = unsafe { MFShutdown() };
        }
        if self.com {
            // SAFETY: balances the `CoInitializeEx` that succeeded.
            unsafe { CoUninitialize() };
        }
    }
}

fn number(value: u32) -> VARIANT {
    let mut variant = VARIANT::default();
    // SAFETY: the tag is set to the kind of the one field written, in a variant that
    // was empty.
    unsafe {
        let inner = &mut variant.Anonymous.Anonymous;
        inner.vt = VT_UI4;
        inner.Anonymous.ulVal = value;
    }
    variant
}

fn yes() -> VARIANT {
    let mut variant = VARIANT::default();
    // SAFETY: the tag is set to the kind of the one field written, in a variant that
    // was empty.
    unsafe {
        let inner = &mut variant.Anonymous.Anonymous;
        inner.vt = VT_BOOL;
        inner.Anonymous.boolVal = VARIANT_TRUE;
    }
    variant
}

/// The first encoder of H.264 from NV12 among those `flags` choose.
fn find(flags: MFT_ENUM_FLAG) -> Result<IMFTransform, Error> {
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_NV12,
    };
    let output = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_H264,
    };
    let mut found: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    // SAFETY: both type descriptions and both places for the answer are live for the
    // call; the array it gives is freed below.
    unsafe {
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            flags | MFT_ENUM_FLAG_SORTANDFILTER,
            Some(&raw const input),
            Some(&raw const output),
            &raw mut found,
            &raw mut count,
        )
    }
    .map_err(|error| failed("MFTEnumEx", &error))?;
    if found.is_null() {
        return Err(Error::NoEncoder);
    }
    // SAFETY: Media Foundation gave an array of `count` entries at `found`, which is
    // not null and is ours until it is freed below.
    let entries = unsafe { std::slice::from_raw_parts_mut(found, count as usize) };
    let mut transform = None;
    for entry in entries.iter_mut() {
        // Every entry is taken, so that each is released.
        let Some(activate) = entry.take() else {
            continue;
        };
        if transform.is_none() {
            // SAFETY: a call on a live COM object, which makes the encoder it stands for.
            transform = unsafe { activate.ActivateObject::<IMFTransform>() }.ok();
        }
    }
    // SAFETY: the array came from `MFTEnumEx`, which says to free it so; its entries
    // have all been taken out and released.
    unsafe { CoTaskMemFree(Some(found.cast_const().cast())) };
    transform.ok_or(Error::NoEncoder)
}

/// A Media Foundation encoder of H.264.
pub struct H264Encoder {
    transform: IMFTransform,
    /// Where an asynchronous encoder says what it wants and what it has.
    events: Option<IMFMediaEventGenerator>,
    /// The encoder's settings, if it has any that can be reached.
    settings: Option<ICodecAPI>,
    config: Config,
    hardware: bool,
    /// How large a buffer the encoder's frames need; `None` where it makes the samples
    /// they come in itself.
    room: Option<u32>,
    /// An asynchronous encoder has asked for a picture and not been given one.
    needs_input: bool,
    key_asked: bool,
    pictures: i64,
    /// Frames that have come out and not been handed on, oldest first.
    ready: VecDeque<Vec<u8>>,
    /// Kept from one picture to the next, to save making room each time.
    nv12: Vec<u8>,
    /// Dropped last: everything above must be released before COM is stopped.
    _started: Started,
}

impl std::fmt::Debug for H264Encoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("H264Encoder")
            .field("config", &self.config)
            .field("hardware", &self.hardware)
            .finish_non_exhaustive()
    }
}

impl H264Encoder {
    /// The graphics hardware's encoder; or, if `config` allows it and there is none,
    /// one that runs on the processor. It must be used on the thread that makes it.
    ///
    /// # Errors
    ///
    /// [`Error::Size`] for a size that is odd or nought; [`Error::NoEncoder`] if no
    /// such encoder is installed; [`Error::Failed`] if Media Foundation refuses.
    pub fn new(config: Config) -> Result<Self, Error> {
        let room = nv12_len(config.width, config.height).ok_or(Error::Size)?;
        let started = Started::new()?;
        let (transform, hardware) = match find(MFT_ENUM_FLAG_HARDWARE) {
            Ok(transform) => (transform, true),
            Err(_) if config.software_too => (find(MFT_ENUM_FLAG_SYNCMFT)?, false),
            Err(error) => return Err(error),
        };
        // An asynchronous encoder must be unlocked before anything else is asked of it.
        // SAFETY: a call on a live COM object.
        let attributes = unsafe { transform.GetAttributes() }.ok();
        let asynchronous = attributes.as_ref().is_some_and(|attributes| {
            // SAFETY: a call on a live COM object, with a key that lives for the call.
            unsafe { attributes.GetUINT32(&MF_TRANSFORM_ASYNC) }.is_ok_and(|is| is != 0)
        });
        let events = if asynchronous {
            if let Some(attributes) = &attributes {
                // SAFETY: a call on a live COM object, with a key that lives for the call.
                unsafe { attributes.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1) }
                    .map_err(|error| failed("unlocking the encoder", &error))?;
            }
            let events = transform
                .cast::<IMFMediaEventGenerator>()
                .map_err(|error| failed("the encoder gives no events", &error))?;
            Some(events)
        } else {
            None
        };
        let mut encoder = Self {
            settings: transform.cast::<ICodecAPI>().ok(),
            transform,
            events,
            config,
            hardware,
            room: None,
            needs_input: false,
            key_asked: false,
            pictures: 0,
            ready: VecDeque::new(),
            nv12: vec![0; room],
            _started: started,
        };
        encoder.begin()?;
        Ok(encoder)
    }

    /// Whether it runs on the graphics hardware.
    #[must_use]
    pub const fn is_hardware(&self) -> bool {
        self.hardware
    }

    /// Make the next frame a key frame.
    pub const fn ask_for_key(&mut self) {
        self.key_asked = true;
    }

    /// Set one of the encoder's settings. They are advice: an encoder that does not
    /// have one, or will not take it, goes on without.
    fn set(&self, setting: &GUID, value: &VARIANT) {
        if let Some(settings) = &self.settings {
            // SAFETY: a call on a live COM object; both the key and the value live for
            // the call.
            let _ = unsafe { settings.SetValue(setting, value) };
        }
    }

    /// Say what goes in and what comes out, and begin.
    fn begin(&mut self) -> Result<(), Error> {
        let config = self.config;
        // No frames held back to look ahead; a steady rate; a key frame as often as asked.
        self.set(&CODECAPI_AVLowLatencyMode, &yes());
        let steady = number(code(eAVEncCommonRateControlMode_CBR.0));
        self.set(&CODECAPI_AVEncCommonRateControlMode, &steady);
        self.set(&CODECAPI_AVEncCommonMeanBitRate, &number(config.bitrate));
        // "Only when asked" is as rarely as the encoder can count.
        let spacing = config.key_every.unwrap_or(u32::MAX >> 1).max(1);
        self.set(&CODECAPI_AVEncMPVGOPSize, &number(spacing));

        let output = self.kind(&MFVideoFormat_H264)?;
        // SAFETY: calls on live COM objects, with keys that live for each call.
        unsafe {
            output
                .SetUINT32(&MF_MT_AVG_BITRATE, config.bitrate)
                .and_then(|()| {
                    output.SetUINT32(&MF_MT_MPEG2_PROFILE, code(eAVEncH264VProfile_Main.0))
                })
                .and_then(|()| self.transform.SetOutputType(0, &output, 0))
        }
        .map_err(|error| failed("the encoder's output", &error))?;
        let input = self.kind(&MFVideoFormat_NV12)?;
        // SAFETY: a call on a live COM object.
        unsafe { self.transform.SetInputType(0, &input, 0) }
            .map_err(|error| failed("the encoder's input", &error))?;
        self.read_output()?;
        // SAFETY: calls on a live COM object, with messages that take no argument.
        unsafe {
            self.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                .and_then(|()| {
                    self.transform
                        .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                })
        }
        .map_err(|error| failed("starting the encoder", &error))
    }

    /// A description of video in `format`, of the encoder's size and pace: pictures
    /// one after another, their colours as cameras give them (BT.601, 16 to 235).
    fn kind(&self, format: &GUID) -> Result<IMFMediaType, Error> {
        let config = self.config;
        // SAFETY: a plain call that makes an empty description.
        let media =
            unsafe { MFCreateMediaType() }.map_err(|error| failed("MFCreateMediaType", &error))?;
        // SAFETY: calls on a live COM object, with keys and values that live for each.
        unsafe {
            media
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .and_then(|()| media.SetGUID(&MF_MT_SUBTYPE, format))
                .and_then(|()| {
                    let whole = code(MFVideoInterlace_Progressive.0);
                    media.SetUINT32(&MF_MT_INTERLACE_MODE, whole)
                })
                .and_then(|()| {
                    media.SetUINT64(&MF_MT_FRAME_SIZE, both(config.width, config.height))
                })
                .and_then(|()| {
                    media.SetUINT64(&MF_MT_FRAME_RATE, both(config.per_second.max(1), 1))
                })
                .and_then(|()| {
                    media.SetUINT32(&MF_MT_YUV_MATRIX, code(MFVideoTransferMatrix_BT601.0))
                })
                .and_then(|()| {
                    media.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, code(MFNominalRange_16_235.0))
                })
        }
        .map_err(|error| failed("describing the video", &error))?;
        Ok(media)
    }

    /// Learn whether the encoder makes the samples its frames come in, and how large a
    /// buffer they need if it does not.
    fn read_output(&mut self) -> Result<(), Error> {
        // SAFETY: a call on a live COM object.
        let info = unsafe { self.transform.GetOutputStreamInfo(0) }
            .map_err(|error| failed("GetOutputStreamInfo", &error))?;
        let provides = code(MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0);
        self.room = (info.dwFlags & provides == 0).then_some(info.cbSize);
        Ok(())
    }

    /// How long one picture lasts, in Media Foundation's units.
    fn tick(&self) -> i64 {
        TICKS_A_SECOND / i64::from(self.config.per_second.max(1))
    }

    /// A sample holding the picture in `self.nv12`.
    fn sample(&self) -> Result<IMFSample, Error> {
        let length = u32::try_from(self.nv12.len()).map_err(|_| Error::Size)?;
        // SAFETY: a plain call that makes a buffer of the length asked for.
        let buffer = unsafe { MFCreateMemoryBuffer(length) }
            .map_err(|error| failed("MFCreateMemoryBuffer", &error))?;
        let mut into: *mut u8 = std::ptr::null_mut();
        // SAFETY: a call on a live COM object; the place for the pointer lives for the
        // call. The buffer stays locked until `Unlock` below.
        unsafe { buffer.Lock(&raw mut into, None, None) }
            .map_err(|error| failed("locking the picture's buffer", &error))?;
        if !into.is_null() {
            // SAFETY: the buffer was made `length` bytes long and is locked, so `into`
            // points at that many writable bytes that nothing else holds; the picture
            // is exactly as long and does not overlap it.
            unsafe { std::ptr::copy_nonoverlapping(self.nv12.as_ptr(), into, self.nv12.len()) };
        }
        // SAFETY: calls on live COM objects; the lock taken above is given back first.
        unsafe {
            let _ = buffer.Unlock();
            buffer
                .SetCurrentLength(length)
                .and_then(|()| MFCreateSample())
                .and_then(|sample| {
                    sample.AddBuffer(&buffer)?;
                    sample.SetSampleTime(self.pictures.saturating_mul(self.tick()))?;
                    sample.SetSampleDuration(self.tick())?;
                    Ok(sample)
                })
        }
        .map_err(|error| failed("making the picture's sample", &error))
    }

    /// Take one frame from the encoder, if it has one, into `self.ready`. Returns
    /// whether it had.
    fn take_frame(&mut self) -> Result<bool, Error> {
        let ours = match self.room {
            None => None,
            Some(room) => {
                // SAFETY: plain calls that make a sample with a buffer of the size the
                // encoder said its frames need.
                let sample = unsafe {
                    MFCreateMemoryBuffer(room).and_then(|buffer| {
                        let sample = MFCreateSample()?;
                        sample.AddBuffer(&buffer)?;
                        Ok(sample)
                    })
                }
                .map_err(|error| failed("making room for a frame", &error))?;
                Some(sample)
            }
        };
        let mut data = [MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: ManuallyDrop::new(ours),
            dwStatus: 0,
            pEvents: ManuallyDrop::new(None),
        }];
        let mut status = 0u32;
        // SAFETY: a call on a live COM object; the one output buffer and the status
        // live for the call.
        let outcome = unsafe { self.transform.ProcessOutput(0, &mut data, &raw mut status) };
        // Whatever the slots now hold (our sample or the encoder's, and any events it
        // attached) is taken back, so that it is released.
        let [slot] = &mut data;
        // SAFETY: each slot is taken exactly once, and `data` is not used again.
        let (sample, _events) = unsafe {
            (
                ManuallyDrop::take(&mut slot.pSample),
                ManuallyDrop::take(&mut slot.pEvents),
            )
        };
        match outcome {
            Ok(()) => {}
            Err(error) if error.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(false),
            Err(error) if error.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                // The encoder has changed its mind about its output: say again what is
                // wanted, and ask again at the next turn.
                let output = self.kind(&MFVideoFormat_H264)?;
                // SAFETY: a call on a live COM object.
                unsafe { self.transform.SetOutputType(0, &output, 0) }
                    .map_err(|error| failed("the encoder's output, again", &error))?;
                self.read_output()?;
                return Ok(false);
            }
            Err(error) => return Err(failed("ProcessOutput", &error)),
        }
        let Some(sample) = sample else {
            return Ok(false);
        };
        self.ready.push_back(bytes_of(&sample)?);
        Ok(true)
    }

    /// Act on one event of an asynchronous encoder. Returns whether a frame came of it.
    fn on_event(&mut self, event: &IMFMediaEvent) -> Result<bool, Error> {
        // SAFETY: calls on a live COM object.
        let (status, kind) = unsafe { (event.GetStatus(), event.GetType()) };
        status
            .and_then(windows::core::HRESULT::ok)
            .map_err(|error| failed("the encoder reported a failure", &error))?;
        let kind = kind.map_err(|error| failed("an event of no kind", &error))?;
        if kind == code(METransformNeedInput.0) {
            self.needs_input = true;
        } else if kind == code(METransformHaveOutput.0) {
            return self.take_frame();
        }
        Ok(false)
    }

    /// Take the events an asynchronous encoder has waiting, resting between looks,
    /// until `done` says so or `until` has passed. Returns whether `done` did.
    fn attend(
        &mut self,
        until: Instant,
        done: impl Fn(&Self, bool) -> bool,
    ) -> Result<bool, Error> {
        let Some(events) = self.events.clone() else {
            return Ok(true);
        };
        let mut framed = false;
        loop {
            // SAFETY: a call on a live COM object, which does not wait.
            match unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(event) => framed |= self.on_event(&event)?,
                Err(error) if error.code() == MF_E_NO_EVENTS_AVAILABLE => {
                    if done(self, framed) {
                        return Ok(true);
                    }
                    if Instant::now() >= until {
                        return Ok(false);
                    }
                    // Not `park_timeout`: on Windows that wakes on the system's coarse
                    // clock, some fifteen milliseconds on, where `sleep` keeps a
                    // timer of its own that is good to well under one.
                    #[expect(
                        clippy::disallowed_methods,
                        reason = "a wait for hardware, which no virtual clock moves"
                    )]
                    std::thread::sleep(REST);
                }
                Err(error) => return Err(failed("GetEvent", &error)),
            }
        }
    }

    /// Code one picture, given as its three planes. If a frame came out, it is put in
    /// `out` (emptied first) as an Annex B byte stream, and `true` is returned. It may
    /// be the frame of an earlier picture: an encoder may hold one back.
    ///
    /// # Errors
    ///
    /// [`Error::Size`] for planes of another size than the encoder was made for;
    /// [`Error::TimedOut`] if the encoder never asks for the picture;
    /// [`Error::Failed`] if Media Foundation refuses.
    pub fn encode(
        &mut self,
        luma: &[u8],
        blue: &[u8],
        red: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<bool, Error> {
        out.clear();
        if !weave_nv12(luma, blue, red, &mut self.nv12) {
            return Err(Error::Size);
        }
        // An asynchronous encoder takes a picture only when it has asked for one.
        let asked = self.attend(Instant::now() + PATIENCE, |encoder, _| encoder.needs_input)?;
        if !asked {
            return Err(Error::TimedOut);
        }
        if std::mem::take(&mut self.key_asked) {
            self.set(&CODECAPI_AVEncVideoForceKeyFrame, &number(1));
        }
        let sample = self.sample()?;
        // SAFETY: a call on a live COM object, with a sample that lives for the call.
        unsafe { self.transform.ProcessInput(0, &sample, 0) }
            .map_err(|error| failed("ProcessInput", &error))?;
        self.needs_input = false;
        self.pictures = self.pictures.saturating_add(1);
        if self.events.is_some() {
            // Its frame, if the encoder makes it at once; if it asks for the next
            // picture first, it is holding this one back.
            self.attend(Instant::now() + A_FRAME, |encoder, framed| {
                framed || encoder.needs_input
            })?;
        } else {
            while self.take_frame()? {}
        }
        match self.ready.pop_front() {
            Some(frame) => {
                *out = frame;
                Ok(true)
            }
            None => Ok(false),
        }
    }
}

/// The bytes of a sample, copied out.
fn bytes_of(sample: &IMFSample) -> Result<Vec<u8>, Error> {
    // SAFETY: a call on a live COM object.
    let buffer: IMFMediaBuffer = unsafe { sample.ConvertToContiguousBuffer() }
        .map_err(|error| failed("gathering a frame", &error))?;
    let mut from: *mut u8 = std::ptr::null_mut();
    let mut length = 0u32;
    // SAFETY: a call on a live COM object; the places for the pointer and the length
    // live for the call. The buffer stays locked until `Unlock` below.
    unsafe { buffer.Lock(&raw mut from, None, Some(&raw mut length)) }
        .map_err(|error| failed("locking a frame", &error))?;
    let bytes = if from.is_null() {
        Vec::new()
    } else {
        // SAFETY: the buffer is locked and says it holds `length` bytes at `from`,
        // which nothing writes while the lock is held; they are copied out before it
        // is given back.
        unsafe { std::slice::from_raw_parts(from, length as usize) }.to_vec()
    };
    // SAFETY: a call on a live COM object, giving back the lock taken above.
    let _ = unsafe { buffer.Unlock() };
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::is_key_frame;

    /// A picture that changes from one to the next: a bar that moves across.
    fn planes(width: usize, height: usize, step: usize) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let mut luma = vec![60u8; width * height];
        for row in luma.chunks_exact_mut(width) {
            let from = (step * 8) % (width - 16);
            for value in &mut row[from..from + 16] {
                *value = 200;
            }
        }
        let colour = vec![128u8; width * height / 4];
        (luma, colour.clone(), colour)
    }

    /// Whatever encoder this machine has, on its graphics hardware or not, makes key
    /// frames first and when asked, and frames between. A machine with no encoder at
    /// all (Media Foundation is an optional part of some systems) has nothing to test.
    #[test]
    fn whatever_encoder_there_is_makes_frames_and_key_frames_when_asked() {
        let config = Config {
            width: 320,
            height: 180,
            per_second: 30,
            bitrate: 300_000,
            key_every: None,
            software_too: true,
        };
        let mut encoder = match H264Encoder::new(config) {
            Ok(encoder) => encoder,
            Err(Error::NoEncoder) => {
                eprintln!("no Media Foundation H.264 encoder on this machine: nothing tested");
                return;
            }
            Err(error) => panic!("{error}"),
        };
        eprintln!(
            "an encoder on the graphics hardware: {}",
            encoder.is_hardware()
        );
        let mut out = Vec::new();
        let mut frames: Vec<bool> = Vec::new();
        for step in 0..30 {
            if step == 15 {
                encoder.ask_for_key();
            }
            let (luma, blue, red) = planes(320, 180, step);
            if encoder.encode(&luma, &blue, &red, &mut out).unwrap() {
                assert!(!out.is_empty());
                frames.push(is_key_frame(&out));
            }
        }
        // Nearly every picture has its frame by the end; the first is a key frame, and
        // so is one after the asking, and no others.
        assert!(frames.len() >= 25, "only {} frames", frames.len());
        assert!(frames[0], "the first frame is a key frame");
        let keys = frames.iter().filter(|key| **key).count();
        assert_eq!(keys, 2, "{frames:?}");
        assert!(frames[10..].iter().any(|key| *key));
        // Planes of another size are refused.
        let (luma, blue, red) = planes(160, 90, 0);
        assert_eq!(
            encoder.encode(&luma, &blue, &red, &mut out),
            Err(Error::Size)
        );
    }
}
