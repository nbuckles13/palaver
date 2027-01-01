//! The details beside the meeting: how the sound, the pictures, the network and this
//! machine are faring, a tab for each.
//!
//! Each tab is a table of the numbers as they stand, with a total where one means
//! something, and under it the lines of whichever row is chosen, over the last two
//! minutes. Nothing here measures anything: it draws what the session keeps.

use crate::check::Finding;
use crate::folds::{self, Part};
use crate::history::{KEPT, LinkLine, Past, PictureLine, SentLine, VoiceLine, rebuilt};
use crate::lab::{Bench, Lab};
use crate::live::{Devices, Listed};
use crate::session::{Map, Place, View, WayLine};
use crate::ui::ember;
use crate::words;
use crate::words::lab_hint as hint;
use eframe::egui::{
    self, Align2, CornerRadius, FontId, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2,
};
use palaver_media::process::NoiseStrength;
use palaver_media::video::Prefer;
use palaver_proto::ParticipantId;
use palaver_sdk::Passing;
use std::sync::Arc;
use std::time::Duration;

/// The parts the details are in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Audio,
    Video,
    Network,
    System,
    /// The numbers that may be changed.
    Lab,
}

impl Tab {
    const ALL: [Self; 5] = [
        Self::Audio,
        Self::Video,
        Self::Network,
        Self::System,
        Self::Lab,
    ];

    /// The tab called `name`, whatever its letters' case.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|tab| tab.name().eq_ignore_ascii_case(name))
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Audio => "Audio",
            Self::Video => "Video",
            Self::Network => "Network",
            Self::System => "System",
            Self::Lab => "Lab",
        }
    }
}

/// Which tab is open, and which row of each is chosen to draw the lines of.
#[derive(Debug, Clone, Default)]
pub struct Chosen {
    pub tab: Tab,
    voice: Option<String>,
    picture: Option<ParticipantId>,
    link: Option<String>,
    /// Whether all the pictures together are chosen, all the links, and all the
    /// voices, in place of one row of each.
    all_pictures: bool,
    all_links: bool,
    all_voices: bool,
    /// The camera just chosen in the System tab, for the window to take and open.
    pub camera: Option<String>,
    /// The microphone or the speaker just chosen there (`Some(None)` is the system's
    /// own), and whether the speaker was just asked to be tried.
    pub microphone: Option<Option<String>>,
    pub speaker: Option<Option<String>>,
    pub asked: Option<Ask>,
    /// Which of the things this machine has to keep up with is shown over time.
    load: Load,
    /// Whoever's row in the Video tab is pointed at: the map draws the way their
    /// picture comes, as it does for whoever is pointed at on the map itself.
    pub pointed: Option<ParticipantId>,
    /// The column the table of every link is sorted by, and whether from the most.
    meeting_sort: Option<(usize, bool)>,
    /// What the Lab has this machine do with new requests for pictures.
    asked_for: AskedFor,
}

/// What a machine does when asked for pictures it does not send already.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum AskedFor {
    /// As the room it has allows.
    #[default]
    AsUsual,
    /// No, whatever room it has: the Lab's doing.
    Refused,
}

/// Something this machine has to do in time, whose past the System tab can show.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Load {
    #[default]
    Sound,
    Network,
    Encode,
    Decode,
    Draw,
    Stalls,
}

impl Load {
    const fn name(self) -> &'static str {
        match self {
            Self::Sound => "Sound thread waits",
            Self::Network => "Network timers late",
            Self::Encode => "Encoding a picture",
            Self::Decode => "Decoding the pictures",
            Self::Draw => "Drawing your picture",
            Self::Stalls => "Microphone stalls",
        }
    }
}

/// Something just asked for in the details, for the window to see to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// To play the sound the speaker is tried by.
    TrySpeaker,
    /// Of whoever conducts, in the Lab: to put another link in the place of one.
    Rewire,
    /// And to wire the meeting afresh, as it would from nothing.
    WireAfresh,
    /// And to have whoever is next conduct in its place.
    HandOver,
    /// And to give everyone so many links at most.
    LinkCeiling(u64),
    Upload(u64),
    Refuse(bool),
    AnotherWay(ParticipantId),
}

impl Chosen {
    /// Nothing chosen yet, with `tab` open.
    #[must_use]
    pub fn on(tab: Tab) -> Self {
        Self {
            tab,
            ..Self::default()
        }
    }
}

/// What the window itself knows of this machine's own picture.
#[derive(Debug, Clone, Default)]
pub struct Own {
    /// How large it is, and how long one takes to make ready for the screen, if it
    /// has been drawn.
    pub drawn: Option<(u32, u32, Duration)>,
    /// The longest that took in each of the last seconds, in microseconds.
    pub drawn_past: Past,
    /// What coding it in a loop on this machine costs, where that is being tried.
    pub looped: Option<String>,
    /// What a real camera is, or why there is none; `None` where no camera was
    /// looked for (a pattern stands in, or nothing does).
    pub camera: Option<String>,
    /// How large the camera's pictures are, where there is a camera or a pattern.
    pub size: Option<(u32, u32)>,
    /// What may be changed, for the Lab tab; `None` leaves the tab with nothing to
    /// change.
    pub bench: Option<Arc<Bench>>,
    /// The cameras there are to choose among, by name, and the one chosen.
    pub cameras: Vec<String>,
    pub picked: Option<String>,
    /// The microphones and the speakers there are to choose among, and those chosen.
    pub microphones: Listed,
    pub speakers: Listed,
    pub devices: Devices,
    /// How far the microphone's meter stands, from 0 to 1, muted or not; and what
    /// the last few seconds say of the microphone.
    pub heard: f32,
    pub finding: Finding,
}

fn dim(text: &str) -> RichText {
    RichText::new(text).small().color(ember::DIM)
}

fn number(text: impl Into<String>) -> RichText {
    RichText::new(text).small().monospace().color(ember::QUIET)
}

fn strong(text: impl Into<String>) -> RichText {
    RichText::new(text).small().monospace().color(ember::TEXT)
}

/// How large a heading's letters are, and a device's: as large as the numbers under
/// them, which the smallest letters are not.
const HEADING: f32 = 12.0;

fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(8.0);
    ui.label(
        RichText::new(text)
            .size(HEADING)
            .strong()
            .color(ember::TEXT),
    );
}

/// A heading that folds what is under it away when clicked, and opens it again.
/// Says whether it is open, for what is under it to be drawn or not.
fn fold(ui: &mut Ui, part: Part, text: &str) -> bool {
    ui.add_space(8.0);
    let open = folds::is_open(ui.ctx(), part);
    let clicked = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let (_, icon) = ui.allocate_exact_size(Vec2::splat(HEADING), Sense::click());
            let openness = if open { 1.0 } else { 0.0 };
            egui::collapsing_header::paint_default_icon(ui, openness, &icon);
            let title = RichText::new(text)
                .size(HEADING)
                .strong()
                .color(ember::TEXT);
            let title = ui.add(egui::Label::new(title).sense(Sense::click()));
            let said = if open {
                words::FOLD_AWAY
            } else {
                words::FOLD_OPEN
            };
            icon.clicked() || title.on_hover_text(said).clicked()
        })
        .inner;
    if clicked {
        folds::turn(ui.ctx(), part);
    }
    open
}

/// A table: its headings, then whatever `rows` puts in, a cell at a time.
fn table(ui: &mut Ui, id: &str, heads: &[&str], rows: impl FnOnce(&mut Ui)) {
    let heads: Vec<(&str, &str)> = heads.iter().map(|head| (*head, "")).collect();
    table_said(ui, id, &heads, rows);
}

/// A table whose headings each say, under the pointer, what the column is.
fn table_said(ui: &mut Ui, id: &str, heads: &[(&str, &str)], rows: impl FnOnce(&mut Ui)) {
    egui::Grid::new(id)
        .num_columns(heads.len())
        .spacing(Vec2::new(10.0, 4.0))
        // A column is as wide as what is in it: one left empty takes no room.
        .min_col_width(0.0)
        .show(ui, |ui| {
            for (number, (head, said)) in heads.iter().enumerate() {
                // The last column is a number's past, which goes without when the
                // row has no room for it: and so does its heading.
                let edge: Option<f32> = ui.data(|data| data.get_temp(right_edge()));
                let last = number + 1 == heads.len();
                if last && edge.is_some_and(|edge| edge - ui.cursor().left() < SPARK_LEAST) {
                    ui.label("");
                    continue;
                }
                let shown = ui.label(dim(head));
                if !said.is_empty() {
                    shown.on_hover_text(*said);
                }
            }
            ui.end_row();
            rows(ui);
        });
}

/// The first cell of a row: its name, which chooses the row when clicked.
fn name_cell(ui: &mut Ui, name: &str, chosen: bool) -> bool {
    named_cell(ui, name, "", chosen)
}

/// The same, with `after` added to the name: a long name is cut short, so that the
/// table keeps to the room it has, and what is added is kept whole.
fn named_cell(ui: &mut Ui, name: &str, after: &str, chosen: bool) -> bool {
    let short = format!("{}{after}", words::shortened(name, 12));
    let text = if chosen { strong(short) } else { number(short) };
    ui.add(egui::Label::new(text).sense(Sense::click()))
        .on_hover_text(name)
        .clicked()
}

