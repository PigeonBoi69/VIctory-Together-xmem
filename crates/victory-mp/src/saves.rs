//! The session's shared game save: one save pack ([`crate::savepack`]) the
//! dedicated server keeps, so everyone plays on the same story instead of
//! their own. Before a game starts, its launcher takes the server's save in
//! place of the player's own (packed into a backup first); while it runs,
//! the game sends its saves back each time it has written them, and the
//! newest is kept.
//!
//! It goes over TCP on the same port number as the session's UDP (a save is
//! hundreds of kilobytes; UDP datagrams are for the 20 Hz positions). Our
//! own small protocol, one request a connection:
//!
//! ```text
//! VTS1 GET\n            -> OK <len>\n<pack bytes> | NONE\n
//! VTS1 INFO\n           -> OK <len> <files> <made...>\n | NONE\n
//! VTS1 PUT <len>\n<pack> -> OK\n | ERR <why>\n
//! ```
//!
//! Anyone the server lets in (its allow and ban lists) may GET; only an
//! address that is in the session now may PUT, and only a pack that reads as
//! one (names under `saves/`, CRCs, size) is kept.

use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};

use crate::savepack;

const MAGIC: &str = "VTS1";
/// The largest pack sent or taken.
pub const MAX_PACK: usize = 64 << 20;
/// Connections served at once (the rest wait in the listen queue).
const MAX_AT_ONCE: usize = 16;
const IO_TIMEOUT: Duration = Duration::from_secs(20);

/// Where the server keeps the shared save: the pack and a line about it.
pub struct SaveStore {
    path: PathBuf,
}

impl SaveStore {
    pub fn new(path: PathBuf) -> SaveStore {
        SaveStore { path }
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// The shared save, if one was sent yet.
    pub fn current(&self) -> Option<Vec<u8>> {
        std::fs::read(&self.path).ok().filter(|b| !b.is_empty())
    }

    /// Keeps `bytes` as the shared save if it reads as a save pack.
    pub fn store(&self, bytes: &[u8], from: &str) -> Result<savepack::Info> {
        ensure!(bytes.len() <= MAX_PACK, "too big");
        let (info, _) = savepack::read_bytes(bytes)?;
        if let Some(dir) = self.path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("part");
        std::fs::write(&tmp, bytes).with_context(|| format!("writing {}", tmp.display()))?;
        std::fs::rename(&tmp, &self.path).with_context(|| format!("writing {}", self.path.display()))?;
        tracing::info!(from, files = info.files, kb = bytes.len() / 1024, made = %info.made, "shared save: a newer one was kept");
        Ok(info)
    }
}

/// Who may do what, asked for each connection's address.
pub struct Access {
    /// May take the save (not banned; on the allow list when there is one).
    pub may_get: Box<dyn Fn(IpAddr) -> bool + Send + Sync>,
    /// May send one (in the session now).
    pub may_put: Box<dyn Fn(IpAddr) -> bool + Send + Sync>,
}

/// Serves `store` on `listener` until the process ends (run it on a thread of its own).
pub fn serve(listener: TcpListener, store: Arc<SaveStore>, access: Arc<Access>) {
    let busy = Arc::new(AtomicUsize::new(0));
    for conn in listener.incoming() {
        let Ok(stream) = conn else { continue };
        let Ok(peer) = stream.peer_addr() else { continue };
        let ip = canonical(peer.ip());
        if !(access.may_get)(ip) {
            continue;
        }
        if busy.fetch_add(1, Ordering::AcqRel) >= MAX_AT_ONCE {
            busy.fetch_sub(1, Ordering::AcqRel);
            continue;
        }
        let (store, access, busy) = (Arc::clone(&store), Arc::clone(&access), Arc::clone(&busy));
        let _ = std::thread::Builder::new().name("shared-save".into()).spawn(move || {
            if let Err(e) = answer(stream, ip, &store, &access) {
                tracing::debug!(%peer, error = %format!("{e:#}"), "shared save: a request failed");
            }
            busy.fetch_sub(1, Ordering::AcqRel);
        });
    }
}

fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        v4 => v4,
    }
}

/// One line (up to `\n`, at most 128 bytes).
fn read_line(s: &mut impl Read) -> Result<String> {
    let mut line = Vec::new();
    let mut b = [0u8; 1];
    loop {
        s.read_exact(&mut b)?;
        if b[0] == b'\n' {
            break;
        }
        ensure!(line.len() < 128, "a request line too long");
        line.push(b[0]);
    }
    Ok(String::from_utf8_lossy(&line).trim().to_owned())
}

