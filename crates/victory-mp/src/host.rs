//! The hosting side as a state machine: it takes datagrams and the time and
//! says what to send. The host is a player too (id 0, fed by [`Host::set_local`])
//! and the hub: what one client sends is relayed to all the others.
//!
//! A client is known by its address and the id it was given; a packet that
//! is from an address with no id, or names an id that is not that address's,
//! is dropped. Nothing is ever sent to an address that has not sent a `Join`.
//!
//! A dedicated host ([`Host::dedicated`], the `victory-mp-server` program) is
//! only the hub: it is not a player, so it is left out of the roster, sends
//! no state of its own, and every one of the [`MAX_PLAYERS`] places is a
//! client's.

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;

use crate::proto::{self, HOST_ID, MAX_PLAYERS, Message, Packet, RejectReason, UNASSIGNED};
use crate::{Event, Ms, Out, PING_MS, Remote, TIMEOUT_MS};

/// How often the whole roster is repeated (mends a lost join or leave notice).
const ROSTER_MS: Ms = 2000;

struct Peer {
    addr: SocketAddr,
    remote: Remote,
    last_heard: Ms,
}

pub struct Host {
    name: String,
    max_players: usize,
    /// Only the hub, not a player (no id 0 in the roster).
    dedicated: bool,
    peers: BTreeMap<u8, Peer>,
    by_addr: HashMap<SocketAddr, u8>,
    /// The host's own packet counter.
    seq: u32,
    local: Option<proto::Snapshot>,
    last_ping: Ms,
    last_roster: Ms,
    events: Vec<Event>,
    /// Datagrams dropped as not ours (malformed, from nobody, spoofed).
    pub dropped: u64,
}

impl Host {
    /// A host that is player 0 named `name`, with room for `max_players` in
    /// all (itself included, at most [`MAX_PLAYERS`]).
    pub fn new(name: &str, max_players: usize) -> Host {
        Host {
            name: proto::clean_name(name),
            max_players: max_players.clamp(2, MAX_PLAYERS),
            dedicated: false,
            peers: BTreeMap::new(),
            by_addr: HashMap::new(),
            seq: 0,
            local: None,
            last_ping: 0,
            last_roster: 0,
            events: Vec::new(),
            dropped: 0,
        }
    }

    /// A host that is not a player: a server named `name` (for its log) with
    /// room for `max_players` clients (at most [`MAX_PLAYERS`]).
    pub fn dedicated(name: &str, max_players: usize) -> Host {
        let mut h = Host::new(name, 2);
        h.max_players = max_players.clamp(1, MAX_PLAYERS);
        h.dedicated = true;
        h
    }

    pub fn is_dedicated(&self) -> bool {
        self.dedicated
    }

    /// The host player's own newest snapshot, sent on each tick (a
    /// dedicated host has none: ignored).
    pub fn set_local(&mut self, s: proto::Snapshot) {
        if !self.dedicated {
            self.local = Some(s);
        }
    }

    /// The address a client is at.
    pub fn addr_of(&self, id: u8) -> Option<SocketAddr> {
        self.peers.get(&id).map(|p| p.addr)
    }

    pub fn drain_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    /// The other players (the host itself is not among them).
    pub fn players(&self) -> impl Iterator<Item = &Remote> {
        self.peers.values().map(|p| &p.remote)
    }

    fn roster(&self) -> Vec<(u8, String)> {
        let host = (!self.dedicated).then(|| (HOST_ID, self.name.clone()));
        host.into_iter()
            .chain(
                self.peers
                    .iter()
                    .map(|(id, p)| (*id, p.remote.name.clone())),
            )
            .collect()
    }

    fn next_seq(&mut self) -> u32 {
        self.seq = self.seq.wrapping_add(1);
        self.seq
    }

    fn say(&mut self, to: SocketAddr, msg: Message) -> Out {
        let seq = self.next_seq();
        Out {
            to,
            bytes: proto::encode(&Packet {
                player: HOST_ID,
                seq,
                msg,
            }),
        }
    }

    fn broadcast_except(&mut self, except: Option<u8>, msg: &Message, out: &mut Vec<Out>) {
        let addrs: Vec<SocketAddr> = self
            .peers
            .iter()
            .filter(|(id, _)| Some(**id) != except)
            .map(|(_, p)| p.addr)
            .collect();
        for addr in addrs {
            out.push(self.say(addr, msg.clone()));
        }
    }

    /// Takes a client out (it left, went quiet, or was removed), and tells
    /// the others.
    pub fn remove(&mut self, id: u8, out: &mut Vec<Out>) {
        if let Some(p) = self.peers.remove(&id) {
            self.by_addr.remove(&p.addr);
            tracing::info!(id, name = %p.remote.name, "multiplayer: player left");
            self.events.push(Event::PlayerLeft {
                id,
                name: p.remote.name,
            });
            self.broadcast_except(None, &Message::PlayerLeft { id }, out);
        }
    }

