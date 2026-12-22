//! The window.
//!
//! Two screens: outside a meeting (a name, a look at the microphone, start one or join
//! one) and inside (the people round the fire, the way to bring someone in, the sound).
//! The look is "Ember": warm dark, one ember colour for what matters.

use crate::check::{Finding, Found, Held, MicCheck};
use crate::details::{self, Own};
use crate::history::Longest;
use crate::lab::{Bench, Lab};
use crate::live::{Devices, Listed};
use crate::pages::{self, Pages};
use crate::picture::{CameraFound, Coding, Feed, Slot};
use crate::session::{Order, Person, Session, Stage, View, WayLine};
use crate::settings::Kept;
use crate::show::{Screen, Wall};
use crate::words;
use eframe::egui::{
    self, Align2, CornerRadius, FontId, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2,
};
use palaver_media::picture::Size;
use palaver_media::video::Settings;
use palaver_proto::ParticipantId;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

/// The colours of the Ember look.
pub(crate) mod ember {
    use eframe::egui::Color32;

    pub const GROUND: Color32 = Color32::from_rgb(0x1A, 0x16, 0x13);
    pub const PANEL: Color32 = Color32::from_rgb(0x2A, 0x23, 0x1E);
    pub const LINE: Color32 = Color32::from_rgb(0x4A, 0x3F, 0x36);
    pub const TEXT: Color32 = Color32::from_rgb(0xED, 0xE4, 0xD3);
    pub const QUIET: Color32 = Color32::from_rgb(0xB5, 0xA9, 0x94);
    pub const DIM: Color32 = Color32::from_rgb(0x6B, 0x5A, 0x4B);
    pub const EMBER: Color32 = Color32::from_rgb(0xF0, 0x69, 0x2B);
    pub const EMBER_LOW: Color32 = Color32::from_rgb(0x8A, 0x4A, 0x2A);
    pub const GOOD: Color32 = Color32::from_rgb(0x9D, 0xB8, 0x9A);
    /// A link just added to the map: to be seen at a glance against the ground.
    pub const FRESH: Color32 = Color32::from_rgb(0x3D, 0xDC, 0x6E);
}

/// How often the window is drawn again when nothing is touched: the meters move.
const REDRAW: Duration = Duration::from_millis(100);

/// A picture of the window to take by itself: for looking at the window without a person
/// at it (a developer's tool, and the way these screens are checked).
#[derive(Debug, Clone)]
pub struct Shot {
    /// Where the PNG goes.
    pub path: String,
    /// The tab of the details to show, and how the people are laid out.
    pub tab: details::Tab,
    pub layout: Layout,
    /// Where to put the pointer, across and down, half way to taking the picture.
    pub point: Option<(f32, f32)>,
    /// If given, start a meeting under this name first, so the picture is of a meeting.
    pub name: Option<String>,
}

/// What the window is opened with.
#[derive(Debug, Clone, Default)]
pub struct Setup {
    pub shot: Option<Shot>,
    /// The name to begin with.
    pub name: Option<String>,
    /// A file to carry the ticket between machines that share a folder and not a
    /// clipboard. Whoever starts a meeting writes its ticket there; whoever opens the
    /// window finds the ticket in the field, ready to join.
    pub ticket_file: Option<String>,
    /// The delays to run with.
    pub tuning: crate::live::Tuning,
    /// Show a moving pattern as this machine's own picture, in place of a camera.
    pub pattern: bool,
    /// With the pattern: also show it as it would be sent, encoded at this many bits a
    /// second and decoded again.
    pub coded: Option<u32>,
    /// Leave the camera alone: this machine sends no picture, unless it is the pattern.
    pub no_camera: bool,
    /// The file that keeps the name, the devices and how one comes in, from one
    /// run to the next; `None` keeps nothing.
    pub settings: Option<std::path::PathBuf>,
    /// Go in as soon as the window opens, as though the button were clicked: join by
    /// the ticket in the file, or start a meeting where there is none.
    pub go: bool,
}

/// How long the window is left to settle before its picture is taken.
const SETTLE: Duration = Duration::from_secs(3);

/// Whether the details stand beside the meeting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Drawer {
    Shut,
    /// Open in the window as it was, taking their width from the meeting.
    Open,
    /// Open, in a window made wider for them, to be made narrower again.
    OpenWider,
}

/// One picture on the screen: where its pictures come from, and the newest of them as
/// the screen holds it.
struct Tile {
    slot: Arc<Slot>,
    /// The count of the picture on the screen.
    seen: u64,
    texture: Option<egui::TextureHandle>,
    /// Kept from one picture to the next, to save making room each time.
    rgba: Vec<u8>,
    /// The size of the picture on the screen, and how long it took to make ready.
    shown: Option<(u32, u32, Duration)>,
    /// When the picture on the screen came, by the window's clock, in seconds.
    came: f64,
    /// Whether a picture was taken down for want of another after it.
    lapsed: bool,
}

/// How long a picture stays on the screen with none after it. Whoever sends pictures
/// sends many a second, so one this old is of someone who has gone, or whose pictures
/// no longer arrive: better their name alone than their face stopped.
const STALE: f64 = 3.0;

impl Tile {
    const fn new(slot: Arc<Slot>) -> Self {
        Self {
            slot,
            seen: 0,
            texture: None,
            rgba: Vec::new(),
            shown: None,
            came: 0.0,
            lapsed: false,
        }
    }

    /// Put the newest picture on the screen, if there is a newer one than is there.
    fn refresh(&mut self, context: &egui::Context) {
        let now = context.input(|input| input.time);
        let Some((seen, picture)) = self.slot.newer_than(self.seen) else {
            if self.texture.is_some() {
                let left = STALE - (now - self.came);
                if left <= 0.0 {
                    // The last picture is taken down, until another comes.
                    self.texture = None;
                    self.shown = None;
                    self.lapsed = true;
                } else {
                    // Nothing else may draw the window again before then.
                    context.request_repaint_after(Duration::from_secs_f64(left));
                }
            }
            return;
        };
        self.seen = seen;
        self.came = now;
        self.lapsed = false;
        let began = Instant::now();
        picture.to_rgba(&mut self.rgba);
        let size = picture.size();
        let image = egui::ColorImage::from_rgba_unmultiplied(
            [size.width() as usize, size.height() as usize],
            &self.rgba,
        );
        let options = egui::TextureOptions::LINEAR;
        match &mut self.texture {
            Some(texture) => texture.set(image, options),
            None => self.texture = Some(context.load_texture("picture", image, options)),
        }
        self.shown = Some((size.width(), size.height(), began.elapsed()));
    }

    /// Take the picture down, and show none that came before now.
    fn clear(&mut self) {
        self.seen = self.slot.count();
        self.texture = None;
        self.shown = None;
        self.lapsed = false;
    }

    /// Draw the picture within `room` under the name `name`, or a place kept for it if
    /// there is none yet; with `initials` on it if there was one and no more came.
    fn draw_within(&mut self, ui: &mut Ui, name: &str, initials: &str, room: Vec2) -> Rect {
        self.refresh(ui.ctx());
        if let (Some(texture), Some((width, height, _))) = (&self.texture, self.shown) {
            let wide = words::tile_width(width, height, room.y).min(room.x);
            ui.add(
                egui::Image::new((texture.id(), Vec2::new(wide, room.y)))
                    .corner_radius(CornerRadius::same(4))
                    .alt_text(name),
            )
            .rect
        } else {
            empty_tile(ui, room, self.lapsed.then_some(initials))
        }
    }

    /// Draw the middle of the picture as a disc of `radius` about `centre`, if there
    /// is a picture yet. Returns whether there was.
    fn draw_round(&mut self, ui: &mut Ui, name: &str, centre: Pos2, radius: f32) -> bool {
        self.refresh(ui.ctx());
        let (Some(texture), Some((width, height, _))) = (&self.texture, self.shown) else {
            return false;
        };
        // The square in the middle of a picture wider than it is high.
        let share = words::tile_width(height, width, 1.0).min(1.0);
        let middle = Rect::from_min_max(
            Pos2::new(0.5 - share / 2.0, 0.0),
            Pos2::new(0.5 + share / 2.0, 1.0),
        );
        let within = Rect::from_center_size(centre, Vec2::splat(radius * 2.0));
        ui.put(
            within,
            egui::Image::new((texture.id(), within.size()))
                .uv(middle)
                .corner_radius(CornerRadius::same(255))
                .alt_text(name),
        );
        true
    }

    /// Draw the picture `tall` high under the name `name`, if there is one yet.
    fn draw(&mut self, ui: &mut Ui, name: &str, tall: f32) {
        self.refresh(ui.ctx());
        if let (Some(texture), Some((width, height, _))) = (&self.texture, self.shown) {
            let size = Vec2::new(words::tile_width(width, height, tall), tall);
            ui.add(
                egui::Image::new((texture.id(), size))
                    .corner_radius(CornerRadius::same(4))
                    .alt_text(name),
            );
        }
    }
}

/// How a meeting is gone into: when its button is clicked, or (once) with nobody
/// asking, as the command line may say.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Going {
    Asked,
    Unasked,
}

/// Whether the microphone is heard when a meeting is come into, or muted.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mic {
    Heard,
    Muted,
}

/// What makes this machine's own pictures: kept so that it can be started again
/// after the camera was turned off.
enum Source {
    Camera,
    Pattern(Size),
    /// A pattern that is also shown as sent: at this rate, into this slot, at this cost.
    Coded(Size, u32, Arc<Slot>, Arc<Coding>),
}

/// A place kept for a picture there is none of: empty, or with `initials` on a disc
/// for someone whose camera is off. Returns where it was drawn.
fn empty_tile(ui: &mut Ui, room: Vec2, initials: Option<&str>) -> Rect {
    let (area, _) = ui.allocate_exact_size(room, Sense::hover());
    let edge = Stroke::new(1.0, ember::LINE);
    let painter = ui.painter();
    painter.rect(area, 4.0, ember::PANEL, edge, egui::StrokeKind::Inside);
    if let Some(initials) = initials {
        let disc = (room.y * 0.28).clamp(12.0, 44.0);
        painter.circle(
            area.center(),
            disc,
            ember::GROUND,
            Stroke::new(1.0, ember::QUIET),
        );
        painter.text(
            area.center(),
            Align2::CENTER_CENTER,
            initials,
            FontId::proportional(disc * 0.7),
            ember::TEXT,
        );
    }
    area
}

/// How many places the circle's floor has.
const FLOOR: usize = 3;

/// How the people in a meeting are laid out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Layout {
    /// Everyone round a ring, with whoever has spoken lately pictured in the middle.
    Circle,
    /// A tile for everyone else, as large as the window allows.
    #[default]
    Grid,
    /// Everyone where they sit in the network, with the links between them.
    Map,
}

