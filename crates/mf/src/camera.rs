//! Cameras: what one can give, which of it to take, and its pictures as three planes.
//!
//! All of this is plain logic and safe, on every system. Opening a camera and reading
//! it is in `capture`, on Windows.

/// A camera, as the system names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraInfo {
    pub name: String,
}

/// How a camera packs the pixels of a picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    /// Brightness for every pixel, then colour for every two by two, woven together.
    Nv12,
    /// Brightness for every pixel and colour for every two across, woven together.
    Yuy2,
    /// Each picture a JPEG: the system decodes it before it is given to us.
    Mjpeg,
    /// Something else, by the four letters it goes by. The system may or may not be
    /// able to turn it into one of the above.
    Other([u8; 4]),
}

impl core::fmt::Display for PixelFormat {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Nv12 => f.write_str("NV12"),
            Self::Yuy2 => f.write_str("YUY2"),
            Self::Mjpeg => f.write_str("MJPG"),
            Self::Other(letters) => {
                for letter in letters {
                    let shown = if letter.is_ascii_graphic() {
                        char::from(*letter)
                    } else {
                        '?'
                    };
                    write!(f, "{shown}")?;
                }
                Ok(())
            }
        }
    }
}

/// One way a camera can give its pictures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mode {
    pub width: u32,
    pub height: u32,
    /// Pictures a second, to the nearest whole one.
    pub per_second: u32,
    pub format: PixelFormat,
}

impl core::fmt::Display for Mode {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let Self {
            width,
            height,
            per_second,
            format,
        } = self;
        write!(f, "{width} × {height} at {per_second} a second, {format}")
    }
}

/// What is wanted of a camera: pictures this large, this many a second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Want {
    pub width: u32,
    pub height: u32,
    pub per_second: u32,
}

/// Fewer pictures a second than this is not moving pictures; a mode that slow is taken
/// only when there is nothing quicker. (Many cameras give their largest sizes this
/// slowly in every format but one.)
const TOO_SLOW: u32 = 15;

/// The modes of a camera that can be used, by their places in `modes`, the best for
/// `want` first. A mode whose width or height is odd, or nought, cannot.
///
/// The best is, in this order: one in a format known to be readable; one that is not
/// too slow to be moving pictures; one no higher than wanted, and of those the highest
/// (or else the least too high); one of the wanted shape; one at least as quick as
/// wanted, and of those the least quicker; and one that costs least to unpack.
#[must_use]
pub fn best_modes(modes: &[Mode], want: Want) -> Vec<usize> {
    let key = |mode: &Mode| {
        let unknown = matches!(mode.format, PixelFormat::Other(_));
        let too_slow = mode.per_second < TOO_SLOW.min(want.per_second);
        let over = mode.height > want.height;
        let off = mode.height.abs_diff(want.height);
        // Shapes compared without dividing: nought when they are the same.
        let shape = (u64::from(mode.width) * u64::from(want.height))
            .abs_diff(u64::from(mode.height) * u64::from(want.width));
        let slow = mode.per_second < want.per_second;
        let pace = mode.per_second.abs_diff(want.per_second);
        let cost = match mode.format {
            PixelFormat::Nv12 => 0u8,
            PixelFormat::Yuy2 => 1,
            PixelFormat::Mjpeg => 2,
            PixelFormat::Other(_) => 3,
        };
        (unknown, too_slow, over, off, shape, slow, pace, cost)
    };
    let usable = |mode: &Mode| {
        mode.width > 0
            && mode.height > 0
            && mode.width.is_multiple_of(2)
            && mode.height.is_multiple_of(2)
    };
    let mut places: Vec<usize> = (0..modes.len())
        .filter(|place| modes.get(*place).is_some_and(usable))
        .collect();
    places.sort_by_key(|place| modes.get(*place).map(key));
    places
}

/// How many pixels a picture has, and how many pairs of colour values: a quarter as
/// many. `None` if either measure is odd or nought.
fn counts(width: u32, height: u32) -> Option<(usize, usize)> {
    let whole = crate::nv12_len(width, height)?;
    let pixels = whole / 3 * 2;
    Some((pixels, pixels / 4))
}