/// The last row of a table: `cells` under the columns they total, the rest left empty.
///
/// With `of` (what the rows are: "pictures", "links"), clicking it chooses all of them
/// together. Returns whether it was just clicked.
fn total_row(ui: &mut Ui, of: Option<&str>, cells: &[Option<String>]) -> bool {
    let clicked = of.is_some_and(|of| {
        ui.add(egui::Label::new(strong("Total")).sense(Sense::click()))
            .on_hover_text(format!("Show the sum of all the {of}"))
            .clicked()
    });
    if of.is_none() {
        ui.label(strong("Total"));
    }
    for cell in cells {
        match cell {
            Some(text) => ui.label(strong(text.clone())),
            None => ui.label(""),
        };
    }
    ui.end_row();
    clicked
}

/// What stands under a table whose rows can be chosen.
fn choosing_hint(ui: &mut Ui, total: bool) {
    let hint = if total {
        "Click a name, or Total, to see its lines below."
    } else {
        "Click a name to see its lines below."
    };
    ui.label(dim(hint));
}

/// How wide a number's past is drawn in a cell of a table, and the least it is drawn
/// at: the width of its heading.
const SPARK_WIDTH: f32 = 64.0;
const SPARK_LEAST: f32 = 34.0;

/// Where the details keep how far right they may draw: the edge of the room they have.
fn right_edge() -> egui::Id {
    egui::Id::unique("details-right-edge")
}

/// A number over the last two minutes, small enough for a cell of a table.
///
/// It has no room for a scale, so whoever rests on it is told: `what.0` is what the
/// number is and `what.1` its unit; the value under the pointer, which is marked; how
/// it stands now, the most it has been, and what the height of the cell stands for.
///
/// It comes last in its row and takes the room the row has left, up to its own width:
/// in a table that numbers or names have made wide it is narrower, and with no room
/// worth drawing in it is left out, before anything is pushed out of sight.
fn spark(ui: &mut Ui, what: (&str, &str), past: &[Option<u32>], least: u32) {
    let edge: Option<f32> = ui.data(|data| data.get_temp(right_edge()));
    let room = edge.map_or(SPARK_WIDTH, |edge| edge - ui.cursor().left());
    if room < SPARK_LEAST {
        ui.label("");
        return;
    }
    let size = Vec2::new(room.min(SPARK_WIDTH), 14.0);
    let (area, cell) = ui.allocate_exact_size(size, Sense::hover());
    let top = words::plot_top(past, least);
    let inner = area.shrink(1.0);
    let pointed = cell.hover_pos().and_then(|at| {
        let across = (at.x - inner.left()) / inner.width().max(1.0);
        words::plot_at(past, KEPT, across).map(|found| (at.x, found))
    });
    if let Some((x, _)) = pointed {
        let mark = [Pos2::new(x, area.top()), Pos2::new(x, area.bottom())];
        ui.painter()
            .line_segment(mark, Stroke::new(1.0, ember::EMBER));
    }
    let found = pointed.map(|(_, found)| found);
    cell.on_hover_text(words::spark_said(what, past, top, found));
    let place = |(x, y): (f32, f32)| {
        Pos2::new(
            inner.left() + x * inner.width(),
            inner.top() + y * inner.height(),
        )
    };
    for run in &words::plot_runs(past, top, KEPT) {
        let points: Vec<Pos2> = run.iter().copied().map(place).collect();
        if points.len() > 1 {
            ui.painter().line(points, Stroke::new(1.0, ember::QUIET));
        }
    }
}

/// A cell of a row of boxes: what a number is, and the number.
fn boxed(ui: &mut Ui, label: &str, value: &str) {
    egui::Frame::new()
        .stroke(Stroke::new(1.0, ember::LINE))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.label(dim(label));
                ui.label(RichText::new(value).monospace().color(ember::TEXT));
            });
        });
}

/// A number against the most it may be: a bar, filled as far as it has come.
///
/// It is chosen by a click on its name, which is said: `picked` is whether it is the
/// one chosen now.
fn gauge(ui: &mut Ui, label: &str, value: Duration, most: Duration, picked: bool) -> bool {
    let text = if picked { strong(label) } else { number(label) };
    let clicked = ui
        .add(egui::Label::new(text).sense(Sense::click()))
        .clicked();
    ui.label(strong(words::tenths(value)));
    let (area, _) = ui.allocate_exact_size(Vec2::new(90.0, 6.0), Sense::hover());
    let share = words::share(value, most);
    let colour = if share >= 1.0 {
        ember::EMBER
    } else {
        ember::QUIET
    };
    ui.painter()
        .rect_filled(area, CornerRadius::same(2), ember::GROUND);
    let filled = Rect::from_min_size(area.min, Vec2::new(area.width() * share, area.height()));
    ui.painter()
        .rect_filled(filled, CornerRadius::same(2), colour);
    ui.label(dim(&format!("of {}", words::millis(most))));
    ui.end_row();
    clicked
}

fn size_cell(size: Option<(u32, u32)>) -> String {
    size.map_or_else(
        || String::from("—"),
        |(width, height)| format!("{width} × {height}"),
    )
}

/// The names of the pages, to choose one by: drawn above them and apart, so that
/// they stay where they are while a page is scrolled.
pub fn tabs(ui: &mut Ui, chosen: &mut Chosen, own: &Own) {
    // In a drawer too narrow for them in a row, they go on to another.
    ui.set_max_width(ui.available_width());
    ui.horizontal_wrapped(|ui| {
        // The Lab is marked while anything in it is not as usual: it is kept, and
        // easily forgotten.
        let changed = own
            .bench
            .as_ref()
            .is_some_and(|bench| bench.get() != Lab::default());
        for tab in Tab::ALL {
            let marked = tab == Tab::Lab && changed;
            let name = if marked {
                RichText::new(words::LAB_CHANGED).color(ember::EMBER)
            } else {
                RichText::new(tab.name())
            };
            let label = ui.selectable_label(chosen.tab == tab, name);
            let label = if marked {
                label.on_hover_text(words::LAB_CHANGED_SAID)
            } else {
                label
            };
            if label.clicked() {
                chosen.tab = tab;
            }
        }
    });
    ui.separator();
}

/// Draw the page of the details that is chosen, as things stand.
pub fn draw(ui: &mut Ui, view: &View, chosen: &mut Chosen, own: &Own) {
    // Nothing here should be wider than the room it is given: what wraps, wraps there,
    // and the tables are told where it ends.
    ui.set_max_width(ui.available_width());
    let edge = ui.max_rect().right();
    ui.data_mut(|data| data.insert_temp(right_edge(), edge));
    match chosen.tab {
        Tab::Audio => audio(ui, view, chosen),
        Tab::Video => video(ui, view, chosen, own),
        Tab::Network => network(ui, view, chosen),
        Tab::System => system(ui, view, chosen, own),
        Tab::Lab => lab(ui, own, Some((view, chosen))),
    }
}

fn audio(ui: &mut Ui, view: &View, chosen: &mut Chosen) {
    if fold(ui, Part::Sound, "Your microphone and speaker") {
        sound_boxes(ui, view);
    }
    if fold(ui, Part::Spoken, "You send") {
        spoken(ui, view);
    }
    if fold(ui, Part::Voices, "You hear") {
        voices(ui, view, chosen);
    }
}

fn sound_boxes(ui: &mut Ui, view: &View) {
    ui.horizontal_wrapped(|ui| {
        let noise = if view.sound.noise_high { "High" } else { "Low" };
        boxed(ui, "Noise removal", noise);
        boxed(
            ui,
            "Speaker holds",
            &words::millis(view.details.speaker_lead),
        );
        boxed(ui, "Ran dry", &words::millis(view.sound.starved));
        boxed(ui, "Fell behind", &words::millis(view.sound.dropped));
    });
}

fn spoken(ui: &mut Ui, view: &View) {
    table_said(ui, "spoken", &words::SPOKEN_HEADS, |ui| {
        let spoken = &view.details.spoken;
        ui.label(number(words::shortened(&view.microphone, 24)))
            .on_hover_text(&view.microphone);
        ui.label(number(if view.muted { "muted" } else { "heard" }));
        ui.label(number(spoken.rate.to_string()));
        ui.label(number(spoken.pace.to_string()));
        spark(ui, ("Rate", "kbit/s"), &spoken.rate_past, 50);
        ui.end_row();
    });
}