impl Layout {
    /// The layout called `name`, whatever its letters' case.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        [
            ("circle", Self::Circle),
            ("grid", Self::Grid),
            ("map", Self::Map),
        ]
        .into_iter()
        .find(|(known, _)| known.eq_ignore_ascii_case(name))
        .map(|(_, layout)| layout)
    }
}

/// How large this machine's own pattern is, and how high its picture is drawn.
const PATTERN: (u32, u32) = (1280, 720);
const OWN_TALL: f32 = 90.0;

/// How a window came to be in its meeting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Came {
    /// It started the meeting.
    Started,
    /// It joined by someone's ticket.
    Joined,
}

/// Whether this machine's own picture is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SelfView {
    Hidden,
    Shown,
}

/// What is kept from one run to the next: the file, what it holds, and whether the
/// camera is among what is kept (not where the command line chose it).
struct Keeping {
    path: Option<std::path::PathBuf>,
    kept: Kept,
    camera: bool,
    /// Whether the name is being typed: it is kept when the field is left.
    typing: bool,
    /// Whether the command line tuned the sound: what it said is for this run, and
    /// the tuning kept before stays kept.
    tuned: bool,
}

/// Whether the camera and the microphone are at rest after a meeting was left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rest {
    /// They are in use, or free to be: nothing was left.
    Awake,
    /// Let go on leaving a meeting, and not opened again until a meeting is gone
    /// into or they are asked for.
    Resting,
    /// The same, and the window was asked to close: it does once the meeting is left.
    Closing,
}

/// The window's own state: what has been typed, and what is being listened to.
pub struct Window {
    session: Session,
    /// The microphone check; running only outside a meeting.
    check: Option<MicCheck>,
    name: String,
    ticket: String,
    came_back: String,
    ask_outside: bool,
    /// Whether the strength of the noise suppression is left to the ear, so that a
    /// noisy microphone will be given more.
    noise_by_ear: bool,
    /// What is kept from one run to the next, and where.
    keeping: Keeping,
    /// The meter falls slowly from its last peak, so that it can be read.
    meter: f32,
    /// The details' own meter of the microphone, which moves muted or not: a
    /// microphone can be tried there without the meeting hearing it.
    heard: f32,
    /// What the start screen says of the microphone, held long enough to be read.
    held: Held,
    copied: Option<&'static str>,
    shot: Option<Shot>,
    /// This machine's own picture, if it has one, and what makes it.
    own: Option<Tile>,
    feed: Option<Feed>,
    source: Option<Source>,
    /// What a real camera is, or why there is none; `None` where none was looked for.
    camera: Option<CameraFound>,
    /// Whether the camera is turned off; the session offers nothing of it while it is.
    camera_off: Arc<AtomicBool>,
    /// How the next meeting is come into: chosen on the start screen.
    entering: Mic,
    /// A camera turned on again, until it has opened or has not.
    opening: Option<Receiver<CameraFound>>,
    /// Why the camera would not be turned on again, if it would not.
    camera_trouble: Option<String>,
    /// Whether the camera and the microphone were let go on leaving a meeting.
    rest: Rest,
    /// The cameras the system has, by name, and the one chosen: `None` for its first.
    cameras: Vec<String>,
    picked: Option<String>,
    /// The microphones and the speakers there are to choose among, by name. Which
    /// are chosen is kept on the bench, where the sound is started from.
    microphones: Listed,
    speakers: Listed,
    /// What the session was given for its pictures: told when another camera gives
    /// pictures of another size.
    screen: Option<Screen>,
    /// The same picture after encoding and decoding, and what that costs.
    sent: Option<(Tile, Arc<Coding>)>,
    /// Whether this machine's own picture is drawn: only when asked for.
    self_view: SelfView,
    /// The pictures of the others in the meeting: where they arrive, and each as the
    /// screen holds it.
    wall: Option<Arc<Wall>>,
    tiles: BTreeMap<ParticipantId, Tile>,
    /// How the people are laid out; and for the grid, who is on which page, and how
    /// many tiles there are to a page if that is not left to the window.
    layout: Layout,
    pages: Pages,
    /// Who has the floor in the circle: the same rule as the grid's first page, three
    /// to it.
    floor: Pages,
    /// What may be changed while the program runs: the details' Lab tab changes it.
    bench: Arc<Bench>,
    to_a_page: Option<usize>,
    /// Whether the details stand beside the meeting, and what of them is looked at.
    details: Drawer,
    /// How much wider what the details drew was than the room they have.
    details_spill: f32,
    /// How long drawing this machine's own picture took, over the last two minutes.
    drawn_past: Longest,
    chosen: details::Chosen,
    /// The parts of the details opened or folded away, as last drawn: to be kept.
    folds: crate::folds::Turned,
    /// Those kept from the last run, until the first drawing takes them.
    folds_kept: Option<crate::folds::Turned>,
    ticket_file: Option<String>,
    go: Going,
    /// The ticket last written to the file, so that it is written once.
    written: Option<String>,
    /// How this window came to be in its meeting.
    came: Came,
    opened: Instant,
    /// Set once the picture is saved: the window then closes.
    shot_done: Arc<AtomicBool>,
    shot_asked: bool,
}

