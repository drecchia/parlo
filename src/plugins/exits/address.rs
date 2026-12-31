//! Which addresses a plugin's request may go to.
//!
//! An address is checked twice: as it was typed, and once its name is resolved,
//! so that a public name cannot lead to a service of this computer or of the
//! local network that trusts whoever reaches it.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use reqwest::Url;

/// Said when an address is typed, and when a request finds it.
pub const USE_HTTPS: &str = "Use HTTPS, or HTTP on this computer";
/// The same, for a plugin that may use the local network.
pub const USE_HTTPS_LAN: &str = "Use HTTPS, or HTTP on this computer or your local network";
/// Said of a name that is public and leads to a private place.
pub const LEADS_INSIDE: &str =
    "This address leads to this computer or your local network, so nothing was sent";

/// The longest address. With its origin it has to fit in one entry of Windows'
/// Credential Manager, 2,560 bytes.
pub const LONGEST: usize = 2000;

/// An address that may be used. It has no `Display`, and its `Debug` hides it.
#[derive(Clone)]
pub struct Target {
    url: Url,
    place: Place,
    /// Plain HTTP may also go to the local network.
    lan: bool,
}

impl std::fmt::Debug for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Target")
            .field("place", &self.place)
            .finish_non_exhaustive()
    }
}

/// Where a host is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    ThisComputer,
    LocalNetwork,
    Public,
}

impl Target {
    /// Reads what the user typed: HTTPS, or plain HTTP to this computer, with
    /// `lan` to the local network too.
    pub fn typed(text: &str, lan: bool) -> Result<Self, &'static str> {
        let refused = if lan { USE_HTTPS_LAN } else { USE_HTTPS };
        let text = text.trim();
        // What another reader of addresses drops or takes for a `/` could hide
        // another host.
        if text.len() > LONGEST || text.contains(|c: char| c == '\\' || c <= ' ' || c == '\x7f') {
            return Err(refused);
        }
        let (scheme, rest) = text.split_once("://").ok_or(refused)?;
        let plain = scheme.eq_ignore_ascii_case("http");
        if !plain && !scheme.eq_ignore_ascii_case("https") {
            return Err(refused);
        }
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        let (user, host) = match authority.rsplit_once('@') {
            Some((user, host)) => (Some(user), host),
            None => (None, authority),
        };
        let host = match host.strip_prefix('[') {
            Some(rest) => rest.split(']').next().unwrap_or_default(),
            None => host.split(':').next().unwrap_or_default(),
        };
        if host.is_empty() || (plain && user.is_some()) {
            return Err(refused);
        }
        let url = Url::parse(text).map_err(|_| refused)?;
        let parsed = url.host_str().ok_or(refused)?.trim_matches(['[', ']']);
        let place = match parsed.parse::<IpAddr>() {
            Ok(ip) => {
                // `127.1` and `0x7f000001` are addresses too, written so that
                // nobody reads them.
                if host.parse() != Ok(ip) {
                    return Err(refused);
                }
                place_of(ip).ok_or(refused)?
            }
            Err(_) => place_of_name(parsed),
        };
        let allowed = !plain
            || match place {
                Place::ThisComputer => true,
                Place::LocalNetwork => lan,
                Place::Public => false,
            };
        allowed.then_some(Self { url, place, lan }).ok_or(refused)
    }

    /// The origin the user grants, to show and to compare. For the user only.
    pub fn origin(&self) -> String {
        self.url.origin().ascii_serialization()
    }

    pub fn place(&self) -> Place {
        self.place
    }

    pub(in crate::plugins) fn url(&self) -> &Url {
        &self.url
    }

    /// The name to resolve; `None` when the address needs no resolving.
    pub(super) fn name(&self) -> Option<&str> {
        let host = self.url.host_str()?;
        (host.trim_matches(['[', ']']).parse::<IpAddr>().is_err()).then_some(host)
    }

    pub(super) fn port(&self) -> u16 {
        self.url.port_or_known_default().unwrap_or(443)
    }

    /// Where `localhost` is, whatever this computer's files say of it.
    pub(super) fn here(&self) -> [SocketAddr; 2] {
        [
            (Ipv4Addr::LOCALHOST, self.port()).into(),
            (Ipv6Addr::LOCALHOST, self.port()).into(),
        ]
    }

    /// Whether the request may go to all that its name leads to. One bad
    /// answer refuses all of them: whoever mixes them wants the bad one used.
    pub fn may_lead_to(&self, found: impl IntoIterator<Item = IpAddr>) -> bool {
        let plain = self.url.scheme() == "http";
        found.into_iter().all(|ip| {
            let Some(leads) = place_of(ip) else {
                return false;
            };
            match (self.place, leads) {
                (Place::ThisComputer, Place::ThisComputer) => true,
                (Place::ThisComputer, _) => false,
                // A name of the user's own network, typed as one.
                (Place::LocalNetwork, Place::Public) => !plain,
                (Place::LocalNetwork, _) => true,
                (Place::Public, Place::Public) => true,
                (Place::Public, Place::LocalNetwork) => self.lan,
                (Place::Public, Place::ThisComputer) => false,
            }
        })
    }

    /// Every way a page may repeat the part of the address that is secret.
    pub(super) fn secrets(&self) -> Vec<Vec<u8>> {
        let url = &self.url;
        let mut found: Vec<String> = Vec::new();
        let path = url.path();
        let query = url.query().unwrap_or_default();
        let bare = path == "/" && query.is_empty() && url.username().is_empty();
        if !bare {
            let mut whole = url.clone();
            whole.set_fragment(None);
            found.push(whole.to_string());
            // As a browser and a server write it.
            let _ = whole.set_username("");
            let _ = whole.set_password(None);
            found.push(whole.to_string());
        }
        // A short path, such as `/hook`, is a word a page may use.
        let long = |text: &&str| text.len() >= 8;
        found.extend(
            [&format!("{path}?{query}"), path, query]
                .into_iter()
                .filter(long)
                .map(str::to_owned),
        );
        found.extend(
            path.split('/')
                .chain(
                    query
                        .split('&')
                        .map(|pair| pair.split_once('=').map_or(pair, |(_, value)| value)),
                )
                .filter(|part| is_token(part))
                .map(str::to_owned),
        );
        found.extend(
            [url.username(), url.password().unwrap_or_default()]
                .into_iter()
                .filter(|part| part.len() >= 4)
                .map(str::to_owned),
        );
        let decoded: Vec<String> = found.iter().filter_map(|text| decoded(text)).collect();
        found.extend(decoded);
        let escaped: Vec<String> = found
            .iter()
            .flat_map(|text| [text.replace('&', "&amp;"), text.replace('/', "\\/")])
            .collect();
        found.extend(escaped);
        let mut found: Vec<Vec<u8>> = found.into_iter().map(String::into_bytes).collect();
        // The longest first, so that a part of it does not leave the rest.
        found.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        found.dedup();
        found
    }
}

