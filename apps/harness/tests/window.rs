//! The window, clicked through with no display: what it shows for each state of the
//! meeting, and what it asks the session for when its buttons are pressed.

#![expect(clippy::unwrap_used, reason = "a test may stop where it stands")]

use eframe::egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use palaver_harness::check::Finding;
use palaver_harness::lab::Lab;
use palaver_harness::live::{Listed, Tuning};
use palaver_harness::picture::Slot;
use palaver_harness::session::WayLine;
use palaver_harness::session::{
    Changed, Details, Flowed, LinkLine, Looking, Map, Order, Path, Person, PictureLine, Pictured,
    Place, SentLine, Session, Stage, View, VoiceLine,
};
use palaver_harness::settings::Kept;
use palaver_harness::show::Wall;
use palaver_harness::ui::{Setup, Window};
use palaver_harness::words;
use palaver_media::jitter::Stats;
use palaver_media::picture::{Pattern, Size};
use palaver_proto::ParticipantId;
use palaver_sdk::{Passing, Reach};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

/// A window with the test holding the session's other ends.
struct Desk {
    harness: Harness<'static, Window>,
    orders: UnboundedReceiver<Order>,
    view: Arc<Mutex<View>>,
}

impl Desk {
    fn with(setup: Setup) -> Self {
        let (sender, orders) = unbounded_channel();
        let view = Arc::new(Mutex::new(View::default()));
        let window = Window::over(Session::over(sender, Arc::clone(&view)), None, setup);
        let mut harness = Harness::new_ui_state(|ui, window: &mut Window| window.draw(ui), window);
        harness.step();
        Self {
            harness,
            orders,
            view,
        }
    }

    fn named(name: &str) -> Self {
        Self::with(Setup {
            name: Some(name.into()),
            ..Setup::default()
        })
    }

    /// One tall enough for whatever is clicked on a long page to be in sight.
    fn tall(setup: Setup) -> Self {
        let mut desk = Self::with(setup);
        let size = eframe::egui::Vec2::new(800.0, 1100.0);
        desk.harness.set_size(size);
        desk
    }

    fn show(&mut self, change: impl FnOnce(&mut View)) {
        change(&mut self.view.lock().unwrap());
        self.harness.step();
    }

    fn click(&mut self, label: &str) {
        self.harness.get_by_label(label).click();
        // One step for the click to land, one for what it changed to be drawn.
        self.harness.step();
        self.harness.step();
    }

    /// Click the first of several things with the same label.
    fn click_first(&mut self, label: &str) {
        self.harness.get_all_by_label(label).next().unwrap().click();
        self.harness.step();
        self.harness.step();
    }

    fn shows(&self, label: &str) -> bool {
        self.harness.query_by_label(label).is_some()
    }

    fn order(&mut self) -> Option<Order> {
        self.orders.try_recv().ok()
    }
}

/// Someone in the meeting; everyone but this machine's own is linked to it.
fn person(seed: u8, name: &str, me: bool) -> Person {
    Person {
        id: ParticipantId::from_key_hash([seed; 16]),
        name: name.into(),
        me,
        linked: !me,
        speaking: false,
    }
}

fn in_a_meeting(view: &mut View) {
    view.stage = Stage::In;
    view.since = Some(Instant::now());
    view.ticket = Some(String::from("palaver:abc"));
    view.people = vec![person(1, "Ana", true), person(2, "Bo", false)];
    view.links = 1;
}

#[test]
fn a_meeting_cannot_be_started_without_a_name() {
    let mut desk = Desk::with(Setup::default());
    assert!(desk.shows("A name first."));
    desk.click("Start a meeting");
    assert!(desk.order().is_none());
}

#[test]
fn starting_a_meeting_asks_the_session_for_one_under_the_name() {
    let mut desk = Desk::named(" Ana ");
    assert!(!desk.shows("A name first."));
    desk.click("Start a meeting");
    let Some(Order::Start {
        name,
        ticket,
        ask_outside,
        muted: false,
    }) = desk.order()
    else {
        panic!("no order to start");
    };
    assert_eq!((name.as_str(), ticket, ask_outside), ("Ana", None, true));

    // With the box unticked, no public server is to be asked.
    let mut desk = Desk::named("Ana");
    desk.click("Find my public address (for people outside this network; asks a public server)");
    desk.click("Start a meeting");
    assert!(matches!(
        desk.order(),
        Some(Order::Start {
            ask_outside: false,
            ..
        })
    ));
}

#[test]
fn asked_to_go_in_the_window_starts_or_joins_without_a_click_and_only_once() {
    let path = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("go-ticket.txt");
    let _ = std::fs::remove_file(&path);
    let setup = |name: Option<&str>| Setup {
        name: name.map(String::from),
        ticket_file: Some(path.to_string_lossy().into_owned()),
        go: true,
        ..Setup::default()
    };
    // With no ticket in the file, a meeting is started.
    let mut ana = Desk::with(setup(Some("Ana")));
    assert!(matches!(
        ana.order(),
        Some(Order::Start { ticket: None, .. })
    ));
    // Out of it again, it is not gone into a second time.
    ana.show(in_a_meeting);
    ana.show(|view| view.stage = Stage::Out);
    assert!(ana.order().is_none());

    // With one, it is joined by.
    std::fs::write(&path, "palaver:abc\n").unwrap();
    let mut bo = Desk::with(setup(Some("Bo")));
    let Some(Order::Start { name, ticket, .. }) = bo.order() else {
        panic!("no order to join");
    };
    assert_eq!(
        (name.as_str(), ticket.as_deref()),
        ("Bo", Some("palaver:abc"))
    );
    // With no name to go in under, nothing is done.
    let mut nobody = Desk::with(setup(None));
    assert!(nobody.order().is_none());
}

#[test]
fn a_ticket_in_the_file_is_joined_by_and_only_whoever_starts_a_meeting_leaves_one() {
    let path = std::env::temp_dir().join(format!("palaver-window-test-{}.txt", std::process::id()));
    let setup = |name: &str| Setup {
        name: Some(name.into()),
        ticket_file: Some(path.to_string_lossy().into_owned()),
        ..Setup::default()
    };
    // Ana starts a meeting: its ticket is left in the file.
    let _ = std::fs::remove_file(&path);
    let mut ana = Desk::with(setup("Ana"));
    ana.click("Start a meeting");
    assert!(matches!(
        ana.order(),
        Some(Order::Start { ticket: None, .. })
    ));
    ana.show(in_a_meeting);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "palaver:abc\n");

    // Bo finds it there and joins by it.
    let mut bo = Desk::with(setup("Bo"));
    bo.click("Join");
    let Some(Order::Start { name, ticket, .. }) = bo.order() else {
        panic!("no order to join");
    };
    assert_eq!(
        (name.as_str(), ticket.as_deref()),
        ("Bo", Some("palaver:abc"))
    );
    // In the meeting Bo has a ticket of its own, with Bo first: the file keeps Ana's,
    // so that whoever comes next comes in through Ana too.
    bo.show(|view| {
        in_a_meeting(view);
        view.ticket = Some(String::from("palaver:bo-first"));
    });
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "palaver:abc\n");
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn what_went_wrong_is_shown_outside_and_starting_is_said() {
    let mut desk = Desk::named("Ana");
    desk.show(|view| view.error = Some(String::from("Sound: no sound device")));
    assert!(desk.shows("Sound: no sound device"));
    desk.show(|view| {
        view.error = None;
        view.stage = Stage::Starting;
    });
    assert!(desk.shows("starting…"));
    // While starting, another start is not taken.
    desk.click("Start a meeting");
    assert!(desk.order().is_none());
}

#[test]
fn in_a_meeting_the_buttons_ask_for_what_they_say() {
    let mut desk = Desk::named("Ana");
    desk.show(in_a_meeting);
    assert!(desk.shows("1 link · direct · no server"));
    assert!(!desk.shows("Start a meeting"));

    desk.click("Mute");
    assert!(matches!(desk.order(), Some(Order::Mute(true))));
    desk.show(|view| view.muted = true);
    desk.click("Unmute");
    assert!(matches!(desk.order(), Some(Order::Mute(false))));

    desk.click("Bring someone in");
    assert!(desk.shows("The ticket is on the clipboard. Send it to them."));

    desk.click("Leave");
    assert!(matches!(desk.order(), Some(Order::Leave)));
}

