//! The joining side as a state machine (see [`crate::Host`]).

use std::collections::BTreeMap;
use std::net::SocketAddr;

use crate::proto::{self, Message, Packet, UNASSIGNED};
use crate::{Event, Gone, Ms, Out, PING_MS, Remote, TIMEOUT_MS};

/// How often a `Join` is sent until the host answers.
const JOIN_RETRY_MS: Ms = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// `Join` sent, no `Welcome` yet.
    Joining,
    Connected,
    Closed(Gone),
}

pub struct Client {
    server: SocketAddr,
    name: String,
    phase: Phase,
    id: u8,
    seq: u32,
    local: Option<proto::Snapshot>,
    remotes: BTreeMap<u8, Remote>,
    started: Option<Ms>,
    last_join: Option<Ms>,
    last_heard: Ms,
    last_ping: Ms,
    rtt_ms: Option<u32>,
    events: Vec<Event>,
    pub dropped: u64,
}

impl Client {
    pub fn new(server: SocketAddr, name: &str) -> Client {
        Client {
            server,
            name: proto::clean_name(name),
            phase: Phase::Joining,
            id: UNASSIGNED,
            seq: 0,
            local: None,
            remotes: BTreeMap::new(),
            started: None,
            last_join: None,
            last_heard: 0,
            last_ping: 0,
            rtt_ms: None,
            events: Vec::new(),
            dropped: 0,
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// Our player id once let in.
    pub fn id(&self) -> Option<u8> {
        (self.phase == Phase::Connected).then_some(self.id)
    }

    /// The round trip to the host, from the last ping answered.
    pub fn rtt_ms(&self) -> Option<u32> {
        self.rtt_ms
    }

    pub fn set_local(&mut self, s: proto::Snapshot) {
        self.local = Some(s);
    }

    pub fn drain_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    /// The other players (the host among them).
    pub fn players(&self) -> impl Iterator<Item = &Remote> {
        self.remotes.values()
    }

    fn send(&mut self, msg: Message) -> Out {
        self.seq = self.seq.wrapping_add(1);
        Out {
            to: self.server,
            bytes: proto::encode(&Packet {
                player: self.id,
                seq: self.seq,
                msg,
            }),
        }
    }

    fn close(&mut self, why: Gone) {
        if !matches!(self.phase, Phase::Closed(_)) {
            self.phase = Phase::Closed(why);
            self.events.push(Event::Disconnected(why));
        }
    }

    /// We go: a `Leave` (three times, a datagram can be lost).
    pub fn leave(&mut self) -> Vec<Out> {
        let out = if self.phase == Phase::Connected {
            (0..3).map(|_| self.send(Message::Leave)).collect()
        } else {
            Vec::new()
        };
        self.close(Gone::Left);
        out
    }

    /// Makes the roster `players` the one we show: new players added,
    /// absent ones removed.
    fn reconcile(&mut self, players: Vec<(u8, String)>) {
        let ids: Vec<u8> = players.iter().map(|p| p.0).collect();
        let gone: Vec<u8> = self
            .remotes
            .keys()
            .copied()
            .filter(|id| !ids.contains(id))
            .collect();
        for id in gone {
            if let Some(r) = self.remotes.remove(&id) {
                self.events.push(Event::PlayerLeft { id, name: r.name });
            }
        }
        for (id, name) in players {
            if id == self.id {
                continue;
            }
            match self.remotes.get_mut(&id) {
                Some(r) => r.name = name,
                None => {
                    self.events.push(Event::PlayerJoined {
                        id,
                        name: name.clone(),
                    });
                    self.remotes.insert(id, Remote::new(id, name));
                }
            }
        }
    }

    /// A datagram from `from` at `now`; only the host's is taken.
    pub fn handle(&mut self, from: SocketAddr, bytes: &[u8], now: Ms) -> Vec<Out> {
        let mut out = Vec::new();
        if from != self.server {
            self.dropped += 1;
            return out;
        }
        let Ok(p) = proto::decode(bytes) else {
            self.dropped += 1;
            return out;
        };
        if matches!(self.phase, Phase::Closed(_)) {
            return out;
        }
        self.last_heard = now;
        match (self.phase, p.msg) {
            (Phase::Joining, Message::Welcome { id, players }) => {
                self.phase = Phase::Connected;
                self.id = id;
                tracing::info!(id, "multiplayer: joined the session");
                self.events.push(Event::Connected { id });
                self.reconcile(players);
            }
            (Phase::Joining | Phase::Connected, Message::Reject(why)) => {
                self.close(Gone::Rejected(why))
            }
            (Phase::Connected, Message::Roster { players } | Message::Welcome { players, .. }) => {
                self.reconcile(players)
            }
            (Phase::Connected, Message::PlayerJoined { id, name }) if id != self.id => {
                if !self.remotes.contains_key(&id) {
                    self.events.push(Event::PlayerJoined {
                        id,
                        name: name.clone(),
                    });
                    self.remotes.insert(id, Remote::new(id, name));
                }
            }
            (Phase::Connected, Message::PlayerLeft { id }) => {
                if let Some(r) = self.remotes.remove(&id) {
                    self.events.push(Event::PlayerLeft { id, name: r.name });
                }
            }
            (Phase::Connected, Message::Ping { nonce, sent_ms }) => {
                out.push(self.send(Message::Pong { nonce, sent_ms }));
            }
            (Phase::Connected, Message::Pong { sent_ms, .. }) => {
                self.rtt_ms = Some((now as u32).wrapping_sub(sent_ms));
            }
            (Phase::Connected, Message::State(s)) if p.player != self.id => {
                // A player whose join notice was lost is added now; its
                // name comes with the next roster.
                let r = self
                    .remotes
                    .entry(p.player)
                    .or_insert_with(|| Remote::new(p.player, format!("Player {}", p.player)));
                r.take(p.seq, s, now);
            }
            _ => self.dropped += 1,
        }
        out
    }

    /// The time passed: the join retried, our snapshot and pings sent, a
    /// silent host given up on. Call every [`crate::TICK_MS`].
    pub fn tick(&mut self, now: Ms) -> Vec<Out> {
        let mut out = Vec::new();
        match self.phase {
            Phase::Closed(_) => {}
            Phase::Joining => {
                let started = *self.started.get_or_insert(now);
                self.last_heard = self.last_heard.max(started);
                if now.saturating_sub(started) > TIMEOUT_MS {
                    self.close(Gone::TimedOut);
                } else if self
                    .last_join
                    .is_none_or(|t| now.saturating_sub(t) >= JOIN_RETRY_MS)
                {
                    self.last_join = Some(now);
                    let name = self.name.clone();
                    out.push(self.send(Message::Join { name }));
                }
            }
            Phase::Connected => {
                if now.saturating_sub(self.last_heard) > TIMEOUT_MS {
                    tracing::info!("multiplayer: the host went quiet");
                    self.close(Gone::TimedOut);
                    return out;
                }
                if let Some(s) = self.local {
                    out.push(self.send(Message::State(s)));
                }
                if now.saturating_sub(self.last_ping) >= PING_MS {
                    self.last_ping = now;
                    out.push(self.send(Message::Ping {
                        nonce: now as u32,
                        sent_ms: now as u32,
                    }));
                }
            }
        }
        out
    }
}