impl Window {
    /// Give `context` the Ember look.
    pub fn dress(context: &egui::Context) {
        // Dark whatever the system is set to: the colours here are for that alone.
        context.set_theme(egui::Theme::Dark);
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = ember::GROUND;
        visuals.window_fill = ember::PANEL;
        visuals.extreme_bg_color = ember::PANEL;
        visuals.override_text_color = Some(ember::TEXT);
        visuals.selection.bg_fill = ember::EMBER_LOW;
        visuals.hyperlink_color = ember::EMBER;
        for widget in [
            &mut visuals.widgets.inactive,
            &mut visuals.widgets.hovered,
            &mut visuals.widgets.active,
            &mut visuals.widgets.noninteractive,
        ] {
            widget.bg_fill = ember::PANEL;
            widget.weak_bg_fill = ember::PANEL;
            widget.bg_stroke = Stroke::new(1.0, ember::LINE);
            widget.corner_radius = CornerRadius::same(4);
        }
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, ember::EMBER);
        visuals.widgets.active.bg_stroke = Stroke::new(1.5, ember::EMBER);
        context.set_visuals(visuals);
        context.global_style_mut(|style| {
            // What stands under the pointer is said at once. The usual way waits for
            // the pointer to have been still a while, and on a system that says where
            // the pointer is at every draw (Windows does, while what is under it
            // changes) it never has been, and nothing would ever be said.
            style.interaction.tooltip_delay = 0.0;
            style.interaction.show_tooltips_only_when_still = false;
            style.spacing.item_spacing = Vec2::new(10.0, 10.0);
            style.spacing.button_padding = Vec2::new(14.0, 7.0);
        });
    }

    fn new(context: &egui::Context, setup: Setup) -> Self {
        Self::dress(context);
        let (pattern, coded) = (setup.pattern, setup.coded);
        // A new picture is a reason to draw again, at once.
        let waking = |slot: &Slot| {
            let context = context.clone();
            slot.on_new(move || context.request_repaint());
        };
        // A real camera is looked for unless a pattern stands in, or it is not
        // wanted; and never for a picture of the window, which is taken by itself.
        let real = !pattern && !setup.no_camera && setup.shot.is_none();
        let kept = setup.settings.as_deref().map(Kept::read);
        let kept = kept.unwrap_or_default();
        let cameras = if real {
            palaver_camera::names().unwrap_or_default()
        } else {
            Vec::new()
        };
        // A camera kept from the last run is opened if it is still there; and none
        // is opened first that is not wanted: its light would come on for nothing.
        let wanted = kept.camera.clone().filter(|name| cameras.contains(name));
        let as_kept = real && (kept.camera_off || kept.pattern || wanted.is_some());
        let slot = Arc::new(Slot::default());
        let bench = Arc::new(Bench::of(Self::lab_begun(&setup, &kept).0));
        let (filming, found) = if real && !as_kept {
            let (feed, found) = Feed::camera(Arc::clone(&slot), Arc::clone(&bench));
            (Some(feed), Some(found))
        } else {
            (None, None)
        };
        let opened = found.as_ref().and_then(|found| found.as_ref().ok());
        // A camera that would not open (another program may have it) leaves room for
        // one chosen later, or for a pattern in its place.
        let camera = (pattern || real).then_some(slot);
        let size = opened.map_or(PATTERN, |opened| {
            (opened.size.width(), opened.size.height())
        });
        let screen = Screen {
            bench: Arc::clone(&bench),
            ..Screen::new(camera.clone(), size)
        };
        let redraw = context.clone();
        screen.wall.on_new(move || redraw.request_repaint());
        let (wall, off) = (Arc::clone(&screen.wall), Arc::clone(&screen.off));
        let session = Session::start(Arc::clone(&bench), Some(screen.clone()));
        let (microphones, speakers) = if setup.shot.is_none() {
            Self::sound_listed()
        } else {
            (Listed::default(), Listed::default())
        };
        // The microphone and the speaker kept from the last run, if still there.
        let still = |name: &Option<String>, listed: &Listed| {
            name.clone().filter(|name| listed.names.contains(name))
        };
        let devices = Devices {
            microphone: still(&kept.microphone, &microphones),
            speaker: still(&kept.speaker, &speakers),
        };
        bench.set_devices(devices.clone());
        let check = Some(MicCheck::start(devices.microphone));
        let mut window = Self::over(session, check, setup);
        (window.microphones, window.speakers) = (microphones, speakers);
        window.watch_wall(wall);
        window.camera_off = off;
        window.screen = Some(screen);
        if real {
            window.cameras = cameras;
            let opened = found.as_ref().and_then(|found| found.as_ref().ok());
            window.picked = opened.map(|opened| opened.name.clone()).or(wanted);
        }
        window.keeping.camera = real;
        window.bench = bench;
        window.camera = found;
        if !pattern {
            // The camera's pictures, as they come; or nothing, where there is none.
            if let Some(slot) = camera {
                waking(&slot);
                window.source = Some(Source::Camera);
                window.watch(slot);
                match &window.camera {
                    Some(Err(why)) => {
                        let why = why.clone();
                        window.turn_camera(true);
                        window.camera_trouble = Some(why);
                    }
                    _ if as_kept => window.begin_as_kept(&kept),
                    _ => window.feed = filming,
                }
            }
            return window;
        }
        if let (Some(slot), Some(size)) = (camera, Size::new(PATTERN.0, PATTERN.1)) {
            waking(&slot);
            window.source = Some(match coded {
                Some(bitrate) => {
                    let (back, coding) = (Arc::new(Slot::default()), Arc::new(Coding::default()));
                    window.watch_sent(Arc::clone(&back), Arc::clone(&coding));
                    Source::Coded(size, bitrate, back, coding)
                }
                None => Source::Pattern(size),
            });
            window.watch(slot);
            window.turn_camera(false);
        }
        window
    }

    /// What the Lab begins as: as the last run left it, but with the sound tuned as
    /// the command line says where it says anything; and whether it did.
    fn lab_begun(setup: &Setup, kept: &Kept) -> (Lab, bool) {
        let asked = setup.tuning != crate::live::Tuning::default();
        let tuning = if asked { setup.tuning } else { kept.lab.tuning };
        let lab = Lab { tuning, ..kept.lab };
        (lab, asked)
    }

    /// The system's microphones and its speakers, and which of each is its default.
    fn sound_listed() -> (Listed, Listed) {
        let microphones = Listed {
            names: palaver_sound::microphones(),
            usual: palaver_sound::default_microphone(),
        };
        let speakers = Listed {
            names: palaver_sound::speakers(),
            usual: palaver_sound::default_speaker(),
        };
        (microphones, speakers)
    }

    /// Begin with the camera as the last run left it: off, or a pattern in its
    /// place, or the one that was chosen, which is opened without being waited for.
    fn begin_as_kept(&mut self, kept: &Kept) {
        if kept.camera_off {
            self.turn_camera(true);
        }
        if kept.pattern {
            self.choose_camera(String::from(words::PATTERN));
        } else if !kept.camera_off {
            self.turn_camera(false);
        }
    }

    /// What is to be kept for the next run, as things stand. A device kept before
    /// that is not there now (unplugged, say) stays kept: it is used again when it
    /// is back. What the command line said of the camera is not kept.
    fn to_keep(&self, view: &View) -> Kept {
        let absent = |kept: &Option<String>, listed: &[String]| {
            kept.clone().filter(|name| !listed.contains(name))
        };
        let devices = self.bench.devices();
        let muted = if view.stage.in_meeting() {
            view.muted
        } else {
            self.entering == Mic::Muted
        };
        let mut keep = Kept {
            name: if self.keeping.typing {
                self.keeping.kept.name.clone()
            } else {
                self.name.trim().to_owned()
            },
            microphone: devices
                .microphone
                .or_else(|| absent(&self.keeping.kept.microphone, &self.microphones.names)),
            speaker: devices
                .speaker
                .or_else(|| absent(&self.keeping.kept.speaker, &self.speakers.names)),
            muted,
            lab: self.bench.get(),
            folds: self.folds.clone(),
            ..self.keeping.kept.clone()
        };
        if self.keeping.tuned {
            keep.lab.tuning = self.keeping.kept.lab.tuning;
        }
        if self.keeping.camera {
            keep.camera = self
                .picked
                .clone()
                .or_else(|| absent(&self.keeping.kept.camera, &self.cameras));
            keep.pattern = self.patterned();
            // A camera that would not open is off, and not because it was wanted so.
            keep.camera_off = self.camera_is_off() && self.camera_trouble.is_none();
        }
        keep
    }

    /// Keep for the next run whatever has changed since it was last kept; but not
    /// while something is `held` by the pointer: a slider being dragged is kept
    /// where it is let go.
    fn remember(&mut self, view: &View, held: bool) {
        let Some(path) = &self.keeping.path else {
            return;
        };
        if held {
            return;
        }
        let keep = self.to_keep(view);
        if keep == self.keeping.kept {
            return;
        }
        if let Err(error) = keep.write(path) {
            eprintln!("{}: {error}", path.display());
        }
        // Tried once for each change, whether or not it could be written.
        self.keeping.kept = keep;
    }

    /// Whether the camera is turned off.
    #[must_use]
    pub fn camera_is_off(&self) -> bool {
        self.camera_off.load(Ordering::Relaxed)
    }

    /// Leave the meeting. The camera and the microphone are let go at once, so
    /// that the camera's light goes out, and stay so until [`Window::wake`]: what the
    /// camera is set to is not changed. The node stays a moment more by itself.
    fn leave(&mut self, context: &egui::Context, muted: bool) {
        if self.rest != Rest::Awake {
            return;
        }
        if self.details != Drawer::Shut {
            self.toggle_details(context);
        }
        self.session.order(Order::Leave);
        // Whoever leaves muted comes into the next meeting muted.
        self.entering = if muted { Mic::Muted } else { Mic::Heard };
        self.copied = None;
        self.rest = Rest::Resting;
        self.check = None;
        self.meter = 0.0;
        self.feed = None;
        self.opening = None;
        self.camera_trouble = None;
        let sent = self.sent.iter_mut().map(|sent| &mut sent.0);
        for tile in self.own.iter_mut().chain(sent) {
            tile.clear();
        }
    }

    /// Open the camera and listen to the microphone again, after a meeting was left:
    /// the camera only if it is not turned off.
    fn wake(&mut self, listen: bool) {
        if core::mem::replace(&mut self.rest, Rest::Awake) == Rest::Awake {
            return;
        }
        if self.own.is_some() && !self.camera_is_off() {
            self.turn_camera(false);
        }
        if listen {
            self.check = Some(MicCheck::start(self.bench.devices().microphone));
        }
    }

    /// The window was asked to close, or was while in a meeting. In a meeting it
    /// leaves first, and closes when that is done; asked again meanwhile, it closes.
    fn mind_closing(&mut self, context: &egui::Context, view: &View) {
        // A picture taken by itself closes the window when it has it.
        if self.shot.is_some() {
            return;
        }
        let asked = context.input(|input| input.viewport().close_requested());
        let stay = || context.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        match (view.stage, asked) {
            (Stage::Joining | Stage::In, true) => {
                stay();
                self.leave(context, view.muted);
                self.rest = Rest::Closing;
            }
            (Stage::Leaving, true) if self.rest != Rest::Closing => {
                stay();
                self.rest = Rest::Closing;
            }
            (Stage::Out, false) if self.rest == Rest::Closing => {
                context.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            _ => {}
        }
    }

    /// Turn the camera off: nothing of it is offered to the meeting, its pictures
    /// are taken down here, and the camera itself is let go, so that its light goes
    /// out. Or turn it on again, which a real camera takes a moment over.
    fn turn_camera(&mut self, off: bool) {
        self.camera_off.store(off, Ordering::Relaxed);
        self.feed = None;
        self.opening = None;
        self.camera_trouble = None;
        if off {
            for tile in self
                .own
                .iter_mut()
                .chain(self.sent.iter_mut().map(|sent| &mut sent.0))
            {
                tile.clear();
            }
            return;
        }
        let Some(slot) = self.own.as_ref().map(|own| Arc::clone(&own.slot)) else {
            return;
        };
        self.feed = match &self.source {
            Some(Source::Camera) => {
                let (bench, which) = (Arc::clone(&self.bench), self.picked.clone());
                let (feed, opening) = Feed::camera_opening(slot, bench, which);
                self.opening = Some(opening);
                Some(feed)
            }
            Some(Source::Pattern(size)) => Some(Feed::pattern(slot, *size, 0)),
            Some(Source::Coded(size, bitrate, back, coding)) => {
                let settings = Settings::new(*size, *bitrate);
                let (back, coding) = (Arc::clone(back), Arc::clone(coding));
                Some(Feed::coded(slot, back, coding, settings, 0))
            }
            None => None,
        };
    }

    /// The microphones and the speakers there are to choose among. (Set by a test,
    /// which has none.)
    pub fn set_sound_devices(&mut self, microphones: Listed, speakers: Listed) {
        (self.microphones, self.speakers) = (microphones, speakers);
    }

    /// The microphone and the speaker chosen, by name: `None` for the system's own.
    #[must_use]
    pub fn picked_devices(&self) -> Devices {
        self.bench.devices()
    }

    /// Use the microphone called `name` from now on, or the system's own: listened
    /// to at once outside a meeting, and in one the sound is started again on it.
    fn choose_microphone(&mut self, name: Option<String>, stage: Stage) {
        let mut devices = self.bench.devices();
        if devices.microphone == name {
            return;
        }
        devices.microphone.clone_from(&name);
        self.bench.set_devices(devices);
        if stage == Stage::In {
            self.session.order(Order::Devices);
        } else if self.check.is_some() {
            // The one listened to is let go before the next is opened.
            self.check = None;
            self.check = Some(MicCheck::start(name));
        }
    }

    /// Use the speaker called `name` from now on, or the system's own: in a meeting
    /// the sound is started again on it.
    fn choose_speaker(&self, name: Option<String>, stage: Stage) {
        let mut devices = self.bench.devices();
        if devices.speaker == name {
            return;
        }
        devices.speaker = name;
        self.bench.set_devices(devices);
        if stage == Stage::In {
            self.session.order(Order::Devices);
        }
    }

    /// The cameras there are to choose among. (Set by a test, which has none.)
    pub fn set_cameras(&mut self, cameras: Vec<String>) {
        self.cameras = cameras;
    }

    /// What is chosen to make this machine's pictures, by name: a camera, the
    /// moving pattern, or `None` for the system's first camera.
    #[must_use]
    pub fn picked_camera(&self) -> Option<&str> {
        if self.patterned() {
            Some(words::PATTERN)
        } else {
            self.picked.as_deref()
        }
    }

    /// Whether a moving pattern stands in for a camera.
    const fn patterned(&self) -> bool {
        matches!(self.source, Some(Source::Pattern(_) | Source::Coded(..)))
    }

    /// Use the camera called `name` from now on, or the moving pattern: started at
    /// once in place of what is in use, or when the camera is next turned on.
    fn choose_camera(&mut self, name: String) {
        if self.picked_camera() == Some(name.as_str()) {
            return;
        }
        if name == words::PATTERN {
            let Some(size) = Size::new(PATTERN.0, PATTERN.1) else {
                return;
            };
            self.source = Some(Source::Pattern(size));
            self.camera = None;
            if let Some(screen) = &self.screen {
                screen.set_size(PATTERN);
            }
        } else {
            self.picked = Some(name);
            self.source = Some(Source::Camera);
        }
        if !self.camera_is_off() {
            self.turn_camera(false);
        }
    }

    /// See whether a camera turned on again, or chosen, has opened. One that will
    /// not is off again. One whose pictures are another size has the meeting told.
    fn see_camera_open(&mut self, context: &egui::Context) {
        let Some(opening) = &self.opening else {
            return;
        };
        let found = match opening.try_recv() {
            Ok(found) => found,
            Err(TryRecvError::Empty) => {
                context.request_repaint_after(Duration::from_millis(100));
                return;
            }
            Err(TryRecvError::Disconnected) => Err(String::from("the camera did not open")),
        };
        let trouble = match found {
            Ok(opened) => {
                if let Some(screen) = &self.screen {
                    screen.set_size((opened.size.width(), opened.size.height()));
                }
                self.picked = Some(opened.name.clone());
                self.camera = Some(Ok(opened));
                // Whatever was plugged in or taken away since is seen now.
                self.cameras = palaver_camera::names().unwrap_or_default();
                None
            }
            Err(why) => Some(why),
        };
        self.opening = None;
        if trouble.is_some() {
            self.turn_camera(true);
            self.camera_trouble = trouble;
        }
    }

    /// Show what is put into `slot` as this machine's own picture.
    pub fn watch(&mut self, slot: Arc<Slot>) {
        self.own = Some(Tile::new(slot));
    }

    /// What may be changed while the program runs, as the Lab tab changes it.
    #[must_use]
    pub fn bench(&self) -> Arc<Bench> {
        Arc::clone(&self.bench)
    }

    /// Show what is put on `wall` as the pictures of the others, each while the session
    /// says there is one of them.
    pub fn watch_wall(&mut self, wall: Arc<Wall>) {
        self.wall = Some(wall);
    }

    /// Show what is put into `slot` beside it, as the picture after encoding and
    /// decoding, with what `coding` says that costs in the details.
    pub fn watch_sent(&mut self, slot: Arc<Slot>, coding: Arc<Coding>) {
        self.sent = Some((Tile::new(slot), coding));
    }

    /// A window over a session that already exists, listening to the microphone or not.
    #[must_use]
    pub fn over(session: Session, check: Option<MicCheck>, setup: Setup) -> Self {
        let kept = setup.settings.as_deref().map(Kept::read);
        let kept = kept.unwrap_or_default();
        let (lab, tuned) = Self::lab_begun(&setup, &kept);
        let folds = kept.folds.clone();
        Self {
            session,
            check,
            // The name asked for, or else the one kept from the last run.
            name: setup.name.unwrap_or_else(|| kept.name.clone()),
            // A ticket left in the file is put in the field, to join by.
            ticket: setup
                .ticket_file
                .as_ref()
                .and_then(|path| std::fs::read_to_string(path).ok())
                .map(|text| text.trim().to_owned())
                .unwrap_or_default(),
            came_back: String::new(),
            ask_outside: true,
            noise_by_ear: lab.tuning.noise.is_none(),
            meter: 0.0,
            heard: 0.0,
            held: Held::default(),
            copied: None,
            own: None,
            // Hidden until asked for; shown in a picture, which is taken to look at it.
            self_view: if setup.shot.is_some() {
                SelfView::Shown
            } else {
                SelfView::Hidden
            },
            wall: None,
            tiles: BTreeMap::new(),
            layout: setup
                .shot
                .as_ref()
                .map(|shot| shot.layout)
                .unwrap_or_default(),
            pages: Pages::default(),
            floor: Pages::default(),
            bench: Arc::new(Bench::of(lab)),
            to_a_page: None,
            feed: None,
            source: None,
            camera: None,
            camera_off: Arc::default(),
            entering: if kept.muted { Mic::Muted } else { Mic::Heard },
            keeping: Keeping {
                path: setup.settings,
                kept,
                camera: false,
                typing: false,
                tuned,
            },
            opening: None,
            camera_trouble: None,
            rest: Rest::Awake,
            cameras: Vec::new(),
            picked: None,
            microphones: Listed::default(),
            speakers: Listed::default(),
            screen: None,
            sent: None,
            // Closed until asked for; open in a picture, so that the picture shows them.
            chosen: details::Chosen::on(
                setup.shot.as_ref().map(|shot| shot.tab).unwrap_or_default(),
            ),
            folds: folds.clone(),
            folds_kept: Some(folds),
            details_spill: 0.0,
            drawn_past: Longest::default(),
            details: if setup.shot.is_some() {
                Drawer::Open
            } else {
                Drawer::Shut
            },
            shot: setup.shot,
            ticket_file: setup.ticket_file,
            go: if setup.go {
                Going::Unasked
            } else {
                Going::Asked
            },
            came: Came::Started,
            written: None,
            opened: Instant::now(),
            shot_done: Arc::new(AtomicBool::new(false)),
            shot_asked: false,
        }
    }

    /// Leave the meeting's ticket in the file, if one was named, for others to pick up.
    ///
    /// Only whoever started the meeting does: one person hands the same ticket to
    /// everyone, and all of them come in through that person. Someone who joined
    /// leaves the file as it is, or each would be let in by the one before.
    fn leave_ticket(&mut self, view: &View) {
        if self.came == Came::Joined {
            return;
        }
        let (Some(path), Some(ticket)) = (&self.ticket_file, &view.ticket) else {
            return;
        };
        if self.written.as_ref() != Some(ticket) {
            self.written = Some(ticket.clone());
            if let Err(error) = std::fs::write(path, format!("{ticket}\n")) {
                eprintln!("{path}: {error}");
            }
        }
    }

    /// Take the picture that was asked for, once the window has settled, and close.
    fn picture(&mut self, context: &egui::Context) {
        let Some(shot) = self.shot.clone() else {
            return;
        };
        if let Some(name) = shot.name.filter(|_| self.name.is_empty()) {
            self.name = name;
            self.ask_outside = false;
            // With a ticket left in the file, the picture is of that meeting.
            let ticket = Some(self.ticket.trim().to_owned()).filter(|ticket| !ticket.is_empty());
            self.start(ticket);
        }
        if self.shot_done.load(Ordering::Relaxed) {
            context.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if !self.shot_asked && self.opened.elapsed() >= SETTLE {
            self.shot_asked = true;
            let done = Arc::clone(&self.shot_done);
            context.request_screenshot(move |image| {
                let rgba: Vec<u8> = image
                    .pixels
                    .iter()
                    .flat_map(egui::Color32::to_srgba_unmultiplied)
                    .collect();
                match crate::png::encode(image.size[0], image.size[1], &rgba) {
                    Some(png) => {
                        if let Err(error) = std::fs::write(&shot.path, png) {
                            eprintln!("{}: {error}", shot.path);
                        }
                    }
                    None => eprintln!("the picture could not be made"),
                }
                done.store(true, Ordering::Relaxed);
            });
        }
    }

    /// Where the meter stands now that the level is `level`.
    fn metered(&mut self, level: u8) -> f32 {
        self.meter = words::meter_after(self.meter, level);
        self.meter
    }

    fn outside(&mut self, ui: &mut Ui, view: &View) {
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("PALAVER")
                    .size(34.0)
                    .strong()
                    .color(ember::TEXT),
            );
            // The Lab is in reach before a meeting: some of it takes hold only
            // when one is started.
            let far = egui::Layout::right_to_left(egui::Align::Center);
            ui.with_layout(far, |ui| {
                let changed = self.bench.get() != Lab::default();
                let name = RichText::new(words::lab_button(changed));
                let name = if changed {
                    name.color(ember::EMBER)
                } else {
                    name
                };
                let lab = ui.button(name).on_hover_text(words::LAB_BUTTON_SAID);
                if lab.clicked() {
                    self.chosen.tab = details::Tab::Lab;
                    self.toggle_details(ui.ctx());
                }
            });
        });
        ui.label(
            RichText::new("No servers. The people in the meeting are the network.")
                .color(ember::QUIET),
        );
        ui.add_space(18.0);

        // Side by side where there is room: what to do, and how one will be seen
        // and heard; one under the other in a narrow window.
        let down = egui::Layout::top_down(egui::Align::Min);
        if ui.available_width() >= FORM_WIDTH + CHECK_GAP + CHECK_WIDTH {
            ui.horizontal_top(|ui| {
                let form = Vec2::new(FORM_WIDTH, 0.0);
                ui.allocate_ui_with_layout(form, down, |ui| self.entering(ui, view));
                ui.add_space(CHECK_GAP);
                let check = Vec2::new(CHECK_WIDTH, 0.0);
                ui.allocate_ui_with_layout(check, down, |ui| self.checks(ui));
            });
        } else {
            self.entering(ui, view);
            ui.add_space(12.0);
            self.checks(ui);
        }
    }

    /// The start screen's camera and microphone; or, after a meeting was left, that
    /// they are off, and a button to have them again.
    fn checks(&mut self, ui: &mut Ui) {
        if self.rest == Rest::Awake {
            self.camera_check(ui);
            self.microphone_check(ui);
            return;
        }
        ui.label(
            RichText::new("CAMERA AND MICROPHONE")
                .small()
                .color(ember::DIM),
        );
        ui.label(RichText::new(words::RESTING_SAID).color(ember::QUIET));
        if ui.button(words::RESTING_BUTTON).clicked() {
            self.wake(true);
        }
    }

    /// What is shown while a meeting is being left: that nothing of this machine is
    /// sent any more, why the program is still at work, and for how long at most.
    fn leaving(&self, ui: &mut Ui, view: &View) {
        ui.add_space(8.0);
        let title = RichText::new(words::LEAVING_TITLE).size(26.0).strong();
        ui.label(title.color(ember::TEXT));
        ui.add_space(12.0);
        ui.label(RichText::new(words::LEAVING_OFF).color(ember::TEXT));
        ui.add_space(6.0);
        ui.label(RichText::new(words::LEAVING_SAID).color(ember::QUIET));
        ui.add_space(6.0);
        let left = view
            .going_by
            .map(|by| by.saturating_duration_since(Instant::now()));
        if let Some(left) = left {
            let said = words::leaving_left(left.as_secs().saturating_add(1));
            ui.label(RichText::new(said).small().color(ember::DIM));
        }
        ui.add_space(12.0);
        let now = ui
            .button(words::LEAVE_NOW)
            .on_hover_text(words::LEAVE_NOW_SAID);
        if now.clicked() {
            self.session.order(Order::Leave);
        }
    }

    /// The start screen's form: a name, and a meeting to start or to join.
    fn entering(&mut self, ui: &mut Ui, view: &View) {
        // The field is named by its label, for those who are read the screen.
        let label = ui.label(RichText::new("YOUR NAME").small().color(ember::DIM));
        let field = ui
            .add(egui::TextEdit::singleline(&mut self.name).desired_width(320.0))
            .labelled_by(label.id);
        // A name is kept once it has been typed, not at each letter of it.
        self.keeping.typing = field.has_focus();

        ui.add_space(8.0);
        ui.checkbox(
            &mut self.ask_outside,
            "Find my public address (for people outside this network; asks a public server)",
        );

        ui.add_space(8.0);
        let named = !self.name.trim().is_empty();
        let starting = view.stage == Stage::Starting;
        let start = egui::Button::new(RichText::new("Start a meeting").color(ember::GROUND))
            .fill(ember::EMBER);
        if ui.add_enabled(named && !starting, start).clicked() {
            self.start(None);
        }

        ui.add_space(8.0);
        ui.label(RichText::new("OR JOIN ONE").small().color(ember::DIM));
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.ticket)
                    .hint_text("paste a ticket: palaver:…")
                    .desired_width(320.0),
            );
            let ready = named && !starting && !self.ticket.trim().is_empty();
            if ui.add_enabled(ready, egui::Button::new("Join")).clicked() {
                let ticket = self.ticket.clone();
                self.start(Some(ticket));
            }
        });
        if !named {
            ui.label(RichText::new("A name first.").small().color(ember::DIM));
        }
        if starting {
            ui.label(RichText::new("starting…").color(ember::QUIET));
        }
        if let Some(error) = &view.error {
            ui.label(RichText::new(error).color(ember::EMBER));
        }
    }

    /// The start screen's camera: this machine's picture as the others will see it,
    /// or why there is none, and whether to come in with it and with the microphone.
    fn camera_check(&mut self, ui: &mut Ui) {
        ui.label(RichText::new("CAMERA").small().color(ember::DIM));
        let room = Vec2::new(CHECK_WIDTH, CHECK_WIDTH * 9.0 / 16.0);
        let off = self.camera_is_off();
        match &mut self.own {
            Some(own) if !off => {
                own.draw_within(ui, "Your picture", "", room);
            }
            Some(_) => {
                empty_tile(ui, room, None);
            }
            None => {}
        }
        let opened = self.camera.as_ref().map(|found| {
            found
                .as_ref()
                .map(|opened| opened.name.as_str())
                .map_err(String::as_str)
        });
        let said = words::camera_check_said(
            self.own.is_some(),
            off,
            opened,
            self.camera_trouble.as_deref(),
        );
        // What makes the pictures is said by the chooser, where there is one: the
        // line under the picture is then for what the chooser does not say.
        let plain = self.own.is_some() && !off && self.camera_trouble.is_none();
        let choosing = self.own.is_some() || !self.cameras.is_empty();
        if !plain {
            ui.label(RichText::new(said).small().color(ember::QUIET));
        } else if !choosing {
            ui.label(RichText::new(said).color(ember::QUIET));
        }
        ui.horizontal(|ui| {
            if choosing {
                let picked = self.picked_camera().map(str::to_owned);
                let chosen = details::camera_chooser(
                    ui,
                    "start-camera",
                    CHOOSER_WIDTH,
                    &self.cameras,
                    picked.as_deref(),
                );
                if let Some(name) = chosen {
                    self.choose_camera(name);
                }
            }
            if self.own.is_some() && ui.button(words::camera_button(off)).clicked() {
                self.turn_camera(!off);
            }
        });
        ui.separator();
    }

    /// The start screen's microphone: what it is, and whether it hears anything.
    fn microphone_check(&mut self, ui: &mut Ui) {
        ui.label(RichText::new("MICROPHONE").small().color(ember::DIM));
        let muted = self.entering == Mic::Muted;
        ui.horizontal(|ui| {
            if !self.microphones.names.is_empty() {
                let picked = self.bench.devices().microphone;
                let (salt, named) = ("start-microphone", &self.microphones);
                let chosen =
                    details::sound_chooser(ui, salt, CHOOSER_WIDTH, named, picked.as_deref());
                if let Some(name) = chosen {
                    self.choose_microphone(name, Stage::Out);
                }
            }
            if ui.button(if muted { "Unmute" } else { "Mute" }).clicked() {
                self.entering = if muted { Mic::Heard } else { Mic::Muted };
            }
        });
        if muted {
            let said = "You will join muted.";
            ui.label(RichText::new(said).small().color(ember::QUIET));
        }
        self.microphone_found(ui);
        self.speaker_check(ui);
    }

    /// The start screen's speaker: which it is, and a sound to try it by. Nothing
    /// is drawn where there are none to choose among.
    fn speaker_check(&self, ui: &mut Ui) {
        if self.speakers.names.is_empty() {
            return;
        }
        ui.separator();
        ui.label(RichText::new("SPEAKER").small().color(ember::DIM));
        ui.horizontal(|ui| {
            let picked = self.bench.devices().speaker;
            let (salt, named) = ("start-speaker", &self.speakers);
            let chosen = details::sound_chooser(ui, salt, CHOOSER_WIDTH, named, picked.as_deref());
            if let Some(name) = chosen {
                self.choose_speaker(name, Stage::Out);
            }
            let tried = ui
                .button(words::TRY_SPEAKER)
                .on_hover_text(words::TRY_SPEAKER_SAID);
            if tried.clicked() {
                crate::check::try_speaker(self.bench.devices().speaker);
            }
        });
    }

    /// What the microphone is, how loud it hears, and what that says of it.
    fn microphone_found(&mut self, ui: &mut Ui) {
        let (found, level, finding, noisy) =
            self.check
                .as_ref()
                .map_or((Found::Opening, 0, Finding::TooSoon, false), |check| {
                    (
                        check.found(),
                        check.loudest(),
                        check.finding(),
                        check.noisy(),
                    )
                });
        let now = Duration::from_secs_f64(ui.input(|input| input.time).max(0.0));
        let finding = self.held.show(finding, now);
        match found {
            Found::Opening => {
                ui.label(RichText::new("opening…").color(ember::QUIET));
            }
            Found::Listening(device) => {
                ui.label(RichText::new(&device).color(ember::QUIET));
                let share = self.metered(level);
                meter(ui, share, METER_WIDTH);
                let colour = match finding {
                    Finding::Good => ember::GOOD,
                    _ if words::is_trouble(finding) => ember::EMBER,
                    _ => ember::DIM,
                };
                let hint = ui.label(
                    RichText::new(words::microphone_hint(finding, words::System::HERE))
                        .small()
                        .color(colour),
                );
                // Room for two lines whatever is said, so that what is below does
                // not move as the finding changes from one short word to another.
                let two_lines = 2.0 * ui.text_style_height(&egui::TextStyle::Small);
                ui.add_space((two_lines - hint.rect.height()).max(0.0));
                settings_link(ui, finding, &device);
                if let Some(hint) = words::noisy_hint(noisy, self.noise_by_ear) {
                    ui.label(RichText::new(hint).small().color(ember::QUIET));
                }
            }
            Found::Failed(why) => {
                ui.label(RichText::new(why).color(ember::EMBER));
            }
        }
    }

    /// The ticket that goes back when nobody answers, from either end.
    fn getting_in(&mut self, ui: &mut Ui, view: &View) {
        if let Some(reply) = &view.reply {
            ui.separator();
            ui.label(RichText::new("Nobody can reach this machine yet.").color(ember::EMBER));
            ui.label(
                RichText::new(
                    "Send this ticket back to whoever invited you. When they paste it in, \
                     their machine reaches for yours.",
                )
                .small()
                .color(ember::QUIET),
            );
            if ui.button("Copy the ticket to send back").clicked() {
                ui.ctx().copy_text(reply.clone());
                self.copied = Some("The ticket to send back is on the clipboard.");
            }
        }

        ui.separator();
        ui.label(
            RichText::new("SOMEONE CANNOT GET IN? PASTE WHAT THEY SENT BACK")
                .small()
                .color(ember::DIM),
        );
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.came_back)
                    .hint_text("palaver:…")
                    .desired_width(320.0),
            );
            if ui
                .add_enabled(
                    !self.came_back.trim().is_empty(),
                    egui::Button::new("Reach"),
                )
                .clicked()
            {
                self.session
                    .order(Order::Reach(std::mem::take(&mut self.came_back)));
            }
        });
        if let Some(notice) = &view.notice {
            ui.label(RichText::new(notice).small().color(ember::QUIET));
        }
    }

    fn start(&mut self, ticket: Option<String>) {
        self.came = if ticket.is_some() {
            Came::Joined
        } else {
            Came::Started
        };
        // The meeting opens the microphone for itself.
        self.wake(false);
        self.check = None;
        self.meter = 0.0;
        self.session.order(Order::Start {
            name: self.name.trim().to_owned(),
            ticket,
            ask_outside: self.ask_outside,
            muted: self.entering == Mic::Muted,
        });
    }

    /// The meeting's buttons: this machine's own first, then the meeting's.
    fn buttons(&mut self, ui: &mut Ui, view: &View) {
        // Leave stands apart at the far end where the row has the room; in a narrow
        // window the buttons wrap, and it comes last.
        let apart = ui.available_width() >= BUTTONS_WIDTH;
        let row = |ui: &mut Ui| {
            let label = if view.muted { "Unmute" } else { "Mute" };
            if ui.button(label).clicked() {
                self.session.order(Order::Mute(!view.muted));
            }
            // What is this machine's own first, then the meeting's.
            let off = self.camera_is_off();
            if self.own.is_some() && ui.button(words::camera_button(off)).clicked() {
                self.turn_camera(!off);
            }
            let shown = self.self_view == SelfView::Shown;
            if self.own.is_some() && ui.button(words::self_view(shown)).clicked() {
                self.self_view = if shown {
                    SelfView::Hidden
                } else {
                    SelfView::Shown
                };
            }
            if let Some(ticket) = &view.ticket {
                let bring =
                    egui::Button::new(RichText::new("Bring someone in").color(ember::GROUND))
                        .fill(ember::EMBER);
                if ui.add(bring).clicked() {
                    ui.ctx().copy_text(ticket.clone());
                    self.copied = Some("The ticket is on the clipboard. Send it to them.");
                }
            }
            // Leaving ends the call at a click: it stands apart at the far end, and
            // is marked by its edge, so that it is not taken for what to do next.
            let leave = egui::Button::new(RichText::new("Leave").color(ember::EMBER))
                .stroke(Stroke::new(1.0, ember::EMBER));
            let far = egui::Layout::right_to_left(egui::Align::Center);
            let left = if apart {
                ui.with_layout(far, |ui| ui.add(leave)).inner
            } else {
                ui.add(leave)
            };
            if left.clicked() {
                self.leave(ui.ctx(), view.muted);
            }
        };
        if apart {
            ui.horizontal(row);
        } else {
            ui.horizontal_wrapped(row);
        }
    }

    fn inside(&mut self, ui: &mut Ui, view: &View) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("PALAVER").size(20.0).strong());
            let elapsed = view.since.map_or(0, |since| since.elapsed().as_secs());
            // Until someone answers there is no meeting to count the people of.
            let header = if view.stage == Stage::Joining {
                String::from(words::JOINING)
            } else {
                words::header(view.people.len(), elapsed)
            };
            ui.label(RichText::new(header).monospace().color(ember::QUIET));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Details").clicked() {
                    self.toggle_details(ui.ctx());
                }
                for (layout, name) in [
                    (Layout::Map, "Map"),
                    (Layout::Grid, "Grid"),
                    (Layout::Circle, "Circle"),
                ] {
                    if ui.selectable_label(self.layout == layout, name).clicked() {
                        self.layout = layout;
                    }
                }
            });
        });
        ui.separator();

        // Either takes what the window has, less what stands under it: more where
        // the buttons do not fit in one row, or the last of them would be cut off.
        let room = ui.available_height() - 200.0 - buttons_wrap_room(ui.available_width());
        match self.layout {
            Layout::Circle => self.round_the_fire(ui, view, room.max(260.0)),
            Layout::Grid => self.grid(ui, view, room.max(160.0)),
            Layout::Map => self.map(ui, view, room.max(260.0)),
        }
        if self.self_view == SelfView::Shown && self.camera_is_off() {
            ui.label(
                RichText::new("Your camera is off.")
                    .small()
                    .color(ember::DIM),
            );
        } else if self.self_view == SelfView::Shown {
            ui.horizontal(|ui| {
                if let Some(own) = &mut self.own {
                    own.draw(ui, "Your picture", OWN_TALL);
                }
                if let Some((sent, _)) = &mut self.sent {
                    sent.draw(ui, "Your picture, as sent", OWN_TALL);
                }
            });
        }

        if let Some((said, at)) = &view.took_over
            && at.elapsed() < TOOK_OVER_SHOWN
        {
            ui.label(RichText::new(said).small().color(ember::EMBER));
        }
        let line = words::links_line(view.links, view.network);
        ui.label(RichText::new(line).small().monospace().color(ember::DIM));

        let share = self.metered(if view.muted { 0 } else { view.sound.loudest });
        meter(ui, share, METER_WIDTH);
        if let Some(warning) = words::microphone_warning(view.sound.microphone, words::System::HERE)
        {
            ui.label(RichText::new(warning).small().color(ember::EMBER));
            settings_link(ui, view.sound.microphone, &view.microphone);
        }

        self.buttons(ui, view);
        if let Some(copied) = self.copied {
            ui.label(RichText::new(copied).small().color(ember::GOOD));
        }

        self.getting_in(ui, view);
    }

    /// Open the details beside the meeting, or close them. Where there is room on the
    /// screen the window grows by their width, so that the meeting keeps its own, and
    /// shrinks again; where there is not, they take their width from the meeting.
    fn toggle_details(&mut self, context: &egui::Context) {
        let opening = self.details == Drawer::Shut;
        let grew = std::mem::replace(
            &mut self.details,
            if opening { Drawer::Open } else { Drawer::Shut },
        ) == Drawer::OpenWider;
        let (inner, screen, fills) = context.input(|input| {
            let viewport = input.viewport();
            (
                viewport.inner_rect,
                viewport.monitor_size.map(|size| size.x),
                viewport.maximized.unwrap_or(false) || viewport.fullscreen.unwrap_or(false),
            )
        });
        let Some(inner) = inner else {
            return;
        };
        let width = if opening {
            let grown = words::grown_width(inner.width(), DETAILS_WIDTH, screen, fills);
            if grown.is_some() {
                self.details = Drawer::OpenWider;
            }
            grown
        } else {
            grew.then(|| (inner.width() - DETAILS_WIDTH).max(MIN_WIDTH))
        };
        if let Some(width) = width {
            context.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(
                width,
                inner.height(),
            )));
        }
    }

    /// Everyone round a ring, this machine's own at the bottom, and in the middle the
    /// floor: the pictures of up to three who have spoken lately. With nobody on the
    /// floor, the fire burns there.
    fn round_the_fire(&mut self, ui: &mut Ui, view: &View, tall: f32) {
        let (area, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), tall), Sense::hover());
        let at = self.opened.elapsed();
        let others: Vec<(ParticipantId, bool)> = view
            .people
            .iter()
            .filter(|person| !person.me)
            .map(|person| (person.id.clone(), person.speaking))
            .collect();
        let lab = self.bench.get();
        self.floor.set_speaks_for(lab.speaks_for);
        self.floor.note(at, &others, FLOOR);
        let on_floor: Vec<ParticipantId> = self
            .floor
            .shown(FLOOR)
            .iter()
            .filter(|who| self.floor.heard_within(who, at, lab.floor_for))
            .cloned()
            .collect();
        // Each place on the floor: a third of half the room, in the shape of a screen.
        let wide = ((area.width() * 0.5 - 2.0 * words::GRID_GAP) / 3.0).clamp(80.0, 320.0);
        let room = Vec2::new(wide, (wide * 9.0 / 16.0).min(area.height() * 0.3));
        let wall = self.wall.clone();
        let disc = (area.height() * 0.07).clamp(20.0, 44.0);
        let everyone: Vec<ParticipantId> = others.iter().map(|(id, _)| id.clone()).collect();
        if let Some(wall) = &wall {
            // Everyone is watched: small, for their disc on the ring, and those on
            // the floor at the size of their place there.
            let scale = ui.ctx().pixels_per_point();
            wall.set_tall(words::pixels(disc * 2.0, scale));
            wall.set_taller(&on_floor, words::pixels(room.y, scale));
            wall.set_visible(Some(everyone.clone()));
        }
        self.tiles.retain(|id, _| everyone.contains(id));
        if on_floor.is_empty() {
            fire(ui, area.center(), view.sound.voices, view.people.len());
        }
        // Those on the floor stand together in the middle.
        let mut left = area.center().x + words::GRID_GAP / 2.0;
        let step = room.x + words::GRID_GAP;
        for _ in &on_floor {
            left -= step * 0.5;
        }
        let top = area.center().y - room.y / 2.0 - 8.0;
        for who in &on_floor {
            let corner = Pos2::new(left, top);
            left += step;
            let Some(person) = view.people.iter().find(|person| person.id == *who) else {
                continue;
            };
            let within = Rect::from_min_size(corner, room + Vec2::new(0.0, words::GRID_NAME));
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(within));
            let pictured = view.pictures.iter().any(|pictured| pictured.id == *who);
            self.person_tile(
                &mut child,
                person,
                wall.as_deref().filter(|_| pictured),
                room,
            );
        }
        // Everyone on a ring that fills the room, this machine's own at the bottom.
        let reach = Vec2::new(
            area.width() / 2.0 - disc - 30.0,
            area.height() / 2.0 - disc - 22.0,
        );
        let me = view.people.iter().position(|person| person.me).unwrap_or(0);
        // Placed where each belongs, in a room of their own: what stands under the
        // ring stays where it is.
        let mut placed = ui.new_child(egui::UiBuilder::new().max_rect(area));
        for (place, person) in view.people.iter().enumerate() {
            let (across, down) = words::ring(place, view.people.len(), me);
            let at = area.center() + Vec2::new(reach.x * across, reach.y * down - 8.0);
            let pictured = view
                .pictures
                .iter()
                .any(|pictured| pictured.id == person.id);
            // Whoever has the floor keeps their place on the ring, without their
            // picture: it is in the middle, and one of anyone is enough.
            let here = pictured && !on_floor.contains(&person.id);
            let wall = wall.as_deref().filter(|_| here);
            self.person_disc(&mut placed, person, wall, at, disc);
        }
    }

    /// One person as a disc of `radius` about `centre`, over their name: the middle of
    /// their picture from `wall`, or their initials if there is none to show; with an
    /// edge that says whether they are speaking. This machine's own is "You".
    fn person_disc(
        &mut self,
        ui: &mut Ui,
        person: &Person,
        wall: Option<&Wall>,
        centre: Pos2,
        radius: f32,
    ) {
        let pictured = wall.filter(|_| !person.me).is_some_and(|wall| {
            let name = words::far_name(&person.name);
            self.tile_of(wall, &person.id)
                .draw_round(ui, &name, centre, radius)
        });
        let painter = ui.painter();
        if !pictured {
            painter.circle_filled(centre, radius, ember::PANEL);
            let initials = if person.me {
                String::from("You")
            } else {
                words::initials(&person.name)
            };
            let size = if person.me { 13.0 } else { radius * 0.7 };
            painter.text(
                centre,
                Align2::CENTER_CENTER,
                initials,
                FontId::proportional(size),
                ember::TEXT,
            );
        }
        let edge = if person.speaking {
            Stroke::new(3.0, ember::EMBER)
        } else if person.me {
            Stroke::new(2.0, ember::TEXT)
        } else if person.linked {
            Stroke::new(1.5, ember::QUIET)
        } else {
            Stroke::new(1.0, ember::LINE)
        };
        painter.circle_stroke(centre, radius, edge);
        if !person.me {
            let mut name = RichText::new(&person.name).small();
            name = if person.speaking {
                name.strong().color(ember::TEXT)
            } else {
                name.color(ember::QUIET)
            };
            let under = Rect::from_center_size(
                centre + Vec2::new(0.0, radius + 12.0),
                Vec2::new(radius * 2.0 + 60.0, 16.0),
            );
            ui.put(under, egui::Label::new(name));
        }
    }

    /// Everyone where they sit in the network: this machine at the bottom, each of the
    /// others a row higher for every link sound takes to reach them, with the links
    /// drawn between. Pointing at someone shows the way their picture comes.
    fn map(&mut self, ui: &mut Ui, view: &View, tall: f32) {
        let (area, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), tall), Sense::hover());
        let map = &view.details.map;
        let Some(me) = map.places.iter().position(|place| place.me) else {
            fire(ui, area.center(), view.sound.voices, view.people.len());
            return;
        };
        let places = words::map_places(map.places.len(), &map.links, me);
        let across = words::map_disc(&places, area.width(), area.height());
        let radius = across / 2.0;
        // Clear of the edges, and of the line over the room; names go under the discs.
        let inner = Rect::from_min_max(
            area.min + Vec2::new(radius + 30.0, radius + 8.0),
            area.max - Vec2::new(radius + 30.0, radius + words::GRID_NAME),
        );
        let centre = |place: usize| {
            let (x, y) = places.get(place).copied().unwrap_or((0.5, 0.5));
            Pos2::new(
                inner.left() + x * inner.width(),
                inner.top() + y * inner.height(),
            )
        };
        // Whoever is pointed at: the way sound, and so their picture, takes from them,
        // drawn on the map and said in words under it.
        let mut route: Vec<(usize, usize)> = Vec::new();
        let mut said = String::from(words::ROUTE_HINT);
        // Or whoever is pointed at in the Video tab's table of ways.
        let pointed = self.chosen.pointed.take();
        for (place, spot) in map.places.iter().enumerate() {
            let within = Rect::from_center_size(centre(place), Vec2::splat(across));
            let whose = view.people.get(place).map(|person| &person.id);
            let asked = pointed.is_some() && whose == pointed.as_ref();
            if place == me || !(asked || ui.rect_contains_pointer(within)) {
                continue;
            }
            route = picture_route(view, me, place);
            // Whoever it passes through: every stop but this machine.
            let by: Vec<&str> = route
                .iter()
                .filter(|(_, nearer)| *nearer != me)
                .filter_map(|(_, nearer)| map.places.get(*nearer))
                .map(|spot| spot.name.as_str())
                .collect();
            said = words::route_said(&spot.name, &by);
        }
        for (one, other, sound) in &map.links {
            let on_route = route.contains(&(*one, *other)) || route.contains(&(*other, *one));
            let stroke = if on_route {
                Stroke::new(4.0, ember::EMBER)
            } else if map.is_retiring(*one, *other) {
                // Sound still crosses it, beside its tree, until what replaces it does.
                Stroke::new(1.5, ember::EMBER)
            } else if map.is_fresh(*one, *other) {
                Stroke::new(3.0, ember::FRESH)
            } else if *sound {
                Stroke::new(1.5, ember::QUIET)
            } else {
                Stroke::new(1.0, ember::LINE)
            };
            ui.painter()
                .line_segment([centre(*one), centre(*other)], stroke);
        }
        let wall = self.wall.clone();
        let everyone: Vec<ParticipantId> = view
            .people
            .iter()
            .filter(|person| !person.me)
            .map(|person| person.id.clone())
            .collect();
        if let Some(wall) = &wall {
            // Everyone is on the screen, each at the size of a disc.
            wall.set_tall(words::pixels(across, ui.ctx().pixels_per_point()));
            wall.set_taller(&[], 0);
            wall.set_visible(Some(everyone.clone()));
        }
        self.tiles.retain(|id, _| everyone.contains(id));
        // The plan's roster and the people listed are the same, in the same order.
        let mut board = ui.new_child(egui::UiBuilder::new().max_rect(area));
        let foot = Rect::from_min_max(
            Pos2::new(area.left(), area.bottom() - 16.0),
            area.right_bottom(),
        );
        let said = RichText::new(said).small().color(ember::QUIET);
        board.put(foot, egui::Label::new(said).halign(egui::Align::LEFT));
        for (place, person) in view.people.iter().enumerate().take(map.places.len()) {
            let pictured = view
                .pictures
                .iter()
                .any(|pictured| pictured.id == person.id);
            let wall = wall.as_deref().filter(|_| pictured);
            self.person_disc(&mut board, person, wall, centre(place), radius);
            if map.places.get(place).is_some_and(|spot| spot.conducts) {
                ui.painter().text(
                    centre(place) - Vec2::new(0.0, radius + 2.0),
                    Align2::CENTER_BOTTOM,
                    "Conductor",
                    FontId::proportional(10.0),
                    ember::EMBER,
                );
            }
        }
    }

    /// One person's tile, `room` large, over their name: their picture from `wall`, or
    /// their initials if there is none to show; with an edge if they are speaking.
    fn person_tile(&mut self, ui: &mut Ui, person: &Person, wall: Option<&Wall>, room: Vec2) {
        ui.vertical(|ui| {
            let drawn = match wall {
                Some(wall) => {
                    let name = words::far_name(&person.name);
                    let initials = words::initials(&person.name);
                    self.tile_of(wall, &person.id)
                        .draw_within(ui, &name, &initials, room)
                }
                None => empty_tile(ui, room, Some(&words::initials(&person.name))),
            };
            let mut name = RichText::new(&person.name).small();
            if person.speaking {
                let edge = Stroke::new(3.0, ember::EMBER);
                ui.painter()
                    .rect_stroke(drawn, 4.0, edge, egui::StrokeKind::Inside);
                name = name.strong().color(ember::TEXT);
            } else {
                name = name.color(ember::QUIET);
            }
            ui.label(name);
        });
    }

    /// The tile of `who`'s picture, as `wall` holds it now.
    fn tile_of(&mut self, wall: &Wall, who: &ParticipantId) -> &mut Tile {
        let slot = Arc::clone(&wall.of(who).slot);
        let tile = self
            .tiles
            .entry(who.clone())
            .or_insert_with(|| Tile::new(Arc::clone(&slot)));
        // A seat made again is another slot: the old one gets nothing more.
        if !Arc::ptr_eq(&tile.slot, &slot) {
            *tile = Tile::new(slot);
        }
        tile
    }

    /// How many tiles the grid has to a page, for `others` people: what was asked for,
    /// or everyone, and never more than a page may have.
    fn tiles_to_a_page(&self, others: usize) -> usize {
        let most = others.clamp(1, pages::MOST);
        self.to_a_page.map_or(most, |asked| asked.clamp(1, most))
    }

    /// What stands over the grid: how many tiles to a page, and which page.
    fn grid_bar(&mut self, ui: &mut Ui, others: usize) {
        let to_a_page = self.tiles_to_a_page(others);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Tiles to a page").small().color(ember::DIM));
            if ui
                .selectable_label(self.to_a_page.is_none(), "Auto")
                .clicked()
            {
                self.to_a_page = None;
            }
            if ui
                .add_enabled(to_a_page > 1, egui::Button::new("Fewer"))
                .clicked()
            {
                self.to_a_page = Some(to_a_page - 1);
            }
            ui.label(RichText::new(to_a_page.to_string()).monospace());
            let most = others.clamp(1, pages::MOST);
            if ui
                .add_enabled(to_a_page < most, egui::Button::new("More"))
                .clicked()
            {
                self.to_a_page = Some(to_a_page + 1);
            }
            let (page, count) = (self.pages.page(), self.pages.count(to_a_page));
            if count > 1 {
                ui.separator();
                if ui
                    .add_enabled(page > 0, egui::Button::new("Previous"))
                    .clicked()
                {
                    self.pages.turn(false, to_a_page);
                }
                ui.label(RichText::new(words::page_line(page, count)).monospace());
                if ui
                    .add_enabled(page + 1 < count, egui::Button::new("Next"))
                    .clicked()
                {
                    self.pages.turn(true, to_a_page);
                }
            }
        });
    }

    /// A tile for everyone else on the page being looked at, as large as `tall` and the
    /// window's width allow.
    fn grid(&mut self, ui: &mut Ui, view: &View, tall: f32) {
        let others: Vec<&Person> = view.people.iter().filter(|person| !person.me).collect();
        if others.is_empty() {
            let (area, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), tall), Sense::hover());
            ui.painter().text(
                area.center(),
                Align2::CENTER_CENTER,
                "nobody else is here yet",
                FontId::proportional(14.0),
                ember::QUIET,
            );
            return;
        }
        let speaking: Vec<(ParticipantId, bool)> = others
            .iter()
            .map(|person| (person.id.clone(), person.speaking))
            .collect();
        let to_a_page = self.tiles_to_a_page(others.len());
        self.pages.set_speaks_for(self.bench.get().speaks_for);
        self.pages.note(self.opened.elapsed(), &speaking, to_a_page);
        self.grid_bar(ui, others.len());
        // The bar may have turned the page or changed how many are on it.
        let to_a_page = self.tiles_to_a_page(others.len());
        let shown: Vec<ParticipantId> = self.pages.shown(to_a_page).to_vec();
        let room = (tall - 34.0).max(60.0);
        let (across, wide, high) = words::grid(shown.len(), ui.available_width(), room);
        let room = Vec2::new(wide, high);
        let wall = self.wall.clone();
        if let Some(wall) = &wall {
            // Only who is on this page is watched, each at the size of a tile.
            wall.set_tall(words::pixels(high, ui.ctx().pixels_per_point()));
            wall.set_taller(&[], 0);
            wall.set_visible(Some(shown.clone()));
        }
        self.tiles.retain(|id, _| shown.contains(id));
        let (area, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), tall - 34.0), Sense::hover());
        let mut tiles = ui.new_child(egui::UiBuilder::new().max_rect(area));
        for row in shown.chunks(across) {
            tiles.horizontal(|ui| {
                for id in row {
                    let Some(person) = others.iter().find(|person| person.id == *id) else {
                        continue;
                    };
                    let pictured = view.pictures.iter().any(|pictured| pictured.id == *id);
                    self.person_tile(ui, person, wall.as_deref().filter(|_| pictured), room);
                }
            });
        }
    }
}

