//! The network: HTTPS only, known servers only, few redirects, strict limits of size and time.

use std::{io::Read, time::Duration};

use crate::Fault;

pub(crate) const API_HOST: &str = "api.github.com";
/// A download starts at github.com; the other two are the file servers GitHub's documentation names.
pub(crate) const DOWNLOAD_HOSTS: [&str; 3] = [
    "github.com",
    "release-assets.githubusercontent.com",
    "objects.githubusercontent.com",
];
const USER_AGENT: &str = concat!("dj-organizer/", env!("CARGO_PKG_VERSION"));
const MAX_REDIRECTS: usize = 3;
const MAX_URL: usize = 4096;

/// The answer to one request; redirects are not followed.
pub struct Reply {
    pub status: u16,
    pub location: Option<String>,
    pub body: Box<dyn Read>,
}

/// The server cannot be reached, or the connection is not safe.
#[derive(Debug)]
pub struct Unreachable;

/// One GET. Redirects and limits are checked by `fetch`, so that they hold for every implementation.
pub trait Net: Send + Sync {
    fn get(&self, url: &str, limit: Duration) -> Result<Reply, Unreachable>;
}

/// The server in an address of exactly the form `https://server/...`: no user, no port, and no
/// characters that another parser could read differently.
pub fn https_host(url: &str) -> Option<&str> {
    if url.len() > MAX_URL || !url.bytes().all(|b| b.is_ascii_graphic() && b != b'\\') {
        return None;
    }
    let (host, _) = url.strip_prefix("https://")?.split_once('/')?;
    let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-';
    (!host.is_empty() && host.bytes().all(plain)).then_some(host)
}

/// Every hop must be HTTPS to one of `hosts`.
pub(crate) fn fetch(
    net: &dyn Net,
    url: &str,
    hosts: &[&str],
    limit: Duration,
) -> Result<Box<dyn Read>, Fault> {
    let mut url = url.to_owned();
    for _ in 0..=MAX_REDIRECTS {
        if !https_host(&url).is_some_and(|h| hosts.contains(&h)) {
            return Err(Fault::Answer);
        }
        let reply = net.get(&url, limit).map_err(|Unreachable| Fault::Offline)?;
        match reply.status {
            200 => return Ok(reply.body),
            301 | 302 | 303 | 307 | 308 => url = reply.location.ok_or(Fault::Answer)?,
            403 | 429 => return Err(Fault::Busy),
            404 => return Err(Fault::Missing),
            _ => return Err(Fault::Answer),
        }
    }
    Err(Fault::Answer)
}

/// Reads a small answer; more than `max` is an error that shows while reading.
pub(crate) fn read_small(body: Box<dyn Read>, max: u64) -> Result<Vec<u8>, Fault> {
    let mut out = Vec::new();
    body.take(max + 1)
        .read_to_end(&mut out)
        .map_err(|_| Fault::Broken)?;
    if out.len() as u64 > max {
        return Err(Fault::Answer);
    }
    Ok(out)
}

/// The real network.
pub(crate) struct Https {
    agent: ureq::Agent,
}

impl Default for Https {
    fn default() -> Https {
        // Certificates are checked by default, and nothing here turns that off.
        let tls = ureq::tls::TlsConfig::builder()
            .provider(ureq::tls::TlsProvider::Rustls)
            .root_certs(ureq::tls::RootCerts::WebPki)
            .build();
        let agent = ureq::Agent::config_builder()
            .tls_config(tls)
            .https_only(true)
            // `fetch` checks them.
            .max_redirects(0)
            .max_redirects_will_error(false)
            .http_status_as_error(false)
            .user_agent(USER_AGENT)
            // There are few requests; a connection the server has closed must not spoil the next one.
            .max_idle_connections(0)
            .timeout_resolve(Some(Duration::from_secs(15)))
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_per_read(Some(Duration::from_secs(30)))
            .build()
            .new_agent();
        Https { agent }
    }
}

impl Net for Https {
    fn get(&self, url: &str, limit: Duration) -> Result<Reply, Unreachable> {
        let accept = if https_host(url) == Some(API_HOST) {
            "application/vnd.github+json"
        } else {
            "application/octet-stream"
        };
        let request = self
            .agent
            .get(url)
            .header("Accept", accept)
            .config()
            .timeout_global(Some(limit))
            .build();
        let reply = request.call().map_err(|_| Unreachable)?;
        let location = reply
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        Ok(Reply {
            status: reply.status().as_u16(),
            location,
            body: Box::new(reply.into_body().into_reader()),
        })
    }
}
