//! Tells a Home Assistant webhook whether Goviaty is using the lights.
use std::{
    sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    thread::JoinHandle,
    time::Duration,
};
use ureq::{Agent, tls::{TlsConfig, TlsProvider}};

/// "In use" is repeated, so Home Assistant can take over if this PC goes quiet.
const REPEAT: Duration = Duration::from_secs(60);

#[derive(Clone, PartialEq, Default)]
struct Report {
    address: String,
    active: bool,
}

pub struct HomeAssistant {
    last: Report,
    reports: Option<Sender<Report>>,
    thread: Option<JoinHandle<()>>,
}

impl HomeAssistant {
    pub fn new() -> Self {
        let (sender, receiver) = channel();
        Self { last: Report::default(), reports: Some(sender), thread: Some(std::thread::spawn(move || run(receiver))) }
    }

    pub fn report(&mut self, address: &str, active: bool) {
        if self.last.active != active || self.last.address != address {
            self.last = Report { address: address.to_owned(), active };
            if let Some(reports) = &self.reports {
                let _ = reports.send(self.last.clone());
            }
        }
    }
}

impl Drop for HomeAssistant {
    /// Wait until the last report is out.
    fn drop(&mut self) {
        self.reports = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(reports: Receiver<Report>) {
    let agent: Agent = Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(3)))
        .tls_config(TlsConfig::builder().provider(TlsProvider::NativeTls).build())
        .build()
        .into();
    let mut current = Report::default();
    loop {
        match reports.recv_timeout(REPEAT) {
            Ok(report) => current = report,
            Err(RecvTimeoutError::Timeout) if current.active => {}
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if !current.address.is_empty() {
            // If Home Assistant is down, the next repeat tries again.
            let _ = agent
                .post(&current.address)
                .header("Content-Type", "application/json")
                .send(format!("{{\"active\": {}}}", current.active));
        }
    }
}