/// How wide the window is to begin with: room for a few pictures side by side.
const WIDTH: f32 = 900.0;
/// How long it is said in the meeting that the conductor was lost and who took over.
const TOOK_OVER_SHOWN: Duration = Duration::from_secs(20);
/// How wide the details are, beside the meeting.
const DETAILS_WIDTH: f32 = 480.0;
/// How wide the start screen's form is, the check of camera and microphone beside
/// it, and the room between them.
const FORM_WIDTH: f32 = 440.0;
const CHECK_WIDTH: f32 = 340.0;
const CHECK_GAP: f32 = 32.0;
/// How wide the start screen's chooser of cameras is: the camera's button fits beside it.
const CHOOSER_WIDTH: f32 = 190.0;
/// The least width in which the meeting's buttons stand in one row.
const BUTTONS_WIDTH: f32 = 620.0;
/// How much higher the meeting's buttons stand than one row of them, in a window
/// `width` wide: they wrap to two rows under [`BUTTONS_WIDTH`], and to three where
/// there is hardly room for two of them side by side.
fn buttons_wrap_room(width: f32) -> f32 {
    const ROW: f32 = 34.0;
    if width >= BUTTONS_WIDTH {
        0.0
    } else if width >= BUTTONS_WIDTH / 2.0 {
        ROW
    } else {
        ROW * 2.0
    }
}

