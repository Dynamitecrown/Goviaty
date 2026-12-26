//! The background work: screen to lights, and letting go when nothing is shown.
use crate::{
    capture::Capture,
    config::Config,
    home_assistant::HomeAssistant,
    lights::{Light, Rgb},
    system,
};
use serde::{Deserialize, Serialize};
use std::{
    sync::{Arc, Condvar, Mutex, MutexGuard},
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// Resend the colours this often while the picture stands still.
const RESEND: Duration = Duration::from_millis(500);
/// The setup window repeats its request; without it the test light ends.
const IDENTIFY_FOR: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, PartialEq, Debug, Default, Serialize, Deserialize)]
pub enum State {
    #[default]
    Off,
    NotSetUp,
    Syncing,
    /// Nothing on screen, others may use the lights.
    Released,
    NoNetwork,
}

/// Light up one section during setup.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Identify {
    pub ip: String,
    pub sections: usize,
    pub section: usize,
}

#[derive(Default)]
struct Shared {
    config: Config,
    state: State,
    colors: Vec<Rgb>,
    identify: Option<(Identify, Instant)>,
    quit: bool,
}

#[derive(Clone, Default)]
struct Handle(Arc<(Mutex<Shared>, Condvar)>);

impl Handle {
    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.0.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn change(&self, change: impl FnOnce(&mut Shared)) {
        change(&mut self.lock());
        self.0.1.notify_all();
    }

    /// Sleep, but wake up at once if something was changed.
    fn wait(&self, time: Duration) {
        let _ = self.0.1.wait_timeout(self.lock(), time);
    }
}

pub struct Engine {
    shared: Handle,
    thread: Option<JoinHandle<()>>,
}

impl Engine {
    pub fn start(config: Config) -> Self {
        let shared = Handle::default();
        shared.lock().config = config;
        let thread = std::thread::spawn({
            let shared = shared.clone();
            move || Worker::new(shared).run()
        });
        Self { shared, thread: Some(thread) }
    }

    pub fn config(&self) -> Config {
        self.shared.lock().config.clone()
    }

    pub fn set_config(&self, config: Config) {
        self.shared.change(|shared| {
            shared.config = config;
            // Setup is finished: do not wait for the test light to time out.
            shared.identify = None;
        });
    }

    pub fn identify(&self, request: Identify) {
        self.shared.change(|shared| shared.identify = Some((request, Instant::now())));
    }

    pub fn status(&self) -> (State, Vec<Rgb>) {
        let shared = self.shared.lock();
        (shared.state, shared.colors.clone())
    }
}

