//! Google Cast (Chromecast, Google TV, Android TV with Cast): mDNS discovery + Cast V2 control.
//!
//! Cast V2 = TLS to port 8009 (self-signed device certificate, not verified), frames of a
//! 4-byte big-endian length + a protobuf `CastMessage` whose payload is JSON. We talk to the
//! platform receiver (`receiver-0`) to launch the Default Media Receiver (`CC1AD845`), then to
//! that app's transport for media commands. One connection per device lives as long as the app
//! is used; a background thread reads it, answers PINGs and keeps the latest statuses.

use crate::dlna::Status;
use crate::i18n::{tr, trf};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub const DEFAULT_MEDIA_RECEIVER: &str = "CC1AD845";
const NS_CONNECTION: &str = "urn:x-cast:com.google.cast.tp.connection";
const NS_HEARTBEAT: &str = "urn:x-cast:com.google.cast.tp.heartbeat";
const NS_RECEIVER: &str = "urn:x-cast:com.google.cast.receiver";
const NS_MEDIA: &str = "urn:x-cast:com.google.cast.media";
const SENDER: &str = "sender-0";
const PLATFORM: &str = "receiver-0";

#[derive(Clone)]
pub struct Device {
    /// Friendly name (TXT `fn`), e.g. "Living Room TV".
    pub name: String,
    /// Model (TXT `md`), e.g. "Chromecast", "Google TV Streamer".
    pub model: String,
    pub ip: Ipv4Addr,
    pub port: u16,
    /// Stable device id (TXT `id`, or the IP for a device added by hand).
    pub id: String,
    conn: Arc<Mutex<Option<Arc<Conn>>>>,
}

impl std::fmt::Debug for Device {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "cast::Device({} {}:{} {})", self.name, self.ip, self.port, self.model)
    }
}

// ---------------------------------------------------------------- discovery

/// Browse `_googlecast._tcp` on every interface for `timeout`.
pub fn discover(timeout: Duration) -> Vec<Device> {
    let mut out: Vec<Device> = vec![];
    let Ok(daemon) = mdns_sd::ServiceDaemon::new() else {
        crate::log::log("mDNS: nu pot porni căutarea Google Cast");
        return out;
    };
    let Ok(rx) = daemon.browse("_googlecast._tcp.local.") else {
        let _ = daemon.shutdown();
        return out;
    };
    let deadline = Instant::now() + timeout;
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(mdns_sd::ServiceEvent::ServiceResolved(s)) => {
                let Some(ip) = s.get_addresses_v4().into_iter().find(|a| !a.is_loopback()) else { continue };
                let txt = |k: &str| s.get_property_val_str(k).map(str::to_string);
                let id = txt("id").unwrap_or_else(|| s.fullname.clone());
                if out.iter().any(|d| d.id == id) {
                    continue;
                }
                let instance = s.fullname.split("._googlecast").next().unwrap_or("Google Cast").to_string();
                let name = txt("fn").filter(|n| !n.trim().is_empty()).unwrap_or(instance);
                let model = txt("md").unwrap_or_else(|| "Google Cast".into());
                crate::log::log(format!("Google Cast găsit: {name} ({model}) {ip}:{}", s.port));
                out.push(Device::new(name, model, ip, s.port, id));
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let _ = daemon.stop_browse("_googlecast._tcp.local.");
    let _ = daemon.shutdown();
    out
}

/// A Cast device at a known address (when multicast is blocked): it must accept a Cast
/// connection on port 8009 and answer the platform receiver.
pub fn probe_ip(ip: Ipv4Addr, timeout: Duration) -> Option<Device> {
    let d = Device::new(format!("Google Cast {ip}"), "Google Cast".into(), ip, 8009, format!("ip:{ip}"));
    let c = d.conn_timeout(timeout).ok()?;
    c.request(NS_RECEIVER, PLATFORM, json!({"type":"GET_STATUS"}), timeout).ok()?;
    Some(d)
}

// ---------------------------------------------------------------- wire format

/// Protobuf `CastMessage` with a UTF-8 (JSON) payload.
fn encode(source: &str, dest: &str, ns: &str, payload: &str) -> Vec<u8> {
    fn varint(mut v: u64, out: &mut Vec<u8>) {
        while v >= 0x80 {
            out.push((v as u8) | 0x80);
            v >>= 7;
        }
        out.push(v as u8);
    }
    fn string(field: u64, s: &str, out: &mut Vec<u8>) {
        varint(field << 3 | 2, out);
        varint(s.len() as u64, out);
        out.extend_from_slice(s.as_bytes());
    }
    let mut m = vec![];
    varint(1 << 3, &mut m); // protocol_version = CASTV2_1_0
    varint(0, &mut m);
    string(2, source, &mut m);
    string(3, dest, &mut m);
    string(4, ns, &mut m);
    varint(5 << 3, &mut m); // payload_type = STRING
    varint(0, &mut m);
    string(6, payload, &mut m);
    let mut frame = (m.len() as u32).to_be_bytes().to_vec();
    frame.extend(m);
    frame
}

struct Msg {
    source: String,
    ns: String,
    payload: Value,
}

fn decode(b: &[u8]) -> Option<Msg> {
    fn varint(b: &[u8], i: &mut usize) -> Option<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let x = *b.get(*i)?;
            *i += 1;
            v |= ((x & 0x7f) as u64) << shift;
            if x & 0x80 == 0 {
                return Some(v);
            }
        }
        None
    }
    let (mut source, mut ns, mut payload) = (String::new(), String::new(), String::new());
    let mut i = 0;
    while i < b.len() {
        let key = varint(b, &mut i)?;
        match key & 7 {
            0 => {
                varint(b, &mut i)?;
            }
            2 => {
                let n = varint(b, &mut i)? as usize;
                let v = b.get(i..i.checked_add(n)?)?;
                i += n;
                let s = || String::from_utf8_lossy(v).into_owned();
                match key >> 3 {
                    2 => source = s(),
                    4 => ns = s(),
                    6 => payload = s(),
                    _ => {}
                }
            }
            5 => i += 4,
            1 => i += 8,
            _ => return None,
        }
    }
    Some(Msg { source, ns, payload: serde_json::from_str(&payload).unwrap_or(Value::Null) })
}

