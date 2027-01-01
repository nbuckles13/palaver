//! What the window says and where it puts things, apart from the drawing of them.
//!
//! Everything here is a plain function of what is known, so that it is tested without a
//! window. The drawing code in [`crate::ui`] decides nothing but colours and layout.

use crate::check::Finding;
use crate::history::Path;
use palaver_media::process::NoiseStrength;
use palaver_media::video::Prefer;
use palaver_sdk::{Open, Passing, Reach, Room};
use std::time::Duration;

/// The quietest and the loudest level the meter shows, on the scale of
/// [`palaver_media::level`]: above the hiss of a quiet room, and close to full scale.
pub const METER_FLOOR: u8 = 72;
pub const METER_TOP: u8 = 120;
/// How far the meter falls each time it is drawn, as a share of its length. It rises at
/// once and falls slowly, so that a peak can be read.
pub const METER_FALL: f32 = 0.06;

/// A level as a share of the meter's length, from 0 to 1.
#[must_use]
pub fn meter_share(level: u8) -> f32 {
    let span = f32::from(METER_TOP.saturating_sub(METER_FLOOR));
    (f32::from(level.saturating_sub(METER_FLOOR)) / span).clamp(0.0, 1.0)
}

/// Where the meter stands, given where it stood and the level now.
#[must_use]
pub fn meter_after(stood: f32, level: u8) -> f32 {
    meter_share(level).max(stood - METER_FALL).max(0.0)
}

/// The system the program runs on, for where it names the system's own settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum System {
    Windows,
    Mac,
    Other,
}

impl System {
    /// The one this program was built for.
    pub const HERE: Self = if cfg!(target_os = "windows") {
        Self::Windows
    } else if cfg!(target_os = "macos") {
        Self::Mac
    } else {
        Self::Other
    };
}

/// Said under the details' meter of a muted microphone, which moves all the same.
pub const MUTED_SAID: &str = "You are muted: nobody in the meeting hears this. The bar still shows what the microphone picks up.";

/// The Lab's tab while anything in it is not as usual, and what that means.
pub const LAB_CHANGED: &str = "Lab •";
pub const LAB_CHANGED_SAID: &str = "Something here is not as usual, and is kept for the next run. \"Back to the usual\" undoes it.";
/// The start screen's way into the Lab, marked like the tab; and what it is for.
#[must_use]
pub const fn lab_button(changed: bool) -> &'static str {
    if changed { LAB_CHANGED } else { "Lab" }
}
pub const LAB_BUTTON_SAID: &str =
    "Settings to try things with. Some take hold only when a meeting is started.";
/// The Lab's way to have the conductor rewire a link, and what it is for.
pub const REWIRE: &str = "Rewire a link";
pub const REWIRE_SAID: &str = "Gives someone a link to somebody it had none to, and takes one of its others away, for the sake of it. Nobody should hear or see a thing: watch the Map.";
pub const WIRE_AFRESH: &str = "Wire afresh";
pub const WIRE_AFRESH_SAID: &str = "Has the conductor wire the meeting as it would from nothing, for those here now. The conductor chose every link there is, but one change at a time: each new plan keeps the links of the last wherever it can, so that as few as possible move when someone comes or goes. After many such changes, or a link rewired by hand, the meeting is wired well enough but not always as it would be if drawn in one go for those here now. This draws it in one go. Links are added before any is given up: nobody should hear or see a thing.";
/// What came of asking for that.
#[must_use]
pub const fn wired_afresh_said(will: bool) -> &'static str {
    if will {
        "The meeting is being wired afresh: watch the Map."
    } else {
        "Nothing was wired afresh: a change is still under way."
    }
}
/// Why it cannot be pressed: only whoever conducts decides the wiring.
#[must_use]
pub fn conductor_only(conductor: Option<&str>) -> String {
    conductor.map_or_else(
        || String::from("Only the current conductor can use these."),
        |name| format!("Only the current conductor, {name}, can use these."),
    )
}
/// What came of asking.
pub const NO_REWIRE: &str =
    "Nothing was rewired: a change is still under way, or everyone is linked to everyone already.";
#[must_use]
pub fn rewired_said(who: &str, from: &str, to: &str) -> String {
    format!("{who} is being given a link to {to} in place of the one to {from}.")
}
pub const LEGEND_RETIRING: &str = "Sound, on its way out";
pub const LEGEND_FRESH: &str = "Just added";
/// Said in the Lab while everything is as usual.
/// The Lab's way back, what it does, and why it cannot be pressed when it cannot.
pub const LAB_BACK: &str = "Back to the usual";
pub const LAB_BACK_SAID: &str =
    "Puts everything in the Lab back as it is when nothing has been changed.";
pub const LAB_BACK_NOTHING: &str = "Nothing in the Lab has been changed: everything is as usual.";
/// What stands under the things this machine has to keep up with.
pub const LOAD_HINT: &str = "Click a name to see its line below.";
pub const LAB_KEPT: &str = "What is changed here is kept for the next run.";

/// Said there of a microphone that is not muted.
pub const UNMUTED_SAID: &str = "You are not muted: everyone in the meeting hears this.";

/// What to say of the microphone while it is being tried, under its meter. How a
/// microphone is judged is the same everywhere; where to look to put it right is not.
#[must_use]
pub const fn microphone_hint(finding: Finding, system: System) -> &'static str {
    match (finding, system) {
        (Finding::TooSoon | Finding::NothingSaid, _) => "Say something. The bar should move.",
        (Finding::Good, _) => "You are heard well.",
        (Finding::Faint, _) => {
            "You are heard, but faintly. Move closer to the microphone, or raise its level in the system's sound settings."
        }
        (Finding::NoSignal, System::Mac) => {
            "Nothing at all is coming from this microphone. It may be muted or switched off, or Palaver may not be allowed the microphone (System Settings, Privacy & Security, Microphone)."
        }
        (Finding::NoSignal, System::Windows) => {
            "Nothing at all is coming from this microphone. It may be muted or switched off, or apps may not be allowed the microphone (Settings, Privacy & security, Microphone)."
        }
        (Finding::NoSignal, System::Other) => {
            "Nothing at all is coming from this microphone. It may be muted or switched off, on the device or in the system's sound settings."
        }
        (Finding::Processed, System::Windows) => {
            "Windows is cleaning this microphone before Palaver gets it (Voice Focus or Voice Clarity). You may be heard faintly and cut off between words; turning that off often sounds better. If the microphone then hisses, turn it back on."
        }
        (Finding::Processed, System::Mac) => {
            "The system is cleaning this microphone before Palaver gets it (Voice Isolation, under Mic Mode in the menu bar). You may be heard faintly and cut off between words; Standard often sounds better."
        }
        (Finding::Processed, System::Other) => {
            "Something is cleaning this microphone before Palaver gets it (noise suppression in the system or the device). You may be heard faintly and cut off between words; turning that off often sounds better. If the microphone then hisses, turn it back on."
        }
    }
}

/// What to say of the microphone during a meeting: only of what stays wrong whether or
/// not anyone is speaking, so that it does not come and go with each word.
#[must_use]
pub const fn microphone_warning(finding: Finding, system: System) -> Option<&'static str> {
    match finding {
        Finding::NoSignal | Finding::Processed => Some(microphone_hint(finding, system)),
        Finding::TooSoon | Finding::NothingSaid | Finding::Faint | Finding::Good => None,
    }
}

/// A way into the system's own settings: what the link says, and the address the system
/// opens them by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingsLink {
    pub label: &'static str,
    pub address: &'static str,
}

/// The steps to put a microphone right in the system's settings: a sentence with a link
/// in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Steps {
    pub before: &'static str,
    /// The words of the sentence that open the settings when clicked.
    pub link: SettingsLink,
    pub after: String,
}

/// The steps to put a microphone right, where they are known well enough to give: on
/// Windows, where its cleaning is switched off for the microphone called `device`.
#[must_use]
pub fn microphone_steps(finding: Finding, system: System, device: &str) -> Option<Steps> {
    match (finding, system) {
        (Finding::Processed, System::Windows) => Some(Steps {
            before: "To turn it off: ",
            link: SettingsLink {
                label: "open the sound settings",
                address: "ms-settings:sound",
            },
            after: format!(
                ", choose \u{201c}{device}\u{201d} under Input, and under Advanced settings set Audio enhancements to Off. That turns Voice Focus off as well."
            ),
        }),
        _ => None,
    }
}

/// Where in the system's settings a microphone is put right, where there is an address.
///
/// Whatever is found, so that the way in stays where it is while the finding comes
/// and goes with each word. `None` on systems with no one place for it.
#[must_use]
pub const fn settings_for(finding: Finding, system: System) -> Option<SettingsLink> {
    match (finding, system) {
        (_, System::Windows) => Some(SettingsLink {
            label: "Open the sound settings",
            address: "ms-settings:sound",
        }),
        // The Mac's Voice Isolation is in its menu bar, which has no address, and the
        // sound settings are not where it is put right.
        (Finding::Processed, System::Mac) | (_, System::Other) => None,
        (_, System::Mac) => Some(SettingsLink {
            label: "Open the sound settings",
            address: "x-apple.systempreferences:com.apple.preference.sound?input",
        }),
    }
}

/// Whether a finding is of something wrong, to be shown as a warning.
#[must_use]
pub const fn is_trouble(finding: Finding) -> bool {
    matches!(
        finding,
        Finding::NoSignal | Finding::Processed | Finding::Faint
    )
}

/// The line under the title while nobody the ticket names has answered yet.
pub const JOINING: &str = "joining…";

/// The line under the title: how many are here and for how long.
#[must_use]
pub fn header(here: usize, seconds: u64) -> String {
    format!(
        "{:02} here · {:02}:{:02}:{:02}",
        here.max(1),
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// The line about the connections: how many, of what kind, and the network if known.
#[must_use]
pub fn links_line(links: usize, network: Option<&str>) -> String {
    let mut line = match links {
        0 => String::from("no links yet · no server"),
        1 => String::from("1 link · direct · no server"),
        links => format!("{links} links · direct · no server"),
    };
    if let Some(network) = network.filter(|network| *network != "unknown") {
        line.push_str(" · ");
        line.push_str(network);
    }
    line
}

/// A length of time as whole milliseconds.
#[must_use]
pub fn millis(time: Duration) -> String {
    format!("{} ms", time.as_millis())
}

/// What is said of a noisy microphone while it is being tried: that more noise
/// suppression will be added, where that is left to Palaver, and nothing where the
/// strength was fixed by whoever started it.
#[must_use]
pub const fn noisy_hint(noisy: bool, by_ear: bool) -> Option<&'static str> {
    if noisy && by_ear {
        Some(
            "Palaver hears a lot of background noise from this microphone, and will add extra noise suppression to compensate.",
        )
    } else {
        None
    }
}

/// What the details say of this machine's picture as it would be sent: the rate, and
/// what coding costs.
#[must_use]
pub fn coding_line(bitrate: u64, encode: Duration, decode: Duration, let_go: u32) -> String {
    let tenths = |span: Duration| {
        let tenths = span.as_micros() / 100;
        format!("{}.{}", tenths / 10, tenths % 10)
    };
    let line = format!(
        "as sent: {} kbit/s · {} ms to encode · {} ms to decode",
        bitrate / 1000,
        tenths(encode),
        tenths(decode)
    );
    if let_go > 0 {
        format!("{line} · {let_go} let go of late")
    } else {
        line
    }
}

/// What the button says that shows this machine's own picture, or hides it.
#[must_use]
pub const fn self_view(shown: bool) -> &'static str {
    if shown {
        "Hide my picture"
    } else {
        "My picture"
    }
}

/// How `count` tiles are laid out in a room `width` by `height`: how many to a row,
/// and how wide and high each is, with room under each for a name.
///
/// Of one to five to a row, whichever makes the tiles largest; each in the shape of a
/// screen (16 by 9).
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "counts of tiles, at most 25, as sizes on the screen"
)]
pub fn grid(count: usize, width: f32, height: f32) -> (usize, f32, f32) {
    let count = count.max(1);
    let mut best = (1, 0.0f32);
    for across in 1..=count.min(5) {
        let rows = count.div_ceil(across) as f32;
        let wide = (width - GRID_GAP * (across - 1) as f32) / across as f32;
        let tall = (wide * 9.0 / 16.0).min(height / rows - GRID_NAME);
        if tall > best.1 {
            best = (across, tall);
        }
    }
    let tall = best.1.max(45.0);
    (best.0, tall * 16.0 / 9.0, tall)
}

/// The room between two tiles of the grid, and what a name under a tile takes.
pub const GRID_GAP: f32 = 10.0;
pub const GRID_NAME: f32 = 30.0;

/// What the grid says of its pages: which is looked at, of how many.
#[must_use]
pub fn page_line(page: usize, pages: usize) -> String {
    format!("Page {} of {pages}", page.saturating_add(1))
}

/// `text` if it is at most `most` letters long, and otherwise its beginning with a
/// mark that there was more.
#[must_use]
pub fn shortened(text: &str, most: usize) -> String {
    if text.chars().count() <= most {
        return text.to_owned();
    }
    let kept: String = text.chars().take(most.saturating_sub(1)).collect();
    format!("{}…", kept.trim_end())
}