#[test]
fn a_meeting_being_joined_is_shown_as_one_and_says_it_is_being_joined() {
    let mut desk = Desk::named("Bo");
    desk.show(|view| {
        in_a_meeting(view);
        view.stage = Stage::Joining;
        view.people.clear();
    });
    // The meeting's own screen, with its buttons: the sound runs already.
    assert!(desk.shows(words::JOINING) && !desk.shows("Start a meeting"));
    desk.click("Mute");
    assert!(matches!(desk.order(), Some(Order::Mute(true))));
    // Once in, the people are counted in its place.
    desk.show(in_a_meeting);
    assert!(!desk.shows(words::JOINING));
    // And whoever leaves before anyone answered is asked nothing more.
    desk.show(|view| view.stage = Stage::Joining);
    desk.click("Leave");
    assert!(matches!(desk.order(), Some(Order::Leave)));
}

#[test]
fn leaving_is_said_while_it_lasts_and_the_camera_and_microphone_rest_after() {
    let mut desk = Desk::named("Ana");
    desk.show(in_a_meeting);
    desk.click("Leave");
    assert!(matches!(desk.order(), Some(Order::Leave)));
    // Clicked again before the session has said it is leaving, nothing more is asked:
    // that would be to go at once.
    desk.click("Leave");
    assert!(desk.order().is_none());

    desk.show(|view| {
        view.stage = Stage::Leaving;
        view.going_by = Some(Instant::now() + Duration::from_secs(3));
    });
    assert!(!desk.shows("Leave") && !desk.shows("Start a meeting"));
    for said in [
        words::LEAVING_TITLE,
        words::LEAVING_OFF,
        words::LEAVING_SAID,
    ] {
        assert!(desk.shows(said), "{said}");
    }
    assert!(desk.shows("At most 3 s more."));
    // Whoever will not wait says so.
    desk.click(words::LEAVE_NOW);
    assert!(matches!(desk.order(), Some(Order::Leave)));

    // Out of it, the camera and the microphone are not opened again unasked.
    desk.show(|view| *view = View::default());
    assert!(desk.shows(words::RESTING_SAID) && desk.shows(words::RESTING_BUTTON));
    assert!(!desk.shows("MICROPHONE") && !desk.shows("CAMERA"));
    // Going into a meeting is asking.
    desk.click("Start a meeting");
    assert!(matches!(desk.order(), Some(Order::Start { .. })));
    desk.show(|_| {});
    assert!(!desk.shows(words::RESTING_SAID) && desk.shows("MICROPHONE"));
}

#[test]
fn in_a_meeting_a_microphone_that_gives_nothing_usable_is_said_under_the_meter() {
    let mut desk = Desk::named("Ana");
    desk.show(in_a_meeting);
    let processed = words::microphone_hint(Finding::Processed, words::System::HERE);
    assert!(!desk.shows(processed));
    desk.show(|view| view.sound.microphone = Finding::Processed);
    assert!(desk.shows(processed));
    // With a way into the system's settings, on a system that has an address for them:
    // among the words of the steps where there are steps, and by itself where not.
    let here = words::System::HERE;
    let link = words::microphone_steps(Finding::Processed, here, "a microphone")
        .map(|steps| steps.link)
        .or_else(|| words::settings_for(Finding::Processed, here));
    assert_eq!(
        link.is_some(),
        link.is_some_and(|link| desk.shows(link.label))
    );
    // A faint voice is not: it would come and go with each word.
    desk.show(|view| view.sound.microphone = Finding::Faint);
    assert!(!desk.shows(words::microphone_hint(Finding::Faint, words::System::HERE)));
}

#[test]
fn this_machines_own_picture_is_shown_in_a_meeting_only_when_asked_for() {
    let mut desk = Desk::named("Ana");
    let slot = Arc::new(Slot::default());
    desk.harness.state_mut().watch(Arc::clone(&slot));
    desk.show(in_a_meeting);
    // Nothing to show until a picture comes.
    assert!(!desk.shows("Your picture"));
    let size = Size::new(64, 36).unwrap();
    slot.put(Pattern::new(size, 1).next_picture());
    desk.show(|_| {});
    // It is there, and hidden until asked for.
    assert!(!desk.shows("Your picture"));
    desk.click(words::self_view(false));
    assert!(desk.shows("Your picture"));
    desk.click(words::self_view(true));
    assert!(!desk.shows("Your picture"));
    // And the details say how large it is, and what drawing it costs.
    desk.click("Details");
    desk.click("System");
    assert!(desk.shows("Camera · a moving pattern, 64 × 36"));
    assert!(desk.shows("Drawing your picture"));
}

#[test]
fn the_start_screen_shows_the_camera_and_says_how_a_meeting_is_come_into() {
    // No camera: it says so, and there is no button for one.
    let mut desk = Desk::named("Ana");
    assert!(desk.shows("No camera."));
    assert!(!desk.shows(words::camera_button(false)));

    // With one, its picture is there before any meeting.
    let slot = Arc::new(Slot::default());
    desk.harness.state_mut().watch(Arc::clone(&slot));
    let size = Size::new(64, 36).unwrap();
    slot.put(Pattern::new(size, 1).next_picture());
    desk.show(|_| {});
    assert!(desk.shows("Your picture"));
    // With no camera listed (another program may have the only one), there is a
    // chooser all the same: a pattern can always be chosen.
    desk.harness.get_by_role(Role::ComboBox).click();
    desk.harness.step();
    desk.harness.step();
    desk.click(words::PATTERN);
    assert_eq!(desk.harness.state().picked_camera(), Some(words::PATTERN));
    slot.put(Pattern::new(size, 1).next_picture());
    desk.show(|_| {});
    // Turned off here, it is off in the meeting that is started.
    desk.click(words::camera_button(false));
    assert!(!desk.shows("Your picture"));
    assert!(desk.shows("Your camera is off. You will join without a picture."));
    assert!(desk.harness.state().camera_is_off());
    // And muted here, the meeting is asked for muted.
    desk.click("Mute");
    assert!(desk.shows("You will join muted."));
    desk.click("Start a meeting");
    assert!(matches!(
        desk.order(),
        Some(Order::Start { muted: true, .. })
    ));
}

#[test]
fn another_camera_is_chosen_on_the_start_screen_or_in_the_details() {
    let mut desk = Desk::named("Ana");
    // Nothing to choose among where the system has no cameras.
    assert!(!desk.shows("Webcam"));
    let cameras = vec![String::from("Webcam"), String::from("Brio 101")];
    desk.harness.state_mut().set_cameras(cameras);
    desk.show(|_| {});
    assert_eq!(desk.harness.state().picked_camera(), None);
    // On the start screen: the chooser unfolds, and another is taken.
    desk.harness.get_by_role(Role::ComboBox).click();
    desk.harness.step();
    desk.harness.step();
    desk.click("Brio 101");
    assert_eq!(desk.harness.state().picked_camera(), Some("Brio 101"));
    // And in a meeting, folded under the camera in the details' System tab.
    let slot = Arc::new(Slot::default());
    desk.harness.state_mut().watch(Arc::clone(&slot));
    desk.show(in_a_meeting);
    slot.put(Pattern::new(Size::new(64, 36).unwrap(), 1).next_picture());
    desk.show(|_| {});
    assert!(!desk.shows("Your picture") && !desk.shows("Your camera is off."));
    desk.click("Details");
    desk.click("System");
    desk.click("Camera · none");
    desk.harness.get_by_role(Role::ComboBox).click();
    desk.harness.step();
    desk.harness.step();
    desk.click("Webcam");
    desk.harness.step();
    assert_eq!(desk.harness.state().picked_camera(), Some("Webcam"));
    // What was chosen is to be looked at: one's own picture is shown, unasked.
    // (Where no camera can be opened it is said to be off, where the picture would
    // be; where one is being opened, as on Windows, the picture stays meanwhile.)
    assert!(desk.shows("Your picture") || desk.shows("Your camera is off."));
    // A moving pattern is always there to choose in place of a camera, and a camera
    // after it.
    for name in [words::PATTERN, "Brio 101"] {
        desk.harness.get_by_role(Role::ComboBox).click();
        desk.harness.step();
        desk.harness.step();
        desk.click(name);
        desk.harness.step();
        assert_eq!(desk.harness.state().picked_camera(), Some(name));
    }
}

