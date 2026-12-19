//! Sensor thread: polls the keyboard, drives the virtual controller, runs calibration.
//!
//! Protocol (github.com/lavindeep/apex-analog-mapper, MIT): on usage page 0xFFC0,
//! usage 1, write [0, 0xD7, group] padded to 65 bytes and read 64 bytes: fourteen
//! u16 LE raw samples, fourteen filtered ones, eight zero bytes. That read request is
//! the only thing ever sent to the keyboard.

use crate::config::{Config, Output, PerKey, GROUPS, KEY_NAMES, SENSORS_PER_GROUP, SENSOR_COUNT};
use crate::hook;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use vigem_client::{Client, TargetId, XGamepad, Xbox360Wired};
use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL};

const VENDOR: u16 = 0x1038;
/// Full-size Apex Pro and Apex Pro TKL, both 2019. Upstream verified the TKL with the
/// same request; newer models are known not to answer it, so they are never asked.
const PRODUCTS: [u16; 2] = [0x1610, 0x1614];
const MAX_COUNT: u16 = 4095;
const RETRY: Duration = Duration::from_secs(1);

pub type Sample = [u16; SENSOR_COUNT];

/// What the window shows and changes.
pub struct Shared {
    pub cfg: Config,
    pub travel: [f32; 4],
    pub out: Output,
    pub hz: f32,
    pub sensor_error: Option<String>,
    pub pad_error: Option<String>,
    pub calibration: Option<Calibration>,
    /// Set when a calibration finishes, for the window to save.
    pub calibrated: bool,
}

impl Shared {
    pub fn new(cfg: Config) -> Self {
        Self {
            cfg,
            travel: [0.0; 4],
            out: Output::default(),
            hz: 0.0,
            sensor_error: None,
            pad_error: None,
            calibration: None,
            calibrated: false,
        }
    }
}

// ------------------------------------------------------------------ keyboard

struct Keyboard(hidapi::HidDevice);

impl Keyboard {
    fn open() -> Result<Self, String> {
        let api = hidapi::HidApi::new().map_err(|e| e.to_string())?;
        let info = api
            .device_list()
            .find(|d| d.vendor_id() == VENDOR && PRODUCTS.contains(&d.product_id()) && d.usage_page() == 0xFFC0 && d.usage() == 1)
            .ok_or("No supported Apex Pro found. Is it plugged in?")?;
        info.open_device(&api).map(Self).map_err(|e| format!("Couldn't open the keyboard: {e}"))
    }

    fn read_group(&self, group: usize, out: &mut Sample) -> Result<(), String> {
        let mut buf = [0u8; 65];
        // Replies don't say which group they are for, so drop any stray one first.
        while self.0.read_timeout(&mut buf, 0).map_err(|e| e.to_string())? > 0 {}
        let mut req = [0u8; 65];
        req[1] = 0xD7;
        req[2] = group as u8 + 1;
        self.0.write(&req).map_err(|e| e.to_string())?;
        let n = self.0.read_timeout(&mut buf, 150).map_err(|e| e.to_string())?;
        let start = group * SENSORS_PER_GROUP;
        parse_group(&buf[..n], &mut out[start..start + SENSORS_PER_GROUP])
    }
}

fn parse_group(reply: &[u8], out: &mut [u16]) -> Result<(), String> {
    if reply.len() != 64 {
        return Err("The keyboard didn't answer.".into());
    }
    let mut v = [0u16; SENSORS_PER_GROUP];
    for (i, x) in v.iter_mut().enumerate() {
        *x = u16::from_le_bytes([reply[2 * i], reply[2 * i + 1]]);
    }
    if reply[56..].iter().any(|&b| b != 0) || v.iter().any(|&x| x > MAX_COUNT) || v.iter().all(|&x| x == v[0]) {
        return Err("The keyboard sent something other than sensor data.".into());
    }
    out.copy_from_slice(&v);
    Ok(())
}

// ------------------------------------------------------------------ controller

struct Pad(Xbox360Wired<Client>);

impl Pad {
    fn connect() -> Result<Self, String> {
        let client = Client::connect().map_err(|e| format!("ViGEmBus driver not available: {e}"))?;
        let mut target = Xbox360Wired::new(client, TargetId::XBOX360_WIRED);
        target.plugin().map_err(|e| format!("Couldn't create the controller: {e}"))?;
        target.wait_ready().map_err(|e| format!("Controller not ready: {e}"))?;
        std::thread::sleep(Duration::from_millis(300));
        let mut pad = Self(target);
        // The driver starts with junk stick values and drops a first all-zero report,
        // so send a tiny non-zero one before centring.
        pad.0.update(&XGamepad { thumb_rx: 1, ..Default::default() }).map_err(|e| e.to_string())?;
        std::thread::sleep(Duration::from_millis(30));
        pad.send(Output::default())?;
        Ok(pad)
    }