/// How far across a person's disc on a map may be, for people at `places` in a room
/// `width` by `height`.
///
/// As large as leaves each clear of whoever is nearest it, with room for a name under
/// one that stands over another; no more than 140, and no less than 36.
#[must_use]
pub fn map_disc(places: &[(f32, f32)], width: f32, height: f32) -> f32 {
    // The room the centres are spread over is what the discs and names leave of it:
    // see where the map is drawn.
    let fits = |across: f32| {
        let wide = width - across - 60.0;
        let tall = height - across - GRID_NAME - 8.0;
        if wide < 0.0 || tall < 0.0 {
            return false;
        }
        places.iter().enumerate().all(|(n, one)| {
            places.iter().skip(n + 1).all(|other| {
                let (over, down) = ((one.0 - other.0) * wide, (one.1 - other.1) * tall);
                // Beside each other a gap is enough; one over the other, a name too.
                let name = GRID_NAME * (down.abs() / (over.abs() + down.abs()).max(1.0));
                over.hypot(down) >= across + GRID_GAP + name
            })
        })
    };
    let mut across = 140.0;
    while across > 36.0 && !fits(across) {
        across -= 2.0;
    }
    across
}

/// What the map's two kinds of line and its filled dot stand for.
pub const LEGEND_SOUND: &str = "Sound travels here";
pub const LEGEND_SPARE: &str = "Spare link";
pub const LEGEND_CONDUCTS: &str = "Conducts";

/// What the map says where the way a picture comes is written, while nobody is
/// pointed at.
pub const ROUTE_HINT: &str = "Point at someone to see the way their picture comes to you.";

/// How `name`'s picture comes to this machine, in words: through `by`,
/// nearest `name` first; directly, if through nobody.
#[must_use]
pub fn route_said(name: &str, by: &[&str]) -> String {
    match by {
        [] => format!("{name}'s picture comes to you directly."),
        [one] => format!("{name}'s picture comes to you through {one}."),
        [first @ .., last] => format!(
            "{name}'s picture comes to you through {} and {last}.",
            first.join(", ")
        ),
    }
}

/// The links sound takes from `from` to `me` on a map, as pairs of people by number,
/// nearest `from` first. `links` are as for [`map_places`]. Empty if sound does not
/// reach, or the two are the same.
#[must_use]
pub fn map_route(
    count: usize,
    links: &[(usize, usize, bool)],
    me: usize,
    from: usize,
) -> Vec<(usize, usize)> {
    // Who each person hears me through, found outwards from me.
    let mut towards: Vec<Option<usize>> = vec![None; count];
    let mut reached = vec![me];
    let mut next = 0;
    while let Some(at) = reached.get(next).copied() {
        next += 1;
        for (one, other, sound) in links {
            let beyond = match (*sound, *one == at, *other == at) {
                (true, true, false) => *other,
                (true, false, true) => *one,
                _ => continue,
            };
            if beyond != me && towards.get(beyond).is_some_and(Option::is_none) {
                if let Some(place) = towards.get_mut(beyond) {
                    *place = Some(at);
                }
                reached.push(beyond);
            }
        }
    }
    let mut route = Vec::new();
    let mut at = from;
    while let Some(nearer) = towards.get(at).copied().flatten() {
        route.push((at, nearer));
        at = nearer;
        if route.len() > count {
            break;
        }
    }
    route
}

/// The links a picture takes from `from` to `me`, when it is known to come to `me`
/// `by` a neighbour.
///
/// That last link is as it is; the rest is the shortest way from `from` to that
/// neighbour, which is how it comes unless a machine on the way has turned it too:
/// only the neighbour a machine takes a picture from is known to it. Without `by`,
/// the shortest way all along, as [`map_route`].
#[must_use]
pub fn map_route_by(
    count: usize,
    links: &[(usize, usize, bool)],
    me: usize,
    from: usize,
    by: Option<usize>,
) -> Vec<(usize, usize)> {
    let Some(by) = by.filter(|by| *by != me) else {
        return map_route(count, links, me, from);
    };
    // It does not come through this machine on its way to this machine.
    let others: Vec<(usize, usize, bool)> = links
        .iter()
        .filter(|(one, other, _)| *one != me && *other != me)
        .copied()
        .collect();
    let mut route = map_route(count, &others, by, from);
    route.push((by, me));
    route
}

/// How a link reaches its peer, in a word or two; nothing where it is not known.
#[must_use]
pub fn path_name(path: Path) -> String {
    let reach = match path.reach {
        Some(Reach::Local) => "Local",
        Some(Reach::Public(_)) => "Public",
        Some(Reach::Routed) => "Via routing",
        Some(Reach::Pending) => return String::from("Pending"),
        None => return String::from("—"),
    };
    if path.ipv6 {
        format!("{reach} · IPv6")
    } else {
        String::from(reach)
    }
}

/// The same at length, for under the pointer: how `name` is reached, and which of
/// the two machines opened the connection.
#[must_use]
pub fn path_said(path: Path, name: &str) -> String {
    let reach = match path.reach {
        Some(Reach::Local) => format!("You and {name} are on the same network."),
        Some(Reach::Public(Open::Theirs)) => {
            format!("You reached {name} on their public address.")
        }
        Some(Reach::Public(Open::Ours)) => format!("{name} reached you on your public address."),
        Some(Reach::Public(Open::Both)) => {
            format!("You and {name} reach each other on public addresses.")
        }
        Some(Reach::Routed) => format!(
            "You and {name} are each behind a router (a NAT), and each reached out to the \
             other to get through."
        ),
        Some(Reach::Pending) => {
            return format!("Finding out how you and {name} reach each other.");
        }
        None => return String::from("How this link was made is not known."),
    };
    let opened = if path.opened_here {
        String::from("This machine opened the connection in use.")
    } else {
        format!("{name}'s machine opened the connection in use.")
    };
    format!("{reach} {opened}")
}

/// Several numbers kept over time, added together second by second.
///
/// Each is taken to end now, so a shorter one counts for its last seconds. A second
/// in which none has a value has none.
#[must_use]
pub fn summed(pasts: &[&[Option<u32>]]) -> Vec<Option<u32>> {
    let longest = pasts.iter().map(|past| past.len()).max().unwrap_or(0);
    (0..longest)
        .map(|at| {
            // Counted back from the end, where all of them are now.
            let back = longest - at;
            let values = pasts.iter().filter_map(|past| {
                let place = past.len().checked_sub(back)?;
                past.get(place).copied().flatten()
            });
            values.fold(None, |sum: Option<u32>, value| {
                Some(sum.unwrap_or(0).saturating_add(value))
            })
        })
        .collect()
}

/// What a strength of noise removal is called; `None` lets the program choose.
#[must_use]
pub const fn noise_name(noise: Option<NoiseStrength>) -> &'static str {
    match noise {
        None => "Automatic",
        Some(NoiseStrength::Low) => "Low",
        Some(NoiseStrength::Moderate) => "Moderate",
        Some(NoiseStrength::High) => "High",
        Some(NoiseStrength::VeryHigh) => "Very high",
    }
}

/// What the largest size to ask for is called, by its height; `None` is no limit.
#[must_use]
pub fn largest_name(largest: Option<u32>) -> String {
    largest.map_or_else(
        || String::from("Whatever is offered"),
        |high| format!("{high}p"),
    )
}

/// The size of a camera's picture whole (`place` nought), halved or quartered, by its
/// height: `720p`. A camera not yet seen is taken to be 720 high.
#[must_use]
pub fn size_name(camera: Option<(u32, u32)>, place: usize) -> String {
    let high = camera.map_or(720, |(_, height)| height);
    format!("{}p", high >> place.min(2))
}

/// The rate a size of a camera is usually coded at, in thousands of bits a second.
#[must_use]
pub const fn usual_kbit(camera: Option<(u32, u32)>, place: usize) -> u32 {
    let high = match camera {
        Some((_, height)) => height >> if place > 2 { 2 } else { place },
        // A camera not yet seen is taken to be 720 high.
        None => 720 >> if place > 2 { 2 } else { place },
    };
    if high >= 720 {
        1500
    } else if high >= 360 {
        500
    } else {
        150
    }
}

/// What the details say this machine's camera is: its name and how it gives its
/// pictures, with why it stopped if it has; or why there is none.
#[must_use]
pub fn camera_said(opened: Result<(&str, &str), &str>, stopped: Option<&str>) -> String {
    match (opened, stopped) {
        (Ok((name, mode)), None) => format!("{name} · {mode}"),
        (Ok((name, _)), Some(why)) => format!("{name} · stopped: {why}"),
        (Err(why), _) => format!("none: {why}"),
    }
}

/// What is said of a camera that is turned off.
#[must_use]
pub fn camera_off_said(name: &str) -> String {
    format!("{name} · turned off")
}

/// What the start screen says under this machine's picture.
///
/// Which camera it is, that it is off, or why there is none. `pictured` is whether
/// anything makes pictures here, and `opened` the camera's name, or why it would not
/// open, where one was looked for.
#[must_use]
pub fn camera_check_said(
    pictured: bool,
    off: bool,
    opened: Option<Result<&str, &str>>,
    trouble: Option<&str>,
) -> String {
    match (pictured, opened, trouble) {
        (_, _, Some(why)) | (false, Some(Err(why)), _) => format!("No camera: {why}."),
        (false, _, _) => String::from("No camera."),
        (true, _, _) if off => String::from("Your camera is off. You will join without a picture."),
        (true, Some(Ok(name)), _) => name.to_owned(),
        (true, _, _) => String::from("A moving pattern, in place of a camera."),
    }
}

/// What a chooser of microphones or speakers calls whichever the system has as its
/// default, where it cannot be told which of those listed that is.
pub const SYSTEMS_OWN: &str = "The system's default";

/// What a chooser calls the device `name` that the system has as its default, with
/// at most `most` letters of the name.
#[must_use]
pub fn default_named(name: &str, most: usize) -> String {
    format!("{} (default)", shortened(name, most))
}

/// The button that tries the speaker, and what it does.
pub const TRY_SPEAKER: &str = "Play a test sound";
pub const TRY_SPEAKER_SAID: &str = "Heard only here, not by the meeting.";

/// What a chooser of cameras calls the moving pattern that can stand in for one.
pub const PATTERN: &str = "A moving pattern";

/// What the window says while a meeting is being left.
pub const LEAVING_TITLE: &str = "Handing over your connections…";
pub const LEAVING_OFF: &str =
    "Your camera and microphone are off. Nothing more of you is sent, and nothing is played.";
pub const LEAVING_SAID: &str = "You have left the meeting. For a moment this program still passes along what the others say and show, while the meeting is wired round you, so that nobody loses anything by your going. Then it stops.";
pub const LEAVE_NOW: &str = "Go now";
pub const LEAVE_NOW_SAID: &str =
    "Stop passing things along at once. Someone may miss a moment of someone else.";

/// How much longer leaving takes at most.
#[must_use]
pub fn leaving_left(seconds: u64) -> String {
    format!("At most {seconds} s more.")
}

/// What the start screen says of the camera and the microphone after a meeting was
/// left, and the button to have them again.
pub const RESTING_SAID: &str = "Off since you left the meeting. They come on again when you start or join one, or now if you ask.";
pub const RESTING_BUTTON: &str = "Turn them on";

/// What the button says that turns this machine's camera off, or on again.
#[must_use]
pub const fn camera_button(off: bool) -> &'static str {
    if off {
        "Turn camera on"
    } else {
        "Turn camera off"
    }
}

/// What the Lab calls each choice of encoder.
#[must_use]
pub const fn encoder_name(prefer: Prefer) -> &'static str {
    match prefer {
        Prefer::Hardware => "Graphics hardware",
        Prefer::Software => "Processor",
    }
}

/// What the choice of encoder means, for whoever rests on it.
pub const ENCODER_HINT: &str = "Where your camera's pictures are coded. The graphics \
     hardware leaves the processor free, and is used for sizes 360p and up; smaller ones \
     are as quick on the processor. Where a machine has no hardware encoder, or it will \
     not start, the processor does it whatever is chosen. Details, Video says which is \
     at work.";