fn voices(ui: &mut Ui, view: &View, chosen: &mut Chosen) {
    let voices = &view.details.voices;
    if voices.is_empty() {
        ui.label(dim("No voices are being played."));
        return;
    }
    let picked = chosen
        .voice
        .clone()
        .filter(|name| voices.iter().any(|voice| voice.name == *name))
        .or_else(|| voices.first().map(|voice| voice.name.clone()));
    table_said(ui, "voices", &words::VOICE_HEADS, |ui| {
        for voice in voices {
            voice_row(
                ui,
                voice,
                view.details.speaker_lead,
                picked.as_ref(),
                chosen,
            );
        }
        let sum = |of: fn(&VoiceLine) -> u64| -> Option<String> {
            Some(voices.iter().map(of).sum::<u64>().to_string())
        };
        let cells = [
            sum(|voice| u64::from(voice.rate)),
            None,
            sum(|voice| voice.stats.lost),
            sum(|voice| voice.stats.late),
            sum(|voice| rebuilt(&voice.stats)),
        ];
        if total_row(ui, Some("voices"), &cells) {
            chosen.all_voices = true;
        }
    });
    choosing_hint(ui, true);
    if chosen.all_voices {
        let all = |of: fn(&VoiceLine) -> &Past| -> Vec<Option<u32>> {
            let pasts: Vec<&[Option<u32>]> = voices.iter().map(|v| of(v).as_slice()).collect();
            words::summed(&pasts)
        };
        if !fold(
            ui,
            Part::VoicePlots,
            "Graphs: all voices together, last two minutes",
        ) {
            return;
        }
        plot(ui, "kbit/s", &all(|voice| &voice.rate_past), 50);
        plot(
            ui,
            "frames lost a second",
            &all(|voice| &voice.lost_past),
            5,
        );
        plot(
            ui,
            "frames late a second",
            &all(|voice| &voice.late_past),
            5,
        );
        let recovered = all(|voice| &voice.rebuilt_past);
        plot(ui, "frames recovered a second", &recovered, 5);
    } else if let Some(voice) = voices
        .iter()
        .find(|voice| Some(&voice.name) == picked.as_ref())
    {
        if !fold(
            ui,
            Part::VoicePlots,
            &format!("Graphs: {}'s voice, last two minutes", voice.name),
        ) {
            return;
        }
        ui.label(dim(&words::voice_said(voice.delay, voice.pace)));
        plot(ui, "kbit/s", &voice.rate_past, 50);
        plot(ui, "local delay, ms", &voice.delay_past, 100);
        plot(ui, "frames lost a second", &voice.lost_past, 5);
        plot(ui, "frames late a second", &voice.late_past, 5);
        plot(ui, "frames recovered a second", &voice.rebuilt_past, 5);
    }
}

fn voice_row(
    ui: &mut Ui,
    voice: &VoiceLine,
    speaker_lead: Duration,
    picked: Option<&String>,
    chosen: &mut Chosen,
) {
    let after = words::resting(String::new(), voice.playing);
    let is_picked = !chosen.all_voices && Some(&voice.name) == picked;
    if named_cell(ui, &voice.name, &after, is_picked) {
        chosen.voice = Some(voice.name.clone());
        chosen.all_voices = false;
    }
    ui.label(number(voice.rate.to_string()));
    let heard = words::heard_after(voice.delay, speaker_lead);
    ui.label(number(words::millis(heard)));
    ui.label(number(voice.stats.lost.to_string()));
    ui.label(number(voice.stats.late.to_string()));
    ui.label(number(rebuilt(&voice.stats).to_string()));
    spark(ui, ("Local delay", "ms"), &voice.delay_past, 100);
    ui.end_row();
}

/// Each size of this machine's camera, and what is made of it.
fn you_send(ui: &mut Ui, view: &View) {
    if !fold(ui, Part::Sent, "You send") {
        return;
    }
    let sent = &view.details.sent;
    if sent.is_empty() {
        ui.label(dim("This machine offers no camera."));
    } else {
        table_said(ui, "sent", &words::SENT_HEADS, |ui| {
            for line in sent {
                sent_row(ui, line);
            }
            let rate: u32 = sent.iter().map(|line| line.flowed.rate).sum();
            let cost: Duration = sent.iter().map(|line| line.flowed.cost).sum();
            let pace: u32 = sent.iter().map(|line| line.flowed.pace).sum();
            let keys: u64 = sent.iter().map(|line| line.keys).sum();
            total_row(
                ui,
                None,
                &[
                    None,
                    Some(rate.to_string()),
                    Some(pace.to_string()),
                    Some(words::tenths(cost)),
                    Some(keys.to_string()),
                ],
            );
        });
        ui.label(dim(
            "Watched by: how many say they have it on the screen. A size is made while \
             anyone asks for it.",
        ));
        let (hardware, all) = view.details.on_hardware;
        if let Some(said) = words::coded_said(hardware, all) {
            ui.label(dim(&said));
        }
    }
}

/// The ways pictures take through this machine: where its own go, by whom those it
/// watches come, and what it passes on for others.
fn ways(ui: &mut Ui, view: &View, chosen: &mut Chosen) {
    let ways = &view.details.ways;
    let names = |names: &[String]| {
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        words::names_cell(&names)
    };
    let sent: Vec<&WayLine> = ways.iter().filter(|way| way.own).collect();
    if !fold(ui, Part::WaysSent, words::WAYS_SENT) {
    } else if sent.is_empty() {
        ui.label(dim(words::NO_WAYS_SENT));
    } else {
        table_said(ui, "ways sent", &words::WAYS_SENT_HEADS, |ui| {
            for way in &sent {
                ui.label(number(way.size.as_str()));
                ui.label(number(names(&way.to)));
                ui.end_row();
            }
        });
    }
    let watched: Vec<&WayLine> = ways.iter().filter(|way| way.watched && !way.own).collect();
    if !fold(ui, Part::WaysWatched, words::WAYS_WATCHED) {
    } else if watched.is_empty() {
        ui.label(dim(words::NO_WAYS_WATCHED));
    } else {
        table_said(ui, "ways watched", &words::WAYS_WATCHED_HEADS, |ui| {
            for way in &watched {
                ui.label(number(words::shortened(&way.whose, 12)));
                ui.label(number(way.size.as_str()));
                let hops = words::hops_cell(way.through.len(), way.by.len() > 1);
                ui.label(number(hops));
                ui.label(number(way.path.as_str()));
                // Only where the node says there is another path to take.
                let button = egui::Button::new(words::ANOTHER_WAY).small();
                let button = ui
                    .add_enabled(way.can_turn, button)
                    .on_hover_text(words::ANOTHER_WAY_SAID)
                    .on_disabled_hover_text(words::NO_OTHER_WAY);
                if button.hovered() {
                    chosen.pointed = Some(way.id.clone());
                }
                if button.clicked() {
                    chosen.asked = Some(Ask::AnotherWay(way.id.clone()));
                }
                ui.end_row();
            }
        });
        if let Some(moved) = &view.moved {
            ui.label(RichText::new(moved).small().color(ember::QUIET));
        }
        let (refused, nowhere) = view.details.refused;
        ui.label(number(words::refused_line(refused, nowhere)))
            .on_hover_text(words::REFUSED_SAID);
        ui.label(number(words::asked_less_line(view.details.asked_less)))
            .on_hover_text(words::ASKED_LESS_SAID);
    }
    let passed: Vec<&WayLine> = ways
        .iter()
        .filter(|way| !way.own && !way.to.is_empty())
        .collect();
    if !fold(ui, Part::WaysPassed, words::WAYS_PASSED) {
    } else if passed.is_empty() {
        ui.label(dim(words::NO_WAYS_PASSED));
    } else {
        table_said(ui, "ways passed", &words::WAYS_PASSED_HEADS, |ui| {
            for way in &passed {
                ui.label(number(words::shortened(&way.whose, 12)));
                ui.label(number(way.size.as_str()));
                ui.label(number(names(&way.by)));
                ui.label(number(names(&way.to)));
                ui.end_row();
            }
        });
    }
}

fn video(ui: &mut Ui, view: &View, chosen: &mut Chosen, own: &Own) {
    if let Some(why) = &view.details.picture_trouble {
        ui.label(RichText::new(format!("Pictures stopped: {why}")).color(ember::EMBER));
    }
    you_send(ui, view);
    if let Some(looped) = &own.looped {
        ui.label(dim(looped));
    }
    ways(ui, view, chosen);
    if fold(ui, Part::Shown, "You are shown") {
        shown(ui, view, chosen);
    }
}

fn shown(ui: &mut Ui, view: &View, chosen: &mut Chosen) {
    let shown = &view.details.shown;
    if shown.is_empty() {
        ui.label(dim("Nobody else has a picture."));
        return;
    }
    let picked = chosen
        .picture
        .clone()
        .filter(|id| shown.iter().any(|line| line.id == *id))
        .or_else(|| shown.first().map(|line| line.id.clone()));
    table_said(ui, "shown", &words::SHOWN_HEADS, |ui| {
        for line in shown {
            let is_picked = !chosen.all_pictures && Some(&line.id) == picked.as_ref();
            if name_cell(ui, &line.name, is_picked) {
                chosen.picture = Some(line.id.clone());
                chosen.all_pictures = false;
            }
            ui.label(number(size_cell(line.size)));
            ui.label(number(line.flowed.rate.to_string()));
            ui.label(number(line.flowed.pace.to_string()));
            ui.label(number(words::tenths(line.flowed.cost)));
            ui.label(number(words::idrs_cell(line.keys_got, line.keys)));
            spark(ui, ("Rate", "kbit/s"), &line.rate_past, 100);
            ui.end_row();
        }
        let rate: u32 = shown.iter().map(|line| line.flowed.rate).sum();
        let cost: Duration = shown.iter().map(|line| line.flowed.cost).sum();
        let keys: u64 = shown.iter().map(|line| line.keys).sum();
        let got: u64 = shown.iter().map(|line| line.keys_got).sum();
        let pace: u32 = shown.iter().map(|line| line.flowed.pace).sum();
        let cells = [
            None,
            Some(rate.to_string()),
            Some(pace.to_string()),
            Some(words::tenths(cost)),
            Some(words::idrs_cell(got, keys)),
        ];
        if total_row(ui, Some("pictures"), &cells) {
            chosen.all_pictures = true;
        }
    });
    choosing_hint(ui, true);
    if chosen.all_pictures {
        let rates: Vec<&[Option<u32>]> = shown.iter().map(|l| l.rate_past.as_slice()).collect();
        let paces: Vec<&[Option<u32>]> = shown.iter().map(|l| l.pace_past.as_slice()).collect();
        if !fold(
            ui,
            Part::PicturePlots,
            "Graphs: all pictures together, last two minutes",
        ) {
            return;
        }
        plot(ui, "kbit/s", &words::summed(&rates), 100);
        plot(ui, "frames per second", &words::summed(&paces), 30);
    } else if let Some(line) = shown.iter().find(|line| Some(&line.id) == picked.as_ref()) {
        picture_plots(ui, line);
    }
}

