//! A host or client on a UDP socket, in a thread of its own. The game's
//! threads only ever touch two short locks: they hand in the local player's
//! snapshot and take the others' sampled positions. The thread never blocks
//! on anything but its socket's 5 ms read, and a slow frame cannot slow the
//! network (the snapshots go out on this thread's own 20 Hz clock).

use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::config::{Config, Role};
use crate::proto::{self, MAX_PLAYERS};
use crate::{Client, Event, Gone, Host, Ms, Out, Remote, Sample, Snapshot, TICK_MS};

/// Damage done to what we send, to try the protocol on a bad network (tests
/// and the headless tools; `Impair::default()` is none).
#[derive(Clone, Copy, Debug, Default)]
pub struct Impair {
    /// 0.0-1.0: the share of datagrams lost.
    pub loss: f32,
    /// 0.0-1.0: the share sent twice.
    pub duplicate: f32,
    /// Each datagram is held up to this long, so they arrive out of order.
    pub max_delay_ms: u64,
    pub seed: u64,
}

/// A small xorshift generator (no dependency; not for anything secret).
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64) -> Rng {
        Rng(seed | 1)
    }
    pub(crate) fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    /// 0.0 up to, not including, 1.0.
    pub(crate) fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
}

struct Wire {
    socket: UdpSocket,
    impair: Impair,
    rng: Rng,
    held: Vec<(Ms, Out)>,
    /// A failed send is said once at warn level (the rest at debug).
    failed: bool,
}

impl Wire {
    fn send(&mut self, outs: Vec<Out>, now: Ms) {
        for out in outs {
            let copies = if self.rng.unit() < self.impair.duplicate {
                2
            } else {
                1
            };
            for _ in 0..copies {
                if self.rng.unit() < self.impair.loss {
                    continue;
                }
                let delay = if self.impair.max_delay_ms == 0 {
                    0
                } else {
                    self.rng.next() % (self.impair.max_delay_ms + 1)
                };
                if delay == 0 {
                    self.raw(&out);
                } else {
                    self.held.push((now + delay, out.clone()));
                }
            }
        }
    }

    fn raw(&mut self, out: &Out) {
        if let Err(e) = self.socket.send_to(&out.bytes, out.to) {
            if self.failed {
                tracing::debug!(error = %e, to = %out.to, "multiplayer: send failed");
            } else {
                self.failed = true;
                tracing::warn!(error = %e, to = %out.to, "multiplayer: a send failed (more at debug level)");
            }
        }
    }

    fn flush(&mut self, now: Ms) {
        let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.held)
            .into_iter()
            .partition(|(at, _)| *at <= now);
        self.held = later;
        for (_, out) in due {
            self.raw(&out);
        }
    }
}

enum Core {
    Host(Host),
    Client(Client),
}

struct Shared {
    core: Mutex<Core>,
    stop: AtomicBool,
    start: Instant,
}

impl Shared {
    fn now(&self) -> Ms {
        self.start.elapsed().as_millis() as Ms
    }
    fn core(&self) -> MutexGuard<'_, Core> {
        self.core.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A player to show.
#[derive(Clone, Debug)]
pub struct PlayerView {
    pub id: u8,
    pub name: String,
    pub rtt_ms: Option<u32>,
    /// Where to draw them now (`None`: nothing has arrived from them yet).
    pub sample: Option<Sample>,
}

/// For the launcher's and the overlay's status line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub role: Role,
    /// Hosting, or a client let in.
    pub connected: bool,
    pub id: Option<u8>,
    /// A client's round trip to the host.
    pub ping_ms: Option<u32>,
    /// Everyone in the session, us included.
    pub players: usize,
    /// A client that is out, and why.
    pub gone: Option<Gone>,
}

pub struct Session {
    shared: Arc<Shared>,
    role: Role,
    local_addr: SocketAddr,
    thread: Option<JoinHandle<()>>,
}

impl Session {
    /// Starts what `cfg` says (the launcher's choice).
    pub fn start(cfg: &Config, impair: Impair) -> io::Result<Session> {
        let addr = cfg.socket_addr()?;
        match cfg.role {
            Role::Host => Session::host(addr, &cfg.name, MAX_PLAYERS, impair),
            Role::Join => Session::join(addr, &cfg.name, impair),
        }
    }

    /// Hosts on `bind`.
    pub fn host(
        bind: SocketAddr,
        name: &str,
        max_players: usize,
        impair: Impair,
    ) -> io::Result<Session> {
        let socket = UdpSocket::bind(bind)?;
        tracing::info!(addr = %socket.local_addr()?, "multiplayer: hosting");
        Session::run(
            socket,
            Role::Host,
            Core::Host(Host::new(name, max_players)),
            impair,
        )
    }