/// What each row of the Lab does, for whoever rests on its name.
pub mod lab_hint {
    pub const NOISE: &str = "How hard steady background noise is taken out of your \
         microphone. Automatic uses the usual strength, and a stronger one for a \
         microphone found to be noisy.";
    pub const VOICE_LEAST: &str = "The least time each voice is held before it is played, \
         to even out its arrival. At 0 the delay goes as low as the network allows; more \
         hides more lateness and adds delay.";
    pub const VOICE_EXTRA: &str = "Added on top of the delay that the lateness seen calls \
         for. More means fewer gaps in a voice, and more delay.";
    pub const SPEAKER: &str = "How much sound is kept ready for the speaker. Less is less \
         delay; too little and the sound runs dry and crackles.";
    pub const STRETCH: &str = "How far a picture may be enlarged before the next size up \
         is asked for. At 25 % a 360p picture is shown up to 450 pixels high.";
    pub const HOLD: &str = "How long another size must have been the better one before the \
         picture changes to it, so that it does not flap while a window is resized.";
    pub const LARGEST: &str = "Never ask for a size above this, however large a picture is \
         drawn. Less to download.";
    pub const SPEAKS: &str = "With more people than fit on a page: how long someone on a \
         later page must speak before they are brought to the first.";
    pub const FLOOR: &str = "In the circle: how long someone stays in the middle after \
         they were last heard.";
    pub const SIZE: &str = "Offer this size to the meeting, coded at the rate beside it.";
    pub const KEY_EVERY: &str = "A key frame is a whole picture that needs nothing before \
         it. One is sent this often without being asked for. Oftener recovers sooner from \
         loss and costs more bits.";
    pub const KEY_GAP: &str = "Watchers ask for a key frame when they join or lose their \
         place. This is the fewest frames between two made for the asking, so that many \
         askers cost one.";
    pub const STEADY: &str = "Most cameras slow down in a dim room, to as few as 15 \
         pictures a second, for a brighter picture. With this on, as it is to begin with, \
         your camera is asked to keep 30 a second whatever the light, and may show you \
         darker or grainier; off, the camera does as it likes. Some cameras have no \
         such setting; Details, Video says the rate you send.";
}

/// Where the camera's sizes are coded: `hardware` of `all` on the graphics hardware.
/// `None` while nothing is coded.
#[must_use]
pub fn coded_said(hardware: usize, all: usize) -> Option<String> {
    match (hardware, all) {
        (_, 0) => None,
        (0, _) => Some(String::from("Coded on the processor.")),
        (some, all) if some >= all => Some(String::from("Coded on the graphics hardware.")),
        (some, all) => Some(format!(
            "{some} of {all} sizes coded on the graphics hardware, the rest on the processor."
        )),
    }
}

/// A length of time in milliseconds, to a tenth.
#[must_use]
pub fn tenths(time: Duration) -> String {
    let tenths = time.as_micros() / 100;
    format!("{}.{} ms", tenths / 10, tenths % 10)
}

/// How much of `most` a length of time is: nought to one, and one for anything over.
#[must_use]
pub fn share(value: Duration, most: Duration) -> f32 {
    if most.is_zero() {
        return 1.0;
    }
    (value.as_secs_f32() / most.as_secs_f32()).clamp(0.0, 1.0)
}

/// The share of the packets sent on a link that were lost, to a tenth of a percent.
#[must_use]
pub fn lost_share(sent: u64, lost: u64) -> String {
    let tenths = lost.saturating_mul(1000) / sent.max(1);
    format!("{}.{}%", tenths / 10, tenths % 10)
}

/// What a microphone stall is, for under the pointer.
pub const STALLS_SAID: &str = "The microphone should hand over one 20 ms frame at a time. \
     A stall is a moment it held some back and then gave several at once, which the \
     other end hears as extra delay. Counted since you joined.";

/// What stands beside the count of stalls: the worst of the last few seconds, if
/// there has been one.
#[must_use]
pub fn stalls_note(burst: usize) -> String {
    if burst > 1 {
        format!("{burst} frames at once lately")
    } else {
        String::from("none lately")
    }
}

/// What this machine is called where it is said to conduct the meeting.
pub const YOUR_CLIENT: &str = "Your client";

/// The same in the middle of a sentence, or the name of someone else.
fn client_or(name: Option<&str>) -> &str {
    name.unwrap_or("your client")
}

/// Who would conduct next, first whoever is first; each by name, or `None` for this
/// machine. Nothing in a meeting of one, where there is nobody.
#[must_use]
pub fn successors_line(next: &[Option<&str>]) -> Option<String> {
    let (first, rest) = next.split_first()?;
    let mut line = format!("Next to conduct: {}", client_or(*first));
    for later in rest {
        line.push_str(", then ");
        line.push_str(client_or(*later));
    }
    Some(line)
}

/// What the line of successors is, for whoever rests on it.
pub const SUCCESSORS_SAID: &str = "Who conducts the meeting if whoever does now leaves or is lost: the first of these, or the next if the first is gone too.";

/// A change of conductor `seconds` after this machine came in: who conducted before
/// and who after (each by name, or `None` for this machine), and how it came about.
#[must_use]
pub fn change_line(seconds: u64, from: Option<&str>, to: Option<&str>, how: Passing) -> String {
    let at = format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    );
    let (from, to) = (client_or(from), client_or(to));
    match how {
        Passing::HandedOver => format!("{at} · {from} handed over to {to}"),
        Passing::Lost => format!("{at} · {from} was lost, {to} took over"),
        Passing::Joined => format!("{at} · two parts of the meeting joined, {to} conducts both"),
    }
}

/// What is said in the meeting when whoever conducted was lost and another took over:
/// sound or pictures may have stopped for a moment, and this is why.
#[must_use]
pub fn took_over_said(from: Option<&str>, to: Option<&str>) -> String {
    let from = client_or(from);
    let to = to.unwrap_or(YOUR_CLIENT);
    format!("{from}, who conducted the meeting, was lost. {to} conducts it now.")
}

/// The Lab's way to have another conduct, and what it is for.
/// The Lab's way to change how many links each client is given, and what it is for.
pub const LINK_CEILING: &str = "Links each, at most";
pub const LINK_CEILING_SAID: &str = "How many links the conductor gives each client at most. More links are shorter ways for sound and pictures, and more copies of the sound; fewer are the other way about. It is kept by whoever conducts next. Links are added before any is taken away, so nobody should hear or see a thing: watch the Map.";
/// The fewest and the most that can be asked for.
pub const FEWEST_LINKS: u64 = 2;
pub const MOST_LINKS: u64 = 12;
/// What a press would ask for.
#[must_use]
pub fn link_ceiling_to(links: u64) -> String {
    format!("Give each client {links} links at most")
}
/// What came of asking.
#[must_use]
pub fn link_ceiling_said(set: Option<u64>) -> String {
    set.map_or_else(
        || String::from("Not changed: only the conductor can."),
        |links| format!("Each client is being given {links} links at most."),
    )
}

/// The most this machine is to upload, set in the Lab; and what it is for.
pub const UPLOAD: &str = "Upload limit";
pub const UPLOAD_SAID: &str = "The most this machine is to send to the meeting in all, beside what it is sending now. The meeting is told, and it is shown with every link in the Network tab. From what is sent against it this machine tells those linked to it how loaded its upload is: light, busy from six tenths of the limit, full from nine. While full, it says no to whoever asks it for pictures it is not sending them already, and they ask another. What it sends already is not yet moved away.";
pub const LESS: &str = "Lower";
pub const MORE: &str = "Higher";
/// The limits that can be set, in bit/s. No limit, which is above them all, is 0.
pub const UPLOAD_STEPS: [u64; 10] = [
    250_000, 500_000, 1_000_000, 2_000_000, 3_500_000, 5_000_000, 8_000_000, 12_000_000,
    20_000_000, 50_000_000,
];
/// The limit below and the limit above the one set `now`.
///
/// For a machine `using` so much: from no limit the next lower is the first under
/// what is being used, so that one press is felt. Above the highest there is no
/// limit again.
#[must_use]
pub fn upload_steps(now: u64, using: u64) -> (Option<u64>, Option<u64>) {
    let under = |than: u64| {
        UPLOAD_STEPS
            .iter()
            .rev()
            .find(|step| **step < than)
            .copied()
    };
    if now == 0 {
        let highest = UPLOAD_STEPS.last().copied();
        let below = match using {
            0 => highest,
            using => under(using).or_else(|| UPLOAD_STEPS.first().copied()),
        };
        return (below, None);
    }
    let above = UPLOAD_STEPS.iter().find(|step| **step > now).copied();
    (under(now), Some(above.unwrap_or(0)))
}
/// A bit rate as it is shown, from so many bit/s.
///
/// In whichever of bit/s, kbit/s, Mbit/s and Gbit/s leaves a number under a
/// thousand, with a tenth where the number is under a hundred and the tenth is not
/// nought.
#[must_use]
pub fn rate_shown(bits: u64) -> String {
    let (unit, per) = match bits {
        n if n < 1_000 => return format!("{n} bit/s"),
        n if n < 1_000_000 => ("kbit/s", 1_000),
        n if n < 1_000_000_000 => ("Mbit/s", 1_000_000),
        _ => ("Gbit/s", 1_000_000_000),
    };
    let (whole, tenth) = (bits / per, bits % per * 10 / per);
    if whole >= 100 || tenth == 0 {
        format!("{whole} {unit}")
    } else {
        format!("{whole}.{tenth} {unit}")
    }
}
/// A limit as it is shown, where nothing is none.
#[must_use]
pub fn upload_shown(bits: u64) -> String {
    match bits {
        0 => String::from("none"),
        n => rate_shown(n),
    }
}
/// How loaded a machine's upload is, in a word: what it sends against the most it is
/// to. (What the code calls the room it has, the other way about.)
#[must_use]
pub const fn load_name(room: Room) -> &'static str {
    match room {
        Room::Ample => "light",
        Room::Tight => "busy",
        Room::Full => "full",
    }
}
/// What this machine is sending now against its limit, and what it says of that.
#[must_use]
pub fn upload_using(bits: u64, limit: u64, room: Room) -> String {
    let (sending, load) = (rate_shown(bits), load_name(room));
    let against = match limit {
        0 => format!("{sending}, with no limit"),
        limit => format!("{sending} of its {} limit", rate_shown(limit)),
    };
    format!(
        "This machine is sending {against}: {load}. It tells the machines linked to it, and refuses new pictures while full."
    )
}
/// The same in short, over this machine's links.
#[must_use]
pub fn own_upload_line(bits: u64, (limit, found): (u64, Option<u64>), room: Room) -> String {
    let load = load_name(room);
    let sending = rate_shown(bits);
    match (limit, found) {
        (limit, Some(found)) if limit == 0 || found < limit => format!(
            "Your upload: {load} ({sending} of {}, found when the network slowed)",
            rate_shown(found)
        ),
        (0, _) => format!("Your upload: {load} ({sending}, no limit)"),
        (limit, _) => format!("Your upload: {load} ({sending} of {})", rate_shown(limit)),
    }
}
pub const OWN_UPLOAD_SAID: &str = "What this machine sends in all against the most it may: light, busy from six tenths of that, full from nine. The most is the upload limit set in the Lab, or less where the network showed it could carry no more: every link slowed for loss or its packets waited, two seconds running, and what was being sent then is held to for half a minute. Each machine tells those linked to it, and they tell it theirs: the line below.";
/// How much more a machine says it can send on a link, in a cell: below nought, how
/// much less it is to, and a dash where it knows no limit.
#[must_use]
pub fn spare_shown(spare: Option<i64>) -> String {
    match spare {
        None => String::from("—"),
        Some(0) => String::from("none"),
        Some(spare) if spare < 0 => format!("-{}", rate_shown(spare.unsigned_abs())),
        Some(spare) => rate_shown(spare.unsigned_abs()),
    }
}
/// How often pictures were moved because a machine said it was to be sent less.
#[must_use]
pub fn asked_less_line(times: u64) -> String {
    format!("Videos moved because a machine had to send less: {times}.")
}
pub const ASKED_LESS_SAID: &str = "A machine that sends more than it may, or whose link here shows it can carry no more, tells this one how much less to take from it: the Spare column of Downloads, below nought. This machine then takes one person's pictures by another machine linked to it, if one has something spare, and another a few seconds later while less is still asked. The old route carries until the new one does, so nothing is lost. Nothing is moved where there is nowhere else to take it from.";
/// From whom this machine can download more, in a line: each machine linked to it
/// by the room that machine says its upload has, those with most first.
#[must_use]
pub fn own_downloads_line(said: &[(&str, Option<Room>)]) -> String {
    let those = |room: Room| -> Vec<&str> {
        let named = said.iter().filter(|(_, theirs)| *theirs == Some(room));
        named.map(|(name, _)| *name).collect()
    };
    let parts = [
        ("room for more from", those(Room::Ample)),
        ("a little room from", those(Room::Tight)),
        ("no room from", those(Room::Full)),
    ];
    let parts: Vec<String> = parts
        .iter()
        .filter(|(_, names)| !names.is_empty())
        .map(|(what, names)| format!("{what} {}", names.join(", ")))
        .collect();
    if parts.is_empty() {
        String::from("Your downloads: nobody has said yet")
    } else {
        format!("Your downloads: {}", parts.join("; "))
    }
}
pub const OWN_DOWNLOADS_SAID: &str = "Whether you can download more from each machine linked to this one: another picture asked of it. What you download is what it uploads, so it is that machine's upload that has to have the room, and this is what each says of its own. Where one has none, this machine asks another for the picture.";
/// What a press would say.
#[must_use]
pub fn upload_to(bits: u64) -> String {
    format!("Set the limit: {}", upload_shown(bits))
}