#[test]
fn a_microphone_and_a_speaker_are_chosen_on_the_start_screen_or_in_the_details() {
    let mut desk = Desk::named("Ana");
    // Nothing to choose among where the system lists none.
    assert!(!desk.shows("SPEAKER") && !desk.shows(words::TRY_SPEAKER));
    // The system says which microphone is its default, and not which speaker.
    let microphones = Listed {
        names: vec![String::from("Headset"), String::from("Array")],
        usual: Some(String::from("Headset")),
    };
    let speakers = Listed {
        names: vec![String::from("Loud ones")],
        usual: None,
    };
    desk.harness
        .state_mut()
        .set_sound_devices(microphones, speakers);
    desk.show(|_| {});
    assert!(desk.shows("SPEAKER") && desk.shows(words::TRY_SPEAKER));
    assert_eq!(desk.harness.state().picked_devices().microphone, None);
    // On the start screen: the microphone's chooser first, then the speaker's.
    for (at, name) in [(0, "Array"), (1, "Loud ones")] {
        let chooser = desk.harness.get_all_by_role(Role::ComboBox).nth(at);
        chooser.unwrap().click();
        desk.harness.step();
        desk.harness.step();
        desk.click(name);
    }
    let picked = desk.harness.state().picked_devices();
    assert_eq!(picked.microphone.as_deref(), Some("Array"));
    assert_eq!(picked.speaker.as_deref(), Some("Loud ones"));
    // Nothing is asked of a meeting there is none of.
    assert!(desk.order().is_none());

    // In a meeting, folded under each in the details' System tab: the sound is
    // asked to start again on what was chosen. The system's own is one choice.
    desk.show(|view| {
        in_a_meeting(view);
        view.microphone = String::from("Array");
    });
    desk.click("Details");
    desk.click("System");
    desk.click("Microphone · Array");
    // Under the chooser, what the start screen said of the microphone; and that
    // whether the meeting hears it, or it is muted.
    assert!(desk.shows(words::microphone_hint(
        Finding::TooSoon,
        words::System::HERE
    )));
    assert!(desk.shows(words::UNMUTED_SAID) && !desk.shows(words::MUTED_SAID));
    desk.show(|view| view.muted = true);
    assert!(desk.shows(words::MUTED_SAID) && !desk.shows(words::UNMUTED_SAID));
    desk.harness.get_by_role(Role::ComboBox).click();
    desk.harness.step();
    desk.harness.step();
    // The default is one of those listed, marked: choosing it follows the system.
    assert!(!desk.shows(words::SYSTEMS_OWN));
    desk.click(&words::default_named("Headset", 60));
    desk.harness.step();
    assert_eq!(desk.harness.state().picked_devices().microphone, None);
    assert!(matches!(desk.order(), Some(Order::Devices)));
}

#[test]
fn the_camera_is_turned_off_and_on_again_by_its_button() {
    let mut desk = Desk::named("Ana");
    let slot = Arc::new(Slot::default());
    desk.harness.state_mut().watch(Arc::clone(&slot));
    desk.show(in_a_meeting);
    let size = Size::new(64, 36).unwrap();
    slot.put(Pattern::new(size, 1).next_picture());
    desk.click(words::self_view(false));
    assert!(desk.shows("Your picture"));
    // Off: the picture is taken down at once, and the window says why there is none.
    assert!(!desk.harness.state().camera_is_off());
    desk.click(words::camera_button(false));
    assert!(desk.harness.state().camera_is_off());
    assert!(!desk.shows("Your picture") && desk.shows("Your camera is off."));
    // On again: the next picture is shown.
    desk.click(words::camera_button(true));
    assert!(!desk.harness.state().camera_is_off());
    assert!(!desk.shows("Your picture") && !desk.shows("Your camera is off."));
    slot.put(Pattern::new(size, 1).next_picture());
    desk.show(|_| {});
    assert!(desk.shows("Your picture"));
}

#[test]
fn the_others_pictures_are_shown_under_their_names_while_the_meeting_has_them() {
    let mut desk = Desk::named("Ana");
    let (own, wall) = (Arc::new(Slot::default()), Arc::new(Wall::default()));
    desk.harness.state_mut().watch(Arc::clone(&own));
    desk.harness.state_mut().watch_wall(Arc::clone(&wall));
    let size = Size::new(64, 36).unwrap();
    own.put(Pattern::new(size, 1).next_picture());
    let pictured = |seed: u8, name: &str| Pictured {
        id: ParticipantId::from_key_hash([seed; 16]),
        name: name.into(),
    };
    let (bo, cy) = (pictured(2, "Bo"), pictured(3, "Cy"));
    wall.of(&bo.id)
        .slot
        .put(Pattern::new(size, 2).next_picture());
    // A picture left from before is not shown when the meeting has none of them.
    desk.show(in_a_meeting);
    desk.click("Details");
    assert!(!desk.shows("Bo's picture"));
    desk.show(|view| {
        view.people.push(person(3, "Cy", false));
        view.pictures = vec![bo.clone(), cy.clone()];
    });
    assert!(desk.shows("Bo's picture"));
    // Cy's has not come yet: a place is kept for it, under the name.
    assert!(!desk.shows("Cy's picture"));
    wall.of(&cy.id)
        .slot
        .put(Pattern::new(size, 3).next_picture());
    desk.show(|_| {});
    assert!(desk.shows("Cy's picture"));
    // The details say how each way is going, a row for each and a total under them.
    let shown = |pictured: &Pictured, rate, keys| PictureLine {
        id: pictured.id.clone(),
        name: pictured.name.clone(),
        size: Some((320, 180)),
        flowed: Flowed {
            rate,
            pace: 30,
            cost: Duration::from_micros(200),
        },
        keys,
        keys_got: 7,
        rate_past: vec![Some(140), Some(rate)],
        pace_past: vec![Some(29), Some(30)],
    };
    desk.show(|view| {
        view.details.sent = vec![SentLine {
            name: String::from("360p"),
            size: Some((640, 360)),
            ..SentLine::default()
        }];
        view.details.shown = vec![shown(&bo, 150, 2), shown(&cy, 148, 1)];
    });
    desk.click("Video");
    for cell in [
        "640 × 360",
        "not being made",
        "Watched by",
        "150",
        "148",
        "298",
        "0.4 ms",
        "7 (2)",
        "14 (3)",
    ] {
        assert!(desk.shows(cell), "{cell}");
    }
    // The first row's lines are drawn until another is chosen.
    assert!(!desk.shows("kbit/s · now 150 · most 150"));
    desk.click("Graphs: Bo's picture, last two minutes");
    assert!(desk.shows("kbit/s · now 150 · most 150"));
    // (Cy's name is under the picture too; the one in the table comes first.)
    desk.click_first("Cy");
    assert!(desk.shows("Graphs: Cy's picture, last two minutes"));
    assert!(desk.shows("kbit/s · now 148 · most 148"));
    // The table says its rows can be chosen, and the total is one of them: all the
    // pictures together, second by second.
    assert!(desk.shows("Click a name, or Total, to see its lines below."));
    // (What this machine sends has a total too, which comes first and is not chosen.)
    desk.harness
        .get_all_by_label("Total")
        .last()
        .unwrap()
        .click();
    desk.harness.step();
    desk.harness.step();
    assert!(desk.shows("Graphs: all pictures together, last two minutes"));
    assert!(desk.shows("kbit/s · now 298 · most 298"));
    assert!(desk.shows("frames per second · now 60 · most 60"));
    // (The total's frames per second, in the table.)
    assert!(desk.shows("60"));
    // A name chosen again takes it back.
    desk.click_first("Bo");
    assert!(!desk.shows("Graphs: all pictures together, last two minutes"));
    desk.show(|view| view.details.picture_trouble = Some(String::from("no codec")));
    assert!(desk.shows("Pictures stopped: no codec"));
    // Where the camera is coded is said once anything is.
    assert!(!desk.shows("Coded on the graphics hardware."));
    desk.show(|view| view.details.on_hardware = (3, 3));
    assert!(desk.shows("Coded on the graphics hardware."));
    // Someone who leaves takes their picture along. (Bo's pictures keep coming.)
    wall.of(&bo.id)
        .slot
        .put(Pattern::new(size, 2).next_picture());
    desk.show(|view| {
        view.people.truncate(2);
        view.pictures.truncate(1);
    });
    assert!(desk.shows("Bo's picture") && !desk.shows("Cy's picture"));
}

