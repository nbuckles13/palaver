//! The parts of the details that fold away, and which of them are not as they are
//! at first.

use eframe::egui;
use std::collections::BTreeSet;

/// A part of a page of the details: a heading, and what is under it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Part {
    Sound,
    Spoken,
    Voices,
    VoicePlots,
    Sent,
    WaysSent,
    WaysWatched,
    WaysPassed,
    Shown,
    PicturePlots,
    LocalNetwork,
    Map,
    Changes,
    Links,
    LinkPlots,
    MeetingLinks,
    Devices,
    KeepingUp,
    LoadPlots,
    LabWiring,
    LabSound,
    LabShown,
    LabSent,
}

impl Part {
    pub const ALL: [Self; 23] = [
        Self::Sound,
        Self::Spoken,
        Self::Voices,
        Self::VoicePlots,
        Self::Sent,
        Self::WaysSent,
        Self::WaysWatched,
        Self::WaysPassed,
        Self::Shown,
        Self::PicturePlots,
        Self::LocalNetwork,
        Self::Map,
        Self::Changes,
        Self::Links,
        Self::LinkPlots,
        Self::MeetingLinks,
        Self::Devices,
        Self::KeepingUp,
        Self::LoadPlots,
        Self::LabWiring,
        Self::LabSound,
        Self::LabShown,
        Self::LabSent,
    ];

    /// The name it is kept by, which is not what is shown and so need not change
    /// when that does.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Sound => "sound",
            Self::Spoken => "spoken",
            Self::Voices => "voices",
            Self::VoicePlots => "voice plots",
            Self::Sent => "sent",
            Self::WaysSent => "ways sent",
            Self::WaysWatched => "ways watched",
            Self::WaysPassed => "ways passed",
            Self::Shown => "shown",
            Self::PicturePlots => "picture plots",
            Self::LocalNetwork => "local network",
            Self::Map => "map",
            Self::Changes => "changes",
            Self::Links => "links",
            Self::LinkPlots => "link plots",
            Self::MeetingLinks => "meeting links",
            Self::Devices => "devices",
            Self::KeepingUp => "keeping up",
            Self::LoadPlots => "load plots",
            Self::LabWiring => "lab wiring",
            Self::LabSound => "lab sound",
            Self::LabShown => "lab shown",
            Self::LabSent => "lab sent",
        }
    }

    /// Whether it is open until someone folds it away: what a page is opened for
    /// is, and what is looked at now and then is not.
    #[must_use]
    pub const fn open_at_first(self) -> bool {
        !matches!(
            self,
            Self::VoicePlots
                | Self::WaysSent
                | Self::WaysWatched
                | Self::WaysPassed
                | Self::PicturePlots
                | Self::Changes
                | Self::LinkPlots
                | Self::MeetingLinks
                | Self::LoadPlots
                | Self::LabShown
                | Self::LabSent
        )
    }
}

/// The parts that are not as they are at first: opened, or folded away.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Turned(BTreeSet<Part>);

impl Turned {
    #[must_use]
    pub fn is_open(&self, part: Part) -> bool {
        part.open_at_first() != self.0.contains(&part)
    }

    /// Fold `part` away if it is open, and open it if it is not.
    pub fn turn(&mut self, part: Part) {
        if !self.0.remove(&part) {
            self.0.insert(part);
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Their names on one line, for [`Turned::parse`] to read again.
    #[must_use]
    pub fn written(&self) -> String {
        let names: Vec<&str> = self.0.iter().map(|part| part.name()).collect();
        names.join(", ")
    }

    /// What `text` names. A name not known is passed over: it may be a later
    /// program's.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let named = text.split(',').map(str::trim);
        let parts = named.filter_map(|name| Part::ALL.into_iter().find(|part| part.name() == name));
        Self(parts.collect())
    }
}

fn place() -> egui::Id {
    egui::Id::unique("details-folds")
}

/// Have the window start with `turned`, as it was kept.
pub fn seed(context: &egui::Context, turned: Turned) {
    context.data_mut(|data| data.insert_temp(place(), turned));
}

/// Which parts are turned as the window stands.
#[must_use]
pub fn now(context: &egui::Context) -> Turned {
    context.data(|data| data.get_temp(place()).unwrap_or_default())
}

/// Whether `part` is open.
#[must_use]
pub fn is_open(context: &egui::Context, part: Part) -> bool {
    now(context).is_open(part)
}

/// Fold `part` away, or open it.
pub fn turn(context: &egui::Context, part: Part) {
    let mut turned = now(context);
    turned.turn(part);
    seed(context, turned);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_part_has_a_name_of_its_own_and_what_is_turned_is_read_again_the_same() {
        let names: BTreeSet<&str> = Part::ALL.into_iter().map(Part::name).collect();
        assert_eq!(names.len(), Part::ALL.len());
        let mut turned = Turned::default();
        assert!(turned.is_open(Part::Map) && !turned.is_open(Part::Changes));
        turned.turn(Part::Map);
        turned.turn(Part::Changes);
        assert!(!turned.is_open(Part::Map) && turned.is_open(Part::Changes));
        assert_eq!(turned.written(), "map, changes");
        assert_eq!(Turned::parse("changes, something new,map"), turned);
        turned.turn(Part::Map);
        turned.turn(Part::Changes);
        assert!(turned.is_empty() && Turned::parse("") == turned);
    }
}