/// The least, the mean and the most of a rate over the last minute, in one cell:
/// from bit/s, in kbit/s, with a tenth while under ten.
#[must_use]
pub fn span_cell(least: u64, mean: u64, most: u64) -> String {
    let kilo = |bits: u64| match bits {
        0 => String::from("0"),
        n if n < 10_000 => format!("{}.{}", n / 1_000, n % 1_000 / 100),
        n => (n / 1_000).to_string(),
    };
    format!("{} / {} / {}", kilo(least), kilo(mean), kilo(most))
}
pub const MEETING_LINKS: &str = "Every link of the meeting, over the last minute";
/// A heading of that table as it is shown: with which way the table is sorted by it.
#[must_use]
pub fn sorted_head(head: &str, sorted: Option<bool>) -> String {
    match sorted {
        None => head.to_owned(),
        Some(false) => format!("{head} (rising)"),
        Some(true) => format!("{head} (falling)"),
    }
}
pub const FOLD_AWAY: &str = "Click to fold this away.";
pub const FOLD_OPEN: &str = "Click to open this.";
pub const SORT_SAID: &str = "Click to sort by this; again for the other way about.";
/// What the bars beside the table draw, and on what scale.
#[must_use]
pub fn meeting_bars(what: &str, top: u64) -> String {
    format!(
        "The bars draw {what} on a scale from 0 to {}: grey from the least to the most over the minute, the orange mark the mean.",
        rate_shown(top)
    )
}
/// What a bar says when pointed at.
#[must_use]
pub fn meeting_bar_said(from: &str, to: &str, least: u64, mean: u64, most: u64) -> String {
    format!(
        "{from} to {to}: least {}, mean {}, most {}",
        rate_shown(least),
        rate_shown(mean),
        rate_shown(most)
    )
}
pub const MEETING_LINKS_UNITS: &str = "Click a heading to sort by it. Least / mean / most, in kbit/s, as the machine in From measures it. What others say is as old as their last word to the meeting: up to half a minute.";
pub const MEETING_LINK_HEADS: [(&str, &str); 6] = [
    (
        "From",
        "The machine that measured: each link is listed twice, once from each end.",
    ),
    ("To", "The machine at the other end of the link."),
    (
        "Up",
        "Everything From sent to To: sound, pictures and what keeps the meeting together.",
    ),
    (
        "For others",
        "The part of Up that is other people's sound and pictures, which From passed on.",
    ),
    ("Down", "Everything From received from To."),
    (
        "Upload limit",
        "The most From is to send in all, as set in the Lab on that machine.",
    ),
];

/// The ways pictures take, in the Video tab.
pub const WAYS_SENT: &str = "Your camera goes to";
pub const WAYS_SENT_HEADS: [(&str, &str); 2] = [
    ("Size", "Each size of your camera that somebody takes."),
    (
        "Taken by",
        "The machines linked to this one that take it from here: for themselves, or to pass on.",
    ),
];
pub const WAYS_WATCHED: &str = "What you watch comes by";
pub const WAYS_WATCHED_HEADS: [(&str, &str); 5] = [
    ("Whose", "Whose picture it is."),
    ("Size", "Which size of it this machine takes."),
    (
        "Hops",
        "How many links the picture crosses to get here: one when it comes straight from its camera. While the path is changing, the old one carries until the new one does, and this says so.",
    ),
    (
        "Whole way",
        "Every machine the picture passes through to get here, the one with the camera first. Each machine tells the next the way so far, and again whenever it changes, so this is the way it takes in truth and not a guess from the map.",
    ),
    ("", ""),
];
pub const WAYS_PASSED: &str = "What you pass on for others";
pub const WAYS_PASSED_HEADS: [(&str, &str); 4] = [
    ("Whose", "Whose picture it is."),
    ("Size", "Which size of it."),
    ("From", "The machine linked to this one that it comes from."),
    (
        "To",
        "The machines linked to this one that it is passed on to.",
    ),
];
pub const NO_WAYS_SENT: &str = "Nobody takes your camera.";
pub const NO_WAYS_WATCHED: &str = "You watch nobody's pictures.";
pub const NO_WAYS_PASSED: &str = "You pass nobody's pictures on.";
pub const ANOTHER_WAY: &str = "Change path";
pub const NO_OTHER_WAY: &str = "No other machine linked to this one is as near to this person: there is no other path as short.";
pub const ANOTHER_WAY_SAID: &str = "Takes this person's pictures by another machine that is as near to them, for the sake of seeing it done. The old way carries until the new one does, so the picture should not freeze or stutter.";
/// Every machine a picture passes through on its way here, the camera's first, in
/// one cell: `None` while that is not known.
#[must_use]
pub fn whole_way(names: Option<&[String]>) -> String {
    match names {
        None => String::from("not known yet"),
        Some(names) => {
            let mut way = names.join(" → ");
            way.push_str(if names.is_empty() { "you" } else { " → you" });
            way
        }
    }
}
/// The links a picture takes, when every machine it passes through is known: each to
/// the next. `None` when one of them is not on the map.
#[must_use]
pub fn map_route_through(places: &[Option<usize>]) -> Option<Vec<(usize, usize)>> {
    let places: Vec<usize> = places.iter().copied().collect::<Option<_>>()?;
    Some(places.windows(2).map(|pair| (pair[0], pair[1])).collect()).filter(|_| places.len() > 1)
}
pub const REFUSE: &str = "Refuse new pictures here";
pub const REFUSE_SAID: &str = "This machine says no to whoever asks it for pictures it is not sending them already, as it would with no room left, for the sake of seeing them come another way. Its own camera is still sent to the first who asks, since nobody else has it to pass on. What is being sent already goes on.";
/// How often a request of this machine's for a picture was refused, and it tried
/// another route.
#[must_use]
pub fn refused_line(times: u64, nowhere: u64) -> String {
    format!(
        "Video requests refused: {times}. Another route tried: {}. No other route: {nowhere}.",
        times.saturating_sub(nowhere)
    )
}
pub const REFUSED_SAID: &str = "A machine with no room to send more, or one the picture would have come round to, says no to whoever asks it. This machine then asks another linked to it: one as near to the camera if there is one, and otherwise one that is no nearer, by a longer way. The Whole way column says which way each comes now. When every machine linked to this one has said no there is no other route: the picture does not come, and the same machines are asked again in a while.";
/// How many links a picture crosses to get here, in a cell.
///
/// From how many machines it passes through, this one counted (none where that is
/// not known), and whether it comes by two neighbours at once, as it does while its
/// path changes.
#[must_use]
pub fn hops_cell(through: usize, changing: bool) -> String {
    let hops = match through.checked_sub(1) {
        None => String::from("—"),
        Some(hops) => hops.to_string(),
    };
    if changing {
        format!("{hops} (changing)")
    } else {
        hops
    }
}
/// The machines a picture goes to or comes by, in one cell.
#[must_use]
pub fn names_cell(names: &[&str]) -> String {
    if names.is_empty() {
        String::from("nobody")
    } else {
        names.join(", ")
    }
}
/// What came of asking for another way: by whom it came and comes now, if it turned.
#[must_use]
pub fn another_way_said(whose: &str, turned: Option<(&str, &str)>) -> String {
    match turned {
        Some((was, is)) => {
            format!("{whose}'s pictures now come by {is} in place of {was}.")
        }
        None => format!("{whose}'s pictures have no other way as short."),
    }
}

pub const HAND_OVER: &str = "Hand over conducting";
pub const HAND_OVER_SAID: &str = "Asks whoever is next to conduct the meeting in your client's place. Nothing of the wiring changes and nothing should be heard or seen of it.";

/// What came of asking: who conducts next, if there was anyone.
#[must_use]
pub fn handed_over_said(heir: Option<&str>) -> String {
    heir.map_or_else(
        || String::from("Not handed over: there is nobody to hand over to."),
        |heir| format!("Handing over to {heir}."),
    )
}

/// Who dropped out and is looked for: their `names`, whether this machine goes on
/// dialling them (`dials`), and for how many `seconds` more.
#[must_use]
pub fn looking_line(names: &[&str], dials: bool, seconds: u64) -> String {
    /// How many are named before the rest are counted.
    const NAMED: usize = 3;
    let mut who = names
        .iter()
        .take(NAMED)
        .copied()
        .collect::<Vec<_>>()
        .join(", ");
    if names.len() > NAMED {
        who = format!("{who} and {} more", names.len() - NAMED);
    }
    let left = format!("{}:{:02} left", seconds / 60, seconds % 60);
    if dials {
        format!("Looking for {who} · your client keeps dialling · {left}")
    } else {
        format!("Looking for {who} · your client tries once, others keep dialling · {left}")
    }
}

/// What looking for someone is, for whoever rests on the line.
pub const LOOKING_SAID: &str = "Whoever was in the meeting and is no longer is looked for for two minutes, in case the meeting came apart and they are still there. The client that conducts and those next to conduct keep dialling them, less and less often; every other client tries once. Found, they are in the meeting again. After two minutes they are forgotten, and have to join again.";

/// What heads the list of changes of conductor, and what it says while there are none.
pub const CHANGES: &str = "Changes of conductor";
pub const NO_CHANGES: &str = "None since you came in.";

/// What the plan in force comes to: who conducts, how many are here, and the links.
#[must_use]
pub fn plan_line(conductor: Option<&str>, here: usize, links: usize, sound: usize) -> String {
    let conducts = conductor.map_or_else(String::new, |name| format!("{name} conducts · "));
    format!("{conducts}{here} here · {links} links, sound on {sound}")
}

/// The columns of the table of what this machine sends of its camera, each with
/// what it says under the pointer.
pub const SENT_HEADS: [(&str, &str); 7] = [
    (
        "Size",
        "A size of your camera's picture, across and down. Each is coded and sent by itself, so that whoever shows you small need not be sent you large.",
    ),
    (
        "Watched by",
        "How many in the meeting say they have this size on their screen. A size is made only while someone asks for it.",
    ),
    (
        "kbit/s",
        "How much is being sent of this size: thousands of bits a second, over the last second.",
    ),
    ("fps", "Pictures coded of this size in the last second."),
    (
        "Encode",
        "How long coding one picture of this size takes, in milliseconds, on average over the last second.",
    ),
    (
        "IDRs",
        "Key frames (IDR frames) made of this size since you got in. A key frame is a whole picture, many times the size of the frames between, which only say what changed. One is made when someone begins to watch or has lost frames, and every so often besides.",
    ),
    (
        "2 min",
        "The rate over the last two minutes. Point at it for the number at a moment.",
    ),
];

/// The columns of the table of the others' pictures, likewise.
pub const SHOWN_HEADS: [(&str, &str); 7] = [
    (
        "Picture",
        "Whose picture it is. Click a name to see its lines below.",
    ),
    (
        "Size",
        "The size being sent to you, across and down. It follows how large you show the picture.",
    ),
    (
        "kbit/s",
        "How much is arriving of this picture: thousands of bits a second, over the last second.",
    ),
    ("fps", "Pictures decoded in the last second."),
    (
        "Decode",
        "How long decoding one picture takes, in milliseconds, on average over the last second.",
    ),
    (
        "IDRs",
        "Key frames (IDR frames) that have come of this picture since you got in and, in brackets, how many of them this machine asked for: when it began to watch, changed size, or lost frames. The rest were made for someone else, or by the sender's clock.",
    ),
    (
        "2 min",
        "The rate over the last two minutes. Point at it for the number at a moment.",
    ),
];

/// The columns of the table of this machine's own voice, likewise.
pub const SPOKEN_HEADS: [(&str, &str); 5] = [
    ("Microphone", "The microphone your voice is taken from."),
    (
        "State",
        "Whether the others can hear you. Muted, nothing is sent.",
    ),
    (
        "kbit/s",
        "How much is being sent of your voice: thousands of bits a second, over the last second. Nothing is sent while you are silent or muted.",
    ),
    (
        "Packets/s",
        "Packets of your voice sent in the last second. Each holds 20 ms of sound, so fifty a second is someone talking without a pause.",
    ),
    (
        "2 min",
        "The rate over the last two minutes. Point at it for the number at a moment.",
    ),
];

/// The columns of the table of the voices played, likewise.
pub const VOICE_HEADS: [(&str, &str); 7] = [
    (
        "Voice",
        "Whose voice it is. Only the few loudest in the meeting are sent on, so this is whoever has been speaking. Click a name to see its lines below.",
    ),
    (
        "kbit/s",
        "How much is arriving of this voice: thousands of bits a second, over the last second.",
    ),
    (
        "Local delay",
        "How long after a piece of this voice arrives at this machine you hear it, in milliseconds: the wait that evens out the network's unevenness, and what stands ready for the speaker. What the way here took is not in it.",
    ),
    (
        "Lost",
        "Pieces of this voice that never came and could not be made again, since it was first heard. These are what you may hear as a gap.",
    ),
    (
        "Late",
        "Pieces that came too late to be played, since it was first heard.",
    ),
    (
        "Recovered",
        "Pieces that were lost on the way and made again exactly, from the spare copies that later packets carry, since it was first heard. These you do not hear as gaps.",
    ),
    (
        "2 min",
        "The local delay over the last two minutes. Point at it for the number at a moment.",
    ),
];

