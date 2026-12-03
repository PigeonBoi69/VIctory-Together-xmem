//! The dedicated multiplayer server: only the hub, not a player. Friends'
//! copies of the game join it (MULTIPLAYER tab: Join, this machine's
//! address, the port) and it relays where each one is to the others. It
//! runs anywhere Rust does (Windows, Linux, the Docker image) and needs
//! nothing of the game.
//!
//! ```text
//! victory-mp-server [--bind 0.0.0.0:47770] [--name "My server"] [--max-players 8]
//!                   [--allow allow.txt] [--bans bans.txt] [--status-secs 60]
//!                   [--save world-save.zip | --save off]
//! ```
//!
//! The server also keeps the session's **shared save** (`victory_mp::saves`): a game
//! save pack the players' launchers take before the game starts, and the games send
//! back after each of their saves (the newest is kept). It is served over TCP on the
//! same port number; `--save off` (or `MP_SAVE=off`) turns it off.
//!
//! Each option can also come from the environment (handy for Docker):
//! `MP_BIND`, `MP_PORT` (just the port, on all addresses), `MP_SERVER_NAME`,
//! `MP_MAX_PLAYERS`, `MP_ALLOW`, `MP_BANS`, `MP_STATUS_SECS`, `MP_SAVE`; a command-line
//! option wins. `RUST_LOG` sets the log level (`info` by default).
//!
//! `--allow` names a file of IP addresses, one a line (`#` starts a comment):
//! when it is given, only those may join, which keeps a server on the
//! internet private. `--bans` is the opposite: those addresses are turned
//! away, and a player already in is kicked when their address is added.
//! Both files are read again when they change, so no restart is needed.
//!
//! Typed commands (when there is a console): `list`, `kick <id>`,
//! `ban <id>` (adds the address to the bans file, when one is given),
//! `quit`.
//!
//! Our own protocol only (see the `victory_mp::proto` docs); it talks to
//! nothing but the game copies that join it.

use std::collections::HashSet;
use std::io::{self, BufRead};
use std::net::{IpAddr, SocketAddr, TcpListener, UdpSocket};
use std::sync::{Arc, Mutex};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};

use victory_mp::proto::MAX_PLAYERS;
use victory_mp::{Event, Host, Ms, Out, TICK_MS};

const USAGE: &str = "usage: victory-mp-server [--bind 0.0.0.0:47770] [--name NAME] [--max-players 8]
                         [--allow FILE] [--bans FILE] [--status-secs 60] [--save FILE|off]
(or the environment: MP_BIND / MP_PORT, MP_SERVER_NAME, MP_MAX_PLAYERS, MP_ALLOW, MP_BANS, MP_STATUS_SECS, MP_SAVE)";

struct Options {
    bind: SocketAddr,
    name: String,
    max_players: usize,
    allow: Option<PathBuf>,
    bans: Option<PathBuf>,
    status_secs: u64,
    /// The shared save's file (`None`: off).
    save: Option<PathBuf>,
}

fn options() -> Result<Options, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        return Err(String::new());
    }
    if let Some(bad) = args.iter().step_by(2).find(|a| {
        ![
            "--bind",
            "--port",
            "--name",
            "--max-players",
            "--allow",
            "--bans",
            "--status-secs",
            "--save",
        ]
        .contains(&a.as_str())
    }) {
        return Err(format!("unknown option `{bad}`"));
    }
    let get = |flag: &str, env: &str| {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1).cloned())
            .or_else(|| std::env::var(env).ok().filter(|v| !v.trim().is_empty()))
    };
    let bind = match (get("--bind", "MP_BIND"), get("--port", "MP_PORT")) {
        (Some(b), _) => b,
        (None, Some(p)) => format!("0.0.0.0:{}", p.trim()),
        (None, None) => "0.0.0.0:47770".to_owned(),
    };
    let bind = bind
        .trim()
        .parse()
        .map_err(|_| format!("`{bind}` is not an address like 0.0.0.0:47770"))?;
    let max_players = match get("--max-players", "MP_MAX_PLAYERS") {
        Some(v) => v
            .trim()
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=MAX_PLAYERS).contains(n))
            .ok_or_else(|| format!("max players must be 1 to {MAX_PLAYERS}, not `{v}`"))?,
        None => MAX_PLAYERS,
    };
    let status_secs = match get("--status-secs", "MP_STATUS_SECS") {
        Some(v) => v
            .trim()
            .parse()
            .map_err(|_| format!("`{v}` is not a number of seconds"))?,
        None => 60,
    };
    Ok(Options {
        bind,
        name: get("--name", "MP_SERVER_NAME").unwrap_or_else(|| "VIctory server".to_owned()),
        max_players,
        allow: get("--allow", "MP_ALLOW").map(PathBuf::from),
        bans: get("--bans", "MP_BANS").map(PathBuf::from),
        status_secs,
        save: match get("--save", "MP_SAVE") {
            Some(v) if v.trim().eq_ignore_ascii_case("off") => None,
            Some(v) => Some(PathBuf::from(v.trim())),
            None => Some(PathBuf::from("world-save.zip")),
        },
    })
}

