//! A TV of either kind: DLNA/UPnP renderer or Google Cast device, behind one interface.

use crate::cast;
use crate::dlna::{self, Status};
use std::net::Ipv4Addr;
use std::time::Duration;

#[derive(Clone, Debug)]
pub enum Tv {
    Dlna(dlna::Device),
    Cast(cast::Device),
}

impl Tv {
    /// Stable key the window uses to pick a TV.
    pub fn key(&self) -> String {
        match self {
            Tv::Dlna(d) => d.av_transport.clone(),
            Tv::Cast(c) => format!("cast:{}", c.id),
        }
    }
    pub fn name(&self) -> &str {
        match self {
            Tv::Dlna(d) => &d.name,
            Tv::Cast(c) => &c.name,
        }
    }
    pub fn ip(&self) -> Ipv4Addr {
        match self {
            Tv::Dlna(d) => d.ip,
            Tv::Cast(c) => c.ip,
        }
    }
    pub fn model(&self) -> String {
        match self {
            Tv::Dlna(d) => format!("{} {}", d.manufacturer, d.model).trim().to_string(),
            Tv::Cast(c) => c.model.clone(),
        }
    }
    /// "dlna" or "cast".
    pub fn kind(&self) -> &'static str {
        match self {
            Tv::Dlna(_) => "dlna",
            Tv::Cast(_) => "cast",
        }
    }
    pub fn is_cast(&self) -> bool {
        matches!(self, Tv::Cast(_))
    }
    pub fn play(&self) -> Result<(), String> {
        match self {
            Tv::Dlna(d) => d.play(),
            Tv::Cast(c) => c.play(),
        }
    }
    pub fn pause(&self) -> Result<(), String> {
        match self {
            Tv::Dlna(d) => d.pause(),
            Tv::Cast(c) => c.pause(),
        }
    }
    pub fn stop(&self) -> Result<(), String> {
        match self {
            Tv::Dlna(d) => d.stop(),
            Tv::Cast(c) => c.stop(),
        }
    }
    pub fn seek(&self, secs: f64) -> Result<(), String> {
        match self {
            Tv::Dlna(d) => d.seek(secs),
            Tv::Cast(c) => c.seek(secs),
        }
    }
    pub fn status(&self) -> Result<Status, String> {
        match self {
            Tv::Dlna(d) => d.status(),
            Tv::Cast(c) => c.status(),
        }
    }
    pub fn volume(&self) -> Option<u32> {
        match self {
            Tv::Dlna(d) => d.volume(),
            Tv::Cast(c) => c.volume(),
        }
    }
    pub fn set_volume(&self, v: u32) -> Result<(), String> {
        match self {
            Tv::Dlna(d) => d.set_volume(v),
            Tv::Cast(c) => c.set_volume(v),
        }
    }
}

/// DLNA (SSDP) and Google Cast (mDNS) discovery side by side; DLNA TVs first.
pub fn discover(timeout: Duration) -> Vec<Tv> {
    let cast = std::thread::spawn(move || cast::discover(timeout));
    let mut v: Vec<Tv> = dlna::discover(timeout).into_iter().map(Tv::Dlna).collect();
    v.extend(cast.join().unwrap_or_default().into_iter().map(Tv::Cast));
    v
}