/// What stands over a voice's lines: what its buffer aims for, and how fast it comes.
#[must_use]
pub fn voice_said(delay: Duration, pace: u32) -> String {
    format!(
        "Its buffer aims for {} · {pace} packets in the last second",
        millis(delay)
    )
}

/// The columns of the table of this machine's links, likewise.
/// Said under the table of links.
pub const LINK_HEADS: [(&str, &str); 8] = [
    (
        "Link to",
        "Who the link is to. This machine is linked to a few of the meeting, not to everyone; the rest are reached through these. Click a name to see its graphs below.",
    ),
    (
        "Path",
        "How the two machines reach each other: straight across one network, or through the routers each is behind. Point at it for more.",
    ),
    (
        "Round trip",
        "How long a packet takes to go there and an answer to come back, as it stands now.",
    ),
    (
        "Least",
        "The shortest round trip this link has had. When Round trip stands well above it, packets are waiting in a queue somewhere on the way: the first sign that the link is asked to carry more than it can, before anything is lost.",
    ),
    (
        "Window",
        "How much this machine lets be on its way to the other end at once, before it waits for an answer. It grows while everything arrives and is cut at each sign of congestion: a small window on a link with much to carry is what holds pictures back.",
    ),
    (
        "Slowed",
        "How many times loss on this link was taken for congestion and the sending slowed, since the link came up.",
    ),
    (
        "Packet",
        "The largest packet the way to this machine is known to carry, in bytes.",
    ),
    (
        "2 min",
        "The round trip over the last two minutes. Point at it for the number at a moment.",
    ),
];
/// What this machine sends on each link, as the transport under it counts.
pub const UPLOAD_HEADS: [(&str, &str); 7] = [
    (
        "To",
        "Who the link is to. Click a name to see its graphs below.",
    ),
    (
        "Rate",
        "What this machine is sending on the link, over the last second: your own sound and pictures, what it passes on for others, and what keeps the meeting together.",
    ),
    (
        "For others",
        "Of Rate, what is not yours: sound and pictures of other people that this machine passes on, because it is on the way from them to someone. Sound goes round by every link, so there is always some; pictures only where someone beyond watches them.",
    ),
    (
        "Spare",
        "How much more this machine tells the one at the other end it could send it: what is left under the most it may send, or under what this link was found to carry. None: it is to ask for nothing new here, and is refused if it does. Below nought: it is told to take that much less, and moves pictures to another machine if it can. A dash: no limit is known.",
    ),
    (
        "Lost",
        "Of the packets sent on this link since it came up, the share the other end never said it got. This is loss before anything is done about it: lost pictures are sent again, lost sound is made up for at the other end.",
    ),
    (
        "Lost rate",
        "The packets lost over the last second, as a rate. Lost pictures are sent again and lost sound is not, so this is the most that sending again is costing.",
    ),
    (
        "Cut",
        "Streams of pictures to this machine that were not sent to their end, since the link came up. Point at a number for who cut them.",
    ),
];
/// What arrives on each link, as the transport under it counts.
pub const DOWNLOAD_HEADS: [(&str, &str); 7] = [
    (
        "From",
        "Who the link is to. Click a name to see its graphs below.",
    ),
    (
        "Rate",
        "What is arriving on the link, over the last second.",
    ),
    (
        "For others",
        "Of Rate, what this machine passes on to someone else: sound and pictures that reach others through it.",
    ),
    (
        "Spare",
        "How much more the machine at the other end says it could send here. None: nothing new is asked of it. Below nought: it is to be sent that much less, and this machine moves pictures it takes from it to another, one person's at a time. A dash: it knows no limit.",
    ),
    (
        "Packets",
        "Packets that have arrived on this link since it came up. How many were lost on the way here is known to the machine that sent them, which is told by this one what came: see Lost in its own upload.",
    ),
    (
        "Sound",
        "Of those, packets of sound and of what fills the gaps in it. Sound is never sent again: one that is lost is made up for from the next, or from another link.",
    ),
    (
        "Cut",
        "Streams of pictures from this machine that did not come to their end, since the link came up. Point at a number for who cut them.",
    ),
];
/// A count as it is shown in a narrow cell: whole while it is short, then in
/// thousands or millions.
#[must_use]
pub fn count_shown(count: u64) -> String {
    let (unit, per) = match count {
        n if n < 10_000 => return n.to_string(),
        n if n < 1_000_000 => ("k", 1_000),
        _ => ("M", 1_000_000),
    };
    let (whole, tenth) = (count / per, count % per * 10 / per);
    if whole >= 100 {
        format!("{whole}{unit}")
    } else {
        format!("{whole}.{tenth}{unit}")
    }
}
/// A count of bytes as it is shown.
#[must_use]
pub fn bytes_shown(bytes: u64) -> String {
    match bytes {
        n if n < 10_000 => format!("{n} B"),
        n if n < 10_000_000 => format!("{} kB", n / 1_000),
        n => format!("{} MB", n / 1_000_000),
    }
}
/// Who cut streams short, of those this machine was sending: for under the pointer.
/// A stream the other end says to stop is given up here too, so `stops` are among
/// the `resets`.
#[must_use]
pub fn cut_up_said(resets: u64, stops: u64) -> String {
    let here = resets.saturating_sub(stops);
    format!(
        "{here} given up here, as too late to be worth sending. {stops} the other end said to stop."
    )
}
/// The same, of those that were arriving.
#[must_use]
pub fn cut_down_said(resets: u64, stops: u64) -> String {
    let there = resets.saturating_sub(stops);
    format!(
        "{there} the other end gave up, as too late to be worth sending. {stops} this machine said to stop."
    )
}

/// Key frames that have come, and in brackets how many this machine asked for.
#[must_use]
pub fn idrs_cell(got: u64, asked: u64) -> String {
    format!("{got} ({asked})")
}

/// The sound that comes to this machine again: so many kbit/s, which is so many
/// hundredths of the sound that arrives, and of all that arrives. And what that means.
#[must_use]
pub fn twice_sound_line(bits: u32, of_sound: u32, of_all: u32) -> String {
    format!(
        "Sound that comes by a second way: {}, {of_sound}% of the sound and {of_all}% of all that arrives",
        rate_shown(u64::from(bits))
    )
}
pub const TWICE_SOUND_SAID: &str = "Sound is sent round by every link, so a packet reaches this machine by several ways. The first to come is played and passed on; this is the rest, which are dropped, and how much they are of the sound this machine receives, and of everything it receives: sound, pictures and what keeps the meeting together. It is by design: it is why nobody's sound stops when a machine or a link is lost.";

/// The pictures that have come to this machine twice since it got in: so many bytes.
#[must_use]
pub fn twice_pictures_line(bytes: u64) -> String {
    let pictures = if bytes < 10_000 {
        format!("{bytes} B")
    } else {
        format!("{} kB", bytes / 1000)
    };
    format!("Pictures that came twice: {pictures}")
}

/// How often this machine gave up waiting for what it had asked of a neighbour and
/// asked for it afresh: for control, for sound and for pictures.
#[must_use]
pub fn afresh_line(control: u64, sound: u64, pictures: u64) -> String {
    format!("Requests retried: control {control} · audio {sound} · video {pictures}")
}

/// Whether what was asked again points to a fault: control and sound never should be.
#[must_use]
pub const fn afresh_is_trouble(control: u64, sound: u64) -> bool {
    control != 0 || sound != 0
}

/// What asking again is, for whoever rests on the line.
pub const AFRESH_SAID: &str = "How often your client gave up waiting for something a neighbour should have sent, and asked for it again. That puts right whatever went wrong, within seconds. Control and audio should stay at 0: anything else is a fault in the program, and worth reporting. Video is asked for again whenever a camera sends nothing for three seconds, which can happen for ordinary reasons.";

/// What is known of where this machine is on the network, a line for each thing.
///
/// Its address on its own network, the address others outside see it at, and what
/// kind of network that makes it (`network`: `None` where nobody outside was asked).
/// `public` says whether an address can be reached from anywhere.
#[must_use]
pub fn local_network(
    addresses: &[std::net::SocketAddr],
    network: Option<&str>,
    public: impl Fn(std::net::IpAddr) -> bool,
) -> Vec<String> {
    type Found = Vec<std::net::SocketAddr>;
    let mut lines = Vec::new();
    let (outside, here): (Found, Found) = addresses.iter().partition(|a| public(a.ip()));
    for address in here {
        lines.push(format!("On your network: {address}"));
    }
    match (outside.as_slice(), network) {
        ([], None) => lines.push(String::from("Seen from outside: not asked")),
        ([], Some(_)) => lines.push(String::from("Seen from outside: not known")),
        (found, _) => {
            for address in found {
                lines.push(format!("Seen from outside: {address}"));
            }
        }
    }
    // Where nothing was found out there is no kind of network to name.
    if let Some(kind) = network.filter(|kind| *kind != NETWORK_UNKNOWN) {
        lines.push(format!("This machine is {kind}."));
    }
    lines
}
/// What the kind of network is called where no public server was asked, or none
/// answered.
pub const NETWORK_UNKNOWN: &str = "unknown";
pub const LOCAL_NETWORK_SAID: &str = "The addresses this machine gives the others to reach it by. The one seen from outside is learned by asking a public server, which is done when an invitation is made, or when nobody can be reached.";
pub const TWICE_PICTURES_SAID: &str = "Pictures come by one way only. Nothing here while the wiring stands still. While the way to a camera changes, the old way and the new both carry for a moment, so that nothing is lost: this is what that costs.";

/// Where each of `count` people is drawn on a map, across and down, each from nought to
/// one.
///
/// `me` is at the bottom; everyone else stands an arc farther out for each link sound
/// takes to reach them, those of an arc spread evenly round it. On an arc no three are
/// in a line, so a link between any two of them is seen for itself: six linked each
/// to each look it. `links` are pairs of people by number, with whether sound travels
/// along each. Someone sound does not reach is put by the spare links, and failing
/// that on an arc beyond everyone.
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "counts of people in a meeting, as places on the screen"
)]
pub fn map_places(count: usize, links: &[(usize, usize, bool)], me: usize) -> Vec<(f32, f32)> {
    let mut row: Vec<Option<usize>> = vec![None; count];
    if let Some(mine) = row.get_mut(me) {
        *mine = Some(0);
    }
    // Arcs by sound's links first, then by the spare ones for whoever is left. One
    // arc at a time: whoever is found is a link beyond the nearest that reaches them.
    for sound_only in [true, false] {
        for from in 0..count {
            let at = |who: &usize| row.get(*who).copied().flatten();
            let mut found = Vec::new();
            for (one, other, sound) in links {
                if sound_only && !sound {
                    continue;
                }
                match (at(one), at(other)) {
                    (Some(near), None) if near == from => found.push(*other),
                    (None, Some(near)) if near == from => found.push(*one),
                    _ => {}
                }
            }
            for who in found {
                if let Some(place) = row.get_mut(who) {
                    *place = Some(from + 1);
                }
            }
        }
    }
    let top = row.iter().flatten().max().copied().unwrap_or(0);
    let rows: Vec<usize> = row.iter().map(|place| place.unwrap_or(top + 1)).collect();
    let most = rows.iter().max().copied().unwrap_or(0).max(1);
    let mut seen = vec![0usize; most + 1];
    let in_row = |which: usize| rows.iter().filter(|row| **row == which).count();
    rows.iter()
        .map(|which| {
            let place = seen.get(*which).copied().unwrap_or(0);
            if let Some(count) = seen.get_mut(*which) {
                *count += 1;
            }
            // From the left round over the top to the right, clear of both ends.
            let turn = core::f32::consts::PI * (place + 1) as f32 / (in_row(*which) + 1) as f32;
            let out = *which as f32 / most as f32;
            (0.5 - 0.5 * out * turn.cos(), 1.0 - out * turn.sin())
        })
        .collect()
}

/// What someone else's picture is called.
#[must_use]
pub fn far_name(name: &str) -> String {
    format!("{name}'s picture")
}

/// A length on the screen in its pixels, for a screen with `scale` of them to a point.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a length on a screen, which is neither negative nor large"
)]
pub fn pixels(points: f32, scale: f32) -> u32 {
    (points * scale).round().max(0.0) as u32
}

/// How large a picture is drawn in a tile `tall` high: as wide as keeps its shape.
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "a picture's size in pixels, as a size on the screen"
)]
pub fn tile_width(width: u32, height: u32, tall: f32) -> f32 {
    tall * width as f32 / height.max(1) as f32
}

/// What the speaker's own buffer adds to what waits for it: the device is asked to work
/// in pieces of this length.
pub const SPEAKER_PIECE: Duration = Duration::from_millis(10);

/// How long after a voice's frame arrives it is heard: its jitter buffer's delay, what
/// waits for the speaker, and the speaker's own piece.
#[must_use]
pub const fn heard_after(delay: Duration, speaker_lead: Duration) -> Duration {
    delay
        .saturating_add(speaker_lead)
        .saturating_add(SPEAKER_PIECE)
}