fn sent_row(ui: &mut Ui, line: &SentLine) {
    let made = line.flowed.pace > 0;
    let dash = || String::from("—");
    ui.label(number(size_cell(line.size)));
    ui.label(number(line.watchers.to_string()));
    if made {
        ui.label(number(line.flowed.rate.to_string()));
        ui.label(number(line.flowed.pace.to_string()));
        ui.label(number(words::tenths(line.flowed.cost)));
        ui.label(number(line.keys.to_string()));
        spark(ui, ("Rate", "kbit/s"), &line.rate_past, 100);
    } else {
        ui.label(number(dash()));
        ui.label(number(dash()));
        ui.label(number(dash()));
        ui.label(number(line.keys.to_string()));
        ui.label(dim("not being made"));
    }
    ui.end_row();
}

fn picture_plots(ui: &mut Ui, line: &PictureLine) {
    if !fold(
        ui,
        Part::PicturePlots,
        &format!("Graphs: {}'s picture, last two minutes", line.name),
    ) {
        return;
    }
    plot(ui, "kbit/s", &line.rate_past, 100);
    plot(ui, "frames per second", &line.pace_past, 30);
}

/// Every change of conductor since this machine came in.
fn changes(ui: &mut Ui, view: &View) {
    if !fold(ui, Part::Changes, words::CHANGES) {
        return;
    }
    if view.details.changes.is_empty() {
        ui.label(dim(words::NO_CHANGES));
    }
    for change in &view.details.changes {
        let (from, to) = (change.from.as_deref(), change.to.as_deref());
        let line = words::change_line(change.at.as_secs(), from, to, change.how);
        // One in which the conductor was lost may have been heard: it stands out.
        if change.how == Passing::Lost {
            ui.label(RichText::new(line).monospace().small().color(ember::EMBER));
        } else {
            ui.label(number(line));
        }
    }
}

fn network(ui: &mut Ui, view: &View, chosen: &mut Chosen) {
    if fold(ui, Part::LocalNetwork, "Local network") {
        let public = |ip| palaver_net::reach::is_public(ip);
        for line in words::local_network(&view.addresses, view.network, public) {
            ui.label(number(line))
                .on_hover_text(words::LOCAL_NETWORK_SAID);
        }
    }
    if fold(ui, Part::Map, "Meeting map") {
        meeting_map(ui, view);
    }
    changes(ui, view);
    if fold(ui, Part::Links, "Your links") {
        your_links(ui, view, chosen);
    }
    meeting_links(ui, view, chosen);
}

/// Who conducts and who would next, what goes wrong on the way, and the map itself.
fn meeting_map(ui: &mut Ui, view: &View) {
    let map = &view.details.map;
    ui.label(number(words::plan_line(
        map.conductor_said(),
        map.places.len(),
        map.links.len(),
        map.links.iter().filter(|link| link.2).count(),
    )));
    let next: Vec<Option<&str>> = map.successors.iter().map(Option::as_deref).collect();
    if let Some(line) = words::successors_line(&next) {
        ui.label(number(line)).on_hover_text(words::SUCCESSORS_SAID);
    }
    if let Some(looking) = &view.details.looking {
        let names: Vec<&str> = looking.names.iter().map(String::as_str).collect();
        let line = words::looking_line(&names, looking.dials, looking.left.as_secs());
        ui.label(RichText::new(line).monospace().small().color(ember::EMBER))
            .on_hover_text(words::LOOKING_SAID);
    }
    let (rate, of_sound, of_all) = view.details.twice_sound;
    ui.label(number(words::twice_sound_line(rate, of_sound, of_all)))
        .on_hover_text(words::TWICE_SOUND_SAID);
    ui.label(number(words::twice_pictures_line(
        view.details.twice_pictures,
    )))
    .on_hover_text(words::TWICE_PICTURES_SAID);
    let (control, sound, pictures) = view.details.afresh;
    let line = words::afresh_line(control, sound, pictures);
    let line = if words::afresh_is_trouble(control, sound) {
        RichText::new(line).monospace().small().color(ember::EMBER)
    } else {
        number(line)
    };
    ui.label(line).on_hover_text(words::AFRESH_SAID);
    small_map(ui, map);
}

/// What this machine sends on each link. Returns whether the total was clicked.
fn upload_rows(ui: &mut Ui, links: &[LinkLine], pick: &mut impl FnMut(&mut Ui, &str)) -> bool {
    let mut all = false;
    table_said(ui, "upload", &words::UPLOAD_HEADS, |ui| {
        for link in links {
            let sent = link.sent;
            pick(ui, &link.name);
            ui.label(number(words::rate_shown(link.up)));
            ui.label(number(words::rate_shown(link.others)));
            ui.label(number(words::spare_shown(link.spare_said)));
            ui.label(number(words::lost_share(sent.packets, sent.lost)));
            ui.label(number(words::rate_shown(link.lost_rate)));
            ui.label(number(words::count_shown(sent.resets)))
                .on_hover_text(words::cut_up_said(sent.resets, sent.stops));
            ui.end_row();
        }
        let sum = |of: fn(&LinkLine) -> u64| words::rate_shown(links.iter().map(of).sum());
        let cells = [Some(sum(|link| link.up)), Some(sum(|link| link.others))];
        all = total_row(ui, Some("links"), &cells);
    });
    all
}

/// What arrives on each link. Returns whether the total was clicked.
fn download_rows(ui: &mut Ui, links: &[LinkLine], pick: &mut impl FnMut(&mut Ui, &str)) -> bool {
    let mut all = false;
    table_said(ui, "downloads", &words::DOWNLOAD_HEADS, |ui| {
        for link in links {
            let received = link.received;
            pick(ui, &link.name);
            ui.label(number(words::rate_shown(link.down)));
            ui.label(number(words::rate_shown(link.taken_on)));
            ui.label(number(words::spare_shown(link.spare)));
            ui.label(number(words::count_shown(received.packets)));
            ui.label(number(words::count_shown(received.datagrams)));
            ui.label(number(words::count_shown(received.resets)))
                .on_hover_text(words::cut_down_said(received.resets, received.stops));
            ui.end_row();
        }
        let sum = |of: fn(&LinkLine) -> u64| words::rate_shown(links.iter().map(of).sum());
        let cells = [Some(sum(|link| link.down)), Some(sum(|link| link.taken_on))];
        all = total_row(ui, Some("links"), &cells);
    });
    all
}

/// Each link of this machine, and one of them or all together over two minutes.
fn your_links(ui: &mut Ui, view: &View, chosen: &mut Chosen) {
    let links = &view.details.links;
    // How loaded this machine's own upload is, beside what the others say of theirs.
    let using: u64 = links.iter().map(|link| link.up).sum();
    let limits = (view.details.upload, view.details.found);
    let own = words::own_upload_line(using, limits, view.details.room);
    let said: Vec<(&str, _)> = links.iter().map(|l| (l.name.as_str(), l.room)).collect();
    if links.is_empty() {
        ui.label(number(own)).on_hover_text(words::OWN_UPLOAD_SAID);
        ui.label(number(words::own_downloads_line(&said)))
            .on_hover_text(words::OWN_DOWNLOADS_SAID);
        ui.label(dim("No links yet."));
        return;
    }
    let picked = chosen
        .link
        .clone()
        .filter(|name| links.iter().any(|link| link.name == *name))
        .or_else(|| links.first().map(|link| link.name.clone()));
    let mut pick = |ui: &mut Ui, name: &str| {
        let is_picked = !chosen.all_links && Some(name) == picked.as_deref();
        if name_cell(ui, name, is_picked) {
            chosen.link = Some(name.to_owned());
            chosen.all_links = false;
        }
    };
    table_said(ui, "links", &words::LINK_HEADS, |ui| {
        for link in links {
            pick(ui, &link.name);
            ui.label(number(words::path_name(link.path)))
                .on_hover_text(words::path_said(link.path, &link.name));
            ui.label(number(words::millis(link.rtt)));
            ui.label(number(words::millis(link.rtt_least)));
            ui.label(number(words::bytes_shown(link.sent.window)));
            ui.label(number(words::count_shown(link.sent.slowed)));
            ui.label(number(link.mtu.to_string()));
            spark(ui, ("Round trip", "ms"), &link.rtt_past, 50);
            ui.end_row();
        }
    });
    ui.add_space(6.0);
    ui.label(number(own)).on_hover_text(words::OWN_UPLOAD_SAID);
    let all = upload_rows(ui, links, &mut pick);
    ui.add_space(6.0);
    ui.label(number(words::own_downloads_line(&said)))
        .on_hover_text(words::OWN_DOWNLOADS_SAID);
    let all = download_rows(ui, links, &mut pick) || all;
    if all {
        chosen.all_links = true;
    }
    choosing_hint(ui, true);
    if chosen.all_links {
        let ups: Vec<&[Option<u32>]> = links.iter().map(|l| l.up_past.as_slice()).collect();
        let downs: Vec<&[Option<u32>]> = links.iter().map(|l| l.down_past.as_slice()).collect();
        if !fold(
            ui,
            Part::LinkPlots,
            "Graphs: all your links together, last two minutes",
        ) {
            return;
        }
        plot(ui, "up, kbit/s", &words::summed(&ups), 100);
        plot(ui, "down, kbit/s", &words::summed(&downs), 100);
    } else if let Some(link) = links
        .iter()
        .find(|link| Some(&link.name) == picked.as_ref())
    {
        link_plots(ui, link);
    }
}

