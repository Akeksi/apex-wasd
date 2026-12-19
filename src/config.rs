//! Settings and the sensor-to-controller maths. `config.json` sits next to the exe.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const SENSORS_PER_GROUP: usize = 14;
pub const GROUPS: usize = 5;
pub const SENSOR_COUNT: usize = SENSORS_PER_GROUP * GROUPS;

/// Key order used for every `[T; 4]` in the program.
pub const KEY_NAMES: [&str; 4] = ["W", "A", "S", "D"];
pub const W: usize = 0;
pub const A: usize = 1;
pub const S: usize = 2;
pub const D: usize = 3;

/// Pause keys on offer: name in config.json, label, virtual key code.
pub const PAUSE_KEYS: [(&str, &str, u32); 16] = [
    ("f1", "F1", 0x70),
    ("f2", "F2", 0x71),
    ("f3", "F3", 0x72),
    ("f4", "F4", 0x73),
    ("f5", "F5", 0x74),
    ("f6", "F6", 0x75),
    ("f7", "F7", 0x76),
    ("f8", "F8", 0x77),
    ("f9", "F9", 0x78),
    ("f10", "F10", 0x79),
    ("f11", "F11", 0x7A),
    ("f12", "F12", 0x7B),
    ("pause", "Pause", 0x13),
    ("scroll lock", "Scroll Lock", 0x91),
    ("home", "Home", 0x24),
    ("end", "End", 0x23),
];

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub struct PerKey<T> {
    pub w: T,
    pub a: T,
    pub s: T,
    pub d: T,
}