/// How long the level meter is, on the start screen and under a meeting.
const METER_WIDTH: f32 = 320.0;

/// The least width the window is given.
const MIN_WIDTH: f32 = 420.0;

/// Open the system's settings at one of the addresses the words give.
fn open_settings(link: words::SettingsLink) {
    let opener = match words::System::HERE {
        words::System::Windows => "explorer.exe",
        words::System::Mac => "open",
        words::System::Other => return,
    };
    if let Err(error) = std::process::Command::new(opener).arg(link.address).spawn() {
        eprintln!("{opener}: {error}");
    }
}

/// How to put right a microphone found wanting: the steps, with the link into the
/// system's settings among their words; or where there are no steps to give, the link
/// alone, where the system has an address for its settings.
pub(crate) fn settings_link(ui: &mut Ui, finding: Finding, device: &str) {
    let here = words::System::HERE;
    if let Some(steps) = words::microphone_steps(finding, here, device) {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.label(RichText::new(steps.before).small().color(ember::QUIET));
            if ui.link(RichText::new(steps.link.label).small()).clicked() {
                open_settings(steps.link);
            }
            ui.label(RichText::new(steps.after).small().color(ember::QUIET));
        });
    } else if let Some(link) = words::settings_for(finding, here)
        && ui.link(RichText::new(link.label).small()).clicked()
    {
        open_settings(link);
    }
}