/// Every link of the meeting, as the machine at each end of it says: a table sorted
/// by whichever heading was clicked, and one of its rates drawn link by link.
fn meeting_links(ui: &mut Ui, view: &View, chosen: &mut Chosen) {
    let links = &view.details.meeting_links;
    if links.is_empty() {
        return;
    }
    if !fold(ui, Part::MeetingLinks, words::MEETING_LINKS) {
        return;
    }
    let rows = match chosen.meeting_sort {
        Some((column, down)) => crate::session::meeting_sorted(links, column, down),
        None => links.iter().collect(),
    };
    // The rate the table is sorted by, or what is sent, is drawn beside each link.
    let column = chosen
        .meeting_sort
        .map_or(2, |(column, _)| column)
        .clamp(2, 4);
    let what = words::MEETING_LINK_HEADS
        .get(column)
        .map_or("", |head| head.0);
    let top = rows
        .iter()
        .filter_map(|link| link.span(column))
        .map(|span| span.most)
        .max()
        .unwrap_or(0)
        .max(1);
    egui::Grid::new("meeting links")
        .num_columns(words::MEETING_LINK_HEADS.len() + 1)
        .spacing(Vec2::new(10.0, 4.0))
        .min_col_width(0.0)
        .show(ui, |ui| {
            for (column, (head, said)) in words::MEETING_LINK_HEADS.iter().enumerate() {
                let sorted = chosen.meeting_sort.filter(|(by, _)| *by == column);
                let text = dim(&words::sorted_head(head, sorted.map(|(_, down)| down)));
                // A button, so that it looks like something to press.
                let shown = ui.add(egui::Button::new(text).small());
                if shown
                    .on_hover_text(format!("{said} {}", words::SORT_SAID))
                    .clicked()
                {
                    // Names from A first, numbers from the most; then the other way.
                    let first = column >= 2;
                    chosen.meeting_sort = Some((column, sorted.map_or(first, |(_, down)| !down)));
                }
            }
            ui.end_row();
            for link in &rows {
                ui.label(number(link.from.as_str()));
                ui.label(number(link.to.as_str()));
                for span in [link.rates.up, link.rates.others, link.rates.down] {
                    let cell = words::span_cell(span.least, span.mean, span.most);
                    ui.label(number(cell));
                }
                ui.label(number(words::upload_shown(link.upload)));
                if let Some(bar) = link
                    .span(column)
                    .and_then(|span| Some((range_bar(ui, span, top)?, span)))
                {
                    let (bar, span) = bar;
                    bar.on_hover_text(words::meeting_bar_said(
                        &link.from, &link.to, span.least, span.mean, span.most,
                    ));
                }
                ui.end_row();
            }
        });
    ui.label(dim(words::MEETING_LINKS_UNITS));
    ui.label(dim(&words::meeting_bars(what, top)));
}

/// A bar from the least to the most of a rate, with its mean marked, on a scale that
/// ends at `top`.
///
/// It takes the room its row has left, up to its own width, and is left out when
/// there is none worth drawing in.
fn range_bar(ui: &mut Ui, span: palaver_proto::Span, top: u64) -> Option<egui::Response> {
    let edge: Option<f32> = ui.data(|data| data.get_temp(right_edge()));
    let room = edge.map_or(SPARK_WIDTH, |edge| edge - ui.cursor().left());
    if room < SPARK_LEAST {
        return None;
    }
    let size = Vec2::new(room.min(SPARK_WIDTH), 12.0);
    let (area, cell) = ui.allocate_exact_size(size, Sense::hover());
    let inner = area.shrink(1.0);
    let at = |value: u64| {
        // In thousandths of the scale: fine enough for a bar a few dozen points wide.
        let share = value.saturating_mul(1_000) / top.max(1);
        let across = f32::from(u16::try_from(share.min(1_000)).unwrap_or(1_000)) / 1_000.0;
        inner.left() + across * inner.width()
    };
    let middle = inner.center().y;
    let painter = ui.painter();
    painter.line_segment(
        [
            Pos2::new(inner.left(), middle),
            Pos2::new(inner.right(), middle),
        ],
        Stroke::new(1.0, ember::LINE),
    );
    painter.line_segment(
        [
            Pos2::new(at(span.least), middle),
            Pos2::new(at(span.most), middle),
        ],
        Stroke::new(4.0, ember::QUIET),
    );
    let mean = at(span.mean);
    painter.line_segment(
        [
            Pos2::new(mean, inner.top()),
            Pos2::new(mean, inner.bottom()),
        ],
        Stroke::new(2.0, ember::EMBER),
    );
    Some(cell)
}

fn link_plots(ui: &mut Ui, link: &LinkLine) {
    let name = format!("Graphs: your link to {}, last two minutes", link.name);
    if !fold(ui, Part::LinkPlots, &name) {
        return;
    }
    plot(ui, "round trip, ms", &link.rtt_past, 50);
    plot(ui, "packets lost a second", &link.lost_past, 5);
    plot(ui, "up, kbit/s", &link.up_past, 100);
    plot(ui, "down, kbit/s", &link.down_past, 100);
}

/// The meeting's wiring, small: a dot for each node, this machine at the bottom.
fn small_map(ui: &mut Ui, map: &Map) {
    if map.places.is_empty() {
        return;
    }
    let size = Vec2::new(ui.available_width().min(380.0), 150.0);
    let (area, _) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(area, CornerRadius::same(4), ember::GROUND);
    let me = map.places.iter().position(|place| place.me).unwrap_or(0);
    let places = words::map_places(map.places.len(), &map.links, me);
    let inner = area.shrink2(Vec2::new(30.0, 22.0));
    let at = |place: usize| {
        let (across, down) = places.get(place).copied().unwrap_or((0.5, 0.5));
        Pos2::new(
            inner.left() + across * inner.width(),
            inner.top() + down * inner.height(),
        )
    };
    for (one, other, sound) in &map.links {
        let stroke = if map.is_retiring(*one, *other) {
            Stroke::new(1.5, ember::EMBER)
        } else if map.is_fresh(*one, *other) {
            Stroke::new(3.0, ember::FRESH)
        } else if *sound {
            Stroke::new(1.5, ember::QUIET)
        } else {
            Stroke::new(1.0, ember::LINE)
        };
        painter.line_segment([at(*one), at(*other)], stroke);
    }
    for (number, place) in map.places.iter().enumerate() {
        let centre = at(number);
        // Two things are said of a dot, and one of them may be both: its ring says
        // whether it is this machine, and what it is filled with whether it conducts.
        let (fill, ring) = dot_of(place);
        painter.circle(centre, 6.0, fill, ring);
        let name = if place.me { "You" } else { place.name.as_str() };
        painter.text(
            centre + Vec2::new(0.0, 9.0),
            Align2::CENTER_TOP,
            name,
            FontId::proportional(10.0),
            ember::QUIET,
        );
    }
    legend(ui, !map.retiring.is_empty(), !map.fresh.is_empty());
}

/// What a place's dot on the map is filled with, and its ring.
fn dot_of(place: &Place) -> (egui::Color32, Stroke) {
    let fill = match (place.conducts, place.me) {
        (true, _) => ember::TEXT,
        (false, true) => ember::GROUND,
        (false, false) => ember::PANEL,
    };
    let ring = if place.me {
        Stroke::new(2.0, ember::EMBER)
    } else if place.conducts {
        Stroke::NONE
    } else {
        Stroke::new(1.5, ember::QUIET)
    };
    (fill, ring)
}