/// A file of addresses, read again when it changes.
struct AddrList {
    path: PathBuf,
    stamp: Option<SystemTime>,
    ips: HashSet<IpAddr>,
    checked: Instant,
    /// Missing is fine (the bans file; the allow list must exist).
    optional: bool,
}

impl AddrList {
    fn new(path: PathBuf, optional: bool) -> AddrList {
        let mut l = AddrList {
            path,
            optional,
            stamp: None,
            ips: HashSet::new(),
            checked: Instant::now(),
        };
        l.reload(true);
        l
    }

    /// True when the list was read again.
    fn reload(&mut self, first: bool) -> bool {
        let stamp = std::fs::metadata(&self.path)
            .and_then(|m| m.modified())
            .ok();
        if !first && stamp == self.stamp {
            return false;
        }
        self.stamp = stamp;
        let text = match std::fs::read_to_string(&self.path) {
            Ok(t) => t,
            Err(e) => {
                // A bans file that is not there yet is simply empty.
                if first && !(self.optional && e.kind() == io::ErrorKind::NotFound) {
                    tracing::warn!(file = %self.path.display(), error = %e, "could not read the address list; taken as empty");
                }
                String::new()
            }
        };
        self.ips = text
            .lines()
            .map(|l| l.split('#').next().unwrap_or("").trim())
            .filter(|l| !l.is_empty())
            .filter_map(|l| match l.parse() {
                Ok(ip) => Some(ip),
                Err(_) => {
                    tracing::warn!(line = l, file = %self.path.display(), "not an IP address; skipped");
                    None
                }
            })
            .collect();
        tracing::info!(file = %self.path.display(), addresses = self.ips.len(), "address list read");
        true
    }

    /// Every few seconds, reads the file again if it changed.
    fn poll(&mut self) -> bool {
        if self.checked.elapsed() < Duration::from_secs(3) {
            return false;
        }
        self.checked = Instant::now();
        self.reload(false)
    }

    fn contains(&self, ip: IpAddr) -> bool {
        self.ips.contains(&ip) || self.ips.contains(&canonical(ip))
    }

    fn add(&mut self, ip: IpAddr) -> io::Result<()> {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        writeln!(f, "{ip}")?;
        self.ips.insert(ip);
        self.stamp = std::fs::metadata(&self.path)
            .and_then(|m| m.modified())
            .ok();
        Ok(())
    }
}

/// An IPv4 address that came in on an IPv6 socket, as plain IPv4.
fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        v4 => v4,
    }
}

