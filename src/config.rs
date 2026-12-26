//! Settings, and where each light section sits around the screen.
use serde::{Deserialize, Serialize};
use std::{fs, io, path::PathBuf};

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub enum Placement {
    /// Two bars, one standing on each side of the screen.
    Beside,
    /// Lying below the screen, from left to right.
    Below,
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub enum Processing {
    Gpu,
    Cpu,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct LightId {
    pub ip: String,
    pub model: String,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub on: bool,
    pub light: Option<LightId>,
    pub placement: Placement,
    /// `spots[section]` is the place of that section, see `zone`.
    pub spots: Vec<usize>,
    /// None = primary monitor.
    pub monitor: Option<String>,
    pub brightness: u8,
    /// 0 = instant, towards 1 = slower and calmer.
    pub smoothness: f32,
    pub color_boost: f32,
    pub fps: u32,
    pub processing: Processing,
    pub efficiency_cores: bool,
    /// Seconds with nothing on screen before the lights are let go, 0 = never.
    pub release_after: u32,
    /// Home Assistant webhook address, empty = none.
    pub home_assistant: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            on: false,
            light: None,
            placement: Placement::Beside,
            spots: Vec::new(),
            monitor: None,
            brightness: 90,
            smoothness: 0.5,
            color_boost: 1.3,
            fps: 30,
            processing: Processing::Gpu,
            efficiency_cores: true,
            release_after: 15,
            home_assistant: String::new(),
        }
    }
}

/// The program is portable: its settings file lives next to it.
fn path() -> PathBuf {
    std::env::current_exe().unwrap_or_default().with_file_name("goviaty.json")
}

impl Config {
    /// An unreadable file is set aside, never overwritten.
    pub fn load() -> Self {
        let Ok(text) = fs::read_to_string(path()) else { return Self::default() };
        serde_json::from_str::<Self>(&text).map(Self::checked).unwrap_or_else(|_| {
            let _ = fs::rename(path(), path().with_extension("broken.json"));
            Self::default()
        })
    }

    pub fn save(&self) -> io::Result<()> {
        let temporary = path().with_extension("json.new");
        fs::write(&temporary, serde_json::to_string_pretty(self)?)?;
        fs::rename(temporary, path())
    }

    /// Bring values from a file or another process into range.
    pub fn checked(mut self) -> Self {
        self.brightness = self.brightness.clamp(1, 100);
        self.smoothness = self.smoothness.clamp(0.0, 0.95);
        self.color_boost = self.color_boost.clamp(1.0, 2.5);
        self.fps = self.fps.clamp(5, 60);
        let count = self.spots.len();
        if count > crate::lights::MAX_SECTIONS || self.spots.iter().any(|&spot| spot >= count) {
            self.spots.clear();
        }
        self
    }

    pub fn is_set_up(&self) -> bool {
        self.light.is_some() && !self.spots.is_empty()
    }

    pub fn zones(&self) -> Vec<Zone> {
        self.spots.iter().map(|&spot| zone(self.placement, spot, self.spots.len())).collect()
    }
}

/// Part of the screen, as fractions of its size.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Zone {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// The part of the screen a spot follows. Beside: the left bar from bottom to
/// top, then the right bar from bottom to top. Below: from left to right.
pub fn zone(placement: Placement, spot: usize, count: usize) -> Zone {
    match placement {
        Placement::Below => {
            let w = 1.0 / count as f32;
            Zone { x: spot as f32 * w, y: 0.6, w, h: 0.4 }
        }
        Placement::Beside => {
            let left = count.div_ceil(2);
            let (x, place, in_bar) = if spot < left { (0.0, spot, left) } else { (0.75, spot - left, count - left) };
            let h = 1.0 / in_bar as f32;
            Zone { x, y: 1.0 - (place + 1) as f32 * h, w: 0.25, h }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beside_goes_up_the_left_bar_then_up_the_right() {
        let zones: Vec<_> = (0..6).map(|spot| zone(Placement::Beside, spot, 6)).collect();
        assert_eq!((zones[0].x, zones[3].x), (0.0, 0.75));
        assert!(zones[0].y > zones[1].y && zones[1].y > zones[2].y && zones[2].y.abs() < 1e-6);
        assert!(zones[3].y > zones[5].y);
    }

    #[test]
    fn bad_values_are_corrected() {
        let config = Config { fps: 9999, brightness: 0, spots: vec![0, 7], ..Config::default() }.checked();
        assert_eq!((config.fps, config.brightness, config.is_set_up()), (60, 1, false));
        let old_file: Config = serde_json::from_str(r#"{"fps": 20, "from_the_future": 1}"#).unwrap();
        assert_eq!((old_file.fps, old_file.release_after), (20, 15));
    }
}