/// What the lines and dots of the map mean, each beside one drawn as it is there.
fn legend(ui: &mut Ui, retiring: bool, fresh: bool) {
    let line = |ui: &mut Ui, stroke: Stroke, what: &str| {
        let (area, _) = ui.allocate_exact_size(Vec2::new(22.0, 12.0), Sense::hover());
        ui.painter()
            .line_segment([area.left_center(), area.right_center()], stroke);
        ui.label(dim(what));
        ui.add_space(6.0);
    };
    let dot = |ui: &mut Ui, fill: egui::Color32, edge: Stroke, what: &str| {
        let (area, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
        ui.painter().circle(area.center(), 5.0, fill, edge);
        ui.label(dim(what));
        ui.add_space(6.0);
    };
    ui.horizontal_wrapped(|ui| {
        line(ui, Stroke::new(1.5, ember::QUIET), words::LEGEND_SOUND);
        line(ui, Stroke::new(1.0, ember::LINE), words::LEGEND_SPARE);
        // Drawn only while the wiring is being changed: and only then explained.
        if retiring {
            line(ui, Stroke::new(1.5, ember::EMBER), words::LEGEND_RETIRING);
        }
        if fresh {
            line(ui, Stroke::new(3.0, ember::FRESH), words::LEGEND_FRESH);
        }
        dot(ui, ember::GROUND, Stroke::new(2.0, ember::EMBER), "You");
        dot(ui, ember::TEXT, Stroke::NONE, words::LEGEND_CONDUCTS);
    });
}

/// A chooser among `choices`, `width` wide, with `shown` on it while `picked` is
/// the one chosen. Returns another that was just chosen.
fn chooser<'a>(
    ui: &mut Ui,
    (salt, width): (&str, f32),
    choices: impl Iterator<Item = &'a str>,
    picked: Option<&str>,
    shown: String,
) -> Option<String> {
    let mut now = picked.unwrap_or_default().to_owned();
    egui::ComboBox::from_id_salt(salt)
        .width(width)
        .selected_text(shown)
        .show_ui(ui, |ui| {
            for name in choices {
                ui.selectable_value(&mut now, name.to_owned(), name);
            }
        });
    (Some(now.as_str()) != picked && !now.is_empty()).then_some(now)
}

/// A chooser among `cameras` and a moving pattern in place of one, `width` wide,
/// showing `picked`. Returns another that was just chosen.
pub fn camera_chooser(
    ui: &mut Ui,
    salt: &str,
    width: f32,
    cameras: &[String],
    picked: Option<&str>,
) -> Option<String> {
    let choices = cameras.iter().map(String::as_str).chain([words::PATTERN]);
    let shown = picked.map_or_else(
        || String::from("Choose…"),
        |picked| words::shortened(picked, 28),
    );
    chooser(ui, (salt, width), choices, picked, shown)
}

/// A chooser among the microphones or the speakers `listed`, `width` wide.
///
/// It shows `picked`: `None` is the system's default, which is marked among them,
/// and is followed when chosen. Returns another that was just chosen, in the same
/// terms.
pub fn sound_chooser(
    ui: &mut Ui,
    salt: &str,
    width: f32,
    listed: &Listed,
    picked: Option<&str>,
) -> Option<Option<String>> {
    // The default is one of those listed, marked; or a line of its own, where the
    // system does not say which it is.
    let usual = listed
        .usual
        .as_ref()
        .filter(|usual| listed.names.contains(usual));
    let marked = usual.map_or_else(
        || String::from(words::SYSTEMS_OWN),
        |usual| words::default_named(usual, 60),
    );
    let apart = usual.is_none().then_some(marked.as_str());
    let choices = apart.into_iter().chain(listed.names.iter().map(|name| {
        if Some(name) == usual {
            marked.as_str()
        } else {
            name.as_str()
        }
    }));
    let picked = picked.filter(|picked| Some(*picked) != usual.map(String::as_str));
    let shown = match (picked, usual) {
        (Some(picked), _) => words::shortened(picked, 28),
        (None, Some(usual)) => words::default_named(usual, 18),
        (None, None) => marked.clone(),
    };
    let showing = picked.unwrap_or(marked.as_str());
    let chosen = chooser(ui, (salt, width), choices, Some(showing), shown)?;
    Some((chosen != marked).then_some(chosen))
}

/// One kind of device, folded shut under what is in use: unfolded, `inside`.
fn device(ui: &mut Ui, kind: &str, using: &str, inside: impl FnOnce(&mut Ui)) {
    // A device's name is as long as its maker liked: it is cut to the room there is,
    // and said whole inside.
    let title = format!("{kind} · {}", words::shortened(using, 40));
    egui::CollapsingHeader::new(RichText::new(title).size(HEADING).color(ember::QUIET))
        .id_salt(kind)
        .show(ui, inside)
        .header_response
        .on_hover_text(using);
}

/// How loud the microphone hears and what that says of it, as on the start screen;
/// and that nobody is sent it, where it is muted.
fn microphone_heard(ui: &mut Ui, view: &View, own: &Own) {
    crate::ui::meter(ui, own.heard, 240.0);
    // Being heard is the one to notice: what is said aloud here goes to everyone.
    let (said, colour) = if view.muted {
        (words::MUTED_SAID, ember::QUIET)
    } else {
        (words::UNMUTED_SAID, ember::EMBER)
    };
    ui.label(RichText::new(said).small().color(colour));
    let colour = match own.finding {
        Finding::Good => ember::GOOD,
        finding if words::is_trouble(finding) => ember::EMBER,
        _ => ember::DIM,
    };
    let hint = words::microphone_hint(own.finding, words::System::HERE);
    ui.label(RichText::new(hint).small().color(colour));
    crate::ui::settings_link(ui, own.finding, &view.microphone);
}

fn system(ui: &mut Ui, view: &View, chosen: &mut Chosen, own: &Own) {
    if fold(ui, Part::Devices, "Devices") {
        devices(ui, view, chosen, own);
    }
    keeping_up(ui, view, chosen, own);
}

fn devices(ui: &mut Ui, view: &View, chosen: &mut Chosen, own: &Own) {
    let camera = own.camera.clone().unwrap_or_else(|| {
        own.drawn.map_or_else(
            || String::from("none"),
            |(width, height, _)| format!("a moving pattern, {width} × {height}"),
        )
    });
    device(ui, "Microphone", &view.microphone, |ui| {
        ui.label(number(view.microphone.as_str()));
        if !own.microphones.names.is_empty() {
            let picked = own.devices.microphone.as_deref();
            chosen.microphone =
                sound_chooser(ui, "details-microphone", 240.0, &own.microphones, picked);
        }
        microphone_heard(ui, view, own);
    });
    device(ui, "Speaker", &view.speaker, |ui| {
        ui.label(number(view.speaker.as_str()));
        if !own.speakers.names.is_empty() {
            let picked = own.devices.speaker.as_deref();
            chosen.speaker = sound_chooser(ui, "details-speaker", 240.0, &own.speakers, picked);
            let tried = ui
                .button(words::TRY_SPEAKER)
                .on_hover_text(words::TRY_SPEAKER_SAID);
            if tried.clicked() {
                chosen.asked = Some(Ask::TrySpeaker);
            }
        }
    });
    device(ui, "Camera", &camera, |ui| {
        ui.label(number(camera.as_str()));
        // Wherever a camera was looked for or a pattern stands in, there is a choice:
        // the pattern, if nothing else.
        if !own.cameras.is_empty() || own.picked.is_some() || own.camera.is_some() {
            let picked = own.picked.as_deref();
            chosen.camera = camera_chooser(ui, "details-camera", 240.0, &own.cameras, picked);
        }
    });
}

/// How this machine is keeping up: each thing it has to do in time against the time
/// it has, and the one of them chosen over two minutes.
fn keeping_up(ui: &mut Ui, view: &View, chosen: &mut Chosen, own: &Own) {
    if !fold(ui, Part::KeepingUp, "How this machine is keeping up") {
        return;
    }
    // The speaker takes sound every 10 ms; a wait of two frames of sound is heard.
    let frame = Duration::from_millis(40);
    // The timers are looked at every 20 ms: one a whole turn late has missed its turn.
    let turn = Duration::from_millis(20);
    let picture = Duration::from_millis(33);
    let details = &view.details;
    let encode: Duration = details.sent.iter().map(|l| l.flowed.cost).sum();
    let decode: Duration = details.shown.iter().map(|l| l.flowed.cost).sum();
    let rows = [
        (Load::Sound, details.sound_gap, frame),
        (Load::Network, details.network_late, turn),
        (Load::Encode, encode, picture),
        (Load::Decode, decode, picture),
    ];
    table(ui, "keeping-up", &["", "", "", ""], |ui| {
        for (load, value, most) in rows {
            if gauge(ui, load.name(), value, most, chosen.load == load) {
                chosen.load = load;
            }
        }
        if let Some((_, _, cost)) = own.drawn
            && gauge(
                ui,
                Load::Draw.name(),
                cost,
                picture,
                chosen.load == Load::Draw,
            )
        {
            chosen.load = Load::Draw;
        }
        // A count, not a time: how often the microphone has held frames back.
        let name = Load::Stalls.name();
        let name = if chosen.load == Load::Stalls {
            strong(name)
        } else {
            number(name)
        };
        let stalls = ui.add(egui::Label::new(name).sense(Sense::click()));
        if stalls.on_hover_text(words::STALLS_SAID).clicked() {
            chosen.load = Load::Stalls;
        }
        ui.label(strong(view.sound.stalls.to_string()));
        ui.label("");
        ui.label(dim(&words::stalls_note(details.sound_burst)));
        ui.end_row();
    });
    ui.label(dim(words::LOAD_HINT));

    let (past, what, least) = match chosen.load {
        Load::Sound => (&details.sound_gap_past, "longest wait, ms", 50),
        Load::Network => (&details.network_late_past, "latest, ms", 20),
        Load::Encode => (&details.encode_past, "microseconds", 1000),
        Load::Decode => (&details.decode_past, "microseconds", 1000),
        Load::Draw => (&own.drawn_past, "longest, microseconds", 1000),
        Load::Stalls => (&details.stalls_past, "stalls a second", 5),
    };
    let name = format!("Graph: {}, last two minutes", chosen.load.name());
    if fold(ui, Part::LoadPlots, &name) {
        plot(ui, what, past, least);
    }
}