/// A voice's line, with a word added when it is not being played and the line is of how
/// it last was.
#[must_use]
pub fn resting(line: String, playing: bool) -> String {
    if playing {
        line
    } else {
        format!("{line} · not playing now")
    }
}

/// The top of a plot's scale: the least of 1, 2 or 5 times a power of ten that holds
/// everything in `past`, and `least` too, so that small numbers are not drawn large.
#[must_use]
pub fn plot_top(past: &[Option<u32>], least: u32) -> u32 {
    let most = past.iter().flatten().copied().max().unwrap_or(0).max(least);
    let mut ten = 1u32;
    loop {
        for step in [1u32, 2, 5] {
            let top = ten.saturating_mul(step);
            if top >= most || top == u32::MAX {
                return top;
            }
        }
        ten = ten.saturating_mul(10);
    }
}

/// The lines of a plot, in a square from (0, 0) at the top left to (1, 1).
///
/// One run of points for each unbroken stretch of values, the newest at the right edge,
/// and a full `kept` of them reaching the left.
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "a few hundred values and what they measure, as places on the screen"
)]
pub fn plot_runs(past: &[Option<u32>], top: u32, kept: usize) -> Vec<Vec<(f32, f32)>> {
    let across = kept.saturating_sub(1).max(1) as f32;
    let first = kept.saturating_sub(past.len());
    let mut runs = Vec::new();
    let mut run = Vec::new();
    for (place, value) in past.iter().enumerate() {
        match value {
            Some(value) => {
                let x = (first.saturating_add(place)) as f32 / across;
                let y = 1.0 - (*value as f32 / top.max(1) as f32).clamp(0.0, 1.0);
                run.push((x.clamp(0.0, 1.0), y));
            }
            None => {
                if !run.is_empty() {
                    runs.push(std::mem::take(&mut run));
                }
            }
        }
    }
    if !run.is_empty() {
        runs.push(run);
    }
    runs
}

/// What stands over a plot: what it is of, its value now, and the most it has been.
#[must_use]
pub fn plot_caption(what: &str, past: &[Option<u32>]) -> String {
    let now = past
        .last()
        .copied()
        .flatten()
        .map_or_else(|| String::from("–"), |now| now.to_string());
    let most = past.iter().flatten().copied().max().unwrap_or(0);
    format!("{what} · now {now} · most {most}")
}

/// The value of a plot under a pointer `across` its width (0 at the left edge, 1 at the
/// right), and how many values ago it was. `None` where nothing is drawn.
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a place among a few hundred values, from a share of a width kept within 0 and 1"
)]
pub fn plot_at(past: &[Option<u32>], kept: usize, across: f32) -> Option<(u32, usize)> {
    let last = kept.saturating_sub(1);
    let slot = (across.clamp(0.0, 1.0) * last as f32).round() as usize;
    let place = slot.checked_sub(kept.saturating_sub(past.len()))?;
    let value = past.get(place).copied().flatten()?;
    Some((value, last.saturating_sub(slot)))
}

/// What a small chart in a table says to whoever rests on it, having no room for a scale.
///
/// What it draws (`what.0`, in the unit `what.1`), the value under the pointer if
/// there is one (with how many seconds ago it was), how the number stands now and the
/// most it has been, and what the height of the chart stands for.
#[must_use]
pub fn spark_said(
    what: (&str, &str),
    past: &[Option<u32>],
    top: u32,
    pointed: Option<(u32, usize)>,
) -> String {
    let (name, unit) = what;
    let mut lines = vec![format!("{name} over the last two minutes")];
    if let Some((value, ago)) = pointed {
        let when = match ago {
            0 => String::from("now"),
            ago => format!("{ago} s ago"),
        };
        lines.push(format!("Here: {value} {unit}, {when}"));
    }
    let now = past
        .last()
        .copied()
        .flatten()
        .map_or_else(|| String::from("–"), |now| now.to_string());
    let most = past.iter().flatten().copied().max().unwrap_or(0);
    lines.push(format!(
        "Now {now} · most {most} · top of the chart is {top} {unit}"
    ));
    lines.join("\n")
}

/// What is said of the value under the pointer: a value is taken each second.
#[must_use]
pub fn plot_pointed(value: u32, ago: usize) -> String {
    match ago {
        0 => format!("{value} · now"),
        ago => format!("{value} · {ago} s ago"),
    }
}

/// How wide the window should become to hold something `extra` wide beside what it shows.
///
/// `None` if it should stay as it is and give up some of its own room: when it already
/// fills the screen, or would not fit on it.
#[must_use]
pub fn grown_width(inner: f32, extra: f32, screen: Option<f32>, fills_screen: bool) -> Option<f32> {
    let wanted = inner + extra;
    let fits = screen.is_none_or(|screen| wanted <= screen);
    (!fills_screen && fits).then_some(wanted)
}

/// The first two letters of a name, as they stand on a person's disc.
#[must_use]
pub fn initials(name: &str) -> String {
    let mut letters = name.trim().chars();
    let first: String = letters
        .next()
        .into_iter()
        .flat_map(char::to_uppercase)
        .collect();
    let second: String = letters.next().into_iter().collect();
    format!("{first}{second}")
}