impl<T: Copy> PerKey<T> {
    pub fn get(&self) -> [T; 4] {
        [self.w, self.a, self.s, self.d]
    }
    pub fn from(v: [T; 4]) -> Self {
        Self { w: v[W], a: v[A], s: v[S], d: v[D] }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Gamma {
    pub steer: f32,
    pub throttle: f32,
    pub brake: f32,
}

impl Default for Gamma {
    fn default() -> Self {
        Self { steer: 1.0, throttle: 1.0, brake: 1.0 }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub sensor_index: PerKey<usize>,
    /// Raw counts at rest and fully pressed, from calibration.
    pub rest: PerKey<i32>,
    pub full: PerKey<i32>,
    /// Share of the sensor range ignored at the top and at the bottom of the press.
    pub deadzone: f32,
    pub top_saturation: f32,
    /// travel ~ reading ^ this; the sensor barely changes early in the press.
    pub sensor_exponent: f32,
    pub gamma: Gamma,
    pub steer_antideadzone: f32,
    pub smoothing: f32,
    pub toggle_key: String,
    pub block_digital_wasd: bool,
    pub sound: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            sensor_index: PerKey::from([16, 29, 30, 31]),
            rest: PerKey::from([960; 4]),
            full: PerKey::from([4000; 4]),
            deadzone: 0.02,
            top_saturation: 0.04,
            sensor_exponent: 0.59,
            gamma: Gamma::default(),
            steer_antideadzone: 0.0,
            smoothing: 0.0,
            toggle_key: "f8".into(),
            block_digital_wasd: true,
            sound: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Output {
    pub steer: f32,
    pub throttle: f32,
    pub brake: f32,
}

impl Config {
    pub fn path() -> PathBuf {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("config.json")))
            .unwrap_or_else(|| "config.json".into())
    }

    /// Returns the settings and, if something was wrong with the file, a message.
    pub fn load() -> (Self, Option<String>) {
        let path = Self::path();
        let Ok(text) = std::fs::read_to_string(&path) else {
            return (Self::default(), Some("Not calibrated yet. Press Calibrate to set up your keys.".into()));
        };
        match serde_json::from_str::<Config>(&text) {
            Ok(cfg) => (cfg.sanitised(), None),
            Err(e) => {
                let _ = std::fs::write(path.with_file_name("config.bad.json"), text);
                (Self::default(), Some(format!("config.json couldn't be read ({e}). Using defaults; the old file is kept as config.bad.json.")))
            }
        }
    }

    pub fn save(&self) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(Self::path(), text + "\n").map_err(|e| format!("Couldn't save settings: {e}"))
    }

    fn sanitised(mut self) -> Self {
        let d = Self::default();
        if self.sensor_index.get().iter().any(|&i| i >= SENSOR_COUNT) {
            self.sensor_index = d.sensor_index;
        }
        self.deadzone = self.deadzone.clamp(0.0, 0.4);
        self.top_saturation = self.top_saturation.clamp(0.0, 0.4);
        self.sensor_exponent = self.sensor_exponent.clamp(0.2, 2.0);
        self.smoothing = self.smoothing.clamp(0.0, 0.95);
        self.steer_antideadzone = self.steer_antideadzone.clamp(0.0, 0.5);
        for g in [&mut self.gamma.steer, &mut self.gamma.throttle, &mut self.gamma.brake] {
            *g = g.clamp(0.25, 4.0);
        }
        self.toggle_key = self.toggle_key.to_lowercase();
        if !PAUSE_KEYS.iter().any(|k| k.0 == self.toggle_key) {
            self.toggle_key = d.toggle_key;
        }
        self
    }

    pub fn pause_key(&self) -> (&'static str, u32) {
        PAUSE_KEYS.iter().find(|k| k.0 == self.toggle_key).map_or(("F8", 0x77), |k| (k.1, k.2))
    }

    /// Estimated key travel 0..1.
    pub fn travel(&self, key: usize, raw: u16) -> f32 {
        let (rest, full) = (self.rest.get()[key], self.full.get()[key]);
        let x = (raw as i32 - rest) as f32 / (full - rest).max(1) as f32;
        let x = (x - self.deadzone) / (1.0 - self.deadzone - self.top_saturation);
        x.clamp(0.0, 1.0).powf(self.sensor_exponent)
    }

    pub fn map(&self, t: [f32; 4]) -> Output {
        let g = self.gamma;
        let mut steer = t[D].powf(g.steer) - t[A].powf(g.steer);
        if steer != 0.0 {
            let ad = self.steer_antideadzone;
            steer = (ad + (1.0 - ad) * steer.abs()).copysign(steer);
        }
        Output { steer, throttle: t[W].powf(g.throttle), brake: t[S].powf(g.brake) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_python_config() {
        let json = r#"{"sensor_index":{"W":16,"A":29,"S":30,"D":31},"rest":{"W":923,"A":895,"S":929,"D":945},
            "full":{"W":4095,"A":3712,"S":4095,"D":4095},"gamma":{"steer":1.0,"throttle":1.0,"brake":1.0},"toggle_key":"f8"}"#;
        let c: Config = serde_json::from_str(json).unwrap();
        assert_eq!(c.rest.get(), [923, 895, 929, 945]);
        assert_eq!(c.full.a, 3712);
        assert_eq!(c.pause_key().1, 0x77);
        let again: Config = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(c, again);
    }

    #[test]
    fn maps_rest_half_and_full() {
        let c = Config::default();
        assert_eq!(c.travel(W, 960), 0.0);
        assert_eq!(c.travel(W, 4095), 1.0);
        let half = 960.0 + 0.5f32.powf(1.0 / 0.59) * 3040.0;
        assert!((c.travel(W, half as u16) - 0.5).abs() < 0.03);
        assert_eq!(c.map([0.0, 1.0, 0.0, 0.0]).steer, -1.0);
        assert_eq!(c.map([0.0, 0.0, 0.0, 1.0]).steer, 1.0);
        assert_eq!(c.map([1.0, 1.0, 0.5, 1.0]), Output { steer: 0.0, throttle: 1.0, brake: 0.5 });
    }

    #[test]
    fn bad_values_are_repaired() {
        let c = Config { toggle_key: "w".into(), sensor_index: PerKey::from([99; 4]), smoothing: 7.0, ..Config::default() }.sanitised();
        assert_eq!(c.toggle_key, "f8");
        assert_eq!(c.sensor_index.w, 16);
        assert!(c.smoothing < 1.0);
    }
}