/// A level meter: a dark bar with an ember fill.
pub(crate) fn meter(ui: &mut Ui, share: f32, width: f32) {
    let (bar, _) = ui.allocate_exact_size(Vec2::new(width, 8.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(bar, CornerRadius::same(2), ember::PANEL);
    let lit = Rect::from_min_size(bar.min, Vec2::new(bar.width() * share, bar.height()));
    painter.rect_filled(lit, CornerRadius::same(2), ember::EMBER);
}

/// The fire: it burns higher the more voices are heard, and says so when nobody else
/// is here to be heard.
#[expect(
    clippy::cast_precision_loss,
    reason = "a count of voices, at most four, as a size on the screen"
)]
fn fire(ui: &Ui, centre: Pos2, voices: usize, people: usize) {
    let painter = ui.painter();
    let size = 6.0 + 5.0 * voices.min(4) as f32;
    painter.circle_filled(centre, size + 6.0, ember::EMBER_LOW);
    painter.circle_filled(centre, size, ember::EMBER);
    let said = match people {
        0 => "getting in…",
        1 => "nobody else is here yet",
        _ => return,
    };
    painter.text(
        centre + Vec2::new(0.0, size + 26.0),
        Align2::CENTER_CENTER,
        said,
        FontId::proportional(14.0),
        ember::QUIET,
    );
}