    /// Ends a client's place and tells it why; it will not be let in
    /// again by this call alone (a ban is the caller's list of addresses).
    pub fn kick(&mut self, id: u8) -> Vec<Out> {
        let mut out = Vec::new();
        if let Some(addr) = self.peers.get(&id).map(|p| p.addr) {
            // (Three, as a datagram can be lost.)
            for _ in 0..3 {
                out.push(self.say(addr, Message::Reject(RejectReason::Kicked)));
            }
            self.remove(id, &mut out);
        }
        out
    }

    /// A datagram from `from` at `now`.
    pub fn handle(&mut self, from: SocketAddr, bytes: &[u8], now: Ms) -> Vec<Out> {
        let mut out = Vec::new();
        let Ok(p) = proto::decode(bytes) else {
            self.dropped += 1;
            return out;
        };
        if let Message::Join { name } = p.msg {
            if p.player != UNASSIGNED {
                self.dropped += 1;
                return out;
            }
            self.join(from, &name, now, &mut out);
            return out;
        }
        // Everything else only from a known client under its own id.
        let Some(&id) = self.by_addr.get(&from).filter(|id| **id == p.player) else {
            self.dropped += 1;
            return out;
        };
        let Some(peer) = self.peers.get_mut(&id) else {
            return out;
        };
        peer.last_heard = now;
        match p.msg {
            Message::Leave => self.remove(id, &mut out),
            Message::Ping { nonce, sent_ms } => {
                out.push(self.say(from, Message::Pong { nonce, sent_ms }));
            }
            Message::Pong { sent_ms, .. } => {
                peer.remote.rtt_ms = Some((now as u32).wrapping_sub(sent_ms));
            }
            Message::State(s) => {
                if peer.remote.take(p.seq, s, now) {
                    // Relayed as it came: the subject's id and sequence.
                    let relay = proto::encode(&Packet {
                        player: id,
                        seq: p.seq,
                        msg: Message::State(s),
                    });
                    out.extend(self.peers.iter().filter(|(other, _)| **other != id).map(
                        |(_, o)| Out {
                            to: o.addr,
                            bytes: relay.clone(),
                        },
                    ));
                }
            }
            // A client does not send these: dropped.
            _ => self.dropped += 1,
        }
        out
    }

    fn join(&mut self, from: SocketAddr, name: &str, now: Ms, out: &mut Vec<Out>) {
        let name = proto::clean_name(name);
        // A Join again from a known address (our Welcome was lost): the same id.
        if let Some(&id) = self.by_addr.get(&from) {
            if let Some(p) = self.peers.get_mut(&id) {
                p.last_heard = now;
            }
            let players = self.roster();
            out.push(self.say(from, Message::Welcome { id, players }));
            return;
        }
        // Ids 1 up; a player host is one of the places itself.
        let last = if self.dedicated {
            self.max_players
        } else {
            self.max_players - 1
        };
        let free = (1..=last as u8).find(|id| !self.peers.contains_key(id));
        let Some(id) = free else {
            out.push(self.say(from, Message::Reject(RejectReason::Full)));
            return;
        };
        tracing::info!(id, name = %name, %from, "multiplayer: player joined");
        self.peers.insert(
            id,
            Peer {
                addr: from,
                remote: Remote::new(id, name.clone()),
                last_heard: now,
            },
        );
        self.by_addr.insert(from, id);
        self.events.push(Event::PlayerJoined {
            id,
            name: name.clone(),
        });
        let players = self.roster();
        out.push(self.say(from, Message::Welcome { id, players }));
        self.broadcast_except(Some(id), &Message::PlayerJoined { id, name }, out);
    }

    /// The time passed: our own snapshot to everyone, pings, the roster,
    /// and the clients that have gone quiet. Call every [`crate::TICK_MS`].
    pub fn tick(&mut self, now: Ms) -> Vec<Out> {
        let mut out = Vec::new();
        let quiet: Vec<u8> = self
            .peers
            .iter()
            .filter(|(_, p)| now.saturating_sub(p.last_heard) > TIMEOUT_MS)
            .map(|(id, _)| *id)
            .collect();
        for id in quiet {
            tracing::info!(id, "multiplayer: player timed out");
            self.remove(id, &mut out);
        }
        if let Some(s) = self.local {
            let msg = Message::State(s);
            self.broadcast_except(None, &msg, &mut out);
        }
        if now.saturating_sub(self.last_ping) >= PING_MS {
            self.last_ping = now;
            let msg = Message::Ping {
                nonce: now as u32,
                sent_ms: now as u32,
            };
            self.broadcast_except(None, &msg, &mut out);
        }
        if now.saturating_sub(self.last_roster) >= ROSTER_MS {
            self.last_roster = now;
            let msg = Message::Roster {
                players: self.roster(),
            };
            self.broadcast_except(None, &msg, &mut out);
        }
        out
    }
}