/// Take a picture packed as NV12 apart into its three planes, each made the size it must be.
///
/// `false`, and the planes left as they were, if `nv12` is not the size of a picture
/// `width` by `height`.
pub fn split_nv12(
    nv12: &[u8],
    (width, height): (u32, u32),
    luma: &mut Vec<u8>,
    blue: &mut Vec<u8>,
    red: &mut Vec<u8>,
) -> bool {
    let Some((pixels, pairs)) = counts(width, height) else {
        return false;
    };
    let Some((y, colour)) = nv12.split_at_checked(pixels) else {
        return false;
    };
    if colour.len() != pairs * 2 {
        return false;
    }
    luma.clear();
    luma.extend_from_slice(y);
    blue.clear();
    red.clear();
    for pair in colour.chunks_exact(2) {
        if let [b, r] = pair {
            blue.push(*b);
            red.push(*r);
        }
    }
    true
}

/// Take a picture packed as YUY2 apart into three planes, each made the size it must be.
///
/// YUY2 has colour for every row; the planes have it for every two, so each value is
/// the mean of the two rows'. `false`, and the planes left as they were, if `yuy2` is
/// not the size of a picture `width` by `height`.
pub fn split_yuy2(
    yuy2: &[u8],
    (width, height): (u32, u32),
    luma: &mut Vec<u8>,
    blue: &mut Vec<u8>,
    red: &mut Vec<u8>,
) -> bool {
    let Some((pixels, _)) = counts(width, height) else {
        return false;
    };
    // Two bytes to a pixel: a brightness, and a colour value shared with its neighbour.
    let row = width as usize * 2;
    if yuy2.len() != pixels * 2 {
        return false;
    }
    luma.clear();
    luma.extend(yuy2.iter().step_by(2));
    blue.clear();
    red.clear();
    for two_rows in yuy2.chunks_exact(row * 2) {
        let (upper, lower) = two_rows.split_at(row);
        for (above, below) in upper.chunks_exact(4).zip(lower.chunks_exact(4)) {
            if let ([_, b0, _, r0], [_, b1, _, r1]) = (above, below) {
                blue.push(mean(*b0, *b1));
                red.push(mean(*r0, *r1));
            }
        }
    }
    true
}

