//! The protocol over a simulated network: loss, duplicates, reordering,
//! silence. No sockets and no real time, so every run is the same.

use std::collections::HashSet;
use std::net::SocketAddr;

use victory_mp::client::Phase;
use victory_mp::proto::{self, Message, Packet};
use victory_mp::{Client, Event, Gone, Host, Out, RejectReason, Snapshot};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
}

struct Net {
    now: u64,
    rng: Rng,
    loss: f32,
    dup: f32,
    delay: u64,
    /// (due, to, from, bytes)
    q: Vec<(u64, SocketAddr, SocketAddr, Vec<u8>)>,
    /// Nothing gets to or from these.
    cut: HashSet<SocketAddr>,
    host_addr: SocketAddr,
}

impl Net {
    fn new(seed: u64, loss: f32, dup: f32, delay: u64) -> Net {
        Net {
            now: 0,
            rng: Rng(seed | 1),
            loss,
            dup,
            delay,
            q: Vec::new(),
            cut: HashSet::new(),
            host_addr: addr(1, 1000),
        }
    }

    fn send(&mut self, from: SocketAddr, outs: Vec<Out>) {
        for o in outs {
            let copies = if self.rng.unit() < self.dup { 2 } else { 1 };
            for _ in 0..copies {
                if self.rng.unit() < self.loss {
                    continue;
                }
                let d = if self.delay == 0 {
                    0
                } else {
                    self.rng.next() % (self.delay + 1)
                };
                self.q.push((self.now + d, o.to, from, o.bytes.clone()));
            }
        }
    }
}

fn addr(n: u8, port: u16) -> SocketAddr {
    format!("10.0.0.{n}:{port}").parse().unwrap()
}

struct World {
    net: Net,
    host: Host,
    clients: Vec<(SocketAddr, Client)>,
    host_events: Vec<Event>,
}

impl World {
    fn new(net: Net, host: Host) -> World {
        World {
            net,
            host,
            clients: Vec::new(),
            host_events: Vec::new(),
        }
    }

    fn add_client(&mut self, name: &str) -> usize {
        let a = addr(10 + self.clients.len() as u8, 2000);
        self.clients
            .push((a, Client::new(self.net.host_addr, name)));
        self.clients.len() - 1
    }

    /// Advances 10 ms; every fifth step is a 50 ms tick.
    fn step(&mut self) {
        self.net.now += 10;
        let now = self.net.now;
        let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.net.q)
            .into_iter()
            .partition(|m| m.0 <= now);
        self.net.q = later;
        for (_, to, from, bytes) in due {
            if self.net.cut.contains(&to) || self.net.cut.contains(&from) {
                continue;
            }
            if to == self.net.host_addr {
                let outs = self.host.handle(from, &bytes, now);
                self.net.send(to, outs);
            } else if let Some(c) = self.clients.iter_mut().find(|c| c.0 == to) {
                let outs = c.1.handle(from, &bytes, now);
                self.net.send(to, outs);
            }
        }
        if now.is_multiple_of(50) {
            let outs = self.host.tick(now);
            self.net.send(self.net.host_addr, outs);
            for i in 0..self.clients.len() {
                let outs = self.clients[i].1.tick(now);
                let a = self.clients[i].0;
                self.net.send(a, outs);
            }
        }
        self.host_events.extend(self.host.drain_events());
    }

    fn run(&mut self, ms: u64) {
        for _ in 0..ms / 10 {
            self.step();
        }
    }

    fn run_until(&mut self, limit_ms: u64, mut done: impl FnMut(&World) -> bool) -> bool {
        for _ in 0..limit_ms / 10 {
            if done(self) {
                return true;
            }
            self.step();
        }
        done(self)
    }
}

fn snap(x: f32) -> Snapshot {
    Snapshot {
        speed: 5.0,
        ..Snapshot::at(0, [x, 0.0, 0.0])
    }
}

