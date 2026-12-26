//! How the settings window talks to the background program: small JSON messages
//! over UDP that never leave this PC. Holding the port also keeps a second
//! background program from starting.
use crate::{
    config::Config,
    engine::{Engine, Identify, State},
    lights::Rgb,
};
use serde::{Deserialize, Serialize};
use std::{
    io,
    net::{Ipv4Addr, UdpSocket},
    sync::Weak,
    time::Duration,
};

const PORT: u16 = 47821;

#[derive(Serialize, Deserialize)]
pub enum Request {
    Status,
    Set(Config),
    Identify(Identify),
}

#[derive(Serialize, Deserialize)]
pub struct Status {
    pub config: Config,
    pub state: State,
    pub colors: Vec<Rgb>,
}

pub fn listen() -> io::Result<UdpSocket> {
    UdpSocket::bind((Ipv4Addr::LOCALHOST, PORT))
}

/// Answer the window until the program ends.
pub fn serve(socket: UdpSocket, engine: Weak<Engine>) {
    let mut buffer = vec![0; 65536];
    loop {
        // Windows reports a window that closed too early as an error here.
        let Ok((length, from)) = socket.recv_from(&mut buffer) else { continue };
        let Some(engine) = engine.upgrade() else { return };
        match serde_json::from_slice(&buffer[..length]) {
            Ok(Request::Set(config)) => {
                let config = config.checked();
                // A read-only folder must not stop the lights.
                let _ = config.save();
                engine.set_config(config);
            }
            Ok(Request::Identify(request)) if request.sections <= crate::lights::MAX_SECTIONS => engine.identify(request),
            Ok(_) => {}
            Err(_) => continue,
        }
        let (state, colors) = engine.status();
        if let Ok(reply) = serde_json::to_vec(&Status { config: engine.config(), state, colors }) {
            let _ = socket.send_to(&reply, from);
        }
    }
}

pub struct Client(UdpSocket);

impl Client {
    pub fn new() -> io::Result<Self> {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        socket.connect((Ipv4Addr::LOCALHOST, PORT))?;
        socket.set_read_timeout(Some(Duration::from_millis(250)))?;
        Ok(Self(socket))
    }

    /// None if the background program does not answer.
    pub fn ask(&self, request: &Request) -> Option<Status> {
        self.0.send(&serde_json::to_vec(request).ok()?).ok()?;
        let mut buffer = vec![0; 65536];
        let length = self.0.recv(&mut buffer).ok()?;
        serde_json::from_slice(&buffer[..length]).ok()
    }
}