#[test]
fn a_picture_with_none_after_it_is_taken_down_until_another_comes() {
    let mut desk = Desk::named("Ana");
    let wall = Arc::new(Wall::default());
    desk.harness.state_mut().watch_wall(Arc::clone(&wall));
    let size = Size::new(64, 36).unwrap();
    let bo = Pictured {
        id: ParticipantId::from_key_hash([2; 16]),
        name: "Bo".into(),
    };
    wall.of(&bo.id)
        .slot
        .put(Pattern::new(size, 2).next_picture());
    desk.show(in_a_meeting);
    desk.show(|view| view.pictures = vec![bo.clone()]);
    assert!(desk.shows("Bo's picture"));
    // Nobody is left as a stopped face when they have gone, or their pictures no
    // longer arrive.
    for _ in 0..200 {
        desk.harness.step();
        if !desk.shows("Bo's picture") {
            break;
        }
    }
    assert!(!desk.shows("Bo's picture"));
    wall.of(&bo.id)
        .slot
        .put(Pattern::new(size, 2).next_picture());
    desk.show(|_| {});
    assert!(desk.shows("Bo's picture"));
}

#[test]
fn the_grid_has_a_tile_for_everyone_else_a_page_at_a_time() {
    let mut desk = Desk::named("Ana");
    let wall = Arc::new(Wall::default());
    desk.harness.state_mut().watch_wall(Arc::clone(&wall));
    let id = |seed: u8| ParticipantId::from_key_hash([seed; 16]);
    desk.show(|view| {
        in_a_meeting(view);
        for (seed, name) in [(3, "Cy"), (4, "Dee"), (5, "Eve")] {
            view.people.push(person(seed, name, false));
        }
    });
    // Everyone else on one page, each under their name; this machine's own is not one.
    for name in ["Bo", "Cy", "Dee", "Eve"] {
        assert!(desk.shows(name), "{name}");
    }
    assert!(!desk.shows("Ana") && !desk.shows("Page 1 of 1"));
    assert!((2..=5).all(|seed| wall.shows(&id(seed))));

    // Two to a page: two pages, and only who is on the page is there, and watched.
    desk.click("Fewer");
    desk.click("Fewer");
    assert!(desk.shows("Page 1 of 2"));
    assert!(desk.shows("Bo") && desk.shows("Cy") && !desk.shows("Dee"));
    assert!(wall.shows(&id(2)) && !wall.shows(&id(4)));
    desk.click("Next");
    assert!(desk.shows("Page 2 of 2"));
    assert!(desk.shows("Dee") && desk.shows("Eve") && !desk.shows("Bo"));
    assert!(wall.shows(&id(4)) && !wall.shows(&id(2)));
    // Left to the window again, everyone is back on one page.
    desk.click("Auto");
    assert!(desk.shows("Bo") && desk.shows("Eve") && !desk.shows("Page 1 of 2"));

    // Round the ring there are no pages, and everyone is watched, for their disc.
    desk.click("Fewer");
    desk.click("Circle");
    assert!(!desk.shows("Tiles to a page"));
    assert!((2..=5).all(|seed| wall.shows(&id(seed))));
    desk.click("Grid");
    assert!(desk.shows("Tiles to a page"));
}

/// Details with two voices, one of them silent now, a link and a map of two.
fn details_of_two_voices_and_a_link() -> Details {
    Details {
        sound_gap: Duration::from_millis(11),
        sound_burst: 1,
        network_late: Duration::from_millis(2),
        speaker_lead: Duration::from_millis(40),
        sound_gap_past: vec![Some(11), Some(12)],
        voices: vec![
            VoiceLine {
                name: String::from("Bo"),
                delay: Duration::from_millis(60),
                stats: Stats {
                    played: 500,
                    ..Stats::default()
                },
                playing: true,
                rate: 26,
                pace: 50,
                delay_past: vec![Some(110), Some(90)],
                rate_past: vec![Some(24), Some(26)],
                lost_past: vec![Some(0), Some(2)],
                ..VoiceLine::default()
            },
            VoiceLine {
                name: String::from("Cy"),
                delay: Duration::from_millis(40),
                ..VoiceLine::default()
            },
        ],
        links: vec![LinkLine {
            room: Some(palaver_sdk::Room::Tight),
            spare: Some(-300_000),
            spare_said: Some(1_200_000),
            name: String::from("Bo"),
            rtt: Duration::from_millis(7),
            rtt_least: Duration::from_millis(5),
            mtu: 1452,
            sent: palaver_sdk::Sent {
                packets: 2000,
                lost: 3,
                window: 48_000,
                slowed: 2,
                resets: 40,
                stops: 4,
                ..palaver_sdk::Sent::default()
            },
            received: palaver_sdk::Received {
                packets: 1777,
                datagrams: 1500,
                resets: 66,
                ..palaver_sdk::Received::default()
            },
            path: Path {
                reach: Some(Reach::Routed),
                ipv6: false,
                opened_here: true,
            },
            up: 640_000,
            down: 86_000,
            others: 210_000,
            taken_on: 31_000,
            lost_rate: 2_400,
            rtt_past: vec![Some(7), Some(9)],
            lost_past: vec![Some(0), Some(1)],
            up_past: vec![Some(600), Some(640)],
            down_past: vec![Some(80), Some(86)],
        }],
        map: Map {
            places: vec![
                Place {
                    name: String::from("Ana"),
                    me: true,
                    conducts: false,
                },
                Place {
                    name: String::from("Bo"),
                    me: false,
                    conducts: true,
                },
            ],
            links: vec![(0, 1, true)],
            ..Map::default()
        },
        ..Details::default()
    }
}

#[test]
fn the_circle_has_everyone_on_the_ring_and_whoever_spoke_lately_in_the_middle() {
    let mut desk = Desk::named("Ana");
    let wall = Arc::new(Wall::default());
    desk.harness.state_mut().watch_wall(Arc::clone(&wall));
    let size = Size::new(64, 36).unwrap();
    let pictured = |seed: u8, name: &str| Pictured {
        id: ParticipantId::from_key_hash([seed; 16]),
        name: name.into(),
    };
    let (bo, cy) = (pictured(2, "Bo"), pictured(3, "Cy"));
    desk.show(|view| {
        in_a_meeting(view);
        view.people.push(person(3, "Cy", false));
        view.pictures = vec![bo.clone(), cy.clone()];
    });
    desk.click("Circle");
    let shown = |desk: &Desk, label: &str| desk.harness.query_all_by_label(label).count();
    // Both are watched, for their discs on the ring; neither has a picture yet.
    assert!(wall.shows(&bo.id) && wall.shows(&cy.id));
    assert_eq!(
        (shown(&desk, "Bo's picture"), shown(&desk, "Cy's picture")),
        (0, 0)
    );
    for seated in [&bo, &cy] {
        let picture = Pattern::new(size, 2).next_picture();
        wall.of(&seated.id).slot.put(picture);
    }
    desk.show(|_| {});
    // Each is pictured once, on the ring: nobody has spoken, so nobody has the floor.
    assert_eq!(
        (shown(&desk, "Bo's picture"), shown(&desk, "Cy's picture")),
        (1, 1)
    );
    assert_eq!(wall.tall_of(&bo.id), wall.tall_of(&cy.id));

    // Cy speaks, and has the floor: pictured there, larger, with only initials left at
    // Cy's place on the ring. Bo is as before.
    let on_ring = desk.harness.get_by_label("Cy's picture").rect();
    desk.show(|view| view.people[2].speaking = true);
    desk.show(|_| {});
    assert_eq!(
        (shown(&desk, "Bo's picture"), shown(&desk, "Cy's picture")),
        (1, 1)
    );
    let on_floor = desk.harness.get_by_label("Cy's picture").rect();
    assert!(
        on_floor.width() > on_ring.width(),
        "{on_floor:?} {on_ring:?}"
    );
    assert!(wall.tall_of(&cy.id) > wall.tall_of(&bo.id));
    // Having stopped, Cy keeps the floor a while.
    desk.show(|view| view.people[2].speaking = false);
    assert_eq!(shown(&desk, "Cy's picture"), 1);
    // What stands under the ring stays under it.
    let lowest = desk
        .harness
        .query_all_by_label("Cy's picture")
        .map(|picture| picture.rect().bottom())
        .fold(0.0, f32::max);
    let mute = desk.harness.get_by_label("Mute").rect().top();
    assert!(mute > lowest, "Mute at {mute}, a picture down to {lowest}");
}