// ---------------------------------------------------------------- TLS without verification

#[derive(Debug)]
struct AcceptAnyCert(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for AcceptAnyCert {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        // Cast devices present a self-signed certificate; Google's own senders check it
        // through a separate device-auth challenge, which a Default Media Receiver does not need.
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

fn tls_config() -> Result<Arc<rustls::ClientConfig>, String> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptAnyCert(provider)))
        .with_no_client_auth();
    Ok(Arc::new(cfg))
}

// ---------------------------------------------------------------- connection

#[derive(Default)]
struct State {
    replies: HashMap<u64, Value>,
    /// `status` of the latest RECEIVER_STATUS.
    receiver: Option<Value>,
    /// `status[0]` of the latest MEDIA_STATUS (None once the receiver reports no media).
    media: Option<Value>,
    /// Transports we sent CONNECT to on this connection.
    connected: HashSet<String>,
}

struct Conn {
    tx: Mutex<mpsc::Sender<Vec<u8>>>,
    state: Mutex<State>,
    cv: Condvar,
    alive: AtomicBool,
    next_id: AtomicU64,
}

impl Conn {
    fn open(ip: Ipv4Addr, port: u16, timeout: Duration) -> Result<Arc<Conn>, String> {
        let addr = SocketAddr::new(IpAddr::V4(ip), port);
        let tcp = TcpStream::connect_timeout(&addr, timeout).map_err(|e| trf("Can't connect to the Cast device ({})", &[&e]))?;
        let _ = tcp.set_nodelay(true);
        tcp.set_write_timeout(Some(Duration::from_secs(5))).map_err(|e| e.to_string())?;
        tcp.set_read_timeout(Some(timeout)).map_err(|e| e.to_string())?;
        let name = rustls::pki_types::ServerName::IpAddress(IpAddr::V4(ip).into());
        let client = rustls::ClientConnection::new(tls_config()?, name).map_err(|e| e.to_string())?;
        let mut tls = rustls::StreamOwned::new(client, tcp);
        // Finish the handshake here so a non-Cast port fails now, not later.
        while tls.conn.is_handshaking() {
            tls.conn.complete_io(&mut tls.sock).map_err(|e| trf("Can't connect to the Cast device ({})", &[&e]))?;
        }
        tls.sock.set_read_timeout(Some(Duration::from_millis(50))).map_err(|e| e.to_string())?;
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let conn = Arc::new(Conn {
            tx: Mutex::new(tx),
            state: Mutex::new(State::default()),
            cv: Condvar::new(),
            alive: AtomicBool::new(true),
            next_id: AtomicU64::new(1),
        });
        let c = conn.clone();
        std::thread::spawn(move || {
            let r = c.pump(&mut tls, rx);
            crate::log::log(format!("Cast {ip}: conexiune închisă ({})", r.err().unwrap_or_default()));
            c.alive.store(false, Ordering::SeqCst);
            c.cv.notify_all();
            let _ = tls.sock.shutdown(std::net::Shutdown::Both);
        });
        conn.send(NS_CONNECTION, PLATFORM, &json!({"type":"CONNECT"}))?;
        Ok(conn)
    }

