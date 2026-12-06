//! The links the check app reads, and where it may connect (design 3.2 and
//! 8.12).
//!
//! - A camera link, the listener's: `http://<ip>:<port>/#camera=<32 hex>&key=<64 hex>`.
//! - Today's LocalGPT link, for steps 14 and 15 only: `http://<ip>:<port>/#pair=<32 hex>`.
//!
//! The address must be an IP address on a local network: 10/8, 172.16/12,
//! 192.168/16, link-local 169.254/16, or IPv6 fc00::/7 or fe80::/10.

use std::net::{IpAddr, SocketAddr};

use crate::channel::unhex;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    /// The listener: a one-time code and the computer's public key.
    Camera {
        addr: SocketAddr,
        code: String,
        key: [u8; 32],
    },
    /// Today's LocalGPT, which has no channel yet.
    Browser { addr: SocketAddr, code: String },
}

impl Link {
    pub fn addr(&self) -> SocketAddr {
        match self {
            Link::Camera { addr, .. } | Link::Browser { addr, .. } => *addr,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkError {
    NotALink,
    NotLocal(SocketAddr),
}

impl LinkError {
    /// What the app says (design 1.3's words).
    pub fn words(&self) -> String {
        match self {
            LinkError::NotALink => "That isn't a LocalGPT Camera link. On the Mac: run the listener and copy the link it prints.".into(),
            LinkError::NotLocal(addr) => format!(
                "{} isn't on a local network. LocalGPT Camera only connects to a computer on the same Wi-Fi.",
                addr.ip()
            ),
        }
    }
}

pub fn parse(text: &str) -> Result<Link, LinkError> {
    let text = text.trim();
    let rest = text.strip_prefix("http://").ok_or(LinkError::NotALink)?;
    let (authority, fragment) = rest.split_once('#').ok_or(LinkError::NotALink)?;
    let authority = authority.trim_end_matches('/');
    if authority.contains('/') {
        return Err(LinkError::NotALink);
    }
    let addr: SocketAddr = authority.parse().map_err(|_| LinkError::NotALink)?;
    let mut camera = None;
    let mut pair = None;
    let mut key = None;
    for part in fragment.split('&') {
        match part.split_once('=') {
            Some(("camera", v)) => camera = Some(v),
            Some(("pair", v)) => pair = Some(v),
            Some(("key", v)) => key = Some(v),
            _ => {}
        }
    }
    let code_ok = |c: &str| c.len() == 32 && c.bytes().all(|b| b.is_ascii_hexdigit());
    let link = match (camera, pair, key) {
        (Some(code), None, Some(key)) if code_ok(code) => Link::Camera {
            addr,
            code: code.to_ascii_lowercase(),
            key: unhex::<32>(key).ok_or(LinkError::NotALink)?,
        },
        (None, Some(code), None) if code_ok(code) => Link::Browser {
            addr,
            code: code.to_ascii_lowercase(),
        },
        _ => return Err(LinkError::NotALink),
    };
    if !is_local(addr.ip()) {
        return Err(LinkError::NotLocal(addr));
    }
    Ok(link)
}

/// Private and link-local addresses; never loopback, public or a VPN's
/// 100.64/10.
pub fn is_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            a == 10
                || (a == 172 && (16..32).contains(&b))
                || (a == 192 && b == 168)
                || (a == 169 && b == 254)
        }
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
    const CODE: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn a_camera_link_reads() {
        let link = parse(&format!(
            "  http://192.168.1.20:9890/#camera={CODE}&key={KEY}\n"
        ))
        .unwrap();
        let Link::Camera { addr, code, key } = link else {
            panic!()
        };
        assert_eq!(addr.to_string(), "192.168.1.20:9890");
        assert_eq!(code, CODE);
        assert_eq!(key[1], 0x11);
    }

    #[test]
    fn todays_link_reads_as_a_browser_link() {
        let link = parse(&format!("http://10.0.0.5:9880/#pair={CODE}")).unwrap();
        assert!(matches!(link, Link::Browser { .. }));
    }

    #[test]
    fn only_local_addresses_pass() {
        for ip in [
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.1",
            "192.168.0.1",
            "169.254.3.4",
            "[fd00::1]",
            "[fe80::1]",
        ] {
            assert!(
                parse(&format!("http://{ip}:9890/#camera={CODE}&key={KEY}")).is_ok(),
                "{ip}"
            );
        }
        for ip in [
            "127.0.0.1",
            "8.8.8.8",
            "172.32.0.1",
            "100.64.0.1",
            "[::1]",
            "[2001:db8::1]",
        ] {
            assert!(
                matches!(
                    parse(&format!("http://{ip}:9890/#camera={CODE}&key={KEY}")),
                    Err(LinkError::NotLocal(_))
                ),
                "{ip}"
            );
        }
    }

    #[test]
    fn anything_else_is_not_a_link() {
        for text in [
            "",
            "hello",
            &format!("https://192.168.1.2:9890/#camera={CODE}&key={KEY}"),
            &format!("http://192.168.1.2:9890/#camera={CODE}"),
            &format!("http://192.168.1.2:9890/#camera=abc&key={KEY}"),
            &format!("http://192.168.1.2:9890/#camera={CODE}&key=00"),
            &format!("http://192.168.1.2/#camera={CODE}&key={KEY}"),
            &format!("http://name.local:9890/#camera={CODE}&key={KEY}"),
            &format!("http://192.168.1.2:9890/x#camera={CODE}&key={KEY}"),
        ] {
            assert_eq!(parse(text), Err(LinkError::NotALink), "{text}");
        }
    }
}