#[test]
fn the_map_puts_everyone_where_they_sit_and_watches_them_all() {
    let mut desk = Desk::named("Ana");
    let wall = Arc::new(Wall::default());
    desk.harness.state_mut().watch_wall(Arc::clone(&wall));
    let id = |seed: u8| ParticipantId::from_key_hash([seed; 16]);
    desk.show(|view| {
        in_a_meeting(view);
        view.people.push(person(3, "Cy", false));
        let place = |name: &str, me, conducts| Place {
            name: name.into(),
            me,
            conducts,
        };
        // Ana hears Bo directly, and Cy through Bo.
        view.details.map = Map {
            places: vec![
                place("Ana", true, false),
                place("Bo", false, true),
                place("Cy", false, false),
            ],
            links: vec![(0, 1, true), (1, 2, true)],
            ..Map::default()
        };
    });
    desk.click("Map");
    // Each of the others has a tile under their name, Cy above Bo; all are watched.
    let top = |name: &str| desk.harness.get_by_label(name).rect().top();
    assert!(top("Cy") < top("Bo"), "Cy {} Bo {}", top("Cy"), top("Bo"));
    assert!(wall.shows(&id(2)) && wall.shows(&id(3)));
    assert!(!desk.shows("Tiles to a page"));
    // Pointing at Cy says the way Cy's picture comes: through Bo.
    let size = Size::new(64, 36).unwrap();
    wall.of(&id(3))
        .slot
        .put(Pattern::new(size, 3).next_picture());
    desk.show(|view| {
        view.pictures = vec![Pictured {
            id: id(3),
            name: String::from("Cy"),
        }];
    });
    assert!(desk.shows(words::ROUTE_HINT));
    desk.harness.get_by_label("Cy's picture").hover();
    desk.harness.step();
    desk.harness.step();
    assert!(desk.shows("Cy's picture comes to you through Bo."));
    assert!(!desk.shows(words::ROUTE_HINT));
    // Before the plan is known there is nothing to place.
    desk.show(|view| view.details.map = Map::default());
    assert!(!desk.shows("Bo") && !desk.shows("Cy"));
}

#[test]
fn the_details_are_closed_until_asked_for_and_then_say_how_each_voice_is_faring() {
    let mut desk = Desk::tall(Setup {
        name: Some(String::from("Ana")),
        ..Setup::default()
    });
    desk.show(|view| {
        in_a_meeting(view);
        view.microphone = String::from("a microphone");
        view.speaker = String::from("a speaker");
        view.details = details_of_two_voices_and_a_link();
    });
    assert!(!desk.shows("Local delay"));
    desk.click("Details");
    desk.click("Graphs: Bo's voice, last two minutes");
    // Sound first: a row for each voice, with what it adds up to under them.
    let cells = [
        "Local delay",
        "Recovered",
        "110 ms",
        "Speaker holds",
        "Ran dry",
        // What this machine sends of its own voice, and what it is sent of each.
        "You send",
        "heard",
        "Packets/s",
        "You hear",
        "Its buffer aims for 60 ms · 50 packets in the last second",
    ];
    for cell in cells {
        assert!(desk.shows(cell), "{cell}");
    }
    // The first voice's lines are drawn, each saying what it is and where it stands.
    assert!(desk.shows("Graphs: Bo's voice, last two minutes"));
    assert!(desk.shows("local delay, ms · now 90 · most 110"));
    assert!(desk.shows("kbit/s · now 26 · most 26"));
    assert!(desk.shows("frames lost a second · now 2 · most 2"));
    // The total is a row that can be chosen too: all the voices together.
    desk.click("Total");
    assert!(desk.shows("Graphs: all voices together, last two minutes"));
    assert!(!desk.shows("Graphs: Bo's voice, last two minutes"));
    desk.click_first("Bo");
    assert!(desk.shows("Graphs: Bo's voice, last two minutes"));
    // A voice heard in the last two minutes and silent now is still there, and says so.
    assert!(desk.shows("Cy · not playing now"));
    // Harder noise removal is said when it is on.
    assert!(desk.shows("Low") && !desk.shows("High"));
    desk.show(|view| view.sound.noise_high = true);
    assert!(desk.shows("High"));

    desk.click("Network");
    desk.click("Graphs: your link to Bo, last two minutes");
    for cell in [
        "Bo conducts · 2 here · 1 links, sound on 1",
        "Sound travels here",
        "Spare link",
        "Conducts",
        "7 ms",
        "0.1%",
        "Via routing",
        "round trip, ms · now 9 · most 9",
        "packets lost a second · now 1 · most 1",
        "up, kbit/s · now 640 · most 640",
        // The round trip beside the least it has been, and the largest packet.
        "5 ms",
        "48 kB",
        "Slowed",
        "1452",
        // This machine's own upload, and what it sends on each link: the rate and
        // what of it is for others, what is lost, and how the transport holds back.
        "Your upload: light (640 kbit/s, no limit)",
        "2.4 kbit/s",
        "40",
        // And how much more it tells the other end it could send it.
        "1.2 Mbit/s",
        // What arrives on each: the rate, what of it goes on to others, and counts.
        "Your downloads: a little room from Bo",
        "1777",
        "1500",
        "66",
        // Bo says it is to be sent less.
        "-300 kbit/s",
    ] {
        assert!(desk.shows(cell), "{cell}");
    }
    // Where this machine conducts, it is not called by the name it goes under.
    desk.show(|view| {
        view.details.map.places[0].conducts = true;
        view.details.map.places[1].conducts = false;
    });
    assert!(desk.shows("Your client conducts · 2 here · 1 links, sound on 1"));
    // A line sound is on its way out of is explained only while there is one.
    assert!(!desk.shows(words::LEGEND_RETIRING));
    desk.show(|view| view.details.map.retiring = vec![(0, 1)]);
    assert!(desk.shows(words::LEGEND_RETIRING));
    // And so is one sound has only just begun to travel along.
    assert!(!desk.shows(words::LEGEND_FRESH));
    desk.show(|view| view.details.map.fresh = vec![(0, 1)]);
    assert!(desk.shows(words::LEGEND_FRESH));

    the_system_page_says_how_this_machine_keeps_up(&mut desk);
}

/// The last part of the test above: the System tab.
fn the_system_page_says_how_this_machine_keeps_up(desk: &mut Desk) {
    desk.click("System");
    desk.click("Graph: Sound thread waits, last two minutes");
    for cell in [
        "Microphone · a microphone",
        "Speaker · a speaker",
        "Sound thread waits",
        "11.0 ms",
        "Network timers late",
        "2.0 ms",
        "Microphone stalls",
        "none lately",
        "longest wait, ms · now 12 · most 12",
        "Graph: Sound thread waits, last two minutes",
        "of 20 ms",
    ] {
        assert!(desk.shows(cell), "{cell}");
    }
    // Any of them can be the one shown over time: its name is clicked.
    desk.show(|view| {
        view.details.network_late_past = vec![Some(3), Some(13)];
        view.details.encode_past = vec![Some(2500), Some(3100)];
    });
    assert!(!desk.shows("latest, ms · now 13 · most 13"));
    desk.click_first("Network timers late");
    assert!(desk.shows("Graph: Network timers late, last two minutes"));
    assert!(desk.shows("latest, ms · now 13 · most 13"));
    assert!(!desk.shows("longest wait, ms · now 12 · most 12"));
    desk.click_first("Encoding a picture");
    assert!(desk.shows("microseconds · now 3100 · most 3100"));
    desk.show(|view| view.details.stalls_past = vec![Some(0), Some(2)]);
    desk.click_first("Microphone stalls");
    assert!(desk.shows("Graph: Microphone stalls, last two minutes"));
    assert!(desk.shows("stalls a second · now 2 · most 2"));
    // And they close again.
    desk.click("Details");
    assert!(!desk.shows("Sound thread waits"));
}

#[test]
fn the_ticket_coming_back_has_both_its_ends() {
    let mut desk = Desk::named("Bo");
    desk.show(|view| {
        view.stage = Stage::In;
        view.reply = Some(String::from("palaver:back"));
    });
    assert!(desk.shows("Nobody can reach this machine yet."));
    desk.click("Copy the ticket to send back");
    assert!(desk.shows("The ticket to send back is on the clipboard."));

    // The other end: nothing to reach for until something is pasted.
    desk.click("Reach");
    assert!(desk.order().is_none());
    desk.show(|view| view.notice = Some(String::from("Reaching for whoever sent that back.")));
    assert!(desk.shows("Reaching for whoever sent that back."));
}

