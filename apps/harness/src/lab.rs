//! The numbers a curious user may change: what is otherwise fixed in the code.
//!
//! A [`Lab`] is all of them as they stand; a [`Bench`] is the one copy the window, the
//! session and the thread that codes the pictures all read. The window changes it; the
//! others take what it says the next time they look, or, for the sound's settings, the
//! next time a meeting is started. Nothing here is kept from one run to the next.

use crate::live::{Devices, Tuning};
use palaver_media::video::Prefer;
use palaver_sdk::{Offer, Shape};
use std::sync::Mutex;
use std::time::Duration;

/// One size of this machine's camera: whether it is offered, and the rate it is coded
/// at if not the usual for its height.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Offered {
    pub on: bool,
    /// Thousands of bits a second; `None` for the usual.
    pub kbit: Option<u32>,
}

/// Everything that can be changed, as it stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lab {
    /// The sound's settings. They take hold when a meeting is next started.
    pub tuning: Tuning,
    /// How far a size may be stretched before the next size up is asked for, in
    /// percent of its height.
    pub stretch: u32,
    /// How long another size must have been the one to watch before it is changed to.
    pub hold: Duration,
    /// The largest size to ask for, by its height; `None` for whatever is offered.
    pub largest: Option<u32>,
    /// How long someone on another page must have been speaking before they are
    /// brought to the first.
    pub speaks_for: Duration,
    /// How long someone keeps a place on the circle's floor after they were last heard.
    pub floor_for: Duration,
    /// This machine's camera whole, halved and quartered.
    pub sizes: [Offered; 3],
    /// A key frame by itself this often.
    pub key_every: Duration,
    /// The fewest frames between two key frames made because they were asked for.
    pub key_gap: u32,
    /// Which encoder codes this machine's camera, where there is a choice.
    pub encoder: Prefer,
    /// Whether this machine's camera is asked to keep its pace whatever the light.
    pub steady: bool,
}

impl Default for Lab {
    /// As the code has always had them.
    fn default() -> Self {
        let usual = Offered {
            on: true,
            kbit: None,
        };
        Self {
            tuning: Tuning::default(),
            stretch: 25,
            hold: Duration::from_millis(500),
            largest: None,
            speaks_for: Duration::from_secs(2),
            floor_for: Duration::from_secs(20),
            sizes: [usual; 3],
            key_every: Duration::from_secs(10),
            key_gap: 15,
            encoder: Prefer::Hardware,
            steady: true,
        }
    }
}

impl Lab {
    /// What a camera whose pictures are `width` by `height`, `per_second` a second,
    /// offers the meeting: each size that is on, at its rate.
    #[must_use]
    pub fn offers(&self, width: u32, height: u32, per_second: u32) -> Vec<Offer> {
        // Whole, halved and quartered, in that order, as far as the camera divides.
        let usual = Offer::sizes_of(width, height, per_second);
        let mut offers = Vec::new();
        for (offer, chosen) in usual.into_iter().zip(self.sizes) {
            if !chosen.on {
                continue;
            }
            let bitrate = chosen
                .kbit
                .map_or(offer.shape.bitrate, |kbit| kbit.saturating_mul(1000));
            offers.push(Offer {
                shape: Shape {
                    bitrate,
                    ..offer.shape
                },
                ..offer
            });
        }
        offers
    }

    /// A key frame by itself every this many pictures, at `per_second` a second: one
    /// at the least.
    #[must_use]
    pub fn key_every_frames(&self, per_second: u32) -> u32 {
        let millis = u64::try_from(self.key_every.as_millis()).unwrap_or(u64::MAX);
        let frames = millis.saturating_mul(u64::from(per_second)) / 1000;
        u32::try_from(frames).unwrap_or(u32::MAX).max(1)
    }
}

/// The one copy of the [`Lab`] that everything reads, and of which microphone and
/// speaker are chosen.
#[derive(Debug, Default)]
pub struct Bench(Mutex<Lab>, Mutex<Devices>);

impl Bench {
    /// A bench that begins with the sound tuned as `tuning` says, and the rest as usual.
    #[must_use]
    pub fn tuned(tuning: Tuning) -> Self {
        let lab = Lab {
            tuning,
            ..Lab::default()
        };
        Self(Mutex::new(lab), Mutex::default())
    }

    /// Everything as it stands.
    #[must_use]
    pub fn get(&self) -> Lab {
        self.0.lock().map(|lab| *lab).unwrap_or_default()
    }

    pub fn set(&self, lab: Lab) {
        if let Ok(mut held) = self.0.lock() {
            *held = lab;
        }
    }

    /// The microphone and speaker chosen: sound is started on these.
    #[must_use]
    pub fn devices(&self) -> Devices {
        self.1
            .lock()
            .map(|devices| devices.clone())
            .unwrap_or_default()
    }

    pub fn set_devices(&self, devices: Devices) {
        if let Ok(mut held) = self.1.lock() {
            *held = devices;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(offers: &[Offer]) -> Vec<(u32, u32)> {
        offers
            .iter()
            .map(|offer| (offer.shape.height, offer.shape.bitrate))
            .collect()
    }

    #[test]
    fn as_usual_a_camera_is_offered_at_three_sizes_and_their_usual_rates() {
        let lab = Lab::default();
        assert_eq!(
            said(&lab.offers(1280, 720, 30)),
            [(720, 1_500_000), (360, 500_000), (180, 150_000)]
        );
        // Ten seconds at thirty a second.
        assert_eq!(lab.key_every_frames(30), 300);
    }

    #[test]
    fn a_size_can_be_withdrawn_and_another_given_a_rate_of_its_own() {
        let mut lab = Lab::default();
        lab.sizes[0].on = false;
        lab.sizes[2].kbit = Some(90);
        assert_eq!(
            said(&lab.offers(1280, 720, 30)),
            [(360, 500_000), (180, 90_000)]
        );
        // A camera too small to quarter has no third size to speak of.
        lab.sizes[0].on = true;
        assert_eq!(said(&lab.offers(320, 180, 30)).len(), 2);
        // Nothing on is no camera at all.
        lab.sizes = [Offered {
            on: false,
            kbit: None,
        }; 3];
        assert!(lab.offers(1280, 720, 30).is_empty());
    }

    #[test]
    fn a_key_frame_comes_every_so_many_pictures_and_one_at_the_least() {
        let lab = Lab {
            key_every: Duration::from_secs(2),
            ..Lab::default()
        };
        assert_eq!(lab.key_every_frames(30), 60);
        let none = Lab {
            key_every: Duration::ZERO,
            ..Lab::default()
        };
        assert_eq!(none.key_every_frames(30), 1);
    }

    #[test]
    fn a_bench_gives_back_what_it_was_last_given() {
        let tuning = Tuning {
            lead_ms: 60,
            ..Tuning::default()
        };
        let bench = Bench::tuned(tuning);
        assert_eq!(bench.get().tuning.lead_ms, 60);
        assert_eq!(bench.get().stretch, 25);
        bench.set(Lab {
            stretch: 10,
            ..bench.get()
        });
        assert_eq!((bench.get().stretch, bench.get().tuning.lead_ms), (10, 60));
    }
}