/// Where the person in `place` of `people` sits on a circle of radius one about the
/// origin, as across and down. Whoever is in place `me` sits at the bottom; the rest go
/// round clockwise from there.
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "a count of people, as an angle on the screen"
)]
pub fn ring(place: usize, people: usize, me: usize) -> (f32, f32) {
    let people = people.max(1);
    let from_me = (place + people - me % people) % people;
    let angle =
        std::f32::consts::TAU * from_me as f32 / people as f32 + std::f32::consts::FRAC_PI_2;
    (angle.cos(), angle.sin())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_meter_is_empty_in_a_quiet_room_and_full_near_full_scale() {
        assert!(meter_share(0).abs() < f32::EPSILON);
        assert!(meter_share(METER_FLOOR).abs() < f32::EPSILON);
        assert!((meter_share(96) - 0.5).abs() < 1e-6);
        assert!((meter_share(METER_TOP) - 1.0).abs() < f32::EPSILON);
        assert!((meter_share(127) - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn the_meter_rises_at_once_and_falls_slowly_to_nothing() {
        assert!((meter_after(0.1, METER_TOP) - 1.0).abs() < f32::EPSILON);
        let mut stood = 1.0;
        let mut draws = 0;
        for _ in 0..100 {
            if stood <= 0.0 {
                break;
            }
            let next = meter_after(stood, 0);
            assert!(next < stood && stood - next <= METER_FALL + 1e-6);
            stood = next;
            draws += 1;
        }
        // About a second and a half at ten draws a second.
        assert!((16..=18).contains(&draws), "{draws}");
        assert!(meter_after(0.0, 0).abs() < f32::EPSILON);
    }

    #[test]
    fn the_header_counts_people_and_time() {
        assert_eq!(header(8, 724), "08 here · 00:12:04");
        assert_eq!(header(1, 3600 + 61), "01 here · 01:01:01");
        // Before the roster is known there is still one here: this node.
        assert_eq!(header(0, 0), "01 here · 00:00:00");
    }

    #[test]
    fn the_links_line_says_how_many_and_leaves_out_what_is_not_known() {
        assert_eq!(links_line(0, None), "no links yet · no server");
        assert_eq!(
            links_line(1, Some("unknown")),
            "1 link · direct · no server"
        );
        assert_eq!(
            links_line(3, Some("behind a router")),
            "3 links · direct · no server · behind a router"
        );
    }

    #[test]
    fn the_microphone_is_warned_of_in_a_meeting_only_for_what_stays_wrong() {
        let here = System::Windows;
        for finding in [Finding::NoSignal, Finding::Processed] {
            assert_eq!(
                microphone_warning(finding, here),
                Some(microphone_hint(finding, here))
            );
            assert!(is_trouble(finding));
        }
        // A faint voice is said while trying the microphone, and not over a meeting,
        // where it would come and go with each word.
        assert!(is_trouble(Finding::Faint));
        for finding in [
            Finding::TooSoon,
            Finding::NothingSaid,
            Finding::Faint,
            Finding::Good,
        ] {
            assert_eq!(microphone_warning(finding, here), None);
        }
    }

    #[test]
    fn the_steps_on_windows_name_the_microphone_and_the_setting() {
        let steps =
            microphone_steps(Finding::Processed, System::Windows, "Headset Microphone").unwrap();
        assert_eq!(
            format!("{}{}{}", steps.before, steps.link.label, steps.after),
            "To turn it off: open the sound settings, choose \u{201c}Headset Microphone\u{201d} under Input, and under Advanced settings set Audio enhancements to Off. That turns Voice Focus off as well."
        );
        assert_eq!(steps.link.address, "ms-settings:sound");
        assert_eq!(
            microphone_steps(Finding::Processed, System::Mac, "a microphone"),
            None
        );
        assert_eq!(
            microphone_steps(Finding::Faint, System::Windows, "a microphone"),
            None
        );
    }

    #[test]
    fn a_way_into_the_systems_settings_is_offered_where_there_is_one() {
        for finding in [Finding::NoSignal, Finding::Processed, Finding::Faint] {
            let link = settings_for(finding, System::Windows).unwrap();
            assert_eq!(link.address, "ms-settings:sound");
            assert_eq!(settings_for(finding, System::Other), None);
        }
        assert!(
            settings_for(Finding::Faint, System::Mac)
                .is_some_and(|link| link.address.starts_with("x-apple.systempreferences:"))
        );
        assert_eq!(settings_for(Finding::Processed, System::Mac), None);
        // Whatever is found: the way in does not come and go with each word.
        for finding in [Finding::TooSoon, Finding::NothingSaid, Finding::Good] {
            assert!(settings_for(finding, System::Windows).is_some());
            assert!(settings_for(finding, System::Mac).is_some());
            assert_eq!(settings_for(finding, System::Other), None);
        }
    }

    #[test]
    fn where_to_put_a_microphone_right_is_said_for_the_system_it_is_on() {
        let processed = |system| microphone_hint(Finding::Processed, system);
        assert!(processed(System::Windows).contains("Voice Focus"));
        assert!(processed(System::Mac).contains("Voice Isolation"));
        assert!(processed(System::Other).contains("noise suppression"));
        assert!(microphone_hint(Finding::NoSignal, System::Mac).contains("Privacy"));
        // What needs no settings is said the same everywhere.
        for system in [System::Windows, System::Mac, System::Other] {
            assert_eq!(
                microphone_hint(Finding::NothingSaid, system),
                "Say something. The bar should move."
            );
        }
    }

    #[test]
    fn a_plots_scale_is_a_round_number_that_holds_everything() {
        assert_eq!(plot_top(&[Some(3), None, Some(7)], 0), 10);
        assert_eq!(plot_top(&[Some(11)], 0), 20);
        assert_eq!(plot_top(&[Some(21)], 0), 50);
        assert_eq!(plot_top(&[Some(500)], 0), 500);
        assert_eq!(plot_top(&[Some(501)], 0), 1000);
        // Nothing to draw, or only small numbers, and the least still stands.
        assert_eq!(plot_top(&[], 5), 5);
        assert_eq!(plot_top(&[Some(1)], 50), 50);
        assert_eq!(plot_top(&[None], 0), 1);
        assert_eq!(plot_top(&[Some(u32::MAX)], 0), u32::MAX);
    }

    #[test]
    fn a_plot_is_drawn_from_the_right_and_broken_where_there_was_nothing() {
        // Five kept, three known: they stand in the last three places.
        let runs = plot_runs(&[Some(0), Some(5), Some(10)], 10, 5);
        assert_eq!(runs, [vec![(0.5, 1.0), (0.75, 0.5), (1.0, 0.0)]]);
        // A gap makes two runs; what is over the top is drawn at the top.
        let runs = plot_runs(&[Some(10), None, None, Some(0), Some(30)], 10, 5);
        assert_eq!(runs, [vec![(0.0, 0.0)], vec![(0.75, 1.0), (1.0, 0.0)]]);
        assert!(plot_runs(&[None, None], 10, 5).is_empty());
    }

    #[test]
    fn a_plots_caption_gives_now_and_the_most() {
        assert_eq!(
            plot_caption("round trip, ms", &[Some(7), Some(12), Some(9)]),
            "round trip, ms · now 9 · most 12"
        );
        assert_eq!(
            plot_caption("heard after, ms", &[Some(70), None]),
            "heard after, ms · now – · most 70"
        );
        assert_eq!(
            resting(String::from("Bo: heard"), false),
            "Bo: heard · not playing now"
        );
        assert_eq!(resting(String::from("Bo: heard"), true), "Bo: heard");
    }

    #[test]
    fn the_value_under_the_pointer_is_found_by_how_far_across_it_is() {
        // Five kept, three known: they stand in the last three places.
        let past = [Some(4), None, Some(9)];
        assert_eq!(plot_at(&past, 5, 1.0), Some((9, 0)));
        assert_eq!(plot_at(&past, 5, 0.5), Some((4, 2)));
        // A gap, and the places before anything was kept, have nothing under them.
        assert_eq!(plot_at(&past, 5, 0.75), None);
        assert_eq!(plot_at(&past, 5, 0.0), None);
        // The nearest value is the one meant, and the edges are not overrun.
        assert_eq!(plot_at(&past, 5, 0.9), Some((9, 0)));
        assert_eq!(plot_at(&past, 5, 7.0), Some((9, 0)));
        assert_eq!(plot_pointed(9, 0), "9 · now");
        assert_eq!(plot_pointed(4, 2), "4 · 2 s ago");
    }

    #[test]
    fn the_window_grows_for_the_details_only_where_there_is_room() {
        assert_eq!(grown_width(520.0, 400.0, Some(1920.0), false), Some(920.0));
        assert_eq!(grown_width(520.0, 400.0, None, false), Some(920.0));
        // A window that fills its screen, or would run off it, keeps its size.
        assert_eq!(grown_width(1280.0, 400.0, Some(1280.0), false), None);
        assert_eq!(grown_width(1000.0, 400.0, Some(1280.0), false), None);
        assert_eq!(grown_width(520.0, 400.0, Some(1920.0), true), None);
    }

    #[test]
    fn a_coding_line_gives_the_rate_and_the_costs() {
        assert_eq!(
            coding_line(
                487_300,
                Duration::from_micros(3140),
                Duration::from_micros(870),
                0
            ),
            "as sent: 487 kbit/s · 3.1 ms to encode · 0.8 ms to decode"
        );
        assert_eq!(
            coding_line(
                90_000,
                Duration::from_millis(40),
                Duration::from_millis(2),
                4
            ),
            "as sent: 90 kbit/s · 40.0 ms to encode · 2.0 ms to decode · 4 let go of late"
        );
    }

    #[test]
    fn a_long_name_is_cut_and_a_short_one_left() {
        assert_eq!(shortened("Bo", 16), "Bo");
        assert_eq!(shortened("exactly sixteen!", 16), "exactly sixteen!");
        assert_eq!(shortened("Bartholomew the Third", 16), "Bartholomew the…");
        assert_eq!(shortened("añoñoñoñ", 4), "año…");
    }

    #[test]
    fn a_links_path_is_said_in_a_word_and_at_length() {
        let path = |reach, ipv6, opened_here| Path {
            reach: Some(reach),
            ipv6,
            opened_here,
        };
        assert_eq!(path_name(path(Reach::Local, false, true)), "Local");
        let public = Reach::Public(Open::Theirs);
        assert_eq!(path_name(path(public, true, true)), "Public · IPv6");
        assert_eq!(path_name(path(Reach::Routed, false, false)), "Via routing");
        assert_eq!(path_name(Path::default()), "—");
        assert_eq!(path_name(path(Reach::Pending, true, true)), "Pending");
        assert_eq!(
            path_said(path(Reach::Pending, false, true), "Bo"),
            "Finding out how you and Bo reach each other."
        );
        assert_eq!(
            path_said(path(Reach::Local, false, true), "Bo"),
            "You and Bo are on the same network. This machine opened the connection in use."
        );
        assert_eq!(
            path_said(path(public, false, true), "Bo"),
            "You reached Bo on their public address. This machine opened the connection in use."
        );
        assert_eq!(
            path_said(path(Reach::Public(Open::Ours), false, false), "Bo"),
            "Bo reached you on your public address. Bo's machine opened the connection in use."
        );
        assert!(
            path_said(path(Reach::Public(Open::Both), false, false), "Bo")
                .starts_with("You and Bo reach each other on public addresses.")
        );
        assert!(
            path_said(path(Reach::Routed, false, false), "Bo")
                .starts_with("You and Bo are each behind a router (a NAT)")
        );
        assert_eq!(
            path_said(Path::default(), "Bo"),
            "How this link was made is not known."
        );
    }

    #[test]
    fn a_stall_lately_says_how_many_frames_came_at_once() {
        assert_eq!(stalls_note(0), "none lately");
        assert_eq!(stalls_note(1), "none lately");
        assert_eq!(stalls_note(3), "3 frames at once lately");
    }

    #[test]
    fn numbers_kept_over_time_are_added_second_by_second() {
        let long = [Some(1), None, Some(3), Some(4)];
        let short = [Some(10), None];
        // The shorter one is the last two seconds; a second neither has is empty.
        assert_eq!(summed(&[&long, &short]), [Some(1), None, Some(13), Some(4)]);
        assert_eq!(summed(&[&[None, None]]), [None, None]);
        assert!(summed(&[]).is_empty());
    }

    #[test]
    fn the_labs_choices_have_names() {
        assert_eq!(noise_name(None), "Automatic");
        assert_eq!(noise_name(Some(NoiseStrength::VeryHigh)), "Very high");
        assert_eq!(largest_name(None), "Whatever is offered");
        assert_eq!(largest_name(Some(360)), "360p");
        assert_eq!(size_name(Some((1280, 720)), 0), "720p");
        assert_eq!(size_name(Some((1280, 720)), 2), "180p");
        assert_eq!(size_name(Some((640, 360)), 1), "180p");
        assert_eq!(size_name(None, 1), "360p");
        // The usual rates, by height: as the sizes are offered.
        let camera = Some((1280, 720));
        assert_eq!(
            [
                usual_kbit(camera, 0),
                usual_kbit(camera, 1),
                usual_kbit(camera, 2)
            ],
            [1500, 500, 150]
        );
        assert_eq!(usual_kbit(Some((640, 360)), 0), 500);
        assert_eq!(usual_kbit(None, 0), 1500);
    }

    #[test]
    fn what_a_machine_can_upload_is_said_a_step_at_a_time() {
        // From no limit, the first press goes under what is being sent.
        assert_eq!(upload_steps(0, 2_400_000), (Some(2_000_000), None));
        assert_eq!(
            upload_steps(0, 90),
            (Some(250_000), None),
            "the least there is"
        );
        assert_eq!(
            upload_steps(0, 0),
            (Some(50_000_000), None),
            "nothing to go under"
        );
        assert_eq!(
            upload_steps(3_500_000, 9_000_000),
            (Some(2_000_000), Some(5_000_000))
        );
        assert_eq!(upload_steps(250_000, 0), (None, Some(500_000)));
        assert_eq!(
            upload_steps(50_000_000, 0),
            (Some(20_000_000), Some(0)),
            "then none"
        );
        assert_eq!(upload_shown(0), "none");
        assert_eq!(upload_shown(8_000_000), "8 Mbit/s");
        assert_eq!(upload_shown(3_500_000), "3.5 Mbit/s");
        assert_eq!(upload_shown(500_000), "500 kbit/s");
        // A rate is said in the unit that leaves it under a thousand.
        for (bits, shown) in [
            (0, "0 bit/s"),
            (640, "640 bit/s"),
            (2_340, "2.3 kbit/s"),
            (12_000, "12 kbit/s"),
            (969_400, "969 kbit/s"),
            (99_950_000, "99.9 Mbit/s"),
            (2_500_000_000, "2.5 Gbit/s"),
        ] {
            assert_eq!(rate_shown(bits), shown);
        }
        assert_eq!(
            upload_using(2_430_000, 3_500_000, Room::Tight),
            "This machine is sending 2.4 Mbit/s of its 3.5 Mbit/s limit: busy. It tells the machines linked to it, and refuses new pictures while full."
        );
        assert_eq!(
            own_upload_line(700_000, (500_000, None), Room::Full),
            "Your upload: full (700 kbit/s of 500 kbit/s)"
        );
        assert_eq!(
            own_upload_line(700_000, (0, None), Room::Ample),
            "Your upload: light (700 kbit/s, no limit)"
        );
        // What the network was found to carry stands where it is the less.
        let found = "Your upload: full (700 kbit/s of 650 kbit/s, found when the network slowed)";
        assert_eq!(
            own_upload_line(700_000, (0, Some(650_000)), Room::Full),
            found
        );
        assert_eq!(
            own_upload_line(700_000, (900_000, Some(650_000)), Room::Full),
            found
        );
        assert_eq!(
            own_upload_line(700_000, (500_000, Some(650_000)), Room::Full),
            "Your upload: full (700 kbit/s of 500 kbit/s)"
        );
        let spares = [None, Some(0), Some(-300_000), Some(1_200_000)];
        assert_eq!(
            spares.map(spare_shown),
            ["—", "none", "-300 kbit/s", "1.2 Mbit/s"]
        );
        assert_eq!(
            asked_less_line(2),
            "Videos moved because a machine had to send less: 2."
        );
        let said = [
            ("Bo", Some(Room::Ample)),
            ("Cy", Some(Room::Full)),
            ("Dee", Some(Room::Ample)),
            ("Eve", None),
        ];
        assert_eq!(
            own_downloads_line(&said),
            "Your downloads: room for more from Bo, Dee; no room from Cy"
        );
        assert_eq!(
            own_downloads_line(&[("Eve", None)]),
            "Your downloads: nobody has said yet"
        );
        assert_eq!(upload_to(1_000_000), "Set the limit: 1 Mbit/s");
        assert_eq!(span_cell(40_000, 900_000, 2_400_000), "40 / 900 / 2400");
        assert_eq!(span_cell(0, 640, 9_400), "0 / 0.6 / 9.4");
    }

    #[test]
    fn times_and_shares_are_said_shortly() {
        assert_eq!(tenths(Duration::from_micros(3140)), "3.1 ms");
        assert_eq!(tenths(Duration::ZERO), "0.0 ms");
        let ms = Duration::from_millis;
        assert!((share(ms(5), ms(20)) - 0.25).abs() < 0.001);
        assert!((share(ms(50), ms(20)) - 1.0).abs() < 0.001);
        assert!((share(ms(5), Duration::ZERO) - 1.0).abs() < 0.001);
        assert_eq!(lost_share(4000, 30), "0.7%");
        assert_eq!(lost_share(0, 0), "0.0%");
        assert_eq!(
            plan_line(Some("Ana"), 8, 11, 7),
            "Ana conducts · 8 here · 11 links, sound on 7"
        );
        assert_eq!(plan_line(None, 1, 0, 0), "1 here · 0 links, sound on 0");
        assert_eq!(successors_line(&[]), None);
        assert_eq!(
            successors_line(&[Some("Bo")]).unwrap(),
            "Next to conduct: Bo"
        );
        assert_eq!(
            successors_line(&[None, Some("Cy")]).unwrap(),
            "Next to conduct: your client, then Cy"
        );
        assert_eq!(
            change_line(3723, Some("Ana"), Some("Bo"), Passing::HandedOver),
            "01:02:03 · Ana handed over to Bo"
        );
        assert_eq!(
            change_line(5, Some("Ana"), None, Passing::Lost),
            "00:00:05 · Ana was lost, your client took over"
        );
        assert_eq!(
            change_line(5, None, Some("Bo"), Passing::Joined),
            "00:00:05 · two parts of the meeting joined, Bo conducts both"
        );
        assert_eq!(
            took_over_said(Some("Ana"), Some("Bo")),
            "Ana, who conducted the meeting, was lost. Bo conducts it now."
        );
        assert_eq!(
            looking_line(&["Cy"], true, 100),
            "Looking for Cy · your client keeps dialling · 1:40 left"
        );
        assert_eq!(
            looking_line(&["Cy", "Bo", "Di", "Ed", "Flo"], false, 9),
            "Looking for Cy, Bo, Di and 2 more · your client tries once, others keep dialling · 0:09 left"
        );
        assert_eq!(
            took_over_said(Some("Ana"), None),
            "Ana, who conducted the meeting, was lost. Your client conducts it now."
        );
        assert_eq!(handed_over_said(Some("Bo")), "Handing over to Bo.");
        assert!(handed_over_said(None).starts_with("Not handed over"));
        let at = |text: &str| text.parse::<std::net::SocketAddr>().unwrap();
        let public = |ip: std::net::IpAddr| ip == at("203.0.113.7:1").ip();
        assert_eq!(
            local_network(&[at("192.168.1.20:4000")], None, public),
            [
                "On your network: 192.168.1.20:4000",
                "Seen from outside: not asked"
            ]
        );
        assert_eq!(
            local_network(
                &[at("192.168.1.20:4000"), at("203.0.113.7:4100")],
                Some("behind a router"),
                public
            ),
            [
                "On your network: 192.168.1.20:4000",
                "Seen from outside: 203.0.113.7:4100",
                "This machine is behind a router."
            ]
        );
        assert_eq!(
            local_network(&[], Some(NETWORK_UNKNOWN), public),
            ["Seen from outside: not known"]
        );
        assert_eq!(
            twice_sound_line(38_400, 40, 6),
            "Sound that comes by a second way: 38.4 kbit/s, 40% of the sound and 6% of all that arrives"
        );
        assert_eq!(twice_pictures_line(312), "Pictures that came twice: 312 B");
        assert_eq!(
            twice_pictures_line(34_000),
            "Pictures that came twice: 34 kB"
        );
        assert_eq!(
            afresh_line(0, 1, 12),
            "Requests retried: control 0 · audio 1 · video 12"
        );
        assert!(!afresh_is_trouble(0, 0));
        assert!(afresh_is_trouble(1, 0) && afresh_is_trouble(0, 1));
    }

    #[test]
    fn a_map_puts_me_at_the_bottom_and_the_rest_by_how_far_sound_goes() {
        // 0 is me; 1 and 2 hear me directly; 3 through 1; 4 only has a spare link to 2.
        let links = [
            (0, 1, true),
            (2, 0, true),
            (1, 3, true),
            (1, 2, false),
            (2, 4, false),
        ];
        let places = map_places(5, &links, 0);
        let near = |got: (f32, f32), want: (f32, f32)| {
            (got.0 - want.0).abs() < 0.001 && (got.1 - want.1).abs() < 0.001
        };
        assert!(near(places[0], (0.5, 1.0)), "{places:?}");
        // The two beside me are on the nearer arc, a third and two thirds round it.
        assert!(near(places[1], (0.375, 0.567)), "{places:?}");
        assert!(near(places[2], (0.625, 0.567)), "{places:?}");
        // Two links away, by sound or by a spare link: on the arc beyond.
        assert!(near(places[3], (0.25, 0.134)), "{places:?}");
        assert!(near(places[4], (0.75, 0.134)), "{places:?}");
        // Alone is in the middle at the bottom; nobody is nothing.
        assert!(near(map_places(1, &[], 0)[0], (0.5, 1.0)));
        assert!(map_places(0, &[], 0).is_empty());
        // Someone no link reaches is put beyond the rest.
        let apart = map_places(3, &[(0, 1, true)], 0);
        assert!(near(apart[2], (0.5, 0.0)), "{apart:?}");
    }

    #[test]
    fn the_way_a_picture_comes_is_by_the_neighbour_it_is_taken_from() {
        // A square: 0 is me, 3 is across, 1 and 2 are between.
        let links = [(0, 1, true), (0, 2, true), (1, 3, true), (2, 3, true)];
        // Not told: the shortest way, which is by whichever is found first.
        // Known all along, it is each to the next; not, if one is not on the map.
        let through = [Some(3), Some(2), Some(1), Some(0)];
        assert_eq!(
            map_route_through(&through),
            Some(vec![(3, 2), (2, 1), (1, 0)])
        );
        assert_eq!(map_route_through(&[Some(3), None, Some(0)]), None);
        assert_eq!(map_route_through(&[]), None);
        assert_eq!(whole_way(None), "not known yet");
        assert_eq!(hops_cell(0, false), "—");
        assert_eq!(hops_cell(3, false), "2");
        assert_eq!(hops_cell(2, true), "1 (changing)");
        assert_eq!(whole_way(Some(&[])), "you");
        let names = [String::from("Cy"), String::from("Bo")];
        assert_eq!(whole_way(Some(&names)), "Cy → Bo → you");
        assert_eq!(map_route_by(4, &links, 0, 3, None), [(3, 1), (1, 0)]);
        assert_eq!(map_route_by(4, &links, 0, 3, Some(1)), [(3, 1), (1, 0)]);
        // Told it comes by the other: that way, and not the one the map would guess.
        assert_eq!(map_route_by(4, &links, 0, 3, Some(2)), [(3, 2), (2, 0)]);
        // From a neighbour, by another: round by that one.
        assert_eq!(
            map_route_by(4, &links, 0, 1, Some(2)),
            [(1, 3), (3, 2), (2, 0)]
        );
        assert_eq!(map_route_by(4, &links, 0, 1, Some(1)), [(1, 0)]);
    }

    #[test]
    fn a_map_of_everyone_linked_to_everyone_shows_every_link_and_in_whatever_order() {
        // Six, each linked to each: the links told in an order that leads from one to
        // the next before it comes to mine.
        let mut links = Vec::new();
        for one in (0..6).rev() {
            for other in (0..one).rev() {
                links.push((one, other, true));
            }
        }
        let places = map_places(6, &links, 0);
        // Everyone is one link from me, whatever the order: on the one arc.
        let out = |place: (f32, f32)| (place.0 - 0.5).hypot((1.0 - place.1) / 2.0);
        for place in &places[1..] {
            assert!((out(*place) - 0.5).abs() < 0.001, "{places:?}");
        }
        // And no three in a line, so that no link is drawn over another.
        for a in 0..6 {
            for b in a + 1..6 {
                for c in b + 1..6 {
                    let (p, q, r) = (places[a], places[b], places[c]);
                    let turn = (q.0 - p.0) * (r.1 - p.1) - (q.1 - p.1) * (r.0 - p.0);
                    assert!(turn.abs() > 0.01, "{a} {b} {c} in a line: {places:?}");
                }
            }
        }
    }

    #[test]
    fn a_grid_makes_its_tiles_as_large_as_the_room_allows() {
        // One tile in a wide room is as high as the room, less its name.
        let (across, wide, tall) = grid(1, 1000.0, 390.0);
        assert_eq!(across, 1);
        assert!((tall - 360.0).abs() < 0.01 && (wide - 640.0).abs() < 0.01);
        // In a narrow room it is as wide as the room.
        let (_, wide, tall) = grid(1, 320.0, 900.0);
        assert!((wide - 320.0).abs() < 0.01 && (tall - 180.0).abs() < 0.01);
        // Four in a room the shape of a screen are two by two; six are three by two.
        assert_eq!(grid(4, 1000.0, 600.0).0, 2);
        assert_eq!(grid(6, 1000.0, 500.0).0, 3);
        // In a tall narrow room they stand in a column.
        assert_eq!(grid(3, 300.0, 900.0).0, 1);
        // Never more than five to a row, and nobody is still a place for one.
        assert_eq!(grid(25, 2000.0, 300.0).0, 5);
        assert_eq!(grid(0, 800.0, 600.0).0, 1);
        assert_eq!(page_line(0, 3), "Page 1 of 3");
    }

    #[test]
    fn a_tile_keeps_the_shape_of_its_picture() {
        assert!((tile_width(640, 360, 90.0) - 160.0).abs() < 0.001);
        assert!((tile_width(480, 640, 80.0) - 60.0).abs() < 0.001);
    }

    #[test]
    fn initials_are_the_first_two_letters_with_the_first_made_capital() {
        assert_eq!(initials("chidi"), "Ch");
        assert_eq!(initials("  Bo "), "Bo");
        assert_eq!(initials("é"), "É");
        assert_eq!(initials(""), "");
    }

    #[test]
    fn a_maps_discs_are_smaller_the_more_rows_and_the_fuller_they_are() {
        let few = map_places(3, &[(0, 1, true), (0, 2, true)], 0);
        let many = map_places(
            7,
            &[
                (0, 1, true),
                (0, 2, true),
                (1, 3, true),
                (1, 4, true),
                (2, 5, true),
                (2, 6, true),
            ],
            0,
        );
        let (small, large) = (map_disc(&many, 840.0, 400.0), map_disc(&few, 840.0, 400.0));
        assert!(large <= 140.0 && small < large);
        // Three rows with their names fit the height, and four in a row the width.
        assert!(3.0 * (small + GRID_NAME) <= 400.0);
        assert!(4.0 * small + 5.0 * GRID_GAP <= 840.0);
        // Never too small to make out, even with no room at all; nor for nobody.
        assert!((map_disc(&many, 100.0, 60.0) - 36.0).abs() < 0.01);
        assert!(map_disc(&[], 840.0, 400.0) > 36.0);
    }

    #[test]
    fn a_small_chart_says_its_values_and_its_scale() {
        let past = [Some(100), None, Some(298)];
        assert_eq!(
            spark_said(("Rate", "kbit/s"), &past, 500, Some((100, 2))),
            "Rate over the last two minutes\nHere: 100 kbit/s, 2 s ago\n\
             Now 298 · most 298 · top of the chart is 500 kbit/s"
        );
        // Off the line, or with nothing measured yet, it still gives the scale.
        assert_eq!(
            spark_said(("Round trip", "ms"), &[None], 50, None),
            "Round trip over the last two minutes\n\
             Now – · most 0 · top of the chart is 50 ms"
        );
        assert!(spark_said(("Rate", "kbit/s"), &past, 500, Some((298, 0))).contains(", now"));
    }

    #[test]
    fn a_camera_is_said_by_its_name_and_its_mode_or_by_why_there_is_none() {
        let opened = Ok(("Webcam", "1280 × 720 at 30 a second, MJPG"));
        assert_eq!(
            camera_said(opened, None),
            "Webcam · 1280 × 720 at 30 a second, MJPG"
        );
        assert_eq!(
            camera_said(opened, Some("the camera was taken away")),
            "Webcam · stopped: the camera was taken away"
        );
        assert_eq!(
            camera_said(Err("no camera was found"), None),
            "none: no camera was found"
        );
    }

    #[test]
    fn the_start_screen_says_which_camera_or_why_there_is_none() {
        let said = camera_check_said;
        assert_eq!(said(false, false, None, None), "No camera.");
        assert_eq!(
            said(false, false, Some(Err("no camera was found")), None),
            "No camera: no camera was found."
        );
        assert_eq!(said(true, false, Some(Ok("Webcam")), None), "Webcam");
        assert_eq!(
            said(true, true, Some(Ok("Webcam")), None),
            "Your camera is off. You will join without a picture."
        );
        assert_eq!(
            said(true, true, Some(Ok("Webcam")), Some("it is in use")),
            "No camera: it is in use."
        );
        assert_eq!(
            said(true, false, None, None),
            "A moving pattern, in place of a camera."
        );
    }

    #[test]
    fn where_the_camera_is_coded_is_said_once_anything_is() {
        assert_eq!(coded_said(0, 0), None);
        assert_eq!(coded_said(0, 3).unwrap(), "Coded on the processor.");
        assert_eq!(coded_said(3, 3).unwrap(), "Coded on the graphics hardware.");
        assert_eq!(
            coded_said(2, 3).unwrap(),
            "2 of 3 sizes coded on the graphics hardware, the rest on the processor."
        );
        assert_eq!(encoder_name(Prefer::Software), "Processor");
    }

    #[test]
    fn the_way_a_picture_comes_is_said_in_words() {
        assert_eq!(route_said("Cy", &[]), "Cy's picture comes to you directly.");
        assert_eq!(
            route_said("Cy", &["Bo"]),
            "Cy's picture comes to you through Bo."
        );
        assert_eq!(
            route_said("Cy", &["Dee", "Eve", "Bo"]),
            "Cy's picture comes to you through Dee, Eve and Bo."
        );
    }

    #[test]
    fn the_way_sound_takes_to_me_is_followed_link_by_link() {
        // 0 is me; 1 and 2 beside me; 3 through 1; 4 only by a spare link.
        let links = [
            (0, 1, true),
            (2, 0, true),
            (1, 3, true),
            (1, 2, false),
            (2, 4, false),
        ];
        assert_eq!(map_route(5, &links, 0, 3), [(3, 1), (1, 0)]);
        assert_eq!(map_route(5, &links, 0, 2), [(2, 0)]);
        // No way by sound's links, and from myself, is no way at all.
        assert!(map_route(5, &links, 0, 4).is_empty());
        assert!(map_route(5, &links, 0, 0).is_empty());
        assert!(map_route(0, &[], 0, 0).is_empty());
    }

    #[test]
    fn i_sit_at_the_bottom_of_the_ring_and_the_rest_go_round() {
        let near = |got: (f32, f32), want: (f32, f32)| {
            (got.0 - want.0).abs() < 1e-5 && (got.1 - want.1).abs() < 1e-5
        };
        // Four people, of whom the second is me: at the bottom, with the third to the
        // left, the fourth at the top and the first to the right.
        assert!(near(ring(1, 4, 1), (0.0, 1.0)));
        assert!(near(ring(2, 4, 1), (-1.0, 0.0)));
        assert!(near(ring(3, 4, 1), (0.0, -1.0)));
        assert!(near(ring(0, 4, 1), (1.0, 0.0)));
        // Alone, and with nobody at all, the place is the bottom.
        assert!(near(ring(0, 1, 0), (0.0, 1.0)));
        assert!(near(ring(0, 0, 0), (0.0, 1.0)));
    }

    #[test]
    fn what_a_link_has_counted_is_shown_short_and_says_who_cut_what() {
        for (count, shown) in [
            (0, "0"),
            (9_999, "9999"),
            (12_345, "12.3k"),
            (540_000, "540k"),
            (2_340_000, "2.3M"),
            (123_456_789, "123M"),
        ] {
            assert_eq!(count_shown(count), shown);
        }
        for (bytes, shown) in [(1_452, "1452 B"), (48_000, "48 kB"), (12_000_000, "12 MB")] {
            assert_eq!(bytes_shown(bytes), shown);
        }
        // A stream the other end said to stop was given up here too: it is counted
        // as stopped, not as both.
        assert_eq!(
            cut_up_said(40, 4),
            "36 given up here, as too late to be worth sending. 4 the other end said to stop."
        );
        assert_eq!(
            cut_down_said(66, 0),
            "66 the other end gave up, as too late to be worth sending. 0 this machine said to stop."
        );
    }
}