    fn send(&mut self, o: Output) -> Result<(), String> {
        self.0
            .update(&XGamepad {
                thumb_lx: (o.steer * 32767.0).round() as i16,
                right_trigger: (o.throttle * 255.0).round() as u8,
                left_trigger: (o.brake * 255.0).round() as u8,
                ..Default::default()
            })
            .map_err(|e| format!("Controller update failed: {e}"))
    }
}

// ------------------------------------------------------------------ calibration

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Rest,
    Press(usize),
    Hold(usize),
    Release(usize),
    Done,
}

#[derive(Clone, PartialEq)]
pub struct Calibration {
    pub step: Step,
    pub note: Option<String>,
    since: Instant,
    lo: Sample,
    hi: Sample,
    index: [usize; 4],
    peak: u16,
    rest: [i32; 4],
    full: [i32; 4],
}

impl Calibration {
    const MOVED: u16 = 300;
    const REST_TIME: Duration = Duration::from_secs(2);
    const HOLD_TIME: Duration = Duration::from_secs(2);

    pub fn new(now: Instant) -> Self {
        Self {
            step: Step::Rest,
            note: None,
            since: now,
            lo: [u16::MAX; SENSOR_COUNT],
            hi: [0; SENSOR_COUNT],
            index: [0; 4],
            peak: 0,
            rest: [0; 4],
            full: [0; 4],
        }
    }

    pub fn progress(&self, now: Instant) -> f32 {
        let total = match self.step {
            Step::Rest => Self::REST_TIME,
            Step::Hold(_) => Self::HOLD_TIME,
            _ => return 0.0,
        };
        (now.saturating_duration_since(self.since).as_secs_f32() / total.as_secs_f32()).min(1.0)
    }

    pub fn feed(&mut self, s: &Sample, now: Instant) {
        match self.step {
            Step::Rest => {
                for i in 0..SENSOR_COUNT {
                    self.lo[i] = self.lo[i].min(s[i]);
                    self.hi[i] = self.hi[i].max(s[i]);
                }
                if (0..SENSOR_COUNT).any(|i| self.hi[i] - self.lo[i] > Self::MOVED) {
                    *self = Self::new(now);
                    self.note = Some("A key moved, so the measurement started over.".into());
                } else if now - self.since >= Self::REST_TIME {
                    self.note = None;
                    self.step = Step::Press(0);
                }
            }
            Step::Press(k) => {
                let best = (0..SENSOR_COUNT)
                    .filter(|i| !self.index[..k].contains(i))
                    .max_by_key(|&i| s[i].saturating_sub(self.hi[i]))
                    .unwrap_or(0);
                if s[best].saturating_sub(self.hi[best]) > Self::MOVED {
                    self.index[k] = best;
                    self.peak = s[best];
                    self.since = now;
                    self.note = None;
                    self.step = Step::Hold(k);
                }
            }
            Step::Hold(k) => {
                let i = self.index[k];
                self.peak = self.peak.max(s[i]);
                if s[i].saturating_sub(self.hi[i]) < Self::MOVED {
                    self.note = Some(format!("{} was let go too early. Hold it until the bar fills.", KEY_NAMES[k]));
                    self.step = Step::Press(k);
                } else if now - self.since >= Self::HOLD_TIME {
                    self.rest[k] = self.hi[i] as i32;
                    self.full[k] = self.peak as i32;
                    self.step = Step::Release(k);
                }
            }
            Step::Release(k) => {
                let i = self.index[k];
                if s[i].saturating_sub(self.hi[i]) < 100 {
                    self.step = if k == 3 { Step::Done } else { Step::Press(k + 1) };
                }
            }
            Step::Done => {}
        }
    }

    fn apply(&self, cfg: &mut Config) {
        cfg.sensor_index = PerKey::from(self.index);
        cfg.rest = PerKey::from(self.rest);
        cfg.full = PerKey::from(self.full);
    }
}

// ------------------------------------------------------------------ loop

pub fn start(shared: Arc<Mutex<Shared>>) {
    std::thread::Builder::new()
        .name("engine".into())
        .spawn(move || {
            unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) };
            run(shared)
        })
        .expect("start engine thread");
}

