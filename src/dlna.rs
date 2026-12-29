//! UPnP / DLNA MediaRenderer control: SSDP discovery + AVTransport / RenderingControl SOAP.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddrV4, UdpSocket};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub const AVT: &str = "urn:schemas-upnp-org:service:AVTransport:1";
pub const RC: &str = "urn:schemas-upnp-org:service:RenderingControl:1";

#[derive(Clone, Debug)]
pub struct Device {
    pub name: String,
    pub manufacturer: String,
    pub model: String,
    pub location: String,
    /// Unique device name (`uuid:…`); the description port changes, this does not.
    pub udn: String,
    pub ip: Ipv4Addr,
    pub av_transport: String,
    pub rendering: Option<String>,
}

/// HTTP agents whose connect timeout really bounds the time (ureq's default connect timeout
/// of 30 s would otherwise override a shorter per-request timeout).
fn http(connect: Duration, total: Duration) -> ureq::Agent {
    ureq::AgentBuilder::new().timeout_connect(connect).timeout(total).build()
}

fn describe_agent() -> &'static ureq::Agent {
    static A: OnceLock<ureq::Agent> = OnceLock::new();
    A.get_or_init(|| http(Duration::from_millis(1500), Duration::from_millis(2500)))
}

fn soap_agent() -> &'static ureq::Agent {
    static A: OnceLock<ureq::Agent> = OnceLock::new();
    A.get_or_init(|| http(Duration::from_secs(3), Duration::from_secs(15)))
}

/// `uuid:…` out of an SSDP USN / description UDN (`uuid:X::urn:…` → `uuid:X`).
fn udn_of(v: &str) -> String {
    v.trim().split("::").next().unwrap_or("").trim().to_string()
}

fn local_ipv4s() -> Vec<Ipv4Addr> {
    let mut out = vec![];
    if let Ok(ifs) = if_addrs::get_if_addrs() {
        for i in ifs {
            if let IpAddr::V4(v4) = i.ip() {
                // Link-local (169.254.x.x) is kept: a TV wired straight to the Mac without DHCP lives there.
                if !v4.is_loopback() {
                    out.push(v4);
                }
            }
        }
    }
    out
}

/// Local address of this Mac as seen from `target` (used to build media URLs).
pub fn local_ip_for(target: Ipv4Addr) -> Option<Ipv4Addr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect((target, 1900)).ok()?;
    match s.local_addr().ok()?.ip() {
        IpAddr::V4(v) => Some(v),
        _ => None,
    }
}

fn ssdp_socket(ip: Ipv4Addr) -> std::io::Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_multicast_if_v4(&ip)?;
    s.set_multicast_ttl_v4(2)?;
    s.bind(&SocketAddrV4::new(ip, 0).into())?;
    s.set_nonblocking(true)?;
    Ok(s.into())
}