/// The links the picture of whoever is at `place` takes to this machine, at `me`:
/// by the way it is known to take, where it is watched; or else by the neighbour it
/// is taken from and the shortest way to that; or the shortest way all along.
fn picture_route(view: &View, me: usize, place: usize) -> Vec<(usize, usize)> {
    let map = &view.details.map;
    let whose = view.people.get(place).map(|person| &person.id);
    let place_of = |id: &ParticipantId| view.people.iter().position(|p| p.id == *id);
    let watched = |way: &&WayLine| way.watched && Some(&way.id) == whose;
    let ways = view.details.ways.iter().filter(watched);
    let known = ways.clone().find_map(|way| {
        let places: Vec<Option<usize>> = way.through.iter().map(place_of).collect();
        words::map_route_through(&places)
    });
    let by = ways.clone().find_map(|way| way.via.as_ref());
    let by = by.and_then(place_of);
    known.unwrap_or_else(|| words::map_route_by(map.places.len(), &map.links, me, place, by))
}

impl Window {
    /// Draw the window as things stand, and act on what was clicked.
    /// How much wider what the details last drew was than the room they have: nothing,
    /// unless they have to be scrolled sideways to be seen whole.
    #[must_use]
    pub const fn details_spill(&self) -> f32 {
        self.details_spill
    }

