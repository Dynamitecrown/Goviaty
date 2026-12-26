//! Govee's local network protocol: finding lights and streaming section colours.
use crate::config::LightId;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    io,
    net::{IpAddr, Ipv4Addr, ToSocketAddrs, UdpSocket},
    time::{Duration, Instant},
};

const SCAN_PORT: u16 = 4001;
const REPLY_PORT: u16 = 4002;
const CONTROL_PORT: u16 = 4003;
pub const MAX_SECTIONS: usize = 10;

/// Lights blink each time they are told to start streaming, and the colours alone
/// keep them in it. So repeat this only rarely, in case one lost its power.
const RESTART_STREAM: Duration = Duration::from_secs(600);

pub struct Model {
    pub id: &'static str,
    pub name: &'static str,
    /// Sections when streaming. Govee's cloud service can report another number.
    pub sections: usize,
}

/// Models that set themselves up. Others work too, the user enters the number.
pub const MODELS: &[Model] = &[Model { id: "H6056", name: "Flow Plus light bars", sections: 6 }];

pub fn model(id: &str) -> Option<&'static Model> {
    MODELS.iter().find(|model| model.id == id)
}

pub type Rgb = [f32; 3];

pub struct Light {
    socket: UdpSocket,
    ip: String,
    streaming_since: Option<Instant>,
}

impl Light {
    pub fn new(ip: &str) -> io::Result<Self> {
        Ok(Self { socket: UdpSocket::bind("0.0.0.0:0")?, ip: ip.to_owned(), streaming_since: None })
    }

    pub fn ip(&self) -> &str {
        &self.ip
    }

    /// False if this PC could not send, for example without a network.
    fn send(&mut self, command: &str, data: Value) -> bool {
        let message = json!({"msg": {"cmd": command, "data": data}}).to_string();
        let sent = self.socket.send_to(message.as_bytes(), (self.ip.as_str(), CONTROL_PORT)).is_ok();
        if !sent {
            self.streaming_since = None;
        }
        sent
    }

    pub fn turn_on(&mut self, brightness: u8) {
        self.send("turn", json!({"value": 1}));
        self.brightness(brightness);
    }

    pub fn brightness(&mut self, percent: u8) {
        self.send("brightness", json!({"value": percent}));
    }

    pub fn show(&mut self, colors: &[Rgb]) -> bool {
        if self.streaming_since.is_none_or(|since| since.elapsed() >= RESTART_STREAM) {
            self.streaming_since = Some(Instant::now());
            self.send("razer", json!({"pt": base64(&packet(&[0xB1, 1]))}));
        }
        let mut body = vec![0xB0, 0, colors.len() as u8];
        body.extend(colors.iter().flatten().map(|channel| channel.clamp(0.0, 255.0) as u8));
        self.send("razer", json!({"pt": base64(&packet(&body))}))
    }

    /// Give the light back to the Govee app and Home Assistant.
    pub fn release(&mut self) {
        self.streaming_since = None;
        self.send("razer", json!({"pt": base64(&packet(&[0xB1, 0]))}));
    }
}

fn packet(body: &[u8]) -> Vec<u8> {
    // The lights accept a fixed 0xFA as the length of a colour packet.
    let length = if body[0] == 0xB0 { 0xFA } else { body.len() as u8 - 1 };
    let mut bytes = vec![0xBB, 0, length];
    bytes.extend(body);
    bytes.push(bytes.iter().fold(0, |sum, byte| sum ^ byte));
    bytes
}

fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::new();
    for chunk in bytes.chunks(3) {
        let bits = (0..3).fold(0u32, |bits, i| bits << 8 | *chunk.get(i).unwrap_or(&0) as u32);
        for i in 0..4 {
            text.push(if i > chunk.len() { '=' } else { LETTERS[(bits >> (18 - 6 * i) & 63) as usize] as char });
        }
    }
    text
}

