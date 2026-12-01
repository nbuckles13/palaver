//! Video coding: pictures into H.264 and back.
//!
//! [`Encode`] and [`Decode`] are our own interface, so that what does the work can
//! change: [`SoftwareEncoder`] and [`SoftwareDecoder`] (openh264, on the processor) are
//! the first, and the hardware ones of each system come behind the same two traits.
//! [`HardwareEncoder`] is the first of those (Media Foundation, on Windows), and
//! [`CameraEncoder`] is whichever of the two a machine has: the hardware's where there
//! is one, since a node needs its processor for the sound and the relaying.
//!
//! What an encoder gives for a picture is a whole coded frame in the byte-stream form
//! (start codes before each unit), which is what a decoder takes. A [`Kind::Key`] frame
//! can be decoded with nothing before it; a decoder that starts anywhere else gives
//! nothing until one comes.

use crate::picture::{Picture, Size};
use openh264::decoder::{Decoder, DecoderConfig};
use openh264::encoder::{
    BitRate, Encoder, EncoderConfig, FrameRate, FrameType, IntraFramePeriod, RateControlMode,
    UsageType,
};
use openh264::formats::YUVSource;
use openh264::{OpenH264API, Timestamp};

/// Why a picture could not be coded, or a frame decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The picture is not the size the encoder was made for, or its size is odd either
    /// way, which this codec does not take.
    Size,
    /// This machine has no encoder of the kind asked for.
    Absent,
    /// The codec refused, in its own words.
    Codec(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Size => f.write_str("a picture of a size the codec does not take"),
            Self::Absent => f.write_str("this machine has no such encoder"),
            Self::Codec(why) => write!(f, "the video codec refused: {why}"),
        }
    }
}

impl std::error::Error for Error {}

/// What a coded frame is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Decodable with nothing before it: where a group begins.
    Key,
    /// Needs the frames since the last key frame.
    Delta,
}

/// What an encoder is made for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    pub size: Size,
    /// The rate to aim for, in bits a second.
    pub bitrate: u32,
    /// How many pictures a second it will be given.
    pub per_second: u32,
    /// A key frame by itself this often, in pictures; `None` for only when asked.
    pub key_every: Option<u32>,
}

impl Settings {
    /// Thirty pictures a second, a key frame every two seconds.
    #[must_use]
    pub const fn new(size: Size, bitrate: u32) -> Self {
        Self {
            size,
            bitrate,
            per_second: 30,
            key_every: Some(60),
        }
    }
}

/// Turns pictures into coded frames.
pub trait Encode {
    /// Code one picture into `out`, which is emptied first. `None` if the encoder let
    /// this picture go to hold its rate: nothing is to be sent for it.
    ///
    /// # Errors
    ///
    /// [`Error::Size`] for a picture of another size than the encoder was made for;
    /// [`Error::Codec`] if the codec refuses.
    fn encode(&mut self, picture: &Picture, out: &mut Vec<u8>) -> Result<Option<Kind>, Error>;

    /// Make the next frame a key frame: someone has begun to watch, or lost their place.
    fn ask_for_key(&mut self);

    /// Whether the coding is done on the graphics hardware and not the processor.
    fn on_hardware(&self) -> bool {
        false
    }
}

/// Turns coded frames back into pictures.
pub trait Decode {
    /// Decode one coded frame. `None` if there is no picture for it yet: nothing can be
    /// shown before the first key frame.
    ///
    /// # Errors
    ///
    /// [`Error::Codec`] if what it was given cannot be decoded.
    fn decode(&mut self, coded: &[u8]) -> Result<Option<Picture>, Error>;
}

/// A picture as the codec reads one.
struct Planes<'a>(&'a Picture);

impl YUVSource for Planes<'_> {
    fn dimensions(&self) -> (usize, usize) {
        let size = self.0.size();
        (size.width() as usize, size.height() as usize)
    }

    fn strides(&self) -> (usize, usize, usize) {
        let size = self.0.size();
        let (across, _) = size.colour();
        (size.width() as usize, across, across)
    }

    fn y(&self) -> &[u8] {
        self.0.luma()
    }

    fn u(&self) -> &[u8] {
        self.0.colour().0
    }

    fn v(&self) -> &[u8] {
        self.0.colour().1
    }
}

/// H.264 on the processor.
pub struct SoftwareEncoder {
    inner: Encoder,
    size: Size,
    per_second: u32,
    /// How many pictures it has been given: each is told its time by its place.
    given: u64,
}