/// Lines typed at the console, read on a thread of their own (none when
/// there is no console, as in a detached container).
fn console() -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("console".into())
        .spawn(move || {
            for line in io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
    rx
}

/// What the shared save's thread asks of the session: who may send it, who may take it.
#[derive(Default)]
struct Gate {
    players: HashSet<IpAddr>,
    allow: Option<HashSet<IpAddr>>,
    bans: HashSet<IpAddr>,
}

struct Server {
    socket: UdpSocket,
    host: Host,
    start: Instant,
    allow: Option<AddrList>,
    bans: Option<AddrList>,
    turned_away: u64,
}

impl Server {
    fn now(&self) -> Ms {
        self.start.elapsed().as_millis() as Ms
    }

    fn send(&self, outs: Vec<Out>) {
        for o in outs {
            if let Err(e) = self.socket.send_to(&o.bytes, o.to) {
                tracing::debug!(error = %e, to = %o.to, "send failed");
            }
        }
    }

    fn welcome(&self, from: SocketAddr) -> bool {
        let ip = canonical(from.ip());
        if self.bans.as_ref().is_some_and(|b| b.contains(ip)) {
            return false;
        }
        self.allow.as_ref().is_none_or(|a| a.contains(ip))
    }

    /// Kicks whoever the lists no longer let in.
    fn enforce(&mut self) {
        let ids: Vec<(u8, SocketAddr)> = self
            .host
            .players()
            .filter_map(|p| self.host.addr_of(p.id).map(|a| (p.id, a)))
            .collect();
        for (id, addr) in ids {
            if !self.welcome(addr) {
                tracing::info!(id, %addr, "kicked: no longer allowed");
                let outs = self.host.kick(id);
                self.send(outs);
            }
        }
    }

    fn list(&self) {
        let now = self.now();
        let mut n = 0;
        for p in self.host.players() {
            n += 1;
            let addr = self
                .host
                .addr_of(p.id)
                .map_or_else(|| "?".to_owned(), |a| a.to_string());
            let at = p
                .interp
                .sample(now)
                .map(|s| format!("({:.0}, {:.0}, {:.0})", s.pos[0], s.pos[1], s.pos[2]))
                .unwrap_or_else(|| "(nothing yet)".to_owned());
            let ping = p
                .rtt_ms
                .map_or_else(|| "?".to_owned(), |r| format!("{r} ms"));
            println!(
                "  #{} {:<16} {addr:<22} ping {ping:<7} at {at}",
                p.id, p.name
            );
        }
        println!("{n} player(s) connected");
    }

    fn command(&mut self, line: &str) -> bool {
        let mut words = line.split_whitespace();
        let id = |w: Option<&str>| w.and_then(|v| v.trim_start_matches('#').parse::<u8>().ok());
        match words.next() {
            None => {}
            Some("list" | "players" | "status") => self.list(),
            Some("kick") => match id(words.next()) {
                Some(id) => {
                    let outs = self.host.kick(id);
                    if outs.is_empty() {
                        println!("no player #{id}");
                    }
                    self.send(outs);
                }
                None => println!("kick <id>  (ids are in `list`)"),
            },
            Some("ban") => {
                match id(words.next()).and_then(|i| self.host.addr_of(i).map(|a| (i, a))) {
                    Some((id, addr)) => {
                        match &mut self.bans {
                            Some(b) => match b.add(canonical(addr.ip())) {
                                Ok(()) => println!("{} added to {}", addr.ip(), b.path.display()),
                                Err(e) => println!("could not write the bans file: {e}"),
                            },
                            None => println!("(no --bans file, so this lasts until they rejoin)"),
                        }
                        let outs = self.host.kick(id);
                        self.send(outs);
                    }
                    None => println!("ban <id>  (ids are in `list`)"),
                }
            }
            Some("quit" | "exit" | "stop") => return false,
            Some("help" | "?") => println!("commands: list, kick <id>, ban <id>, quit"),
            Some(other) => println!("unknown command `{other}` (try help)"),
        }
        true
    }
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_target(false)
        .with_ansi(io::IsTerminal::is_terminal(&io::stdout()))
        .init();
    let opts = match options() {
        Ok(o) => o,
        Err(e) => {
            if !e.is_empty() {
                eprintln!("{e}");
            }
            eprintln!("{USAGE}");
            std::process::exit(if e.is_empty() { 0 } else { 2 });
        }
    };
    let socket = match UdpSocket::bind(opts.bind) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("could not listen on {}: {e}", opts.bind);
            std::process::exit(1);
        }
    };
    if let Err(e) = socket.set_read_timeout(Some(Duration::from_millis(5))) {
        eprintln!("could not set up the socket: {e}");
        std::process::exit(1);
    }
    let mut server = Server {
        socket,
        host: Host::dedicated(&opts.name, opts.max_players),
        start: Instant::now(),
        allow: opts.allow.clone().map(|p| AddrList::new(p, false)),
        bans: opts.bans.clone().map(|p| AddrList::new(p, true)),
        turned_away: 0,
    };
    tracing::info!(
        name = %opts.name,
        addr = %server.socket.local_addr().unwrap_or(opts.bind),
        max_players = opts.max_players,
        private = server.allow.is_some(),
        "dedicated multiplayer server up (UDP); type `help` for commands"
    );
    if server.allow.as_ref().is_some_and(|a| a.ips.is_empty()) {
        tracing::warn!(
            "the allow list is empty, so nobody can join until addresses are added to it"
        );
    }
    // The shared save, on TCP at the same address.
    let gate = Arc::new(Mutex::new(Gate::default()));
    if let Some(path) = opts.save.clone() {
        match TcpListener::bind(opts.bind) {
            Ok(listener) => {
                let store = Arc::new(victory_mp::saves::SaveStore::new(path.clone()));
                let (g1, g2) = (Arc::clone(&gate), Arc::clone(&gate));
                let access = Arc::new(victory_mp::saves::Access {
                    may_get: Box::new(move |ip| {
                        let g = g1.lock().unwrap_or_else(|e| e.into_inner());
                        !g.bans.contains(&ip) && g.allow.as_ref().is_none_or(|a| a.contains(&ip))
                    }),
                    may_put: Box::new(move |ip| {
                        let g = g2.lock().unwrap_or_else(|e| e.into_inner());
                        g.players.contains(&ip) && !g.bans.contains(&ip)
                    }),
                });
                tracing::info!(file = %path.display(), has_one = store.current().is_some(), "shared save: served on TCP (the players' launchers take it; their games send it back)");
                let _ = std::thread::Builder::new().name("shared-save".into()).spawn(move || victory_mp::saves::serve(listener, store, access));
            }
            Err(e) => tracing::warn!(error = %e, addr = %opts.bind, "shared save: could not listen on TCP; it is off"),
        }
    }
    let commands = console();
    let mut buf = [0u8; 2048];
    let mut next_tick: Ms = 0;
    let mut next_status = Instant::now() + Duration::from_secs(opts.status_secs.max(1));
    loop {
        match server.socket.recv_from(&mut buf) {
            Ok((n, from)) => {
                if server.welcome(from) {
                    let now = server.now();
                    let outs = server.host.handle(from, &buf[..n], now);
                    server.send(outs);
                } else {
                    server.turned_away += 1;
                    if server.turned_away.is_power_of_two() {
                        tracing::info!(%from, total = server.turned_away, "turned away a datagram (banned or not allowed)");
                    }
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::ConnectionReset
                ) => {}
            Err(e) => {
                tracing::error!(error = %e, "the socket failed; stopping");
                std::process::exit(1);
            }
        }
        let now = server.now();
        if now >= next_tick {
            next_tick = now + TICK_MS;
            let outs = server.host.tick(now);
            {
                let mut g = gate.lock().unwrap_or_else(|e| e.into_inner());
                g.players = server.host.players().filter_map(|p| server.host.addr_of(p.id)).map(|a| canonical(a.ip())).collect();
                g.allow = server.allow.as_ref().map(|a| a.ips.iter().map(|ip| canonical(*ip)).collect());
                g.bans = server.bans.as_ref().map(|b| b.ips.iter().map(|ip| canonical(*ip)).collect()).unwrap_or_default();
            }
            server.send(outs);
            for e in server.host.drain_events() {
                match e {
                    Event::PlayerJoined { id, name } => {
                        let addr = server
                            .host
                            .addr_of(id)
                            .map(|a| a.to_string())
                            .unwrap_or_default();
                        tracing::info!(id, %name, %addr, players = server.host.players().count(), "joined");
                    }
                    Event::PlayerLeft { id, name } => {
                        tracing::info!(id, %name, players = server.host.players().count(), "left");
                    }
                    _ => {}
                }
            }
            let changed = server.allow.as_mut().is_some_and(AddrList::poll)
                | server.bans.as_mut().is_some_and(AddrList::poll);
            if changed {
                server.enforce();
            }
        }
        if opts.status_secs > 0 && Instant::now() >= next_status {
            next_status = Instant::now() + Duration::from_secs(opts.status_secs);
            tracing::info!(
                players = server.host.players().count(),
                dropped = server.host.dropped,
                "status"
            );
        }
        while let Ok(line) = commands.try_recv() {
            if !server.command(line.trim()) {
                tracing::info!("stopping");
                return;
            }
        }
    }
}