    /// Reader / writer loop. Ends when the socket fails or the device goes silent.
    fn pump(&self, tls: &mut rustls::StreamOwned<rustls::ClientConnection, TcpStream>, rx: mpsc::Receiver<Vec<u8>>) -> Result<(), String> {
        let mut buf: Vec<u8> = vec![];
        let mut chunk = [0u8; 16 * 1024];
        let mut last_ping = Instant::now();
        let mut last_heard = Instant::now();
        loop {
            loop {
                match rx.try_recv() {
                    Ok(f) => tls.write_all(&f).and_then(|_| tls.flush()).map_err(|e| e.to_string())?,
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
                }
            }
            if last_ping.elapsed() > Duration::from_secs(5) {
                tls.write_all(&encode(SENDER, PLATFORM, NS_HEARTBEAT, r#"{"type":"PING"}"#)).map_err(|e| e.to_string())?;
                last_ping = Instant::now();
            }
            if last_heard.elapsed() > Duration::from_secs(20) {
                return Err("no answer for 20 s".into());
            }
            match tls.read(&mut chunk) {
                Ok(0) => return Err("closed by the device".into()),
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                Err(e) => return Err(e.to_string()),
            }
            while buf.len() >= 4 {
                let n = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
                if n > 1 << 20 {
                    return Err("frame too large".into());
                }
                if buf.len() < 4 + n {
                    break;
                }
                let frame: Vec<u8> = buf.drain(..4 + n).skip(4).collect();
                last_heard = Instant::now();
                if let Some(m) = decode(&frame) {
                    if m.ns == NS_HEARTBEAT && m.payload["type"] == "PING" {
                        tls.write_all(&encode(SENDER, &m.source, NS_HEARTBEAT, r#"{"type":"PONG"}"#)).map_err(|e| e.to_string())?;
                        continue;
                    }
                    self.on_message(m);
                }
            }
        }
    }

    fn on_message(&self, m: Msg) {
        if std::env::var("TVCAST_DEBUG").is_ok() {
            eprintln!("cast ← {} {} {}", m.source, m.ns, m.payload);
        }
        let mut st = self.state.lock().unwrap();
        let ty = m.payload["type"].as_str().unwrap_or("");
        match (m.ns.as_str(), ty) {
            (NS_RECEIVER, "RECEIVER_STATUS") => st.receiver = Some(m.payload["status"].clone()),
            (NS_MEDIA, "MEDIA_STATUS") => {
                st.media = m.payload["status"].as_array().and_then(|a| a.first()).cloned();
            }
            (NS_CONNECTION, "CLOSE") => {
                // The app's transport closed (app stopped / replaced by another sender's app).
                st.connected.remove(&m.source);
                st.media = None;
            }
            _ => {}
        }
        if let Some(id) = m.payload["requestId"].as_u64().filter(|id| *id != 0) {
            st.replies.insert(id, m.payload);
        }
        drop(st);
        self.cv.notify_all();
    }

    fn send(&self, ns: &str, dest: &str, payload: &Value) -> Result<(), String> {
        if std::env::var("TVCAST_DEBUG").is_ok() {
            eprintln!("cast → {dest} {ns} {payload}");
        }
        self.tx.lock().unwrap().send(encode(SENDER, dest, ns, &payload.to_string())).map_err(|_| tr("The connection to the Cast device was lost."))
    }

    /// Send with a fresh requestId and wait for the answer carrying it.
    fn request(&self, ns: &str, dest: &str, mut payload: Value, timeout: Duration) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        payload["requestId"] = json!(id);
        self.send(ns, dest, &payload)?;
        let deadline = Instant::now() + timeout;
        let mut st = self.state.lock().unwrap();
        loop {
            if let Some(v) = st.replies.remove(&id) {
                return Ok(v);
            }
            if !self.alive.load(Ordering::SeqCst) {
                return Err(tr("The connection to the Cast device was lost."));
            }
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                return Err(tr("The Cast device did not answer."));
            };
            st = self.cv.wait_timeout(st, left).unwrap().0;
        }
    }
}

/// Running Default Media Receiver: (transportId, sessionId).
fn find_app(receiver: &Value) -> Option<(String, String)> {
    receiver["applications"].as_array()?.iter().find(|a| a["appId"] == DEFAULT_MEDIA_RECEIVER).map(|a| {
        (a["transportId"].as_str().unwrap_or("").to_string(), a["sessionId"].as_str().unwrap_or("").to_string())
    })
}

/// The receiver's error answer to a media command, as a message for people.
fn media_error(reply: &Value) -> Option<String> {
    let ty = reply["type"].as_str().unwrap_or("");
    match ty {
        "LOAD_FAILED" | "LOAD_CANCELLED" | "INVALID_REQUEST" | "INVALID_PLAYER_STATE" | "ERROR" => {
            let detail = [&reply["detailedErrorCode"], &reply["reason"]]
                .iter()
                .filter(|v| !v.is_null())
                .map(|v| v.to_string().trim_matches('"').to_string())
                .collect::<Vec<_>>()
                .join(", ");
            Some(if detail.is_empty() { ty.to_string() } else { format!("{ty}: {detail}") })
        }
        _ => None,
    }
}

impl Device {
    pub fn new(name: String, model: String, ip: Ipv4Addr, port: u16, id: String) -> Device {
        Device { name, model, ip, port, id, conn: Arc::new(Mutex::new(None)) }
    }

    fn conn_timeout(&self, timeout: Duration) -> Result<Arc<Conn>, String> {
        let mut slot = self.conn.lock().unwrap();
        if let Some(c) = slot.as_ref().filter(|c| c.alive.load(Ordering::SeqCst)) {
            return Ok(c.clone());
        }
        let c = Conn::open(self.ip, self.port, timeout)?;
        *slot = Some(c.clone());
        Ok(c)
    }

    fn conn(&self) -> Result<Arc<Conn>, String> {
        self.conn_timeout(Duration::from_secs(4))
    }

    fn receiver_status(&self, c: &Conn) -> Result<Value, String> {
        let r = c.request(NS_RECEIVER, PLATFORM, json!({"type":"GET_STATUS"}), Duration::from_secs(5))?;
        Ok(r["status"].clone())
    }

    /// The Default Media Receiver's transport, launching it when `launch` (None when it is not
    /// running and `launch` is false). Also CONNECTs to the transport once per connection.
    fn app(&self, launch: bool) -> Result<Option<(Arc<Conn>, String, String)>, String> {
        let c = self.conn()?;
        let mut app = find_app(&self.receiver_status(&c)?);
        if app.is_none() && launch {
            crate::log::log(format!("Cast {}: pornesc Default Media Receiver", self.ip));
            let r = c.request(NS_RECEIVER, PLATFORM, json!({"type":"LAUNCH","appId":DEFAULT_MEDIA_RECEIVER}), Duration::from_secs(20))?;
            if r["type"] == "LAUNCH_ERROR" {
                return Err(trf("The Cast device refused to start the player ({})", &[&r["reason"]]));
            }
            app = find_app(&r["status"]);
            let deadline = Instant::now() + Duration::from_secs(20);
            while app.is_none() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(500));
                app = find_app(&self.receiver_status(&c)?);
            }
            if app.is_none() {
                return Err(tr("The Cast device did not start the player."));
            }
        }
        let Some((transport, session)) = app else { return Ok(None) };
        let first = c.state.lock().unwrap().connected.insert(transport.clone());
        if first {
            c.send(NS_CONNECTION, &transport, &json!({"type":"CONNECT"}))?;
        }
        Ok(Some((c, transport, session)))
    }