fn answer(mut s: TcpStream, ip: IpAddr, store: &SaveStore, access: &Access) -> Result<()> {
    s.set_read_timeout(Some(IO_TIMEOUT))?;
    s.set_write_timeout(Some(IO_TIMEOUT))?;
    let line = read_line(&mut s)?;
    let mut words = line.split_whitespace();
    ensure!(words.next() == Some(MAGIC), "not ours");
    match (words.next(), words.next()) {
        (Some("GET"), None) => match store.current() {
            Some(bytes) => {
                s.write_all(format!("OK {}\n", bytes.len()).as_bytes())?;
                s.write_all(&bytes)?;
                tracing::info!(%ip, kb = bytes.len() / 1024, "shared save: sent");
            }
            None => s.write_all(b"NONE\n")?,
        },
        (Some("INFO"), None) => match store.current().and_then(|b| Some((savepack::read_bytes(&b).ok()?.0, b.len()))) {
            Some((info, len)) => s.write_all(format!("OK {len} {} {}\n", info.files, info.made).as_bytes())?,
            None => s.write_all(b"NONE\n")?,
        },
        (Some("PUT"), Some(len)) => {
            let len: usize = len.parse().context("a length")?;
            if len > MAX_PACK {
                s.write_all(b"ERR too big\n")?;
                return Ok(());
            }
            // (Read before any answer, so a sender still writing gets it.)
            let mut bytes = vec![0u8; len];
            s.read_exact(&mut bytes)?;
            if !(access.may_put)(ip) {
                s.write_all(b"ERR only a player in the session may send the save\n")?;
                return Ok(());
            }
            match store.store(&bytes, &ip.to_string()) {
                Ok(_) => s.write_all(b"OK\n")?,
                Err(e) => s.write_all(format!("ERR {}\n", format!("{e:#}").replace('\n', " ")).as_bytes())?,
            }
        }
        _ => bail!("an unknown request: {line}"),
    }
    Ok(())
}

fn connect(addr: SocketAddr, timeout: Duration) -> Result<TcpStream> {
    let s = TcpStream::connect_timeout(&addr, timeout).with_context(|| format!("the server's shared save at {addr} (TCP)"))?;
    s.set_read_timeout(Some(IO_TIMEOUT))?;
    s.set_write_timeout(Some(IO_TIMEOUT))?;
    Ok(s)
}

/// The server's shared save (`None`: it has none yet).
pub fn fetch(addr: SocketAddr, timeout: Duration) -> Result<Option<Vec<u8>>> {
    let mut s = connect(addr, timeout)?;
    s.write_all(format!("{MAGIC} GET\n").as_bytes())?;
    let line = read_line(&mut s)?;
    if line == "NONE" {
        return Ok(None);
    }
    let len: usize = line.strip_prefix("OK ").context("an odd answer")?.trim().parse().context("an odd length")?;
    ensure!(len <= MAX_PACK, "the server's save is too big");
    let mut bytes = vec![0u8; len];
    s.read_exact(&mut bytes)?;
    Ok(Some(bytes))
}

/// Sends `pack` as the server's shared save.
pub fn upload(addr: SocketAddr, pack: &[u8], timeout: Duration) -> Result<()> {
    ensure!(pack.len() <= MAX_PACK, "the save is too big to send");
    let mut s = connect(addr, timeout)?;
    s.write_all(format!("{MAGIC} PUT {}\n", pack.len()).as_bytes())?;
    s.write_all(pack)?;
    let line = read_line(&mut s)?;
    match line.strip_prefix("ERR ") {
        Some(why) => bail!("the server kept its save: {why}"),
        None if line == "OK" => Ok(()),
        None => bail!("an odd answer: {line}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_save_goes_up_and_comes_back_and_strangers_cannot_send() {
        let tmp = tempfile::tempdir().unwrap();
        let saves = tmp.path().join("a/7952987A/saves");
        std::fs::create_dir_all(saves.join("U/x")).unwrap();
        std::fs::write(saves.join("U/x/0"), b"progress").unwrap();
        let (_, pack) = savepack::pack_bytes("7952987A", &saves, "").unwrap();
        let store = Arc::new(SaveStore::new(tmp.path().join("srv/world-save.zip")));
        let allowed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let a = Arc::clone(&allowed);
        let access = Arc::new(Access { may_get: Box::new(|_| true), may_put: Box::new(move |_| a.load(Ordering::Relaxed)) });
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let st = Arc::clone(&store);
        std::thread::spawn(move || serve(listener, st, access));
        let t = Duration::from_secs(5);
        assert_eq!(fetch(addr, t).unwrap(), None);
        assert!(upload(addr, &pack, t).unwrap_err().to_string().contains("only a player"));
        allowed.store(true, Ordering::Relaxed);
        assert!(upload(addr, b"not a pack", t).is_err());
        upload(addr, &pack, t).unwrap();
        let back = fetch(addr, t).unwrap().unwrap();
        assert_eq!(back, pack);
        let into = tmp.path().join("b");
        savepack::import_bytes(&back, &into, &tmp.path().join("k")).unwrap();
        assert_eq!(std::fs::read(into.join("7952987A/saves/U/x/0")).unwrap(), b"progress");
    }
}