#[test]
fn everyone_gets_in_and_sees_everyone_over_a_bad_network() {
    // Half the datagrams lost, a fifth doubled, up to 80 ms of reordering.
    let mut w = World::new(Net::new(7, 0.5, 0.2, 80), Host::new("Host", 8));
    for n in ["Ann", "Bo", "Cy"] {
        w.add_client(n);
    }
    let ok = w.run_until(15_000, |w| {
        w.clients
            .iter()
            .all(|c| c.1.phase() == Phase::Connected && c.1.players().count() == 3)
    });
    assert!(
        ok,
        "joined: {:?}",
        w.clients
            .iter()
            .map(|c| (c.1.phase(), c.1.players().count()))
            .collect::<Vec<_>>()
    );
    // Each name is the one given, the ids are distinct.
    let ids: HashSet<u8> = w.clients.iter().filter_map(|c| c.1.id()).collect();
    assert_eq!(ids.len(), 3);
    let mut names: Vec<String> = w.clients[0].1.players().map(|p| p.name.clone()).collect();
    names.sort();
    assert_eq!(names, ["Bo", "Cy", "Host"]);
    assert_eq!(
        w.host_events
            .iter()
            .filter(|e| matches!(e, Event::PlayerJoined { .. }))
            .count(),
        3
    );
}

#[test]
fn positions_arrive_in_order_whatever_the_network_does() {
    let mut w = World::new(Net::new(11, 0.2, 0.3, 60), Host::new("Host", 8));
    let a = w.add_client("Ann");
    let b = w.add_client("Bo");
    assert!(w.run_until(10_000, |w| {
        w.clients.iter().all(|c| c.1.players().count() == 2)
    }));
    // Both walk along x at 10 m/s; the host stands at 100.
    let mut newest_seen = [[0u32; 3]; 2];
    for _ in 0..300u64 {
        let t = w.net.now;
        let x = t as f32 * 0.01;
        w.clients[a].1.set_local(Snapshot {
            t_ms: t as u32,
            ..snap(x)
        });
        w.clients[b].1.set_local(Snapshot {
            t_ms: t as u32,
            ..snap(-x)
        });
        w.host.set_local(Snapshot {
            t_ms: t as u32,
            ..snap(100.0)
        });
        w.step();
        // What each shows never goes back to an older snapshot.
        for (n, c) in [a, b].into_iter().enumerate() {
            for p in w.clients[c].1.players() {
                if let Some(s) = p.interp.latest() {
                    let slot = &mut newest_seen[n][p.id as usize % 3];
                    assert!(s.t_ms >= *slot, "went back: {} then {}", slot, s.t_ms);
                    *slot = s.t_ms;
                }
            }
        }
    }
    // After the run Ann sees Bo near where Bo was a moment ago, and the host at 100.
    let now = w.net.now;
    let ann = &w.clients[a].1;
    let bo = ann.players().find(|p| p.name == "Bo").unwrap();
    let truth = -(now as f32) * 0.01;
    let latest = bo.interp.latest().unwrap().pos[0];
    assert!((latest - truth).abs() < 12.0, "latest {latest} vs {truth}");
    let host = ann.players().find(|p| p.name == "Host").unwrap();
    assert_eq!(host.interp.latest().unwrap().pos[0], 100.0);
    // The drawn position is a smooth one, not further than the newest.
    let drawn = bo.interp.sample(now).unwrap().pos[0];
    assert!((drawn - latest).abs() < 5.0, "{drawn} {latest}");
}

#[test]
fn a_full_session_turns_the_next_away() {
    let mut w = World::new(Net::new(3, 0.0, 0.0, 0), Host::new("Host", 3));
    for n in ["A", "B", "C"] {
        w.add_client(n);
    }
    w.run(2000);
    let phases: Vec<Phase> = w.clients.iter().map(|c| c.1.phase()).collect();
    assert_eq!(
        phases.iter().filter(|p| **p == Phase::Connected).count(),
        2,
        "{phases:?}"
    );
    assert_eq!(phases[2], Phase::Closed(Gone::Rejected(RejectReason::Full)));
}