/// A slider as the Lab draws them: short enough for the drawer, with a rail that can
/// be seen against it.
fn slider(ui: &mut Ui, enabled: bool, value: &mut u32, range: (u32, u32, u32), unit: &str) {
    ui.scope(|ui| {
        ui.spacing_mut().slider_width = 110.0;
        let visuals = ui.visuals_mut();
        visuals.widgets.inactive.bg_fill = ember::LINE;
        visuals.widgets.hovered.bg_fill = ember::LINE;
        visuals.widgets.active.bg_fill = ember::LINE;
        visuals.slider_trailing_fill = true;
        visuals.selection.bg_fill = ember::EMBER_LOW;
        ui.add_enabled(
            enabled,
            egui::Slider::new(value, range.0..=range.1)
                .step_by(f64::from(range.2))
                .suffix(unit),
        );
    });
}

/// The name of a row of the Lab, which says what the row does where the pointer rests.
fn named(ui: &mut Ui, what: &str, hint: &str) {
    ui.label(RichText::new(what).small().color(ember::QUIET))
        .on_hover_text(hint);
}

/// A row of the Lab: what a number is (`what.0`, and `what.1` for whoever rests on
/// it), and a slider for it between two ends by a step, with its unit.
fn dial(ui: &mut Ui, what: (&str, &str), value: &mut u32, range: (u32, u32, u32), unit: &str) {
    named(ui, what.0, what.1);
    slider(ui, true, value, range, unit);
    ui.end_row();
}

/// A frame of sound, in milliseconds: what the voices' delays are counted in.
const FRAME_MS: u32 = 20;

/// A part of the Lab: its name, when a change in it takes hold, and its rows.
fn lab_part(ui: &mut Ui, part: (Part, &str), when: &str, rows: impl FnOnce(&mut Ui)) {
    let (part, name) = part;
    if !fold(ui, part, name) {
        return;
    }
    ui.label(dim(when));
    lab_rows(ui, name, rows);
}

/// The rows of a part of the Lab: what each is, and beside it what changes it.
fn lab_rows(ui: &mut Ui, name: &str, rows: impl FnOnce(&mut Ui)) {
    egui::Grid::new(name)
        .num_columns(2)
        .spacing(Vec2::new(10.0, 6.0))
        .show(ui, rows);
}

/// A length of time as whole milliseconds in a `u32`.
fn millis_of(time: Duration) -> u32 {
    u32::try_from(time.as_millis()).unwrap_or(u32::MAX)
}

const NOW: &str = "A change takes hold at once.";
const NEXT: &str = "A change takes hold when a meeting is next started.";

/// The sound's settings.
fn lab_sound(ui: &mut Ui, lab: &mut Lab) {
    lab_part(ui, (Part::LabSound, "Sound"), NEXT, |ui| {
        named(ui, "Noise removal", hint::NOISE);
        let noise = &mut lab.tuning.noise;
        egui::ComboBox::from_id_salt("lab-noise")
            .selected_text(words::noise_name(*noise))
            .show_ui(ui, |ui| {
                for choice in [
                    None,
                    Some(NoiseStrength::Low),
                    Some(NoiseStrength::Moderate),
                    Some(NoiseStrength::High),
                    Some(NoiseStrength::VeryHigh),
                ] {
                    ui.selectable_value(noise, choice, words::noise_name(choice));
                }
            });
        ui.end_row();
        let tuning = &mut lab.tuning;
        // Kept in frames of sound, shown in milliseconds like everything else.
        let whole = (0, 25 * FRAME_MS, FRAME_MS);
        let mut least = tuning.floor_frames.saturating_mul(FRAME_MS);
        let what = ("Minimum voice delay", hint::VOICE_LEAST);
        dial(ui, what, &mut least, whole, " ms");
        tuning.floor_frames = least / FRAME_MS;
        let mut extra = tuning.margin_frames.saturating_mul(FRAME_MS);
        let what = ("Extra voice delay", hint::VOICE_EXTRA);
        dial(ui, what, &mut extra, whole, " ms");
        tuning.margin_frames = extra / FRAME_MS;
        let what = ("Speaker buffer", hint::SPEAKER);
        dial(ui, what, &mut tuning.lead_ms, (10, 500, 1), " ms");
    });
}

/// How the pictures of the others are chosen and placed.
fn lab_shown(ui: &mut Ui, lab: &mut Lab) {
    lab_part(ui, (Part::LabShown, "Pictures you are shown"), NOW, |ui| {
        let what = ("Stretch before the next size", hint::STRETCH);
        dial(ui, what, &mut lab.stretch, (0, 100, 1), " %");
        let mut hold = millis_of(lab.hold);
        let what = ("Wait before changing size", hint::HOLD);
        dial(ui, what, &mut hold, (0, 3000, 50), " ms");
        lab.hold = Duration::from_millis(u64::from(hold));
        named(ui, "Largest size to ask for", hint::LARGEST);
        egui::ComboBox::from_id_salt("lab-largest")
            .selected_text(words::largest_name(lab.largest))
            .show_ui(ui, |ui| {
                for choice in [None, Some(720), Some(360), Some(180)] {
                    ui.selectable_value(&mut lab.largest, choice, words::largest_name(choice));
                }
            });
        ui.end_row();
        let mut speaks = millis_of(lab.speaks_for);
        let what = ("Speaking before page 1", hint::SPEAKS);
        dial(ui, what, &mut speaks, (0, 10_000, 100), " ms");
        lab.speaks_for = Duration::from_millis(u64::from(speaks));
        let mut floor = u32::try_from(lab.floor_for.as_secs()).unwrap_or(u32::MAX);
        let what = ("Keeps the floor for", hint::FLOOR);
        dial(ui, what, &mut floor, (1, 120, 1), " s");
        lab.floor_for = Duration::from_secs(u64::from(floor));
    });
}

/// What this machine's camera offers, and how it is coded.
fn lab_sent(ui: &mut Ui, lab: &mut Lab, camera: Option<(u32, u32)>) {
    if !fold(ui, Part::LabSent, "Pictures you send") {
        return;
    }
    ui.label(dim(NOW));
    // Above the rows, not among them: so long a name would push every slider aside.
    let name = RichText::new("Preserve camera frame rate in dim light").small();
    ui.checkbox(&mut lab.steady, name)
        .on_hover_text(hint::STEADY);
    lab_rows(ui, "Pictures you send", |ui| {
        for (place, offered) in lab.sizes.iter_mut().enumerate() {
            let name = words::size_name(camera, place);
            ui.checkbox(&mut offered.on, RichText::new(name).small())
                .on_hover_text(hint::SIZE);
            let usual = words::usual_kbit(camera, place);
            let mut kbit = offered.kbit.unwrap_or(usual);
            slider(ui, offered.on, &mut kbit, (50, 4000, 10), " kbit/s");
            // Left where it is, a size keeps the usual rate for its height.
            if kbit != usual || offered.kbit.is_some() {
                offered.kbit = Some(kbit);
            }
            ui.end_row();
        }
        let mut every = u32::try_from(lab.key_every.as_secs()).unwrap_or(u32::MAX);
        let what = ("Key frame by itself every", hint::KEY_EVERY);
        dial(ui, what, &mut every, (1, 60, 1), " s");
        lab.key_every = Duration::from_secs(u64::from(every));
        let what = ("Asked key frames apart", hint::KEY_GAP);
        dial(ui, what, &mut lab.key_gap, (0, 90, 1), " frames");
        named(ui, "Coded by", words::ENCODER_HINT);
        egui::ComboBox::from_id_salt("lab-encoder")
            .selected_text(words::encoder_name(lab.encoder))
            .show_ui(ui, |ui| {
                for choice in [Prefer::Hardware, Prefer::Software] {
                    ui.selectable_value(&mut lab.encoder, choice, words::encoder_name(choice));
                }
            });
        ui.end_row();
    });
    ui.label(dim(
        "A size taken off is withdrawn from the meeting; whoever watched it moves to another.",
    ));
}

/// The Lab by itself, as it stands beside the start screen: there is no meeting yet
/// for the other tabs to tell of.
pub fn lab_alone(ui: &mut Ui, own: &Own) {
    ui.set_max_width(ui.available_width());
    heading(ui, "Lab");
    ui.separator();
    lab(ui, own, None);
}

