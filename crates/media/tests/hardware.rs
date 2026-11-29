//! The system's own H.264 encoder, where there is one, and the choice between it and
//! the one on the processor.

#![expect(clippy::unwrap_used, reason = "a test may stop where it stands")]

use palaver_media::picture::{Pattern, Picture, Size};
use palaver_media::video::{
    CameraEncoder, Decode, Encode, Error, HardwareEncoder, Kind, Prefer, Settings, SoftwareDecoder,
};

const fn settings() -> Settings {
    Settings {
        key_every: None,
        ..Settings::new(Size::new(320, 180).unwrap(), 300_000)
    }
}

/// How far apart two pictures are: the mean difference of their brightness, of 255.
fn apart(a: &Picture, b: &Picture) -> u64 {
    assert_eq!(a.size(), b.size());
    let sum: u64 = a
        .luma()
        .iter()
        .zip(b.luma())
        .map(|(x, y)| u64::from(x.abs_diff(*y)))
        .sum();
    sum / a.luma().len() as u64
}

/// Thirty pictures through `encoder` and our own decoder, a key frame asked for at the
/// fifteenth: what each frame was, and how far the last picture decoded is from the
/// nearest of the last pictures given (an encoder may hold one back).
fn through(encoder: &mut impl Encode) -> (Vec<Kind>, u64) {
    let mut pattern = Pattern::new(settings().size, 2);
    let mut decoder = SoftwareDecoder::new().unwrap();
    let mut kinds = Vec::new();
    let mut given = Vec::new();
    let mut shown = None;
    let mut out = Vec::new();
    for step in 0..30 {
        if step == 15 {
            encoder.ask_for_key();
        }
        let picture = pattern.next_picture();
        let kind = encoder.encode(&picture, &mut out).unwrap();
        given.push(picture);
        if let Some(kind) = kind {
            kinds.push(kind);
            if let Some(picture) = decoder.decode(&out).unwrap() {
                shown = Some(picture);
            }
        }
    }
    let shown = shown.unwrap();
    let nearest = given
        .iter()
        .rev()
        .take(3)
        .map(|picture| apart(picture, &shown))
        .min()
        .unwrap();
    (kinds, nearest)
}

/// Whatever Media Foundation has on this machine (the graphics hardware's encoder, or
/// its own on the processor) makes frames that the decoder everyone has can read.
#[test]
fn the_system_s_encoder_makes_what_our_decoder_reads() {
    let mut encoder = match HardwareEncoder::of_the_system(settings()) {
        Ok(encoder) => encoder,
        Err(Error::Absent) => {
            // Every system but Windows, and a Windows without Media Foundation.
            assert!(HardwareEncoder::new(settings()).is_err());
            return;
        }
        Err(error) => panic!("{error}"),
    };
    eprintln!("on the graphics hardware: {}", encoder.on_hardware());
    let (kinds, nearest) = through(&mut encoder);
    assert!(kinds.len() >= 25, "only {} frames", kinds.len());
    assert_eq!(kinds.first(), Some(&Kind::Key));
    let keys = kinds.iter().filter(|kind| **kind == Kind::Key).count();
    assert_eq!(keys, 2, "{kinds:?}");
    assert!(nearest <= 8, "the picture came back {nearest} apart");
}

#[test]
fn a_camera_s_encoder_is_the_hardware_s_only_where_asked_and_there() {
    let mut software = CameraEncoder::new(settings(), Prefer::Software).unwrap();
    assert!(!software.on_hardware());
    let (kinds, nearest) = through(&mut software);
    assert_eq!(kinds.first(), Some(&Kind::Key));
    assert!(nearest <= 8, "the picture came back {nearest} apart");

    // Asked for the hardware's, it is that wherever there is one, and works either way.
    let mut best = CameraEncoder::new(settings(), Prefer::Hardware).unwrap();
    assert_eq!(best.on_hardware(), HardwareEncoder::new(settings()).is_ok());
    let (kinds, nearest) = through(&mut best);
    assert_eq!(kinds.first(), Some(&Kind::Key));
    assert!(nearest <= 8, "the picture came back {nearest} apart");
}

#[test]
fn a_size_the_codec_does_not_take_is_refused_by_either() {
    let odd = Settings::new(Size::new(321, 180).unwrap(), 300_000);
    assert_eq!(HardwareEncoder::new(odd).err(), Some(Error::Size));
    assert_eq!(
        CameraEncoder::new(odd, Prefer::Hardware).err(),
        Some(Error::Size)
    );
}