#[test]
fn a_join_repeated_keeps_one_place() {
    let mut w = World::new(Net::new(5, 0.0, 0.0, 0), Host::new("Host", 8));
    w.add_client("Ann");
    w.run(1000);
    let first = w.clients[0].1.id();
    // The host hears the same address join again (our Welcome was "lost").
    let join = proto::encode(&Packet {
        player: proto::UNASSIGNED,
        seq: 9,
        msg: Message::Join { name: "Ann".into() },
    });
    let from = w.clients[0].0;
    let outs = w.host.handle(from, &join, w.net.now);
    assert_eq!(outs.len(), 1);
    assert_eq!(w.host.players().count(), 1);
    match proto::decode(&outs[0].bytes).unwrap().msg {
        Message::Welcome { id, .. } => assert_eq!(Some(id), first),
        other => panic!("{other:?}"),
    }
}

#[test]
fn strangers_and_forgeries_are_dropped() {
    let mut w = World::new(Net::new(9, 0.0, 0.0, 0), Host::new("Host", 8));
    let a = w.add_client("Ann");
    let b = w.add_client("Bo");
    w.run(1500);
    let before = w.host.dropped;
    let state = |player| {
        proto::encode(&Packet {
            player,
            seq: 500,
            msg: Message::State(snap(1.0)),
        })
    };
    // From an address that never joined.
    assert!(w.host.handle(addr(99, 5), &state(1), w.net.now).is_empty());
    // From Ann's address, claiming to be Bo.
    let ann = w.clients[a].0;
    let bo_id = w.clients[b].1.id().unwrap();
    assert!(w.host.handle(ann, &state(bo_id), w.net.now).is_empty());
    // Garbage, and a host-only message from a client.
    assert!(w.host.handle(ann, b"nonsense", w.net.now).is_empty());
    let roster = proto::encode(&Packet {
        player: w.clients[a].1.id().unwrap(),
        seq: 501,
        msg: Message::Roster { players: vec![] },
    });
    assert!(w.host.handle(ann, &roster, w.net.now).is_empty());
    assert_eq!(w.host.dropped, before + 4);
    // A client takes nothing from anyone but its host.
    let c = &mut w.clients[a].1;
    let fake = proto::encode(&Packet {
        player: 0,
        seq: 77,
        msg: Message::PlayerLeft { id: bo_id },
    });
    assert!(c.handle(addr(99, 5), &fake, w.net.now).is_empty());
    assert_eq!(c.players().count(), 2);
}

#[test]
fn leaving_and_going_quiet_are_both_noticed() {
    let mut w = World::new(Net::new(13, 0.1, 0.0, 20), Host::new("Host", 8));
    let a = w.add_client("Ann");
    let b = w.add_client("Bo");
    let c = w.add_client("Cy");
    assert!(w.run_until(10_000, |w| {
        w.clients.iter().all(|c| c.1.players().count() == 3)
    }));
    // Ann says goodbye.
    let outs = w.clients[a].1.leave();
    let from = w.clients[a].0;
    w.net.send(from, outs);
    assert!(w.run_until(5000, |w| w.clients[b].1.players().count() == 2
        && w.clients[c].1.players().count() == 2));
    assert!(
        w.host_events
            .iter()
            .any(|e| matches!(e, Event::PlayerLeft { name, .. } if name == "Ann"))
    );
    // Bo's network dies: the host drops Bo after the timeout, and Cy hears.
    w.net.cut.insert(w.clients[b].0);
    w.run(4000);
    assert_eq!(w.host.players().count(), 2, "not yet: under the timeout");
    assert!(w.run_until(4000, |w| w.host.players().count() == 1));
    assert!(w.run_until(4000, |w| w.clients[c].1.players().count() == 1));
    // Bo, hearing nothing, gives up on the host as well.
    assert_eq!(w.clients[b].1.phase(), Phase::Closed(Gone::TimedOut));
}