/// The Lab's way to try the wiring: whoever conducts rewires a link, and says whose.
fn lab_wiring(ui: &mut Ui, view: &View, chosen: &mut Chosen) {
    if !fold(ui, Part::LabWiring, "Wiring") {
        return;
    }
    let map = &view.details.map;
    let conducts = map.places.iter().any(|place| place.me && place.conducts);
    ui.horizontal_wrapped(|ui| {
        let asks = [
            (words::REWIRE, words::REWIRE_SAID, Ask::Rewire),
            (words::WIRE_AFRESH, words::WIRE_AFRESH_SAID, Ask::WireAfresh),
            (words::HAND_OVER, words::HAND_OVER_SAID, Ask::HandOver),
        ];
        for (label, said, ask) in asks {
            let button = ui
                .add_enabled(conducts, egui::Button::new(label))
                .on_hover_text(said)
                .on_disabled_hover_text(said);
            if button.clicked() {
                chosen.asked = Some(ask);
            }
        }
    });
    // How many links each is given at most: one fewer or one more at a press.
    if map.link_ceiling > 0 {
        ui.horizontal(|ui| {
            ui.label(words::LINK_CEILING)
                .on_hover_text(words::LINK_CEILING_SAID);
            for (label, to) in [
                ("−", map.link_ceiling.saturating_sub(1)),
                ("+", map.link_ceiling.saturating_add(1)),
            ] {
                let allowed = conducts && (words::FEWEST_LINKS..=words::MOST_LINKS).contains(&to);
                let button = ui
                    .add_enabled(allowed, egui::Button::new(label))
                    .on_hover_text(words::link_ceiling_to(to));
                if button.clicked() {
                    chosen.asked = Some(Ask::LinkCeiling(to));
                }
                if label == "−" {
                    ui.label(number(map.link_ceiling.to_string()));
                }
            }
        });
    }
    // What this machine sends now, and the most it is to: a step down or a step up
    // at a press. Anyone may.
    let sent = view.details.links.iter();
    let using: u64 = sent.map(|link| link.up).sum();
    ui.horizontal(|ui| {
        let now = view.details.upload;
        ui.label(words::UPLOAD).on_hover_text(words::UPLOAD_SAID);
        let (below, above) = words::upload_steps(now, using);
        for (label, to) in [(words::LESS, below), (words::MORE, above)] {
            let said = to.map_or_else(String::new, words::upload_to);
            let button = ui
                .add_enabled(to.is_some(), egui::Button::new(label))
                .on_hover_text(said);
            if let Some(to) = to.filter(|_| button.clicked()) {
                chosen.asked = Some(Ask::Upload(to));
            }
            if label == words::LESS {
                ui.label(number(words::upload_shown(now)));
            }
        }
    });
    ui.label(
        RichText::new(words::upload_using(
            using,
            view.details.upload,
            view.details.room,
        ))
        .small()
        .color(ember::QUIET),
    );
    let mut refusing = chosen.asked_for == AskedFor::Refused;
    let refuse = ui
        .checkbox(&mut refusing, words::REFUSE)
        .on_hover_text(words::REFUSE_SAID);
    if refuse.changed() {
        chosen.asked_for = if refusing {
            AskedFor::Refused
        } else {
            AskedFor::AsUsual
        };
        chosen.asked = Some(Ask::Refuse(refusing));
    }
    if !conducts {
        let why = words::conductor_only(map.conductor());
        ui.label(RichText::new(why).small().color(ember::TEXT));
    } else if let Some(moved) = &view.moved {
        ui.label(RichText::new(moved).small().color(ember::QUIET));
    }
}

/// The numbers that are otherwise fixed in the code, to be changed while the program
/// runs. What is changed is kept from one run to the next, and said to be.
fn lab(ui: &mut Ui, own: &Own, meeting: Option<(&View, &mut Chosen)>) {
    let Some(bench) = &own.bench else {
        ui.label(dim("Nothing can be changed here."));
        return;
    };
    let before = bench.get();
    // At the top, where it is in reach however long the list below grows. What is
    // said stands under it, where it is folded to the room there is: beside the
    // button it would be one long line, and push everything else out of sight.
    let changed = before != Lab::default();
    let back = ui
        .add_enabled(changed, egui::Button::new(words::LAB_BACK))
        .on_hover_text(words::LAB_BACK_SAID)
        .on_disabled_hover_text(words::LAB_BACK_NOTHING);
    let mut lab = if back.clicked() {
        Lab::default()
    } else {
        before
    };
    if changed {
        let said = RichText::new(words::LAB_CHANGED_SAID).small();
        ui.label(said.color(ember::EMBER));
    } else {
        ui.label(dim(words::LAB_KEPT));
    }
    // In a meeting, its wiring can be tried too.
    if let Some((view, chosen)) = meeting {
        lab_wiring(ui, view, chosen);
    }
    lab_sound(ui, &mut lab);
    lab_shown(ui, &mut lab);
    lab_sent(
        ui,
        &mut lab,
        own.size
            .or_else(|| own.drawn.map(|(width, height, _)| (width, height))),
    );
    if lab != before {
        bench.set(lab);
    }
}

/// How much of a plot's width is kept for the numbers of its scale.
const SCALE_WIDTH: f32 = 34.0;

/// One number over the last two minutes: a caption, and under it a line against a scale,
/// with the value under the pointer said beside it. `least` is the least the top of the
/// scale may be, so that a small number is not drawn as a large one.
fn plot(ui: &mut Ui, what: &str, past: &[Option<u32>], least: u32) {
    let top = words::plot_top(past, least);
    ui.label(dim(&words::plot_caption(what, past)));
    let size = Vec2::new(ui.available_width().min(380.0), 44.0);
    let (area, _) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter();
    // A little room above and below, so that a line at either edge is seen whole.
    let field = Rect::from_min_max(
        Pos2::new(area.left() + SCALE_WIDTH, area.top()),
        area.right_bottom(),
    );
    let inner = field.shrink2(Vec2::new(2.0, 4.0));
    painter.rect_filled(field, CornerRadius::same(2), ember::GROUND);
    // The scale: its top, its middle and nought, each with a faint line across.
    let font = FontId::monospace(9.0);
    // The middle of an odd top is not a whole number, and is left unmarked.
    let middle = top.is_multiple_of(2).then_some(top / 2);
    for (share, mark) in [(0.0, Some(top)), (0.5, middle), (1.0, Some(0))] {
        let y = inner.top() + share * inner.height();
        if let Some(mark) = mark {
            painter.text(
                Pos2::new(field.left() - 5.0, y),
                Align2::RIGHT_CENTER,
                mark.to_string(),
                font.clone(),
                ember::QUIET,
            );
        }
        painter.line_segment(
            [Pos2::new(inner.left(), y), Pos2::new(inner.right(), y)],
            Stroke::new(1.0, ember::PANEL),
        );
    }
    let place = |(x, y): (f32, f32)| {
        Pos2::new(
            inner.left() + x * inner.width(),
            inner.top() + y * inner.height(),
        )
    };
    for run in &words::plot_runs(past, top, KEPT) {
        let points: Vec<Pos2> = run.iter().copied().map(place).collect();
        match points.as_slice() {
            [alone] => {
                painter.circle_filled(*alone, 1.5, ember::EMBER);
            }
            _ => {
                painter.line(points, Stroke::new(1.5, ember::EMBER));
            }
        }
    }
    pointed(ui, past, field, inner);
}

/// Under the pointer: a line down the plot, and the value there, written beside the
/// line on whichever side has the room.
fn pointed(ui: &Ui, past: &[Option<u32>], field: Rect, inner: Rect) {
    let found = ui
        .ctx()
        .pointer_hover_pos()
        .filter(|at| field.contains(*at) && ui.rect_contains_pointer(field))
        .and_then(|at| {
            let across = (at.x - inner.left()) / inner.width().max(1.0);
            words::plot_at(past, KEPT, across).map(|found| (at.x, found))
        });
    let Some((x, (value, ago))) = found else {
        return;
    };
    let painter = ui.painter();
    painter.line_segment(
        [Pos2::new(x, inner.top()), Pos2::new(x, inner.bottom())],
        Stroke::new(1.0, ember::QUIET),
    );
    let (anchor, beside) = if x > field.center().x {
        (Align2::RIGHT_TOP, x - 5.0)
    } else {
        (Align2::LEFT_TOP, x + 5.0)
    };
    let words = words::plot_pointed(value, ago);
    let said = painter.layout_no_wrap(words, FontId::monospace(10.0), ember::TEXT);
    let at = anchor.anchor_size(Pos2::new(beside, field.top() + 2.0), said.size());
    painter.rect_filled(at.expand(2.0), CornerRadius::same(2), ember::PANEL);
    painter.galley(at.min, said, ember::TEXT);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dot_is_ringed_for_this_machine_and_filled_for_whoever_conducts_and_may_be_both() {
        let place = |me, conducts| Place {
            name: String::from("Ana"),
            me,
            conducts,
        };
        let mine = Stroke::new(2.0, ember::EMBER);
        assert_eq!(dot_of(&place(true, true)), (ember::TEXT, mine));
        assert_eq!(dot_of(&place(true, false)), (ember::GROUND, mine));
        assert_eq!(dot_of(&place(false, true)), (ember::TEXT, Stroke::NONE));
        let other = Stroke::new(1.5, ember::QUIET);
        assert_eq!(dot_of(&place(false, false)), (ember::PANEL, other));
    }
}