impl SoftwareEncoder {
    /// # Errors
    ///
    /// [`Error::Size`] if the size is odd either way; [`Error::Codec`] if the codec
    /// will not start with these settings.
    #[expect(
        clippy::cast_precision_loss,
        reason = "pictures a second: a small whole number, as the codec wants it"
    )]
    pub fn new(settings: Settings) -> Result<Self, Error> {
        let size = settings.size;
        if !size.width().is_multiple_of(2) || !size.height().is_multiple_of(2) {
            return Err(Error::Size);
        }
        let config = EncoderConfig::new()
            .bitrate(BitRate::from_bps(settings.bitrate))
            .max_frame_rate(FrameRate::from_hz(settings.per_second.max(1) as f32))
            .usage_type(UsageType::CameraVideoRealTime)
            .rate_control_mode(RateControlMode::Bitrate)
            // It may let a picture go to hold its rate; the rest of the way allows it.
            .skip_frames(true)
            .intra_frame_period(
                settings
                    .key_every
                    .map_or_else(IntraFramePeriod::auto, IntraFramePeriod::from_num_frames),
            );
        let inner = Encoder::with_api_config(OpenH264API::from_source(), config)
            .map_err(|error| Error::Codec(error.to_string()))?;
        Ok(Self {
            inner,
            size,
            per_second: settings.per_second.max(1),
            given: 0,
        })
    }
}

impl Encode for SoftwareEncoder {
    fn encode(&mut self, picture: &Picture, out: &mut Vec<u8>) -> Result<Option<Kind>, Error> {
        out.clear();
        if picture.size() != self.size {
            return Err(Error::Size);
        }
        // The codec holds its rate by the pictures' times, in milliseconds.
        let at = self.given.saturating_mul(1000) / u64::from(self.per_second);
        self.given = self.given.saturating_add(1);
        let coded = self
            .inner
            .encode_at(&Planes(picture), Timestamp::from_millis(at))
            .map_err(|error| Error::Codec(error.to_string()))?;
        let kind = match coded.frame_type() {
            FrameType::IDR | FrameType::I => Kind::Key,
            FrameType::P | FrameType::IPMixed => Kind::Delta,
            FrameType::Skip | FrameType::Invalid => return Ok(None),
        };
        coded.write_vec(out);
        Ok((!out.is_empty()).then_some(kind))
    }

    fn ask_for_key(&mut self) {
        self.inner.force_intra_frame();
    }
}

/// H.264 on the processor.
pub struct SoftwareDecoder {
    inner: Decoder,
}

impl SoftwareDecoder {
    /// # Errors
    ///
    /// [`Error::Codec`] if the codec will not start.
    pub fn new() -> Result<Self, Error> {
        let inner = Decoder::with_api_config(OpenH264API::from_source(), DecoderConfig::new())
            .map_err(|error| Error::Codec(error.to_string()))?;
        Ok(Self { inner })
    }
}

/// Copy `rows` rows of `width` values out of a plane whose rows are `stride` apart.
fn copy_plane(from: &[u8], stride: usize, to: &mut [u8], width: usize) {
    for (row, line) in to.chunks_exact_mut(width.max(1)).enumerate() {
        let start = row.saturating_mul(stride);
        if let Some(source) = from.get(start..start.saturating_add(width)) {
            line.copy_from_slice(source);
        }
    }
}

impl Decode for SoftwareDecoder {
    fn decode(&mut self, coded: &[u8]) -> Result<Option<Picture>, Error> {
        let decoded = self
            .inner
            .decode(coded)
            .map_err(|error| Error::Codec(error.to_string()))?;
        let Some(decoded) = decoded else {
            return Ok(None);
        };
        let (width, height) = decoded.dimensions();
        let size = u32::try_from(width)
            .ok()
            .zip(u32::try_from(height).ok())
            .and_then(|(width, height)| Size::new(width, height))
            .ok_or(Error::Size)?;
        let mut picture = Picture::black(size);
        let (luma_stride, colour_stride, _) = decoded.strides();
        let (across, _) = size.colour();
        let planes = picture.planes();
        copy_plane(decoded.y(), luma_stride, planes.luma, width);
        copy_plane(decoded.u(), colour_stride, planes.blue, across);
        copy_plane(decoded.v(), colour_stride, planes.red, across);
        Ok(Some(picture))
    }
}

impl From<palaver_mf::Error> for Error {
    fn from(error: palaver_mf::Error) -> Self {
        match error {
            palaver_mf::Error::Size => Self::Size,
            palaver_mf::Error::Unsupported | palaver_mf::Error::NoEncoder => Self::Absent,
            // The last two are a camera's, and no encoder gives them.
            palaver_mf::Error::TimedOut
            | palaver_mf::Error::Failed(_)
            | palaver_mf::Error::NoCamera
            | palaver_mf::Error::Denied => Self::Codec(error.to_string()),
        }
    }
}

