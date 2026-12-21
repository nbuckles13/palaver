//! What is kept from one run to the next: the name, the devices, and whether one
//! comes in muted or without a picture.
//!
//! One small file of `key = value` lines, in the place each system keeps such things
//! for one user on one machine. A file that is missing, or cannot be read, or says
//! something not understood, is no trouble: what it does not say is as usual.

use crate::folds::Turned;
use crate::lab::Lab;
use crate::words::System;
use std::io;
use std::path::{Path, PathBuf};

/// What is kept.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Kept {
    /// The name the others see.
    pub name: String,
    /// The microphone, the speaker and the camera, by the system's names for them:
    /// `None` for whichever the system gives.
    pub microphone: Option<String>,
    pub speaker: Option<String>,
    pub camera: Option<String>,
    /// Whether a moving pattern stands in for the camera.
    pub pattern: bool,
    /// Whether one comes into a meeting muted, and with the camera off.
    pub muted: bool,
    pub camera_off: bool,
    /// What the Lab tab changes. Only what differs from the usual is written.
    pub lab: Lab,
    /// The parts of the details opened or folded away, where not as at first.
    pub folds: Turned,
}

/// A name as a line can hold it: on one line, with nothing around it.
fn on_a_line(text: &str) -> String {
    text.replace(['\r', '\n'], " ").trim().to_owned()
}

impl Kept {
    /// What `text` says, line by line. What it does not say, or says in a way not
    /// understood, is as usual.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let mut kept = Self::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            let named = (!value.is_empty()).then(|| value.to_owned());
            let key = key.trim();
            if let Some(name) = key.strip_prefix("lab ") {
                kept.lab.hear(name.trim(), value);
                continue;
            }
            match key {
                "name" => value.clone_into(&mut kept.name),
                "microphone" => kept.microphone = named,
                "speaker" => kept.speaker = named,
                "camera" => kept.camera = named,
                "pattern" => kept.pattern = value == "yes",
                "muted" => kept.muted = value == "yes",
                "camera off" => kept.camera_off = value == "yes",
                "folds turned" => kept.folds = Turned::parse(value),
                _ => {}
            }
        }
        kept
    }

    /// The lines that say this, for [`Kept::parse`] to read again.
    #[must_use]
    pub fn written(&self) -> String {
        let named = |name: &Option<String>| name.as_deref().map(on_a_line).unwrap_or_default();
        let yes = |so: bool| if so { "yes" } else { "no" };
        let mut written = format!(
            "name = {}\nmicrophone = {}\nspeaker = {}\ncamera = {}\npattern = {}\nmuted = {}\ncamera off = {}\n",
            on_a_line(&self.name),
            named(&self.microphone),
            named(&self.speaker),
            named(&self.camera),
            yes(self.pattern),
            yes(self.muted),
            yes(self.camera_off),
        );
        // Of the Lab, only what is not as usual: what the usual is may change.
        let usual = Lab::default().said();
        let lab = self.lab.said().into_iter().zip(usual);
        let lab = lab
            .filter(|(said, usual)| said != usual)
            .map(|((name, value), _)| format!("lab {name} = {value}\n"));
        written.extend(lab);
        if !self.folds.is_empty() {
            written.push_str("folds turned = ");
            written.push_str(&self.folds.written());
            written.push('\n');
        }
        written
    }

    /// What the file at `path` says; as usual, where there is none to read.
    #[must_use]
    pub fn read(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .map(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    /// Put this in the file at `path`, making the folder it is in where there is
    /// none. Written beside it and moved over it, so that a file is never left half
    /// written.
    ///
    /// # Errors
    ///
    /// When the folder cannot be made, or the file written or moved.
    pub fn write(&self, path: &Path) -> io::Result<()> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let beside = path.with_extension("new");
        std::fs::write(&beside, self.written())?;
        std::fs::rename(&beside, path)
    }
}