#[test]
fn long_names_do_not_push_the_details_over_the_meeting() {
    let mut desk = Desk::named("Ana");
    let long = "Microphone Array (Realtek High Definition Audio(SST)) and then some";
    desk.show(|view| {
        in_a_meeting(view);
        view.microphone = String::from(long);
        view.speaker = String::from(long);
        let named = |name: &str| VoiceLine {
            name: name.into(),
            playing: true,
            ..VoiceLine::default()
        };
        view.details.voices = vec![named("Bartholomew Fitzgerald-Montgomery the Third")];
        view.details.links = vec![LinkLine {
            name: String::from("Bartholomew Fitzgerald-Montgomery the Third"),
            ..LinkLine::default()
        }];
    });
    desk.click("Details");
    desk.harness.step();
    // Whatever tab is open, the details stay where they are and inside the window.
    let left = desk.harness.get_by_label("Audio").rect().left();
    for tab in ["Video", "Network", "System", "Audio"] {
        desk.click(tab);
        let now = desk.harness.get_by_label("Audio").rect().left();
        assert!(
            (now - left).abs() < 0.5,
            "{tab}: moved from {left} to {now}"
        );
        let right = desk.harness.get_by_label("System").rect().right();
        assert!(right < 800.0, "{tab}: the last tab ends at {right}");
    }
    // The devices' names are cut to the room there is.
    desk.click("System");
    let cut = format!("Microphone · {}", words::shortened(long, 40));
    let name = desk.harness.get_by_label(&cut).rect();
    assert!(
        name.right() <= 800.0,
        "a device's name ends at {}",
        name.right()
    );
    desk.click("Audio");
    // A name that was cut is still said whole, where the pointer finds it.
    assert!(desk.shows("Bartholomew…"));
}

/// Details as full as a meeting of six makes them, with every number a long one.
fn busy(view: &mut View) {
    in_a_meeting(view);
    let long = "Microphone Array (Realtek High Definition Audio(SST))";
    view.microphone = String::from(long);
    view.speaker = String::from(long);
    let past = |value: u32| vec![Some(value); 120];
    view.details.voices = (2..=6)
        .map(|number| VoiceLine {
            name: format!("Bartholomew the {number}th"),
            delay: Duration::from_millis(1260),
            stats: Stats {
                played: 500_000,
                lost: 12_345,
                late: 12_345,
                ..Stats::default()
            },
            playing: true,
            rate: 126,
            pace: 50,
            delay_past: past(1260),
            rate_past: past(126),
            lost_past: past(50),
            ..VoiceLine::default()
        })
        .collect();
    view.details.links = (2..=6)
        .map(|number| LinkLine {
            name: format!("Bartholomew the {number}th"),
            rtt: Duration::from_millis(1117),
            rtt_least: Duration::from_millis(1017),
            mtu: 65_535,
            sent: palaver_sdk::Sent {
                packets: 2_000_000,
                lost: 30_000,
                window: 9_999_000,
                slowed: 12_345,
                resets: 12_345,
                ..palaver_sdk::Sent::default()
            },
            received: palaver_sdk::Received {
                packets: 123_456_789,
                datagrams: 123_456_789,
                resets: 12_345,
                ..palaver_sdk::Received::default()
            },
            up: 12_640_000,
            down: 12_686_000,
            others: 12_640_000,
            taken_on: 12_686_000,
            lost_rate: 12_640_000,
            rtt_past: past(1117),
            lost_past: past(100),
            up_past: past(12_640),
            down_past: past(12_686),
            ..LinkLine::default()
        })
        .collect();
    view.details.sound_gap_past = past(11);
    view.details.looking = Some(Looking {
        names: (2..=6)
            .map(|number| format!("Bartholomew the {number}th"))
            .collect(),
        dials: false,
        left: Duration::from_secs(119),
    });
    let flowed = Flowed {
        rate: 2500,
        pace: 30,
        cost: Duration::from_millis(12),
    };
    view.details.sent = ["1080p", "360p", "180p"]
        .map(|name| SentLine {
            name: name.into(),
            size: Some((1920, 1080)),
            flowed,
            watchers: 12,
            keys: 123,
            rate_past: past(2500),
        })
        .into();
    view.details.shown = (2..=6)
        .map(|number| PictureLine {
            id: ParticipantId::from_key_hash([number; 16]),
            name: format!("Bartholomew the {number}th"),
            size: Some((1920, 1080)),
            flowed,
            keys: 123,
            keys_got: 123,
            rate_past: past(2500),
            pace_past: past(30),
        })
        .collect();
}

#[test]
fn no_page_of_the_details_is_cut_off_whichever_it_is_come_to_from() {
    let tabs = ["Audio", "Video", "Network", "System", "Lab"];
    // In a window that grew for them, every page fits the room, whichever page was
    // open before it: but for Network, whose tables of many columns are scrolled
    // across where names and rates are long.
    let mut desk = Desk::named("Ana");
    desk.harness
        .set_size(eframe::egui::Vec2::new(1380.0, 720.0));
    desk.show(busy);
    desk.click("Details");
    for from in tabs {
        for to in tabs {
            desk.click(from);
            desk.click(to);
            desk.harness.step();
            let spill = desk.harness.state().details_spill();
            let most = if to == "Network" { 60.0 } else { 0.5 };
            assert!(spill < most, "{from} to {to}: {spill} too wide");
        }
    }
    // In one too narrow for a page even so, the page can be scrolled across: none of
    // it is out of reach.
    let mut desk = Desk::named("Ana");
    desk.harness.set_size(eframe::egui::Vec2::new(440.0, 720.0));
    desk.show(busy);
    desk.click("Details");
    desk.click("Audio");
    assert!(desk.harness.state().details_spill() > 10.0);
    let across = desk
        .harness
        .query_all_by_role(Role::ScrollBar)
        .any(|bar| bar.rect().width() > bar.rect().height());
    assert!(across, "a bar to scroll across by");
}

#[test]
fn the_lab_changes_what_everything_reads_and_puts_it_back() {
    let mut desk = Desk::named("Ana");
    // Tall enough for the whole of the Lab: what is clicked must be in sight.
    desk.harness
        .set_size(eframe::egui::Vec2::new(800.0, 1100.0));
    desk.show(in_a_meeting);
    desk.click("Details");
    desk.click("Lab");
    desk.click("Pictures you are shown");
    desk.click("Pictures you send");
    for row in [
        "Noise removal",
        "Stretch before the next size",
        "Largest size to ask for",
        "Keeps the floor for",
        "Key frame by itself every",
        "360p",
        "Minimum voice delay",
        "Speaker buffer",
        "Coded by",
        "Preserve camera frame rate in dim light",
    ] {
        assert!(desk.shows(row), "{row}");
    }
    // A size of the camera is taken off by its box, and everything is as usual again
    // at a click.
    let bench = desk.harness.state().bench();
    assert_eq!(bench.get(), Lab::default());
    // With nothing changed there is nothing to go back to, and the button says so.
    let back = |desk: &Desk| {
        let button = desk.harness.get_by_label(words::LAB_BACK);
        !button.accesskit_node().is_disabled()
    };
    assert!(!back(&desk));
    desk.click("360p");
    assert!(!bench.get().sizes[1].on);
    assert!(back(&desk));
    desk.click("Preserve camera frame rate in dim light");
    assert!(!bench.get().steady);
    desk.click(words::LAB_BACK);
    assert_eq!(bench.get(), Lab::default());
    assert!(!back(&desk));
}