fn run(shared: Arc<Mutex<Shared>>) {
    let mut keyboard: Option<Keyboard> = None;
    let mut pad: Option<Pad> = None;
    let mut pad_retry = Instant::now();
    let mut sample: Sample = [0; SENSOR_COUNT];
    let mut smooth = Output::default();
    let mut faults = 0u32;
    let (mut cycles, mut window) = (0u32, Instant::now());

    loop {
        if pad.is_none() && Instant::now() >= pad_retry {
            let result = Pad::connect();
            shared.lock().unwrap().pad_error = result.as_ref().err().cloned();
            pad = result.ok();
            pad_retry = Instant::now() + RETRY;
        }

        let (cfg, calibrating) = {
            let s = shared.lock().unwrap();
            (s.cfg.clone(), s.calibration.is_some())
        };
        let mut wanted = [calibrating; GROUPS];
        for i in cfg.sensor_index.get() {
            wanted[i / SENSORS_PER_GROUP] = true;
        }

        let read = (|| {
            if keyboard.is_none() {
                keyboard = Some(Keyboard::open()?);
            }
            let kb = keyboard.as_ref().unwrap();
            (0..GROUPS).filter(|&g| wanted[g]).try_for_each(|g| kb.read_group(g, &mut sample))
        })();

        if let Err(e) = read {
            // Reopen at once the first time, so a single hiccup isn't felt.
            keyboard = None;
            faults += 1;
            if faults > 1 {
                hook::LIVE.store(false, Relaxed);
                smooth = Output::default();
                if pad.as_mut().is_some_and(|p| p.send(smooth).is_err()) {
                    pad = None;
                }
                let mut s = shared.lock().unwrap();
                s.sensor_error = Some(e);
                s.travel = [0.0; 4];
                s.out = smooth;
                s.hz = 0.0;
                drop(s);
                std::thread::sleep(RETRY);
            }
            continue;
        }
        faults = 0;

        let index = cfg.sensor_index.get();
        let travel: [f32; 4] = std::array::from_fn(|k| cfg.travel(k, sample[index[k]]));
        let idle = hook::PAUSED.load(Relaxed) || calibrating;
        if idle {
            smooth = Output::default();
        } else {
            let target = cfg.map(travel);
            let a = cfg.smoothing;
            let mix = |old: f32, new: f32| if (old - new).abs() < 0.002 { new } else { a * old + (1.0 - a) * new };
            smooth = Output {
                steer: mix(smooth.steer, target.steer),
                throttle: mix(smooth.throttle, target.throttle),
                brake: mix(smooth.brake, target.brake),
            };
        }

        if let Some(Err(e)) = pad.as_mut().map(|p| p.send(smooth)) {
            pad = None;
            pad_retry = Instant::now() + RETRY;
            shared.lock().unwrap().pad_error = Some(e);
        }
        hook::LIVE.store(pad.is_some() && !calibrating, Relaxed);

        cycles += 1;
        let now = Instant::now();
        {
            let mut guard = shared.lock().unwrap();
            let s = &mut *guard;
            s.sensor_error = None;
            s.travel = travel;
            s.out = smooth;
            if now - window >= Duration::from_millis(500) {
                s.hz = cycles as f32 / (now - window).as_secs_f32();
                (cycles, window) = (0, now);
            }
            // `calibrating` guards against feeding a sample that lacks some groups.
            if let (true, Some(c)) = (calibrating, s.calibration.as_mut()) {
                c.feed(&sample, now);
                if c.step == Step::Done {
                    c.apply(&mut s.cfg);
                    s.calibration = None;
                    s.calibrated = true;
                }
            }
        }
        if idle && !calibrating {
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_only_sensor_replies() {
        let mut r = [0u8; 64];
        let mut out = [0u16; 14];
        assert!(parse_group(&r, &mut out).is_err());
        for i in 0..14 {
            r[2 * i..2 * i + 2].copy_from_slice(&(900 + i as u16).to_le_bytes());
        }
        parse_group(&r, &mut out).unwrap();
        assert_eq!(out[13], 913);
        assert!(parse_group(&r[..10], &mut out).is_err());
        r[60] = 1;
        assert!(parse_group(&r, &mut out).is_err());
    }

    #[test]
    fn calibration_finds_keys_and_handles_mistakes() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let rest: Sample = [900; SENSOR_COUNT];
        let with = |i: usize, v: u16| {
            let mut s = rest;
            s[i] = v;
            s
        };
        let mut c = Calibration::new(t0);
        c.feed(&rest, at(0));
        c.feed(&with(5, 2000), at(500)); // touched a key: starts over
        assert_eq!(c.step, Step::Rest);
        assert!(c.note.is_some());
        c.feed(&rest, at(600));
        c.feed(&rest, at(2600));
        assert_eq!(c.step, Step::Press(0));
        let mut t = 3000;
        c.feed(&with(16, 2500), at(t));
        c.feed(&rest, at(t + 100)); // let go early
        assert_eq!(c.step, Step::Press(0));
        for (k, i) in [16, 29, 30, 31].into_iter().enumerate() {
            t += 5000;
            c.feed(&with(i, 2500), at(t));
            assert_eq!(c.step, Step::Hold(k));
            c.feed(&with(i, 4000), at(t + 1000));
            c.feed(&with(i, 3990), at(t + 2000));
            assert_eq!(c.step, Step::Release(k));
            c.feed(&rest, at(t + 2200));
        }
        assert_eq!(c.step, Step::Done);
        let mut cfg = Config::default();
        c.apply(&mut cfg);
        assert_eq!(cfg.sensor_index.get(), [16, 29, 30, 31]);
        assert_eq!(cfg.rest.get(), [900; 4]);
        assert_eq!(cfg.full.get(), [4000; 4]);
    }
}