    /// Joins the host at `server`.
    pub fn join(server: SocketAddr, name: &str, impair: Impair) -> io::Result<Session> {
        let any: SocketAddr = if server.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        }
        .parse()
        .map_err(io::Error::other)?;
        let socket = UdpSocket::bind(any)?;
        tracing::info!(%server, "multiplayer: joining");
        Session::run(
            socket,
            Role::Join,
            Core::Client(Client::new(server, name)),
            impair,
        )
    }

    fn run(socket: UdpSocket, role: Role, core: Core, impair: Impair) -> io::Result<Session> {
        socket.set_read_timeout(Some(Duration::from_millis(5)))?;
        let local_addr = socket.local_addr()?;
        let shared = Arc::new(Shared {
            core: Mutex::new(core),
            stop: AtomicBool::new(false),
            start: Instant::now(),
        });
        let mut wire = Wire {
            socket,
            impair,
            rng: Rng::new(impair.seed ^ 0x9e37_79b9_7f4a_7c15),
            held: Vec::new(),
            failed: false,
        };
        let s = Arc::clone(&shared);
        let thread = std::thread::Builder::new().name("victory-mp".into()).spawn(move || {
            let mut buf = [0u8; 2048];
            let mut next_tick: Ms = 0;
            while !s.stop.load(Ordering::Relaxed) {
                match wire.socket.recv_from(&mut buf) {
                    Ok((n, from)) => {
                        let now = s.now();
                        let outs = match &mut *s.core() {
                            Core::Host(h) => h.handle(from, &buf[..n], now),
                            Core::Client(c) => c.handle(from, &buf[..n], now),
                        };
                        wire.send(outs, now);
                    }
                    Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
                    // Windows reports an ICMP "port unreachable" for an earlier send
                    // as an error on the next read; it is not ours to stop for.
                    Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {}
                    Err(e) => {
                        tracing::warn!(error = %e, "multiplayer: the socket failed; the session ends");
                        break;
                    }
                }
                let now = s.now();
                if now >= next_tick {
                    next_tick = now + TICK_MS;
                    let outs = match &mut *s.core() {
                        Core::Host(h) => h.tick(now),
                        Core::Client(c) => c.tick(now),
                    };
                    wire.send(outs, now);
                }
                wire.flush(s.now());
            }
            // A client says goodbye, past any impairment.
            if let Core::Client(c) = &mut *s.core() {
                for out in c.leave() {
                    wire.raw(&out);
                }
            }
        })?;
        Ok(Session {
            shared,
            role,
            local_addr,
            thread: Some(thread),
        })
    }

    /// The address the socket is bound to (the port, when 0 was asked).
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn role(&self) -> Role {
        self.role
    }

    /// The local player's position now. `snapshot.t_ms` is set here, from
    /// this session's clock, so the caller need not keep one.
    pub fn set_local(&self, mut snapshot: Snapshot) {
        snapshot.t_ms = self.shared.now() as u32;
        match &mut *self.shared.core() {
            Core::Host(h) => h.set_local(snapshot),
            Core::Client(c) => c.set_local(snapshot),
        }
    }

    /// The other players, with where to draw each now.
    pub fn players(&self) -> Vec<PlayerView> {
        let now = self.shared.now();
        let view = |r: &Remote| PlayerView {
            id: r.id,
            name: r.name.clone(),
            rtt_ms: r.rtt_ms,
            sample: r.interp.sample(now),
        };
        match &*self.shared.core() {
            Core::Host(h) => h.players().map(view).collect(),
            Core::Client(c) => c.players().map(view).collect(),
        }
    }

    pub fn drain_events(&self) -> Vec<Event> {
        match &mut *self.shared.core() {
            Core::Host(h) => h.drain_events(),
            Core::Client(c) => c.drain_events(),
        }
    }

    pub fn status(&self) -> Status {
        match &*self.shared.core() {
            Core::Host(h) => Status {
                role: Role::Host,
                connected: true,
                id: Some(proto::HOST_ID),
                ping_ms: None,
                players: h.players().count() + 1,
                gone: None,
            },
            Core::Client(c) => Status {
                role: Role::Join,
                connected: c.phase() == crate::client::Phase::Connected,
                id: c.id(),
                ping_ms: c.rtt_ms(),
                players: c.players().count() + usize::from(c.id().is_some()),
                gone: match c.phase() {
                    crate::client::Phase::Closed(g) => Some(g),
                    _ => None,
                },
            },
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