/// The mean of two bytes, rounded up from the half.
fn mean(a: u8, b: u8) -> u8 {
    u8::try_from((u16::from(a) + u16::from(b)).div_ceil(2)).unwrap_or(u8::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WANT: Want = Want {
        width: 1280,
        height: 720,
        per_second: 30,
    };

    const fn mode(width: u32, height: u32, per_second: u32, format: PixelFormat) -> Mode {
        Mode {
            width,
            height,
            per_second,
            format,
        }
    }

    fn best(modes: &[Mode]) -> Option<Mode> {
        best_modes(modes, WANT)
            .first()
            .and_then(|place| modes.get(*place))
            .copied()
    }

    #[test]
    fn the_size_wanted_is_taken_at_the_pace_wanted_in_the_cheapest_format() {
        use PixelFormat::{Mjpeg, Nv12, Yuy2};
        // As a common webcam lists them: every size both ways, the large ones slow
        // unless they are JPEGs.
        let webcam = [
            mode(640, 480, 30, Yuy2),
            mode(1280, 720, 10, Yuy2),
            mode(1920, 1080, 5, Yuy2),
            mode(640, 480, 30, Mjpeg),
            mode(1280, 720, 30, Mjpeg),
            mode(1920, 1080, 30, Mjpeg),
        ];
        assert_eq!(best(&webcam), Some(mode(1280, 720, 30, Mjpeg)));
        // The same size and pace two ways: the one that costs less to unpack.
        let both = [mode(1280, 720, 30, Mjpeg), mode(1280, 720, 30, Nv12)];
        assert_eq!(best(&both), Some(mode(1280, 720, 30, Nv12)));
        // Thirty a second over sixty, and sixty over fifteen.
        let paces = [mode(1280, 720, 60, Nv12), mode(1280, 720, 30, Nv12)];
        assert_eq!(best(&paces), Some(mode(1280, 720, 30, Nv12)));
        let paces = [mode(1280, 720, 60, Nv12), mode(1280, 720, 15, Nv12)];
        assert_eq!(best(&paces), Some(mode(1280, 720, 60, Nv12)));
    }

    #[test]
    fn without_the_size_wanted_the_nearest_below_is_taken_or_else_the_least_above() {
        use PixelFormat::{Nv12, Yuy2};
        let small = [mode(320, 240, 30, Yuy2), mode(640, 480, 30, Yuy2)];
        assert_eq!(best(&small), Some(mode(640, 480, 30, Yuy2)));
        let large = [mode(3840, 2160, 30, Nv12), mode(1920, 1080, 30, Nv12)];
        assert_eq!(best(&large), Some(mode(1920, 1080, 30, Nv12)));
        // Of two as high, the one of the shape wanted.
        let shapes = [mode(960, 720, 30, Nv12), mode(1280, 720, 30, Nv12)];
        assert_eq!(best(&shapes), Some(mode(1280, 720, 30, Nv12)));
        // Smaller and moving, rather than the size wanted five times a second.
        let slow = [mode(1280, 720, 5, Yuy2), mode(640, 480, 30, Yuy2)];
        assert_eq!(best(&slow), Some(mode(640, 480, 30, Yuy2)));
    }

    #[test]
    fn what_cannot_be_used_is_left_out_and_what_may_not_be_readable_comes_last() {
        use PixelFormat::{Nv12, Other};
        let odd = [mode(1281, 720, 30, Nv12), mode(0, 0, 30, Nv12)];
        assert_eq!(best_modes(&odd, WANT), Vec::<usize>::new());
        let strange = [
            mode(1280, 720, 30, Other(*b"H264")),
            mode(640, 360, 30, Nv12),
        ];
        assert_eq!(best_modes(&strange, WANT), [1, 0]);
        assert_eq!(best_modes(&[], WANT), Vec::<usize>::new());
        assert_eq!(
            mode(1280, 720, 30, Other(*b"H264")).to_string(),
            "1280 × 720 at 30 a second, H264"
        );
    }

    #[test]
    fn nv12_comes_apart_into_its_planes() {
        // Four by two: eight of brightness, then two pairs of colour.
        let nv12 = [1, 2, 3, 4, 5, 6, 7, 8, 10, 20, 11, 21];
        let (mut luma, mut blue, mut red) = (vec![9], vec![9], vec![9]);
        assert!(split_nv12(&nv12, (4, 2), &mut luma, &mut blue, &mut red));
        assert_eq!(luma, [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(
            (blue.as_slice(), red.as_slice()),
            ([10, 11].as_slice(), [20, 21].as_slice())
        );
        // And goes back together as it was.
        let mut again = [0u8; 12];
        assert!(crate::weave_nv12(&luma, &blue, &red, &mut again));
        assert_eq!(again, nv12);
        // Of another size, or of none, it is refused and nothing is touched.
        assert!(!split_nv12(
            &nv12[..11],
            (4, 2),
            &mut luma,
            &mut blue,
            &mut red
        ));
        assert!(!split_nv12(&nv12, (3, 2), &mut luma, &mut blue, &mut red));
        assert_eq!(luma.len(), 8);
    }

    #[test]
    fn yuy2_comes_apart_with_its_colour_halved_down_the_picture() {
        // Four by two. Each row: Y U Y V, Y U Y V.
        let yuy2 = [
            1, 100, 2, 200, 3, 110, 4, 210, // the upper row
            5, 102, 6, 203, 7, 110, 8, 210, // the lower
        ];
        let (mut luma, mut blue, mut red) = (Vec::new(), Vec::new(), Vec::new());
        assert!(split_yuy2(&yuy2, (4, 2), &mut luma, &mut blue, &mut red));
        assert_eq!(luma, [1, 2, 3, 4, 5, 6, 7, 8]);
        // The mean of the two rows, rounded up from the half.
        assert_eq!(blue, [101, 110]);
        assert_eq!(red, [202, 210]);
        assert!(!split_yuy2(
            &yuy2[..15],
            (4, 2),
            &mut luma,
            &mut blue,
            &mut red
        ));
        assert!(!split_yuy2(&yuy2, (4, 3), &mut luma, &mut blue, &mut red));
    }
}