/// Where the file is kept on `system`, given what its environment says under each
/// name (`var`): `None` where the environment names no place for it.
#[must_use]
pub fn place(system: System, var: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let set = |name: &str| {
        var(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let folder = match system {
        System::Windows => set("LOCALAPPDATA")?.join("Palaver"),
        System::Mac => set("HOME")?
            .join("Library")
            .join("Application Support")
            .join("Palaver"),
        System::Other => set("XDG_CONFIG_HOME")
            .or_else(|| set("HOME").map(|home| home.join(".config")))?
            .join("palaver"),
    };
    Some(folder.join("settings.txt"))
}

/// Where the file is kept on this machine.
#[must_use]
pub fn place_here() -> Option<PathBuf> {
    place(System::HERE, |name| std::env::var(name).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_written_is_read_again_the_same() {
        let kept = Kept {
            name: String::from("Ana = the first"),
            microphone: Some(String::from("Headset (USB) = left")),
            speaker: None,
            camera: Some(String::from("Brio 101")),
            pattern: true,
            muted: true,
            camera_off: false,
            lab: Lab::default(),
            folds: Turned::parse("map, changes"),
        };
        assert_eq!(Kept::parse(&kept.written()), kept);
        assert!(!kept.written().contains("lab "));
        assert_eq!(Kept::parse(&Kept::default().written()), Kept::default());
    }

    #[test]
    fn what_is_not_understood_is_passed_over() {
        let text = "nonsense\nname=  Ana \nvolume = 11\nmuted = perhaps\ncamera off = yes\n";
        let kept = Kept::parse(text);
        assert_eq!(kept.name, "Ana");
        assert!(kept.camera_off && !kept.muted);
        assert_eq!(kept.microphone, None);
    }

    #[test]
    fn a_name_is_kept_on_one_line() {
        let kept = Kept {
            name: String::from("Ana\nmuted = yes"),
            ..Kept::default()
        };
        let read = Kept::parse(&kept.written());
        assert_eq!(read.name, "Ana muted = yes");
        assert!(!read.muted);
    }

    #[test]
    fn each_system_keeps_it_in_its_own_place() {
        let env = |name: &str| match name {
            "LOCALAPPDATA" => Some(String::from("C:/Users/ana/AppData/Local")),
            "HOME" => Some(String::from("/home/ana")),
            _ => None,
        };
        let at = |system| place(system, env).map(|path| path.to_string_lossy().replace('\\', "/"));
        assert_eq!(
            at(System::Windows).as_deref(),
            Some("C:/Users/ana/AppData/Local/Palaver/settings.txt")
        );
        assert_eq!(
            at(System::Mac).as_deref(),
            Some("/home/ana/Library/Application Support/Palaver/settings.txt")
        );
        assert_eq!(
            at(System::Other).as_deref(),
            Some("/home/ana/.config/palaver/settings.txt")
        );
        let said = |name: &str| (name == "XDG_CONFIG_HOME").then(|| String::from("/etc/ana"));
        let other =
            place(System::Other, said).map(|path| path.to_string_lossy().replace('\\', "/"));
        assert_eq!(other.as_deref(), Some("/etc/ana/palaver/settings.txt"));
        assert_eq!(place(System::Windows, |_| None), None);
    }

    #[test]
    fn of_the_lab_what_is_not_as_usual_is_kept_and_what_is_out_of_range_is_brought_in() {
        let mut kept = Kept::default();
        kept.lab.tuning.noise = Some(palaver_media::process::NoiseStrength::High);
        kept.lab.tuning.floor_frames = 3;
        kept.lab.largest = Some(360);
        kept.lab.steady = false;
        kept.lab.hold = std::time::Duration::from_millis(1500);
        kept.lab.encoder = palaver_media::video::Prefer::Software;
        kept.lab.sizes[1].on = false;
        kept.lab.sizes[2].kbit = Some(90);
        let written = kept.written();
        assert_eq!(written.matches("lab ").count(), 8, "{written}");
        assert!(written.contains("lab noise = high\n"));
        assert!(written.contains("lab half = off usual\n"));
        assert_eq!(Kept::parse(&written), kept);
        // By hand, a number may be anything: it is brought within what the tab allows,
        // and what is not a number changes nothing.
        let read =
            Kept::parse("lab speaker lead ms = 5\nlab key gap frames = many\nlab quarter = on 9\n");
        assert_eq!(read.lab.tuning.lead_ms, 10);
        assert_eq!(read.lab.key_gap, Lab::default().key_gap);
        assert_eq!(read.lab.sizes[2].kbit, Some(50));
    }
}