/// Find DLNA renderers (TVs, speakers…) on every local network interface.
pub fn discover(timeout: Duration) -> Vec<Device> {
    let debug = std::env::var("TVCAST_DEBUG").is_ok();
    let socks: Vec<UdpSocket> = local_ipv4s()
        .into_iter()
        .filter_map(|ip| match ssdp_socket(ip) {
            Ok(s) => Some(s),
            Err(e) => {
                if debug {
                    eprintln!("ssdp socket {ip}: {e}");
                }
                None
            }
        })
        .collect();
    if debug {
        eprintln!("ssdp sockets: {:?}", socks.iter().map(|s| s.local_addr()).collect::<Vec<_>>());
    }
    let targets = [
        "urn:schemas-upnp-org:device:MediaRenderer:1",
        "urn:schemas-upnp-org:service:AVTransport:1",
        "ssdp:all",
    ];
    let send_all = || {
        for s in &socks {
            for st in targets {
                let m = format!(
                    "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: {st}\r\nUSER-AGENT: macOS UPnP/1.1 TVCast/0.1\r\n\r\n"
                );
                let r = s.send_to(m.as_bytes(), "239.255.255.250:1900");
                if debug {
                    eprintln!("send {:?}: {r:?}", s.local_addr());
                }
            }
        }
    };
    send_all();
    // TVs found before are probed directly too (old TVs often skip M-SEARCH replies): only
    // their last known location, fetched while SSDP listens.
    let (tx, rx) = std::sync::mpsc::channel::<Option<Device>>();
    let mut probing: BTreeSet<String> = BTreeSet::new();
    let probe = |loc: String, probing: &mut BTreeSet<String>| {
        if !probing.insert(loc.clone()) {
            return;
        }
        let tx = tx.clone();
        std::thread::spawn(move || {
            let d = fetch_device(&loc);
            if std::env::var("TVCAST_DEBUG").is_ok() {
                eprintln!("describe {loc}: {}", d.is_some());
            }
            let _ = tx.send(d);
        });
    };
    let cache = load_cache();
    for (_, loc) in &cache {
        probe(loc.clone(), &mut probing);
    }
    // Locations from SSDP replies, newest per device UDN, plus replies without a USN.
    let mut by_udn: BTreeMap<String, String> = BTreeMap::new();
    let mut anonymous: BTreeSet<String> = BTreeSet::new();
    let start = Instant::now();
    let mut sends = 1;
    let mut buf = [0u8; 8192];
    while start.elapsed() < timeout {
        if sends < 4 && start.elapsed() > timeout * sends / 4 {
            send_all();
            sends += 1;
        }
        for s in &socks {
            while let Ok((n, _)) = s.recv_from(&mut buf) {
                let txt = String::from_utf8_lossy(&buf[..n]);
                if debug {
                    eprintln!("reply: {}", txt.lines().find(|l| l.to_ascii_lowercase().starts_with("location")).unwrap_or(""));
                }
                let (mut loc, mut usn) = (None, None);
                for line in txt.lines() {
                    if let Some((k, v)) = line.split_once(':') {
                        let k = k.trim();
                        if k.eq_ignore_ascii_case("location") {
                            loc = Some(v.trim().to_string());
                        } else if k.eq_ignore_ascii_case("usn") {
                            usn = Some(udn_of(v));
                        }
                    }
                }
                match (loc, usn) {
                    (Some(l), Some(u)) if !u.is_empty() => {
                        by_udn.insert(u, l);
                    }
                    (Some(l), _) => {
                        anonymous.insert(l);
                    }
                    _ => {}
                }
            }
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    for loc in by_udn.into_values().chain(anonymous) {
        probe(loc, &mut probing);
    }
    drop(tx);
    // Descriptions answer in milliseconds; never wait long past the SSDP window.
    let deadline = Instant::now() + Duration::from_millis(2500);
    let mut v: Vec<Device> = vec![];
    for _ in 0..probing.len() {
        let Some(left) = deadline.checked_duration_since(Instant::now()) else { break };
        match rx.recv_timeout(left) {
            Ok(Some(d)) => v.push(d),
            Ok(None) => {}
            Err(_) => break,
        }
    }
    // TVs added by IP address: ask them directly (multicast may not reach them).
    let manual: Vec<std::thread::JoinHandle<Option<Device>>> = load_manual_ips()
        .into_iter()
        .filter(|ip| !v.iter().any(|d| d.ip == *ip))
        .map(|ip| std::thread::spawn(move || probe_ip(ip, Duration::from_millis(1500))))
        .collect();
    for h in manual {
        if let Ok(Some(d)) = h.join() {
            v.push(d);
        }
    }
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v.dedup_by(|a, b| a.av_transport == b.av_transport || (!a.udn.is_empty() && a.udn == b.udn));
    save_cache(&cache, &v);
    v
}

fn manual_path() -> Option<std::path::PathBuf> {
    cache_path().map(|p| p.with_file_name("manual-ips.txt"))
}

fn load_manual_ips() -> Vec<Ipv4Addr> {
    manual_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| t.lines().filter_map(|l| l.trim().parse().ok()).collect())
        .unwrap_or_default()
}

/// Remember a TV the user added by hand (by IP, since its UPnP port changes between sessions).
pub fn remember(d: &Device) {
    save_cache(&load_cache(), std::slice::from_ref(d));
    let Some(p) = manual_path() else { return };
    let mut ips = load_manual_ips();
    if !ips.contains(&d.ip) {
        ips.push(d.ip);
    }
    let text: Vec<String> = ips.iter().map(|i| i.to_string()).collect();
    let _ = std::fs::write(p, text.join("\n"));
}

/// The Mac's network links, so the window can explain how the TV can be reached.
pub fn interfaces_json() -> serde_json::Value {
    let mut out = vec![];
    if let Ok(ifs) = if_addrs::get_if_addrs() {
        for i in ifs {
            if let IpAddr::V4(v4) = i.ip() {
                if v4.is_loopback() {
                    continue;
                }
                let kind = if i.name.starts_with("bridge") {
                    "hotspot"
                } else if v4.is_link_local() {
                    "direct"
                } else if i.name.starts_with("utun") || i.name.starts_with("ipsec") {
                    continue;
                } else {
                    "network"
                };
                out.push(serde_json::json!({"name": i.name, "ip": v4.to_string(), "kind": kind}));
            }
        }
    }
    serde_json::Value::Array(out)
}

fn cache_path() -> Option<std::path::PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(std::path::PathBuf::from(home).join("Library/Application Support/TVCast/devices.txt"))
}