/// H.264 by the encoder the system provides: on Windows, Media Foundation's.
///
/// It must be used on the thread that made it. It never lets a picture go, but it may
/// hold one back: the frame a call gives may be the frame of the picture before.
#[derive(Debug)]
pub struct HardwareEncoder {
    inner: palaver_mf::H264Encoder,
}

impl HardwareEncoder {
    /// The encoder on the graphics hardware.
    ///
    /// # Errors
    ///
    /// [`Error::Size`] if the size is odd either way; [`Error::Absent`] if this
    /// machine has none; [`Error::Codec`] if it will not start with these settings.
    pub fn new(settings: Settings) -> Result<Self, Error> {
        Self::make(settings, false)
    }

    /// The encoder on the graphics hardware, or the system's own on the processor
    /// where there is none: for machines that test without graphics hardware.
    ///
    /// # Errors
    ///
    /// As [`HardwareEncoder::new`].
    pub fn of_the_system(settings: Settings) -> Result<Self, Error> {
        Self::make(settings, true)
    }

    fn make(settings: Settings, software_too: bool) -> Result<Self, Error> {
        let size = settings.size;
        if !size.width().is_multiple_of(2) || !size.height().is_multiple_of(2) {
            return Err(Error::Size);
        }
        let inner = palaver_mf::H264Encoder::new(palaver_mf::Config {
            width: settings.size.width(),
            height: settings.size.height(),
            per_second: settings.per_second.max(1),
            bitrate: settings.bitrate,
            key_every: settings.key_every,
            software_too,
        })?;
        Ok(Self { inner })
    }
}

impl Encode for HardwareEncoder {
    fn encode(&mut self, picture: &Picture, out: &mut Vec<u8>) -> Result<Option<Kind>, Error> {
        let (blue, red) = picture.colour();
        let framed = self.inner.encode(picture.luma(), blue, red, out)?;
        if !framed || out.is_empty() {
            return Ok(None);
        }
        Ok(Some(if palaver_mf::is_key_frame(out) {
            Kind::Key
        } else {
            Kind::Delta
        }))
    }

    fn ask_for_key(&mut self) {
        self.inner.ask_for_key();
    }

    fn on_hardware(&self) -> bool {
        self.inner.is_hardware()
    }
}

/// Which encoder to make for a camera.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Prefer {
    /// The graphics hardware's, where there is one and it will start.
    Hardware,
    /// The one on the processor, whatever there is.
    Software,
}

/// Which encoder a [`CameraEncoder`] has.
enum Which {
    Hardware(HardwareEncoder),
    Software(Box<SoftwareEncoder>),
}

/// Whichever encoder this machine has for a camera: the graphics hardware's, or the
/// one on the processor where there is none, or it will not start, or it fails.
pub struct CameraEncoder {
    which: Which,
    settings: Settings,
}

impl CameraEncoder {
    /// It must be used on the thread that makes it.
    ///
    /// # Errors
    ///
    /// [`Error::Size`] if the size is odd either way; [`Error::Codec`] if not even
    /// the encoder on the processor will start with these settings.
    pub fn new(settings: Settings, prefer: Prefer) -> Result<Self, Error> {
        let hardware = match prefer {
            Prefer::Hardware => HardwareEncoder::new(settings).ok(),
            Prefer::Software => None,
        };
        let which = match hardware {
            Some(hardware) => Which::Hardware(hardware),
            None => Which::Software(Box::new(SoftwareEncoder::new(settings)?)),
        };
        Ok(Self { which, settings })
    }
}

impl Encode for CameraEncoder {
    fn encode(&mut self, picture: &Picture, out: &mut Vec<u8>) -> Result<Option<Kind>, Error> {
        match &mut self.which {
            Which::Software(software) => return software.encode(picture, out),
            Which::Hardware(hardware) => match hardware.encode(picture, out) {
                Err(Error::Codec(_)) => {}
                other => return other,
            },
        }
        // The hardware has given up (a driver may, and some allow only so many
        // encoders at once): go on with the processor, from a key frame, since what
        // the watchers have decoded so far was not made by this encoder.
        let mut software = Box::new(SoftwareEncoder::new(self.settings)?);
        software.ask_for_key();
        let coded = software.encode(picture, out);
        self.which = Which::Software(software);
        coded
    }

    fn ask_for_key(&mut self) {
        match &mut self.which {
            Which::Hardware(hardware) => hardware.ask_for_key(),
            Which::Software(software) => software.ask_for_key(),
        }
    }

    fn on_hardware(&self) -> bool {
        match &self.which {
            Which::Hardware(hardware) => hardware.on_hardware(),
            Which::Software(_) => false,
        }
    }
}