    fn media_session(&self, c: &Conn, transport: &str) -> Result<Option<(i64, Value)>, String> {
        let r = c.request(NS_MEDIA, transport, json!({"type":"GET_STATUS"}), Duration::from_secs(5))?;
        let st = r["status"].as_array().and_then(|a| a.first()).cloned();
        c.state.lock().unwrap().media = st.clone();
        Ok(st.and_then(|s| s["mediaSessionId"].as_i64().map(|id| (id, s))))
    }

    /// Launch the Default Media Receiver if needed and play `url`.
    pub fn load(&self, url: &str, mime: &str, title: &str, kind: crate::media::Kind, live: bool) -> Result<(), String> {
        let (c, transport, session) = self.app(true)?.ok_or_else(|| tr("The Cast device did not start the player."))?;
        let metadata_type = match kind {
            crate::media::Kind::Video => 0,
            crate::media::Kind::Audio => 3,
            crate::media::Kind::Image => 4,
        };
        let mut media = json!({
            "contentId": url,
            "contentUrl": url,
            "contentType": mime,
            "streamType": if live { "LIVE" } else { "BUFFERED" },
            "metadata": {"metadataType": metadata_type, "title": title},
        });
        if mime == crate::media::HLS_MIME {
            media["hlsSegmentFormat"] = json!("ts");
            media["hlsVideoSegmentFormat"] = json!("mpeg2_ts");
        }
        let mut load = json!({"type":"LOAD","sessionId":session,"media":media,"autoplay":true});
        if !live {
            load["currentTime"] = json!(0);
        }
        crate::log::log(format!("Cast LOAD {url} ({mime}, live={live})"));
        let r = c.request(NS_MEDIA, &transport, load, Duration::from_secs(30))?;
        if let Some(e) = media_error(&r) {
            crate::log::log(format!("  refuzat: {r}"));
            return Err(trf("The Cast device could not play this ({}).", &[&e]));
        }
        Ok(())
    }