#[test]
fn a_lost_notice_is_mended_by_the_roster() {
    let mut w = World::new(Net::new(17, 0.0, 0.0, 0), Host::new("Host", 8));
    let a = w.add_client("Ann");
    let b = w.add_client("Bo");
    assert!(w.run_until(5000, |w| {
        w.clients.iter().all(|c| c.1.players().count() == 2)
    }));
    // Bo leaves, and Ann's copy of the notice never arrives: the "leave" is
    // told to the host only, Ann is cut off for that moment.
    w.net.cut.insert(w.clients[a].0);
    let outs = w.clients[b].1.leave();
    let from = w.clients[b].0;
    w.net.send(from, outs);
    w.run(300);
    w.net.cut.clear();
    assert_eq!(w.clients[a].1.players().count(), 2, "Ann still shows Bo");
    assert!(w.run_until(5000, |w| w.clients[a].1.players().count() == 1));
}

#[test]
fn nobody_there_is_given_up_on() {
    let mut w = World::new(Net::new(1, 0.0, 0.0, 0), Host::new("Host", 8));
    let a = w.add_client("Ann");
    w.net.cut.insert(w.net.host_addr);
    w.run(6000);
    assert_eq!(w.clients[a].1.phase(), Phase::Closed(Gone::TimedOut));
    let events = w.clients[a].1.drain_events();
    assert_eq!(events, [Event::Disconnected(Gone::TimedOut)]);
}

#[test]
fn a_kicked_player_is_told_and_removed() {
    let mut w = World::new(Net::new(2, 0.0, 0.0, 0), Host::new("Host", 8));
    let a = w.add_client("Ann");
    let b = w.add_client("Bo");
    assert!(w.run_until(5000, |w| {
        w.clients.iter().all(|c| c.1.players().count() == 2)
    }));
    let id = w.clients[a].1.id().unwrap();
    let outs = w.host.kick(id);
    let h = w.net.host_addr;
    w.net.send(h, outs);
    w.run(1000);
    assert_eq!(
        w.clients[a].1.phase(),
        Phase::Closed(Gone::Rejected(RejectReason::Kicked))
    );
    assert_eq!(w.clients[b].1.players().count(), 1);
    assert_eq!(w.host.players().count(), 1);
}

#[test]
fn a_dedicated_server_is_only_the_hub() {
    // Eight players, a little loss: everyone sees the seven others, and no
    // one sees the server as a player.
    let mut w = World::new(Net::new(5, 0.1, 0.05, 30), Host::dedicated("Server", 8));
    for n in ["A", "B", "C", "D", "E", "F", "G", "H"] {
        w.add_client(n);
    }
    let ok = w.run_until(15_000, |w| {
        w.clients
            .iter()
            .all(|c| c.1.phase() == Phase::Connected && c.1.players().count() == 7)
    });
    assert!(
        ok,
        "joined: {:?}",
        w.clients
            .iter()
            .map(|c| (c.1.phase(), c.1.players().count()))
            .collect::<Vec<_>>()
    );
    for c in &w.clients {
        assert!(
            c.1.players()
                .all(|p| p.id != proto::HOST_ID && p.name != "Server")
        );
    }
    // A server snapshot is never sent.
    w.host.set_local(snap(5.0));
    for i in 0..8 {
        let t = w.net.now as u32;
        w.clients[i].1.set_local(Snapshot {
            t_ms: t,
            ..snap(i as f32)
        });
    }
    w.run(1000);
    let a = &w.clients[0].1;
    let h = a.players().find(|p| p.name == "H").unwrap();
    assert_eq!(h.interp.latest().unwrap().pos[0], 7.0);
    // A ninth is turned away.
    w.add_client("I");
    w.run(2000);
    assert_eq!(
        w.clients[8].1.phase(),
        Phase::Closed(Gone::Rejected(RejectReason::Full))
    );
}