#[test]
fn only_whoever_conducts_can_have_someone_moved_in_the_wiring() {
    let mut desk = Desk::named("Ana");
    let place = |name: &str, me: bool, conducts: bool| Place {
        name: name.into(),
        me,
        conducts,
    };
    let wired = |view: &mut View, ana_conducts: bool| {
        view.details.map = Map {
            places: vec![
                place("Ana", true, ana_conducts),
                place("Bo", false, !ana_conducts),
                place("Cy", false, false),
            ],
            links: vec![(0, 1, true), (1, 2, true)],
            link_ceiling: 5,
            ..Map::default()
        };
    };
    desk.show(|view| {
        in_a_meeting(view);
        wired(view, false);
    });
    desk.click("Details");
    desk.click("Lab");
    // What has come to this machine twice is said with the wiring, in the Network tab.
    desk.show(|view| {
        view.details.twice_sound = (38_400, 40, 6);
        view.details.twice_pictures = 34_000;
    });
    desk.click("Network");
    assert!(desk.shows(
        "Sound that comes by a second way: 38.4 kbit/s, 40% of the sound and 6% of all that arrives"
    ));
    assert!(desk.shows("Pictures that came twice: 34 kB"));
    desk.click("Lab");
    // Bo conducts: the button is there, and says why it cannot be pressed.
    assert!(desk.shows(words::REWIRE));
    assert!(desk.shows(&words::conductor_only(Some("Bo"))));
    desk.click(words::REWIRE);
    assert!(desk.order().is_none());
    // Ana conducts: it asks, and what came of it is said under it.
    desk.show(|view| wired(view, true));
    assert!(!desk.shows(&words::conductor_only(Some("Bo"))));
    desk.click(words::REWIRE);
    assert!(matches!(desk.order(), Some(Order::Rewire)));
    // And to wire the whole meeting afresh.
    desk.click(words::WIRE_AFRESH);
    assert!(matches!(desk.order(), Some(Order::WireAfresh)));
    let said = words::rewired_said("Cy", "Bo", "Ana");
    assert_eq!(
        said,
        "Cy is being given a link to Ana in place of the one to Bo."
    );
    desk.show(|view| view.moved = Some(said.clone()));
    assert!(desk.shows(&said));
    // And to have whoever is next conduct instead.
    desk.click(words::HAND_OVER);
    assert!(matches!(desk.order(), Some(Order::HandOver)));
    // And to give everyone a link more, or one fewer.
    assert!(desk.shows(words::LINK_CEILING) && desk.shows("5"));
    desk.click("+");
    assert!(matches!(desk.order(), Some(Order::LinkCeiling(6))));
    desk.click("−");
    assert!(matches!(desk.order(), Some(Order::LinkCeiling(4))));
    let said = words::link_ceiling_said(Some(4));
    assert_eq!(said, "Each client is being given 4 links at most.");
    desk.show(|view| view.moved = Some(said.clone()));
    assert!(desk.shows(&said));
    // Bo conducts: the number is shown, and cannot be changed here.
    desk.show(|view| wired(view, false));
    desk.click("+");
    assert!(desk.order().is_none());
}

#[test]
fn what_each_can_upload_and_every_link_of_the_meeting_are_in_the_lab() {
    let mut desk = Desk::named("Ana");
    desk.show(in_a_meeting);
    desk.click("Details");
    desk.click("Lab");
    // What this machine sends is shown beside the most it is to send, which is
    // anyone's to set. There is no limit at first, and nothing above that.
    assert!(desk.shows(words::UPLOAD) && desk.shows("none"));
    assert!(desk.shows(&words::upload_using(0, 0, palaver_sdk::Room::Ample)));
    desk.click(words::MORE);
    assert!(desk.order().is_none(), "nothing is above no limit");
    desk.click(words::LESS);
    assert!(matches!(desk.order(), Some(Order::Upload(50_000_000))));
    desk.show(|view| view.details.upload = 8_000_000);
    assert!(desk.shows("8 Mbit/s"));
    desk.click(words::LESS);
    assert!(matches!(desk.order(), Some(Order::Upload(5_000_000))));
    // It can be made to say no to new pictures whatever room it has, and to stop.
    desk.click(words::REFUSE);
    assert!(matches!(desk.order(), Some(Order::Refuse(true))));
    desk.click(words::REFUSE);
    assert!(matches!(desk.order(), Some(Order::Refuse(false))));
    // And every link of the meeting is in the Network tab, as each end measures it.
    desk.click("Network");
    assert!(!desk.shows(words::MEETING_LINKS), "none told yet");
    desk.show(|view| {
        let span = |least, mean, most| palaver_proto::Span { least, mean, most };
        view.details.meeting_links = vec![palaver_harness::session::MeetingLink {
            from: String::from("Bo"),
            to: String::from("Cy"),
            rates: palaver_proto::LinkRates {
                up: span(40_000, 900_000, 2_400_000),
                others: span(0, 300_000, 1_500_000),
                down: span(30_000, 70_000, 110_000),
            },
            upload: 3_500_000,
        }];
    });
    assert!(desk.shows(words::MEETING_LINKS));
    desk.click(words::MEETING_LINKS);
    for cell in [
        "40 / 900 / 2400",
        "0 / 300 / 1500",
        "30 / 70 / 110",
        "3.5 Mbit/s",
    ] {
        assert!(desk.shows(cell), "{cell}");
    }
    // What is sent is drawn beside each link; a heading clicked sorts the table
    // by its column, numbers from the most, and what is drawn is then that column's.
    assert!(desk.shows(&words::meeting_bars("Up", 2_400_000)));
    desk.click("Down");
    assert!(desk.shows("Down (falling)") && desk.shows(&words::meeting_bars("Down", 110_000)));
    desk.click("Down (falling)");
    assert!(desk.shows("Down (rising)"));
    desk.click("From");
    assert!(desk.shows("From (rising)") && desk.shows(&words::meeting_bars("Up", 2_400_000)));
}

#[test]
fn the_video_tab_says_the_way_each_picture_takes_and_can_have_one_turned() {
    let mut desk = Desk::named("Ana");
    desk.show(in_a_meeting);
    desk.click("Details");
    desk.click("Video");
    // Nothing comes or goes yet.
    for heading in [words::WAYS_SENT, words::WAYS_WATCHED, words::WAYS_PASSED] {
        assert!(desk.shows(heading), "{heading}");
        desk.click(heading);
    }
    for none in [
        words::NO_WAYS_SENT,
        words::NO_WAYS_WATCHED,
        words::NO_WAYS_PASSED,
    ] {
        assert!(desk.shows(none), "{none}");
    }
    assert!(!desk.shows(words::ANOTHER_WAY));
    assert!(!desk.shows(&words::refused_line(2, 1)));
    let cy = palaver_proto::ParticipantId::from_key_hash([3; 16]);
    let way = |whose: &str, size: &str, by: &[&str], to: &[&str]| WayLine {
        id: cy.clone(),
        whose: whose.into(),
        size: size.into(),
        own: false,
        watched: false,
        by: by.iter().map(|name| (*name).into()).collect(),
        via: None,
        to: to.iter().map(|name| (*name).into()).collect(),
        through: vec![cy.clone(), cy.clone(), cy.clone()],
        path: words::whole_way(Some(&[String::from("Cy"), String::from("Bo")])),
        can_turn: false,
    };
    desk.show(|view| {
        view.details.ways = vec![
            WayLine {
                own: true,
                ..way("Ana", "360p", &[], &["Bo", "Dee"])
            },
            WayLine {
                watched: true,
                can_turn: true,
                ..way("Cy", "720p", &["Bo", "Eve"], &[])
            },
            way("Fay", "180p", &["Dee"], &["Bo"]),
        ];
    });
    assert!(!desk.shows(words::NO_WAYS_SENT) && !desk.shows(words::NO_WAYS_PASSED));
    // Its own goes to two; what it watches comes by two while the way changes; and
    // one it only passes on.
    for cell in [
        "360p",
        "Bo, Dee",
        "720p",
        "2 (changing)",
        "Cy → Bo → you",
        "180p",
        "Fay",
    ] {
        assert!(desk.shows(cell), "{cell}");
    }
    // How often it was told no and asked another is said under what it watches.
    desk.show(|view| view.details.refused = (2, 1));
    assert!(desk.shows("Video requests refused: 2. Another route tried: 1. No other route: 1."));
    // And how often it took pictures from elsewhere because one had to send less.
    desk.show(|view| view.details.asked_less = 3);
    assert!(desk.shows("Videos moved because a machine had to send less: 3."));
    desk.click(words::ANOTHER_WAY);
    assert!(matches!(desk.order(), Some(Order::AnotherWay(whose)) if whose == cy));
    let said = words::another_way_said("Cy", Some(("Bo", "Eve")));
    assert_eq!(said, "Cy's pictures now come by Eve in place of Bo.");
    desk.show(|view| view.moved = Some(said.clone()));
    assert!(desk.shows(&said));
    assert_eq!(
        words::another_way_said("Cy", None),
        "Cy's pictures have no other way as short."
    );
}