    pub fn draw(&mut self, ui: &mut Ui) {
        let view = self.session.view();
        self.leave_ticket(&view);
        let held = ui.input(|input| input.pointer.any_down());
        if let Some(kept) = self.folds_kept.take() {
            crate::folds::seed(ui.ctx(), kept);
        }
        self.folds = crate::folds::now(ui.ctx());
        self.remember(&view, held);
        // Until the field says otherwise, where it is drawn at all.
        self.keeping.typing = false;
        let frame = egui::Frame::new()
            .fill(ember::GROUND)
            .inner_margin(egui::Margin::symmetric(28, 20));
        self.see_camera_open(ui.ctx());
        let stopped = self.feed.as_ref().and_then(Feed::trouble);
        let stopped = stopped.or_else(|| self.camera_trouble.clone());
        let off = self.camera_is_off();
        self.heard = words::meter_after(self.heard, view.sound.loudest);
        let now = Duration::from_secs_f64(ui.input(|input| input.time).max(0.0));
        let drawn = self.own.as_ref().and_then(|tile| tile.shown);
        if let Some((_, _, cost)) = drawn {
            self.drawn_past.note(Instant::now(), cost);
        }
        let own = Own {
            heard: self.heard,
            // Held as on the start screen, which a meeting does not share with it.
            finding: if view.stage.in_meeting() {
                self.held.show(view.sound.microphone, now)
            } else {
                Finding::default()
            },
            camera: self.camera.as_ref().map(|found| {
                let opened = found
                    .as_ref()
                    .map(|opened| (opened.name.as_str(), opened.mode.as_str()))
                    .map_err(String::as_str);
                match (opened, &stopped) {
                    (Ok((name, _)), None) if off => words::camera_off_said(name),
                    _ => words::camera_said(opened, stopped.as_deref()),
                }
            }),
            size: self
                .camera
                .as_ref()
                .and_then(|found| found.as_ref().ok())
                .map(|opened| (opened.size.width(), opened.size.height())),
            bench: Some(Arc::clone(&self.bench)),
            cameras: self.cameras.clone(),
            picked: self.picked_camera().map(str::to_owned),
            microphones: self.microphones.clone(),
            speakers: self.speakers.clone(),
            devices: self.bench.devices(),
            drawn,
            drawn_past: self.drawn_past.shown(),
            looped: self.sent.as_ref().map(|(_, coding)| {
                let cost = coding.cost();
                cost.failed.map_or_else(
                    || words::coding_line(cost.bitrate, cost.encode, cost.decode, cost.let_go),
                    |why| format!("as sent: {why}"),
                )
            }),
        };
        // Beside a meeting, all of them; before one, the Lab alone. (Not in a picture
        // of the start screen, which is of the start screen.)
        let inside = view.stage.in_meeting();
        if self.details != Drawer::Shut && (inside || self.shot.is_none()) {
            self.drawer(ui, &view, &own, inside);
            self.do_what_was_chosen();
        }
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| match view.stage {
                Stage::Out | Stage::Starting => self.outside(ui, &view),
                Stage::Joining | Stage::In => self.inside(ui, &view),
                Stage::Leaving => self.leaving(ui, &view),
            });
        });
        self.mind_closing(ui.ctx(), &view);
        self.picture(ui.ctx());
        self.go_in(view.stage);
    }

    /// The details, beside the meeting (`inside`) or before one: the names of their
    /// pages, which stay put, over the page chosen, which scrolls.
    fn drawer(&mut self, ui: &mut Ui, view: &View, own: &details::Own, inside: bool) {
        let beside = egui::Frame::new()
            .fill(ember::PANEL)
            .inner_margin(egui::Margin::symmetric(16, 20));
        // In a window that could not grow for them, they leave the meeting some room.
        // Its edge can be dragged, to give a wide table the room it wants.
        let most = (ui.available_width() - 240.0).max(200.0);
        egui::Panel::right("details")
            .default_size(DETAILS_WIDTH.min(most))
            .size_range(200.0..=most)
            .resizable(true)
            .frame(beside)
            .show(ui, |ui| {
                // Whatever is wider than the room there is can be scrolled to: no
                // page of them is ever cut off, however narrow the window.
                if inside {
                    details::tabs(ui, &mut self.chosen, own);
                }
                let room = ui.available_width();
                let drawn = egui::ScrollArea::both()
                    .id_salt("details")
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        // What wraps, wraps at the room there is, not at no end.
                        ui.set_max_width(room);
                        if inside {
                            details::draw(ui, view, &mut self.chosen, own);
                        } else {
                            details::lab_alone(ui, own);
                        }
                    });
                self.details_spill = (drawn.content_size.x - drawn.inner_rect.width()).max(0.0);
            });
    }

    /// Do what was chosen or asked for in the details as they were last drawn.
    fn do_what_was_chosen(&mut self) {
        if let Some(name) = self.chosen.camera.take() {
            self.choose_camera(name);
            // What was chosen is looked at: one's own picture, beside the meeting.
            self.self_view = SelfView::Shown;
        }
        if let Some(name) = self.chosen.microphone.take() {
            self.choose_microphone(name, Stage::In);
        }
        if let Some(name) = self.chosen.speaker.take() {
            self.choose_speaker(name, Stage::In);
        }
        match self.chosen.asked.take() {
            Some(details::Ask::TrySpeaker) => {
                crate::check::try_speaker(self.bench.devices().speaker);
            }
            Some(details::Ask::Rewire) => self.session.order(Order::Rewire),
            Some(details::Ask::WireAfresh) => self.session.order(Order::WireAfresh),
            Some(details::Ask::HandOver) => self.session.order(Order::HandOver),
            Some(details::Ask::AnotherWay(whose)) => {
                self.session.order(Order::AnotherWay(whose));
            }
            Some(details::Ask::Refuse(refusing)) => {
                self.session.order(Order::Refuse(refusing));
            }
            Some(details::Ask::Upload(kilobits)) => {
                self.session.order(Order::Upload(kilobits));
            }
            Some(details::Ask::LinkCeiling(links)) => {
                self.session.order(Order::LinkCeiling(links));
            }
            None => {}
        }
    }

    /// Go in without a click, once, if that was asked and there is a name to go in
    /// under: by the ticket in the field, or to a meeting of one's own.
    fn go_in(&mut self, stage: Stage) {
        if self.go == Going::Asked || stage != Stage::Out {
            return;
        }
        self.go = Going::Asked;
        if self.name.trim().is_empty() {
            return;
        }
        let ticket = Some(self.ticket.trim().to_owned()).filter(|ticket| !ticket.is_empty());
        self.start(ticket);
    }
}

impl eframe::App for Window {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
        // The meters move whether or not anything is touched.
        ui.ctx().request_repaint_after(REDRAW);
    }

    /// A picture taken by itself may have the pointer put somewhere first, so that what
    /// shows under a pointer can be looked at with nobody to hold one.
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        let point = self.shot.as_ref().and_then(|shot| shot.point);
        if let Some((across, down)) = point
            && self.opened.elapsed() >= SETTLE / 2
        {
            // Said again at every draw, as some systems say where a pointer is
            // whenever what is under it is drawn again, though it has not moved.
            let at = Pos2::new(across, down);
            raw_input.events.push(egui::Event::PointerMoved(at));
        }
    }
}

/// Open the window and run until it is closed.
///
/// # Errors
///
/// When the system gives no window: no display, or no way to draw on it.
///
/// With a shot in `setup`, the window takes a picture of itself after a few seconds and
/// closes.
pub fn run(setup: Setup) -> Result<(), String> {
    // A picture shows the details open, and is wider to hold them.
    let width = if setup.shot.is_some() {
        WIDTH + DETAILS_WIDTH
    } else {
        WIDTH
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Palaver")
            .with_inner_size([width, 720.0])
            .with_min_inner_size([MIN_WIDTH, 560.0]),
        ..eframe::NativeOptions::default()
    };
    eframe::run_native(
        "Palaver",
        options,
        Box::new(move |creation| Ok(Box::new(Window::new(&creation.egui_ctx, setup)))),
    )
    .map_err(|error| error.to_string())
}