impl Drop for Engine {
    /// Let go of the lights before the program ends.
    fn drop(&mut self) {
        self.shared.change(|shared| shared.quit = true);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Worker {
    shared: Handle,
    home_assistant: HomeAssistant,
    capture: Option<Capture>,
    /// The light while we are using it.
    light: Option<Light>,
    sent_brightness: u8,
    /// Colours of the last picture, and the smoothed ones on their way there.
    goal: Vec<Rgb>,
    shown: Vec<Rgb>,
    blank: bool,
    blank_since: Option<Instant>,
    last_sent: Instant,
}

impl Worker {
    fn new(shared: Handle) -> Self {
        Self {
            shared,
            home_assistant: HomeAssistant::new(),
            capture: None,
            light: None,
            sent_brightness: 0,
            goal: Vec::new(),
            shown: Vec::new(),
            blank: false,
            blank_since: None,
            last_sent: Instant::now(),
        }
    }

    fn run(mut self) {
        let mut previous = Config::default();
        let mut cores = None;
        loop {
            let (config, identify, quit) = {
                let shared = self.shared.lock();
                let identify = shared.identify.as_ref().filter(|(_, at)| at.elapsed() < IDENTIFY_FOR);
                (shared.config.clone(), identify.map(|(request, _)| request.clone()), shared.quit)
            };
            if quit {
                break;
            }
            if cores != Some(config.efficiency_cores) {
                system::use_efficiency_cores(config.efficiency_cores);
                cores = Some(config.efficiency_cores);
            }
            if (&config.monitor, config.processing, config.zones()) != (&previous.monitor, previous.processing, previous.zones()) {
                self.forget_picture();
            }
            previous = config.clone();

            if let Some(request) = identify {
                self.show_one_section(&request);
            } else if !config.on || !config.is_set_up() {
                self.forget_picture();
                self.let_go(&config, if config.is_set_up() { State::Off } else { State::NotSetUp });
                self.shared.wait(Duration::from_secs(3600));
            } else {
                self.follow_screen(&config);
            }
        }
        self.let_go(&previous, State::Off);
    }

    fn forget_picture(&mut self) {
        self.capture = None;
        self.goal.clear();
        self.shown.clear();
        self.blank = false;
        self.blank_since = None;
    }

    fn set_state(&self, state: State, colors: &[Rgb]) {
        let mut shared = self.shared.lock();
        shared.state = state;
        shared.colors.clear();
        shared.colors.extend_from_slice(colors);
    }

    /// Take over the light if we do not have it yet.
    fn take(&mut self, ip: &str, brightness: u8) -> Option<&mut Light> {
        if self.light.as_ref().is_none_or(|light| light.ip() != ip) {
            if let Some(mut other) = self.light.take() {
                other.release();
            }
            let mut light = Light::new(ip).ok()?;
            light.turn_on(brightness);
            self.sent_brightness = brightness;
            self.light = Some(light);
        }
        let light = self.light.as_mut()?;
        if self.sent_brightness != brightness {
            light.brightness(brightness);
            self.sent_brightness = brightness;
        }
        Some(light)
    }

    fn let_go(&mut self, config: &Config, state: State) {
        if let Some(mut light) = self.light.take() {
            light.release();
        }
        self.home_assistant.report(&config.home_assistant, false);
        self.set_state(state, &[]);
    }

    fn show_one_section(&mut self, request: &Identify) {
        self.forget_picture();
        let mut colors = vec![[0.0; 3]; request.sections];
        if let Some(color) = colors.get_mut(request.section) {
            *color = [255.0, 190.0, 90.0];
        }
        if let Some(light) = self.take(&request.ip, 100) {
            light.show(&colors);
        }
        self.shared.wait(Duration::from_millis(300));
    }

    fn follow_screen(&mut self, config: &Config) {
        let start = Instant::now();
        let frame = Duration::from_secs(1) / config.fps;
        let moving = self.light.is_some() && differ(&self.shown, &self.goal);

        // A locked screen, a missing monitor or a new resolution: open it again below.
        let mut unavailable = false;
        if self.capture.is_none() {
            self.capture = Capture::new(config.monitor.as_deref(), config.processing, &config.zones()).ok().flatten();
        }
        let wait = if moving { frame.as_millis() as u32 } else { 100 };
        let picture = match self.capture.as_mut().map(|capture| capture.next(wait, config.color_boost)) {
            Some(Ok(picture)) => picture,
            _ => {
                self.capture = None;
                unavailable = true;
                None
            }
        };
        let new_picture = picture.is_some();
        if let Some(picture) = picture {
            self.goal = picture.colors;
            self.blank = picture.blank;
        }

        let display_on = system::display_is_on();
        self.blank_since = if self.blank || unavailable || !display_on { self.blank_since.or(Some(start)) } else { None };
        if should_release(config.release_after, display_on, self.blank_since.map(|since| start - since)) {
            self.let_go(config, State::Released);
            self.shared.wait(Duration::from_millis(if unavailable { 2000 } else { 400 }));
            return;
        }
        if unavailable || self.goal.is_empty() {
            self.shared.wait(Duration::from_millis(if unavailable { 1000 } else { 0 }));
            return;
        }

        self.home_assistant.report(&config.home_assistant, true);
        if self.light.is_none() || self.shown.len() != self.goal.len() {
            self.shown = self.goal.clone();
        } else if moving || new_picture {
            for (shown, goal) in self.shown.iter_mut().flatten().zip(self.goal.iter().flatten()) {
                *shown = *shown * config.smoothness + goal * (1.0 - config.smoothness);
            }
        }
        if self.light.is_none() || moving || new_picture || self.last_sent.elapsed() >= RESEND {
            self.last_sent = start;
            let shown = std::mem::take(&mut self.shown);
            let ip = config.light.as_ref().map_or("", |light| light.ip.as_str());
            let sent = self.take(ip, config.brightness).is_some_and(|light| light.show(&shown));
            self.set_state(if sent { State::Syncing } else { State::NoNetwork }, &shown);
            self.shown = shown;
            if !sent {
                self.shared.wait(Duration::from_millis(500));
            }
        }
        // Not Handle::wait: changed settings must not let a frame come early.
        std::thread::sleep(frame.saturating_sub(start.elapsed()));
    }
}

fn differ(a: &[Rgb], b: &[Rgb]) -> bool {
    a.iter().flatten().zip(b.iter().flatten()).any(|(a, b)| (a - b).abs() >= 0.5)
}

fn should_release(after_seconds: u32, display_on: bool, blank_for: Option<Duration>) -> bool {
    after_seconds > 0 && (!display_on || blank_for.is_some_and(|time| time >= Duration::from_secs(after_seconds.into())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lets_go_only_when_it_should() {
        let seconds = |s| Some(Duration::from_secs(s));
        assert!(!should_release(15, true, None));
        assert!(!should_release(15, true, seconds(14)));
        assert!(should_release(15, true, seconds(15)));
        assert!(should_release(15, false, seconds(0)), "display off: at once");
        assert!(!should_release(0, false, seconds(999)), "0 = never");
    }

    #[test]
    fn stops_sending_changes_once_the_colour_is_reached() {
        assert!(differ(&[[0.0; 3]], &[[0.0, 1.0, 0.0]]));
        assert!(!differ(&[[0.0; 3]], &[[0.0, 0.4, 0.0]]));
    }
}