/// Whether a part of an address looks like a key and not like a word.
fn is_token(part: &str) -> bool {
    part.len() >= 16
        || (part.len() >= 8
            && part
                .bytes()
                .any(|b| b.is_ascii_digit() || b.is_ascii_uppercase()))
}

/// `text` without its percent-encoding, when it has any.
fn decoded(text: &str) -> Option<String> {
    if !text.contains('%') {
        return None;
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let byte = (bytes[at] == b'%')
            .then(|| text.get(at + 1..at + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        out.push(byte.unwrap_or(bytes[at]));
        at += if byte.is_some() { 3 } else { 1 };
    }
    String::from_utf8(out).ok()
}

/// A name that says itself that it is of this computer or its network.
fn place_of_name(name: &str) -> Place {
    if name == "localhost" {
        return Place::ThisComputer;
    }
    let local = !name.contains('.')
        || [".local", ".lan", ".home.arpa"]
            .iter()
            .any(|suffix| name.ends_with(suffix));
    if local {
        Place::LocalNetwork
    } else {
        Place::Public
    }
}

/// Where an address of the network is; `None` for one nothing listens at.
fn place_of(ip: IpAddr) -> Option<Place> {
    match ip {
        IpAddr::V4(ip) => place_of_v4(ip),
        IpAddr::V6(ip) => place_of_v6(ip),
    }
}

fn place_of_v4(ip: Ipv4Addr) -> Option<Place> {
    let [a, b, ..] = ip.octets();
    if ip.is_loopback() {
        Some(Place::ThisComputer)
    // The first is this computer on some systems, the others are groups.
    } else if a == 0 || a >= 224 {
        None
    // 100.64.0.0/10 is what a VPN such as Tailscale gives its computers.
    // 198.18.0.0/15 is not here: proxies such as Clash answer it for every
    // public name.
    } else if ip.is_private() || ip.is_link_local() || (a == 100 && b & 0xc0 == 64) {
        Some(Place::LocalNetwork)
    } else {
        Some(Place::Public)
    }
}

fn place_of_v6(ip: Ipv6Addr) -> Option<Place> {
    let segments = ip.segments();
    let last_v4 = || {
        let [.., a, b, c, d] = ip.octets();
        Ipv4Addr::new(a, b, c, d)
    };
    match segments {
        [0, 0, 0, 0, 0, 0, 0, 1] => Some(Place::ThisComputer),
        // An address of IPv4 inside one of IPv6: mapped, compatible, and what
        // a network without IPv4 translates.
        [0, 0, 0, 0, 0, 0 | 0xffff, ..] | [0x64, 0xff9b, 0, 0, 0, 0, ..] => place_of_v4(last_v4()),
        [0x2002, high, low, ..] => {
            let [[a, b], [c, d]] = [high.to_be_bytes(), low.to_be_bytes()];
            place_of_v4(Ipv4Addr::new(a, b, c, d))
        }
        [first, ..] if first & 0xff00 == 0xff00 => None,
        // Unique local, link-local and the older site-local.
        [first, ..] if first & 0xfe00 == 0xfc00 || first & 0xff80 == 0xfe80 => {
            Some(Place::LocalNetwork)
        }
        _ => Some(Place::Public),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_and_http_on_this_computer_are_taken() {
        for good in [
            "https://hooks.example/x?key=1",
            " HTTPS://user:pw@hooks.example ",
            "https://192.168.0.2/x",
            "https://[2001:db8::1]:8443/",
            "http://localhost:5678/hook",
            "http://127.0.0.1",
            "HTTP://[::1]:80/",
        ] {
            assert!(Target::typed(good, false).is_ok(), "{good}");
        }
        for bad in [
            "",
            "hooks.example",
            "ftp://hooks.example",
            "file:///etc/passwd",
            "https://",
            "https://:443/",
            "https:///hooks.example",
            "http://hooks.example",
            "http://localhost.evil.example",
            "http://localhost@evil.example",
            "http://me@localhost",
            "http://localhost\\@evil.example",
            "https://good.example\\@evil.example",
            "https://good.example\t.evil.example",
            "http://127.1",
            "http://2130706433",
            "https://0x7f.0.0.1/",
            "http://0.0.0.0/",
            "https://[::]/",
            "http://192.168.0.2",
            "http://nas.lan",
        ] {
            let refused = Target::typed(bad, false).unwrap_err();
            assert_eq!(refused, USE_HTTPS, "{bad}");
        }
        assert!(
            Target::typed(&format!("https://a.example/{}", "x".repeat(LONGEST)), false).is_err()
        );
    }

    #[test]
    fn plain_http_reaches_the_local_network_only_where_the_plugin_may() {
        for address in [
            "http://192.168.0.2:8080/x",
            "http://nas.lan",
            "http://nas",
            "http://100.100.1.2",
        ] {
            assert!(Target::typed(address, true).is_ok(), "{address}");
        }
        assert_eq!(
            Target::typed("http://hooks.example", true).unwrap_err(),
            USE_HTTPS_LAN
        );
    }

    #[test]
    fn a_public_name_does_not_lead_inside() {
        let leads = |address, lan, ip: &str| {
            Target::typed(address, lan)
                .unwrap()
                .may_lead_to([ip.parse().unwrap()])
        };
        for inside in [
            "127.0.0.1",
            "127.8.8.8",
            "::1",
            "::ffff:127.0.0.1",
            "::127.0.0.1",
            "0.0.0.0",
            "::",
            "224.0.0.1",
            "255.255.255.255",
            "ff02::1",
        ] {
            assert!(!leads("https://hooks.example", false, inside), "{inside}");
            assert!(!leads("https://hooks.example", true, inside), "{inside}");
        }
        for inside in [
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "fd00::1",
            "fe80::1",
            "::ffff:10.0.0.1",
            "64:ff9b::a00:1",
            "2002:a00:1::",
        ] {
            assert!(!leads("https://hooks.example", false, inside), "{inside}");
            assert!(leads("https://hooks.example", true, inside), "{inside}");
            assert!(leads("https://nas.lan", false, inside), "{inside}");
        }
        for outside in ["1.1.1.1", "198.18.0.5", "2606:4700::1111"] {
            assert!(leads("https://hooks.example", false, outside), "{outside}");
            assert!(!leads("http://nas.lan", true, outside), "{outside}");
            assert!(!leads("http://localhost", false, outside), "{outside}");
        }
        let mixed = ["1.1.1.1", "127.0.0.1"].map(|ip| ip.parse().unwrap());
        let address = Target::typed("https://hooks.example", false).unwrap();
        assert!(!address.may_lead_to(mixed));
    }

    #[test]
    fn debug_hides_the_address() {
        let address = Target::typed("https://hooks.example/k3y", false).unwrap();
        assert_eq!(format!("{address:?}"), "Target { place: Public, .. }");
    }
}
