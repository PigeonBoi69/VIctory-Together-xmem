//! What the launcher's `VICTORY_MP_*` variables say (`apps/victory`'s
//! `launcher/choices.rs` writes them; it passes none unless multiplayer is
//! on and the choice is complete).

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs};

use crate::proto;

/// The port a session uses unless another is chosen.
pub const DEFAULT_PORT: u16 = 47770;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Host,
    Join,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub role: Role,
    pub name: String,
    /// Joining: the host's address. Hosting: the interface to listen on
    /// (blank: all).
    pub addr: String,
    pub port: u16,
}

impl Config {
    /// The configuration `get` (an environment lookup) describes: `Ok(None)`
    /// when `VICTORY_MP` is not on, an error when it is on but does not make
    /// sense (the session is then not started, with the reason logged).
    pub fn from_vars(get: impl Fn(&str) -> Option<String>) -> Result<Option<Config>, String> {
        let on = get("VICTORY_MP")
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "on"));
        if !on {
            return Ok(None);
        }
        let role = match get("VICTORY_MP_MODE").as_deref().map(str::trim) {
            Some("host") => Role::Host,
            Some("join") | None => Role::Join,
            Some(other) => return Err(format!("VICTORY_MP_MODE is `{other}`, not host or join")),
        };
        let port = match get("VICTORY_MP_PORT")
            .map(|p| p.trim().to_owned())
            .filter(|p| !p.is_empty())
        {
            None => DEFAULT_PORT,
            Some(p) => p
                .parse::<u16>()
                .ok()
                .filter(|&p| p != 0)
                .ok_or_else(|| format!("VICTORY_MP_PORT `{p}` is not a port"))?,
        };
        let addr = get("VICTORY_MP_ADDR")
            .unwrap_or_default()
            .trim()
            .trim_matches(['[', ']'])
            .to_owned();
        if role == Role::Join && addr.is_empty() {
            return Err("VICTORY_MP_ADDR is empty: joining needs the host's address".to_owned());
        }
        let name = proto::clean_name(&get("VICTORY_MP_NAME").unwrap_or_default());
        Ok(Some(Config {
            role,
            name,
            addr,
            port,
        }))
    }

    /// The address to bind (hosting) or to send to (joining).
    pub fn socket_addr(&self) -> io::Result<SocketAddr> {
        if self.role == Role::Host && self.addr.is_empty() {
            return Ok(SocketAddr::new(
                IpAddr::V4(Ipv4Addr::UNSPECIFIED),
                self.port,
            ));
        }
        (self.addr.as_str(), self.port)
            .to_socket_addrs()?
            .next()
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("`{}` has no address", self.addr),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(list: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: std::collections::HashMap<String, String> = list
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |k| map.get(k).cloned()
    }

    #[test]
    fn off_unless_asked() {
        assert_eq!(Config::from_vars(vars(&[])), Ok(None));
        assert_eq!(
            Config::from_vars(vars(&[("VICTORY_MP", "0"), ("VICTORY_MP_MODE", "host")])),
            Ok(None)
        );
    }

    #[test]
    fn what_the_launcher_passes() {
        let c = Config::from_vars(vars(&[
            ("VICTORY_MP", "1"),
            ("VICTORY_MP_MODE", "join"),
            ("VICTORY_MP_NAME", "Ann"),
            ("VICTORY_MP_ADDR", "192.168.1.20"),
            ("VICTORY_MP_PORT", "5000"),
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(
            c,
            Config {
                role: Role::Join,
                name: "Ann".into(),
                addr: "192.168.1.20".into(),
                port: 5000
            }
        );
        assert_eq!(
            c.socket_addr().unwrap(),
            "192.168.1.20:5000".parse().unwrap()
        );
        let host = Config::from_vars(vars(&[("VICTORY_MP", "1"), ("VICTORY_MP_MODE", "host")]))
            .unwrap()
            .unwrap();
        assert_eq!(
            (host.role, host.port, host.name.as_str()),
            (Role::Host, DEFAULT_PORT, "Player")
        );
        assert_eq!(
            host.socket_addr().unwrap().to_string(),
            format!("0.0.0.0:{DEFAULT_PORT}")
        );
    }

    #[test]
    fn nonsense_is_an_error_not_a_guess() {
        let bad = |extra: &[(&str, &str)]| {
            let mut all = vec![("VICTORY_MP", "1")];
            all.extend_from_slice(extra);
            Config::from_vars(vars(&all))
        };
        assert!(bad(&[]).is_err(), "joining without an address");
        assert!(bad(&[("VICTORY_MP_MODE", "both")]).is_err());
        assert!(bad(&[("VICTORY_MP_MODE", "host"), ("VICTORY_MP_PORT", "0")]).is_err());
        assert!(bad(&[("VICTORY_MP_MODE", "host"), ("VICTORY_MP_PORT", "99999")]).is_err());
    }

    #[test]
    fn an_ipv6_literal_works_bracketed_or_not() {
        for addr in ["::1", "[::1]"] {
            let c = Config::from_vars(vars(&[("VICTORY_MP", "1"), ("VICTORY_MP_ADDR", addr)]))
                .unwrap()
                .unwrap();
            assert_eq!(
                c.socket_addr().unwrap().to_string(),
                format!("[::1]:{DEFAULT_PORT}")
            );
        }
    }
}