    fn media_command(&self, ty: &str, extra: Value) -> Result<(), String> {
        let (c, transport, _) = self.app(false)?.ok_or_else(|| tr("Nothing is playing."))?;
        let (id, _) = self.media_session(&c, &transport)?.ok_or_else(|| tr("Nothing is playing."))?;
        let mut p = json!({"type": ty, "mediaSessionId": id});
        if let (Some(p), Some(e)) = (p.as_object_mut(), extra.as_object()) {
            p.extend(e.clone());
        }
        let r = c.request(NS_MEDIA, &transport, p, Duration::from_secs(10))?;
        match media_error(&r) {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    pub fn play(&self) -> Result<(), String> {
        self.media_command("PLAY", json!({}))
    }
    pub fn pause(&self) -> Result<(), String> {
        self.media_command("PAUSE", json!({}))
    }
    pub fn seek(&self, secs: f64) -> Result<(), String> {
        self.media_command("SEEK", json!({"currentTime": secs, "resumeState": "PLAYBACK_START"}))
    }

    /// Stop the media and close the Default Media Receiver (the TV goes back to its idle
    /// screen). Leaves other apps (Netflix, YouTube…) alone.
    pub fn stop(&self) -> Result<(), String> {
        let Some((c, transport, session)) = self.app(false)? else { return Ok(()) };
        if let Ok(Some((id, _))) = self.media_session(&c, &transport) {
            let _ = c.request(NS_MEDIA, &transport, json!({"type":"STOP","mediaSessionId":id}), Duration::from_secs(5));
        }
        let _ = c.request(NS_RECEIVER, PLATFORM, json!({"type":"STOP","sessionId":session}), Duration::from_secs(5));
        c.state.lock().unwrap().connected.remove(&transport);
        Ok(())
    }

    /// Playback state in the DLNA vocabulary the rest of the app uses.
    pub fn status(&self) -> Result<Status, String> {
        let Some((c, transport, _)) = self.app(false)? else {
            return Ok(Status { state: "NO_MEDIA_PRESENT".into(), position: None, duration: None });
        };
        let Some((_, s)) = self.media_session(&c, &transport)? else {
            return Ok(Status { state: "STOPPED".into(), position: None, duration: None });
        };
        let state = match s["playerState"].as_str().unwrap_or("") {
            "PLAYING" => "PLAYING",
            "PAUSED" => "PAUSED_PLAYBACK",
            "BUFFERING" | "LOADING" => "TRANSITIONING",
            _ => "STOPPED",
        };
        Ok(Status {
            state: state.into(),
            position: s["currentTime"].as_f64(),
            duration: s["media"]["duration"].as_f64().filter(|d| *d > 0.0),
        })
    }

    pub fn volume(&self) -> Option<u32> {
        let c = self.conn().ok()?;
        let st = self.receiver_status(&c).ok()?;
        let level = st["volume"]["level"].as_f64()?;
        Some((level * 100.0).round().clamp(0.0, 100.0) as u32)
    }

    pub fn set_volume(&self, v: u32) -> Result<(), String> {
        let c = self.conn()?;
        let level = (v.min(100) as f64) / 100.0;
        c.request(NS_RECEIVER, PLATFORM, json!({"type":"SET_VOLUME","volume":{"level":level}}), Duration::from_secs(5)).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let f = encode("sender-0", "receiver-0", NS_RECEIVER, r#"{"type":"GET_STATUS","requestId":7}"#);
        let n = u32::from_be_bytes([f[0], f[1], f[2], f[3]]) as usize;
        assert_eq!(n, f.len() - 4);
        let m = decode(&f[4..]).unwrap();
        assert_eq!(m.source, "sender-0");
        assert_eq!(m.ns, NS_RECEIVER);
        assert_eq!(m.payload["requestId"], 7);
    }
}