#[test]
fn who_conducts_next_and_every_change_of_conductor_are_said_and_a_loss_in_the_meeting() {
    let mut desk = Desk::named("Ana");
    desk.show(|view| {
        in_a_meeting(view);
        view.details = details_of_two_voices_and_a_link();
    });
    desk.click("Details");
    desk.click("Network");
    // A meeting whose plan names nobody says nothing of who is next.
    assert!(!desk.shows("Next to conduct: your client, then Cy"));
    desk.click(words::CHANGES);
    assert!(desk.shows(words::CHANGES) && desk.shows(words::NO_CHANGES));
    desk.show(|view| {
        view.details.map.successors = vec![None, Some(String::from("Cy"))];
    });
    assert!(desk.shows("Next to conduct: your client, then Cy"));
    // Every change is listed: one handed over, and one in which the conductor was lost.
    let lost = words::took_over_said(Some("Bo"), None);
    desk.show(|view| {
        view.details.changes = vec![
            Changed {
                at: Duration::from_secs(65),
                from: Some(String::from("Cy")),
                to: Some(String::from("Bo")),
                how: Passing::HandedOver,
            },
            Changed {
                at: Duration::from_secs(130),
                from: Some(String::from("Bo")),
                to: None,
                how: Passing::Lost,
            },
        ];
    });
    assert!(!desk.shows(words::NO_CHANGES));
    assert!(desk.shows("00:01:05 · Cy handed over to Bo"));
    assert!(desk.shows("00:02:10 · Bo was lost, your client took over"));
    // What was asked of a neighbour again is counted.
    assert!(desk.shows("Requests retried: control 0 · audio 0 · video 0"));
    desk.show(|view| view.details.afresh = (0, 1, 2));
    assert!(desk.shows("Requests retried: control 0 · audio 1 · video 2"));
    // Whoever dropped out is looked for, and it is said while they are.
    let looked = "Looking for Cy · your client keeps dialling · 1:40 left";
    assert!(!desk.shows(looked));
    desk.show(|view| {
        view.details.looking = Some(Looking {
            names: vec![String::from("Cy")],
            dials: true,
            left: Duration::from_secs(100),
        });
    });
    assert!(desk.shows(looked));
    // Only the loss is said in the meeting itself, and only for a while.
    assert!(!desk.shows(&lost));
    desk.show(|view| view.took_over = Some((lost.clone(), Instant::now())));
    assert!(desk.shows(&lost));
    let long_ago = Instant::now().checked_sub(Duration::from_secs(45)).unwrap();
    desk.show(|view| view.took_over = Some((lost.clone(), long_ago)));
    assert!(!desk.shows(&lost));
}

#[test]
fn what_the_lab_changes_is_kept_for_the_next_run_and_its_tab_says_so() {
    let path = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("kept-lab.txt");
    let _ = std::fs::remove_file(&path);
    let setup = |tuning| Setup {
        name: Some(String::from("Ana")),
        settings: Some(path.clone()),
        tuning,
        ..Setup::default()
    };
    let mut desk = Desk::with(setup(Tuning::default()));
    desk.harness
        .set_size(eframe::egui::Vec2::new(800.0, 1100.0));
    desk.show(in_a_meeting);
    desk.click("Details");
    desk.click("Lab");
    desk.click("Pictures you send");
    assert!(desk.shows(words::LAB_KEPT) && !desk.shows(words::LAB_CHANGED));
    desk.click("360p");
    desk.harness.step();
    // The tab is marked, and what was changed is in the file.
    assert!(desk.shows(words::LAB_CHANGED) && !desk.shows(words::LAB_KEPT));
    assert!(!Kept::read(&path).lab.sizes[1].on);

    // The next run begins with it, and says so on the tab; and on the start screen,
    // where the Lab is in reach by itself before there is a meeting.
    let mut desk = Desk::with(setup(Tuning::default()));
    assert!(!desk.harness.state().bench().get().sizes[1].on);
    assert!(!desk.shows("Noise removal"));
    desk.click(words::lab_button(true));
    assert!(desk.shows("Noise removal") && desk.shows(words::LAB_CHANGED_SAID));
    assert!(!desk.shows("Network"));
    desk.click(words::lab_button(true));
    assert!(!desk.shows("Noise removal"));
    desk.show(in_a_meeting);
    desk.click("Details");
    assert!(desk.shows(words::LAB_CHANGED));

    // What the command line tunes the sound to is for that run alone.
    let asked = Tuning {
        lead_ms: 60,
        ..Tuning::default()
    };
    let mut desk = Desk::with(setup(asked));
    assert_eq!(desk.harness.state().bench().get().tuning.lead_ms, 60);
    desk.show(in_a_meeting);
    desk.click("Details");
    desk.click(words::LAB_CHANGED);
    desk.click("Back to the usual");
    desk.harness.step();
    let kept = Kept::read(&path);
    assert!(kept.lab.sizes[1].on);
    assert_eq!(kept.lab, Lab::default());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_part_of_the_details_folds_away_when_its_heading_is_clicked_and_is_kept_so() {
    let path = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("kept-folds.txt");
    let _ = std::fs::remove_file(&path);
    let setup = || Setup {
        name: Some(String::from("Ana")),
        settings: Some(path.clone()),
        ..Setup::default()
    };
    let in_it = |view: &mut View| {
        in_a_meeting(view);
        view.details = details_of_two_voices_and_a_link();
    };
    let mut desk = Desk::tall(setup());
    desk.show(in_it);
    desk.click("Details");
    desk.click("Network");
    // The map is open at first and the changes of conductor are not.
    assert!(desk.shows("Conducts") && !desk.shows(words::NO_CHANGES));
    desk.click("Meeting map");
    desk.click(words::CHANGES);
    assert!(!desk.shows("Conducts") && desk.shows(words::NO_CHANGES));
    // The headings stay, to be clicked again; and the next run begins the same.
    assert!(desk.shows("Meeting map"));
    let mut desk = Desk::tall(setup());
    desk.show(in_it);
    desk.click("Details");
    desk.click("Network");
    assert!(!desk.shows("Conducts") && desk.shows(words::NO_CHANGES));
    desk.click("Meeting map");
    assert!(desk.shows("Conducts"));
}

#[test]
fn the_name_the_devices_and_how_one_comes_in_are_kept_for_the_next_run() {
    let path = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("kept-settings.txt");
    let _ = std::fs::remove_file(&path);
    let kept = || Kept::read(&path);
    let setup = |name: Option<&str>| Setup {
        name: name.map(String::from),
        settings: Some(path.clone()),
        ..Setup::default()
    };
    // With nothing kept, all is as usual; and the name is kept as soon as it is there.
    let mut desk = Desk::with(setup(Some("Ana")));
    assert_eq!(kept().name, "Ana");
    assert!(!kept().muted);
    desk.click("Mute");
    assert!(kept().muted);
    let listed = |names: &[&str]| Listed {
        names: names.iter().map(|&name| String::from(name)).collect(),
        usual: None,
    };
    let (microphones, speakers) = (listed(&["Headset", "Array"]), listed(&["Loud ones"]));
    desk.harness
        .state_mut()
        .set_sound_devices(microphones, speakers);
    desk.show(|_| {});
    desk.harness
        .get_all_by_role(Role::ComboBox)
        .next()
        .unwrap()
        .click();
    desk.harness.step();
    desk.harness.step();
    desk.click("Array");
    assert_eq!(kept().microphone.as_deref(), Some("Array"));
    // What the meeting was left as is how the next is come into.
    desk.show(|view| {
        in_a_meeting(view);
        view.muted = false;
    });
    assert!(!kept().muted);
    desk.show(|view| view.muted = true);
    assert!(kept().muted);

    // The next run begins with the name and muted. The microphone is not there
    // this time (none is listed), and stays kept for when it is back.
    let mut desk = Desk::with(setup(None));
    assert!(desk.shows("You will join muted."));
    desk.click("Unmute");
    assert_eq!(
        kept(),
        Kept {
            name: String::from("Ana"),
            microphone: Some(String::from("Array")),
            ..Kept::default()
        }
    );
    // A name asked for comes before the one kept.
    let mut desk = Desk::with(setup(Some("Bo")));
    assert!(!desk.shows("You will join muted."));
    assert_eq!(kept().name, "Bo");
    // A name being typed is kept when the field is left, not at each letter.
    let field = desk
        .harness
        .get_all_by_role(Role::TextInput)
        .next()
        .unwrap();
    field.focus();
    field.type_text("ris");
    desk.harness.step();
    desk.harness.step();
    assert_eq!(kept().name, "Bo");
    desk.click("Mute");
    desk.harness.step();
    assert_eq!(kept().name, "Boris");
    let _ = std::fs::remove_file(&path);
}