/// Look for lights for about two seconds.
pub fn find() -> io::Result<Vec<LightId>> {
    // Sending from the reply port lets the answers through the Windows firewall.
    let socket = UdpSocket::bind(("0.0.0.0", REPLY_PORT))?;
    socket.set_broadcast(true)?;
    socket.set_read_timeout(Some(Duration::from_millis(200)))?;
    let scan = json!({"msg": {"cmd": "scan", "data": {"account_topic": "reserve"}}}).to_string();
    let mut found: Vec<LightId> = Vec::new();
    let start = Instant::now();
    let mut scans = 0;
    while start.elapsed() < Duration::from_millis(2200) {
        if start.elapsed() >= Duration::from_millis(600) * scans {
            scans += 1;
            // shortcut: assumes /24 networks, read the real masks if a user has another
            let networks = local_addresses().into_iter().map(|ip| {
                let [a, b, c, _] = ip.octets();
                Ipv4Addr::new(a, b, c, 255)
            });
            for target in networks.chain([Ipv4Addr::new(239, 255, 255, 250)]) {
                let _ = socket.send_to(scan.as_bytes(), (target, SCAN_PORT));
            }
        }
        let mut buffer = [0; 2048];
        let Ok((length, from)) = socket.recv_from(&mut buffer) else { continue };
        let Some(light) = read_reply(&buffer[..length], from.ip()) else { continue };
        if !found.contains(&light) {
            found.push(light);
        }
    }
    found.sort_by(|a, b| a.ip.cmp(&b.ip));
    Ok(found)
}

fn read_reply(bytes: &[u8], from: IpAddr) -> Option<LightId> {
    let reply: Value = serde_json::from_slice(bytes).ok()?;
    // Use the sender's address: some models leave their own out of the reply.
    Some(LightId { ip: from.to_string(), model: reply["msg"]["data"]["sku"].as_str()?.to_owned() })
}

fn local_addresses() -> BTreeSet<Ipv4Addr> {
    let name = std::env::var("COMPUTERNAME").unwrap_or_default();
    let named = (name, 0).to_socket_addrs().into_iter().flatten().map(|address| address.ip());
    // Connecting a UDP socket sends nothing, it only picks the network in use.
    let routed = UdpSocket::bind("0.0.0.0:0")
        .and_then(|socket| socket.connect("8.8.8.8:80").and_then(|()| socket.local_addr()))
        .map(|address| address.ip());
    named
        .chain(routed)
        .filter_map(|ip| match ip {
            IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_link_local() => Some(ip),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_match_the_known_protocol() {
        assert_eq!(base64(&packet(&[0xB1, 1])), "uwABsQEK");
        assert_eq!(base64(&packet(&[0xB1, 0])), "uwABsQAL");
        assert_eq!(packet(&[0xB0, 0, 1, 255, 0, 1]), [0xBB, 0, 0xFA, 0xB0, 0, 1, 255, 0, 1, 0xBB ^ 0xFA ^ 0xB0 ^ 1 ^ 255 ^ 1]);
    }

    #[test]
    fn a_reply_without_an_address_uses_the_senders() {
        let from = IpAddr::from([192, 0, 2, 7]);
        let light = read_reply(br#"{"msg":{"cmd":"scan","data":{"sku":"H6056"}}}"#, from).unwrap();
        assert_eq!((light.ip.as_str(), light.model.as_str()), ("192.0.2.7", "H6056"));
        assert!(read_reply(b"not json", from).is_none());
    }

    #[test]
    fn repeated_colours_start_the_stream_only_once() {
        let receiver = UdpSocket::bind("127.0.0.1:4003").unwrap();
        receiver.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
        let mut light = Light::new("127.0.0.1").unwrap();
        for _ in 0..3 {
            assert!(light.show(&[[1.0, 2.0, 3.0]]));
        }
        let mut buffer = [0; 512];
        let packets: Vec<String> = std::iter::from_fn(|| receiver.recv(&mut buffer).ok().map(|n| String::from_utf8_lossy(&buffer[..n]).into_owned())).collect();
        assert_eq!(packets.len(), 4);
        assert_eq!(packets.iter().filter(|packet| packet.contains("uwABsQEK")).count(), 1);
    }
}