/// Cache lines: `uuid:…<TAB>http://ip:port/…` (one per device). Old caches held bare URLs.
fn load_cache() -> Vec<(String, String)> {
    cache_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|s| {
            s.lines()
                .filter_map(|l| {
                    let l = l.trim();
                    match l.split_once('\t') {
                        Some((u, loc)) if loc.trim().starts_with("http") => Some((u.trim().to_string(), loc.trim().to_string())),
                        None if l.starts_with("http") => Some((String::new(), l.to_string())),
                        _ => None,
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Keep one location per UDN: the one that just answered, else the last known one (the TV may
/// only be off). Bare-URL entries and duplicates that did not answer are dropped.
fn save_cache(old: &[(String, String)], found: &[Device]) {
    let Some(p) = cache_path() else { return };
    let mut keep: BTreeMap<String, String> = BTreeMap::new();
    for (udn, loc) in old {
        if !udn.is_empty() {
            keep.insert(udn.clone(), loc.clone());
        }
    }
    for d in found {
        let key = if d.udn.is_empty() { format!("loc:{}", d.location) } else { d.udn.clone() };
        keep.insert(key, d.location.clone());
    }
    let text: Vec<String> = keep.iter().map(|(u, l)| format!("{}\t{l}", u.strip_prefix("loc:").map(|_| "").unwrap_or(u))).collect();
    let text = text.join("\n");
    if std::fs::read_to_string(&p).ok().as_deref() == Some(text.as_str()) {
        return;
    }
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(p, text);
}

pub fn fetch_device(location: &str) -> Option<Device> {
    let body = describe_agent().get(location).call().ok()?.into_string().ok()?;
    let doc = roxmltree::Document::parse(&body).ok()?;
    let child_text = |n: roxmltree::Node, name: &str| -> String {
        n.children()
            .find(|c| c.tag_name().name() == name)
            .and_then(|c| c.text())
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let base_str = doc
        .descendants()
        .find(|n| n.tag_name().name() == "URLBase")
        .and_then(|n| n.text())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| location.to_string());
    let base = url::Url::parse(&base_str).ok()?;
    let mut av = None;
    let mut rc = None;
    for svc in doc.descendants().filter(|n| n.tag_name().name() == "service") {
        let st = child_text(svc, "serviceType");
        let cu = child_text(svc, "controlURL");
        let full = base.join(&cu).ok()?.to_string();
        if st.contains(":AVTransport:") && av.is_none() {
            av = Some(full);
        } else if st.contains(":RenderingControl:") && rc.is_none() {
            rc = Some(full);
        }
    }
    let dev = doc.descendants().find(|n| n.tag_name().name() == "device")?;
    let ip: Ipv4Addr = url::Url::parse(location).ok()?.host_str()?.parse().ok()?;
    let mut name = child_text(dev, "friendlyName");
    if name.is_empty() {
        name = ip.to_string();
    }
    Some(Device {
        name,
        manufacturer: child_text(dev, "manufacturer"),
        model: child_text(dev, "modelDescription"),
        location: location.to_string(),
        udn: udn_of(&child_text(dev, "UDN")),
        ip,
        av_transport: av?,
        rendering: rc,
    })
}

pub fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

fn tag(xml: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let a = xml.find(&open)? + open.len();
    let b = xml[a..].find(&close)? + a;
    Some(xml[a..b].to_string())
}

pub fn soap(url: &str, service: &str, action: &str, args: &[(&str, &str)]) -> Result<String, String> {
    let mut body = String::new();
    for (k, v) in args {
        body.push_str(&format!("<{k}>{}</{k}>", xml_escape(v)));
    }
    let env = format!(
        r#"<?xml version="1.0" encoding="utf-8"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><s:Body><u:{action} xmlns:u="{service}">{body}</u:{action}></s:Body></s:Envelope>"#
    );
    match soap_agent()
        .post(url)
        .set("Content-Type", "text/xml; charset=\"utf-8\"")
        .set("SOAPACTION", &format!("\"{service}#{action}\""))
        .send_string(&env)
    {
        Ok(r) => Ok(r.into_string().unwrap_or_default()),
        Err(ureq::Error::Status(code, r)) => {
            let b = r.into_string().unwrap_or_default();
            let desc = tag(&b, "errorDescription").or_else(|| tag(&b, "errorCode")).unwrap_or_default();
            Err(crate::i18n::trf("{}: the TV answered HTTP {} {}", &[&action, &code, &desc]))
        }
        Err(e) => Err(format!("{action}: {e}")),
    }
}

pub fn fmt_time(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    format!("{:02}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
}

pub fn parse_time(t: &str) -> Option<f64> {
    let parts: Vec<&str> = t.trim().split(':').collect();
    if parts.len() != 3 {
        return None;
    }
    let h: f64 = parts[0].parse().ok()?;
    let m: f64 = parts[1].parse().ok()?;
    let s: f64 = parts[2].split('/').next()?.parse().ok()?;
    Some(h * 3600.0 + m * 60.0 + s)
}

#[derive(Clone, Debug, Default)]
pub struct Status {
    pub state: String,
    pub position: Option<f64>,
    pub duration: Option<f64>,
}

impl Device {
    pub fn label(&self) -> String {
        format!("{}  ({})", self.name, self.ip)
    }
    fn avt(&self, action: &str, args: &[(&str, &str)]) -> Result<String, String> {
        let mut a = vec![("InstanceID", "0")];
        a.extend_from_slice(args);
        soap(&self.av_transport, AVT, action, &a)
    }
    pub fn set_uri(&self, uri: &str, metadata: &str) -> Result<(), String> {
        self.avt("SetAVTransportURI", &[("CurrentURI", uri), ("CurrentURIMetaData", metadata)]).map(|_| ())
    }
    pub fn play(&self) -> Result<(), String> {
        self.avt("Play", &[("Speed", "1")]).map(|_| ())
    }
    pub fn pause(&self) -> Result<(), String> {
        self.avt("Pause", &[]).map(|_| ())
    }
    pub fn stop(&self) -> Result<(), String> {
        self.avt("Stop", &[]).map(|_| ())
    }
    pub fn seek(&self, secs: f64) -> Result<(), String> {
        self.avt("Seek", &[("Unit", "REL_TIME"), ("Target", &fmt_time(secs))]).map(|_| ())
    }
    pub fn status(&self) -> Result<Status, String> {
        let t = self.avt("GetTransportInfo", &[])?;
        let p = self.avt("GetPositionInfo", &[]).unwrap_or_default();
        Ok(Status {
            state: tag(&t, "CurrentTransportState").unwrap_or_default(),
            position: tag(&p, "RelTime").and_then(|x| parse_time(&x)),
            duration: tag(&p, "TrackDuration").and_then(|x| parse_time(&x)).filter(|d| *d > 0.0),
        })
    }
    pub fn volume(&self) -> Option<u32> {
        let rc = self.rendering.as_ref()?;
        let r = soap(rc, RC, "GetVolume", &[("InstanceID", "0"), ("Channel", "Master")]).ok()?;
        tag(&r, "CurrentVolume")?.trim().parse().ok()
    }
    pub fn set_volume(&self, v: u32) -> Result<(), String> {
        let rc = self.rendering.as_ref().ok_or_else(|| crate::i18n::tr("This TV does not allow volume control."))?;
        soap(rc, RC, "SetVolume", &[("InstanceID", "0"), ("Channel", "Master"), ("DesiredVolume", &v.to_string())]).map(|_| ())
    }
}

/// DIDL-Lite metadata describing the item (many TVs, LG included, refuse a URI without it).
pub fn didl(title: &str, url: &str, protocol_info: &str, class: &str) -> String {
    format!(
        r#"<DIDL-Lite xmlns="urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:upnp="urn:schemas-upnp-org:metadata-1-0/upnp/" xmlns:dlna="urn:schemas-dlna-org:metadata-1-0/"><item id="tvcast-1" parentID="0" restricted="1"><dc:title>{}</dc:title><upnp:class>{}</upnp:class><res protocolInfo="{}">{}</res></item></DIDL-Lite>"#,
        xml_escape(title),
        class,
        xml_escape(protocol_info),
        xml_escape(url)
    )
}

/// Find a TV at a known IP address (when multicast discovery is blocked, e.g. guest networks,
/// some hotspots, or a direct cable). Sends a unicast M-SEARCH to the TV's SSDP port, then
/// falls back to common UPnP description ports.
pub fn probe_ip(ip: Ipv4Addr, timeout: Duration) -> Option<Device> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.set_read_timeout(Some(Duration::from_millis(300))).ok()?;
    let start = Instant::now();
    let mut buf = [0u8; 8192];
    let mut tries = 0;
    while start.elapsed() < timeout {
        if tries < 4 {
            for st in ["urn:schemas-upnp-org:device:MediaRenderer:1", "ssdp:all"] {
                let m = format!(
                    "M-SEARCH * HTTP/1.1\r\nHOST: {ip}:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 1\r\nST: {st}\r\nUSER-AGENT: macOS UPnP/1.1 TVCast/0.1\r\n\r\n"
                );
                let _ = sock.send_to(m.as_bytes(), (ip, 1900));
            }
            tries += 1;
        }
        while let Ok((n, from)) = sock.recv_from(&mut buf) {
            if from.ip() != IpAddr::V4(ip) {
                continue;
            }
            let txt = String::from_utf8_lossy(&buf[..n]).to_string();
            for line in txt.lines() {
                if let Some((k, v)) = line.split_once(':') {
                    if k.trim().eq_ignore_ascii_case("location") {
                        if let Some(d) = fetch_device(v.trim()) {
                            return Some(d);
                        }
                    }
                }
            }
        }
    }
    // Multicast still works on many networks: take the answer coming from this IP.
    if let Some(d) = discover(Duration::from_secs(3)).into_iter().find(|d| d.ip == ip) {
        return Some(d);
    }
    // Last resort: the TV's UPnP web server. LG picks a random port in 1024–2048 each session,
    // others use well-known ports; check them on this one address only.
    let mut ports: Vec<u16> = (1024..=2048).collect();
    ports.extend([7676, 8080, 8200, 9197, 49152, 49153, 49154, 52235, 52323, 55000, 1400]);
    let open = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u16>::new()));
    let chunks: Vec<Vec<u16>> = ports.chunks(24).map(|c| c.to_vec()).collect();
    let handles: Vec<_> = chunks
        .into_iter()
        .map(|chunk| {
            let open = open.clone();
            std::thread::spawn(move || {
                for port in chunk {
                    let addr = std::net::SocketAddr::from((ip, port));
                    if std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(120)).is_ok() {
                        open.lock().unwrap().push(port);
                    }
                }
            })
        })
        .collect();
    for h in handles {
        let _ = h.join();
    }
    let open = open.lock().unwrap().clone();
    for port in open {
        for path in ["/", "/description.xml", "/dmr", "/dmr.xml", "/xml/device_description.xml", "/rootDesc.xml"] {
            if let Some(d) = fetch_device(&format!("http://{ip}:{port}{path}")) {
                return Some(d);
            }
        }
    }
    // Well-known description URLs of common renderers (Samsung, Sony, Philips, generic).
    for path in [
        "http://{ip}:7676/smp_7_", "http://{ip}:9197/dmr", "http://{ip}:52323/dmr.xml", "http://{ip}:1400/xml/device_description.xml",
        "http://{ip}:49152/description.xml", "http://{ip}:8080/description.xml",
    ] {
        if let Some(d) = fetch_device(&path.replace("{ip}", &ip.to_string())) {
            return Some(d);
        }
    }
    None
}
