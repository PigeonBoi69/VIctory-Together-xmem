//! The wire format: a 9-byte header and one of a few small messages, all
//! little endian, in single UDP datagrams.
//!
//! ```text
//! magic "VM" (2) | version (1) | kind (1) | player (1) | seq (4) | body
//! ```
//!
//! `player` is the subject of the packet: who sent it, or, in what the host
//! relays, whose state it is (`UNASSIGNED` in a `Join`, which has no id yet).
//! `seq` counts the packets that player originates; a receiver keeps only a
//! `State` newer than the last it took (`newer`, wrap-aware), which also
//! drops duplicates and anything that arrives out of order. Nothing here
//! needs the game: it is plain data.

use std::f32::consts::TAU;

pub const MAGIC: [u8; 2] = *b"VM";
/// 2: snapshots carry the car's pitch and roll, the wanted level, how the
/// player moves, and the sender's game clock and weather.
pub const VERSION: u8 = 2;
pub const HEADER_LEN: usize = 9;
/// The host's own player id.
pub const HOST_ID: u8 = 0;
/// A player id nobody has (what a `Join` carries).
pub const UNASSIGNED: u8 = 255;
pub const MAX_PLAYERS: usize = 8;
pub const MAX_NAME: usize = 24;
/// A name's bytes on the wire (so 8 of them fit a datagram).
pub const MAX_NAME_BYTES: usize = 48;

/// `text` cut to [`MAX_NAME`] characters and [`MAX_NAME_BYTES`] bytes.
fn cut(text: impl Iterator<Item = char>) -> String {
    let mut out = String::new();
    for c in text.take(MAX_NAME) {
        if out.len() + c.len_utf8() > MAX_NAME_BYTES {
            break;
        }
        out.push(c);
    }
    out
}
/// The largest datagram we send or take: far under any path MTU.
pub const MAX_PACKET: usize = 512;
/// Positions beyond this (metres) or not finite are refused as garbage.
pub const MAX_COORD: f32 = 1.0e6;

/// `State.flags`.
pub mod flags {
    pub const IN_VEHICLE: u8 = 1;
    pub const DRIVER: u8 = 2;
}

/// Where a player is: what is sent about each player 20 times a second.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Snapshot {
    /// The sender's clock in milliseconds (wraps at 2^32; see `interp`).
    pub t_ms: u32,
    /// Metres.
    pub pos: [f32; 3],
    /// Radians, any range (sent as 16 bits of a turn).
    pub heading: f32,
    /// Metres per second (sent in centimetres per second, at most 655 m/s).
    pub speed: f32,
    pub flags: u8,
    /// The vehicle's model hash, 0 on foot.
    pub vehicle: u64,
    /// The vehicle's nose up and its roll to the right, radians (sent as 16
    /// bits of a half turn each); 0 on foot.
    pub pitch: f32,
    pub roll: f32,
    /// The player's wanted level (stars), 0-5.
    pub wanted: u8,
    /// How the player moves ([`motion`]).
    pub motion: u8,
    /// The sender's game clock, seconds into the day; [`NO_CLOCK`]: not read.
    pub clock_s: u32,
    /// The sender's weather: the types blended from and to; 255: not read.
    pub weather: [u8; 2],
}

/// `Snapshot.clock_s` when the clock was not read.
pub const NO_CLOCK: u32 = u32::MAX;

/// `Snapshot.motion`.
pub mod motion {
    pub const STILL: u8 = 0;
    pub const WALK: u8 = 1;
    pub const RUN: u8 = 2;
    pub const SPRINT: u8 = 3;
    /// Sitting (a bench, a couch, a seat that is not a vehicle's).
    pub const SIT: u8 = 4;
}

impl Snapshot {
    pub const WIRE_LEN: usize = 4 + 12 + 2 + 2 + 1 + 8 + 2 + 2 + 1 + 1 + 4 + 2;

    pub fn at(t_ms: u32, pos: [f32; 3]) -> Snapshot {
        Snapshot {
            t_ms,
            pos,
            heading: 0.0,
            speed: 0.0,
            flags: 0,
            vehicle: 0,
            pitch: 0.0,
            roll: 0.0,
            wanted: 0,
            motion: motion::STILL,
            clock_s: NO_CLOCK,
            weather: [255, 255],
        }
    }
}

/// An angle in -pi..pi as 16 bits of a half turn.
fn angle16(a: f32) -> i16 {
    let a = (a + std::f32::consts::PI).rem_euclid(TAU) - std::f32::consts::PI;
    (a / std::f32::consts::PI * 32767.0).round().clamp(-32767.0, 32767.0) as i16
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RejectReason {
    Full = 1,
    Kicked = 2,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    /// Client to host: let me in.
    Join {
        name: String,
    },
    /// Host to client: you are `id`; these are the players (host included).
    Welcome {
        id: u8,
        players: Vec<(u8, String)>,
    },
    /// Host to client, now and then: the whole roster, so a lost
    /// join or leave notice mends itself.
    Roster {
        players: Vec<(u8, String)>,
    },
    Reject(RejectReason),
    PlayerJoined {
        id: u8,
        name: String,
    },
    PlayerLeft {
        id: u8,
    },
    /// Client to host: I am going.
    Leave,
    Ping {
        nonce: u32,
        sent_ms: u32,
    },
    Pong {
        nonce: u32,
        sent_ms: u32,
    },
    State(Snapshot),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Packet {
    pub player: u8,
    pub seq: u32,
    pub msg: Message,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    TooShort,
    TooLong,
    BadMagic,
    BadVersion(u8),
    BadKind(u8),
    Truncated,
    BadText,
    NotFinite,
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for DecodeError {}

/// Whether sequence number `a` is newer than `b`, across the wrap of 2^32.
pub fn newer(a: u32, b: u32) -> bool {
    a != b && a.wrapping_sub(b) < 0x8000_0000
}

/// A name as it is shown: no control characters or `;`, at most
/// [`MAX_NAME`] characters, `Player` if nothing is left.
pub fn clean_name(text: &str) -> String {
    let name = cut(text.chars().filter(|c| !c.is_control() && *c != ';'));
    let name = name.trim();
    if name.is_empty() {
        "Player".to_owned()
    } else {
        name.to_owned()
    }
}

const JOIN: u8 = 1;
const WELCOME: u8 = 2;
const REJECT: u8 = 3;
const JOINED: u8 = 4;
const LEFT: u8 = 5;
const LEAVE: u8 = 6;
const PING: u8 = 7;
const PONG: u8 = 8;
const STATE: u8 = 9;
const ROSTER: u8 = 10;

fn put_name(out: &mut Vec<u8>, name: &str) {
    let name = cut(name.chars());
    out.push(name.len() as u8);
    out.extend_from_slice(name.as_bytes());
}

fn put_players(out: &mut Vec<u8>, players: &[(u8, String)]) {
    // 8 players of at most 2 + 48 bytes stay under MAX_PACKET.
    let players = &players[..players.len().min(MAX_PLAYERS)];
    out.push(players.len() as u8);
    for (id, name) in players {
        out.push(*id);
        put_name(out, name);
    }
}

/// The packet as a datagram.
pub fn encode(p: &Packet) -> Vec<u8> {
    let kind = match &p.msg {
        Message::Join { .. } => JOIN,
        Message::Welcome { .. } => WELCOME,
        Message::Roster { .. } => ROSTER,
        Message::Reject(_) => REJECT,
        Message::PlayerJoined { .. } => JOINED,
        Message::PlayerLeft { .. } => LEFT,
        Message::Leave => LEAVE,
        Message::Ping { .. } => PING,
        Message::Pong { .. } => PONG,
        Message::State(_) => STATE,
    };
    let mut out = Vec::with_capacity(HEADER_LEN + Snapshot::WIRE_LEN);
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&[VERSION, kind, p.player]);
    out.extend_from_slice(&p.seq.to_le_bytes());
    match &p.msg {
        Message::Join { name } => put_name(&mut out, name),
        Message::Welcome { id, players } => {
            out.push(*id);
            put_players(&mut out, players);
        }
        Message::Roster { players } => put_players(&mut out, players),
        Message::Reject(why) => out.push(*why as u8),
        Message::PlayerJoined { id, name } => {
            out.push(*id);
            put_name(&mut out, name);
        }
        Message::PlayerLeft { id } => out.push(*id),
        Message::Leave => {}
        Message::Ping { nonce, sent_ms } | Message::Pong { nonce, sent_ms } => {
            out.extend_from_slice(&nonce.to_le_bytes());
            out.extend_from_slice(&sent_ms.to_le_bytes());
        }
        Message::State(s) => {
            out.extend_from_slice(&s.t_ms.to_le_bytes());
            for v in s.pos {
                out.extend_from_slice(&v.to_le_bytes());
            }
            let turns = (s.heading / TAU).rem_euclid(1.0);
            out.extend_from_slice(&((turns * 65536.0) as u32 as u16).to_le_bytes());
            let cms = (s.speed.max(0.0) * 100.0).min(65535.0);
            out.extend_from_slice(&(cms as u16).to_le_bytes());
            out.push(s.flags);
            out.extend_from_slice(&s.vehicle.to_le_bytes());
            out.extend_from_slice(&angle16(s.pitch).to_le_bytes());
            out.extend_from_slice(&angle16(s.roll).to_le_bytes());
            out.push(s.wanted.min(5));
            out.push(s.motion);
            out.extend_from_slice(&s.clock_s.to_le_bytes());
            out.extend_from_slice(&s.weather);
        }
    }
    out
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        if self.0.len() < n {
            return Err(DecodeError::Truncated);
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn u8(&mut self) -> Result<u8, DecodeError> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, DecodeError> {
        Ok(u16::from_le_bytes(
            self.take(2)?
                .try_into()
                .map_err(|_| DecodeError::Truncated)?,
        ))
    }
    fn u32(&mut self) -> Result<u32, DecodeError> {
        Ok(u32::from_le_bytes(
            self.take(4)?
                .try_into()
                .map_err(|_| DecodeError::Truncated)?,
        ))
    }
    fn u64(&mut self) -> Result<u64, DecodeError> {
        Ok(u64::from_le_bytes(
            self.take(8)?
                .try_into()
                .map_err(|_| DecodeError::Truncated)?,
        ))
    }
    fn f32(&mut self) -> Result<f32, DecodeError> {
        Ok(f32::from_bits(self.u32()?))
    }
    fn name(&mut self) -> Result<String, DecodeError> {
        let n = self.u8()? as usize;
        let text = std::str::from_utf8(self.take(n)?).map_err(|_| DecodeError::BadText)?;
        if text.len() > MAX_NAME_BYTES
            || text.chars().count() > MAX_NAME
            || text.chars().any(char::is_control)
        {
            return Err(DecodeError::BadText);
        }
        Ok(text.to_owned())
    }
    fn players(&mut self) -> Result<Vec<(u8, String)>, DecodeError> {
        let n = self.u8()? as usize;
        if n > MAX_PLAYERS {
            return Err(DecodeError::BadText);
        }
        (0..n).map(|_| Ok((self.u8()?, self.name()?))).collect()
    }
}

/// A datagram as a packet; anything that is not exactly one is refused, and
/// never panics.
pub fn decode(bytes: &[u8]) -> Result<Packet, DecodeError> {
    if bytes.len() < HEADER_LEN {
        return Err(DecodeError::TooShort);
    }
    if bytes.len() > MAX_PACKET {
        return Err(DecodeError::TooLong);
    }
    if bytes[..2] != MAGIC {
        return Err(DecodeError::BadMagic);
    }
    if bytes[2] != VERSION {
        return Err(DecodeError::BadVersion(bytes[2]));
    }
    let (kind, player) = (bytes[3], bytes[4]);
    let seq = u32::from_le_bytes([bytes[5], bytes[6], bytes[7], bytes[8]]);
    let mut r = Reader(&bytes[HEADER_LEN..]);
    let msg = match kind {
        JOIN => Message::Join { name: r.name()? },
        WELCOME => Message::Welcome {
            id: r.u8()?,
            players: r.players()?,
        },
        ROSTER => Message::Roster {
            players: r.players()?,
        },
        REJECT => Message::Reject(match r.u8()? {
            1 => RejectReason::Full,
            2 => RejectReason::Kicked,
            _ => return Err(DecodeError::BadKind(kind)),
        }),
        JOINED => Message::PlayerJoined {
            id: r.u8()?,
            name: r.name()?,
        },
        LEFT => Message::PlayerLeft { id: r.u8()? },
        LEAVE => Message::Leave,
        PING => Message::Ping {
            nonce: r.u32()?,
            sent_ms: r.u32()?,
        },
        PONG => Message::Pong {
            nonce: r.u32()?,
            sent_ms: r.u32()?,
        },
        STATE => {
            let t_ms = r.u32()?;
            let pos = [r.f32()?, r.f32()?, r.f32()?];
            if pos.iter().any(|v| !v.is_finite() || v.abs() > MAX_COORD) {
                return Err(DecodeError::NotFinite);
            }
            let heading = f32::from(r.u16()?) / 65536.0 * TAU;
            let speed = f32::from(r.u16()?) / 100.0;
            Message::State(Snapshot {
                t_ms,
                pos,
                heading,
                speed,
                flags: r.u8()?,
                vehicle: r.u64()?,
                pitch: f32::from(r.u16()? as i16) / 32767.0 * std::f32::consts::PI,
                roll: f32::from(r.u16()? as i16) / 32767.0 * std::f32::consts::PI,
                wanted: r.u8()?.min(5),
                motion: r.u8()?,
                clock_s: match r.u32()? {
                    c if c < 86_400 => c,
                    _ => NO_CLOCK,
                },
                weather: [r.u8()?, r.u8()?],
            })
        }
        other => return Err(DecodeError::BadKind(other)),
    };
    if !r.0.is_empty() {
        return Err(DecodeError::TooLong);
    }
    Ok(Packet { player, seq, msg })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Vec<Packet> {
        let roster = vec![(0, "Host".to_owned()), (3, "Zoë ✓".to_owned())];
        let snap = Snapshot {
            t_ms: 123_456,
            pos: [1.5, -2.25, 30.0],
            heading: 1.0,
            speed: 12.34,
            flags: flags::IN_VEHICLE | flags::DRIVER,
            vehicle: 0x1d27_91ce_e56c_976b,
            pitch: 0.25,
            roll: -0.5,
            wanted: 3,
            motion: motion::RUN,
            clock_s: 21 * 3600 + 30 * 60,
            weather: [3, 7],
        };
        [
            (UNASSIGNED, Message::Join { name: "Ann".into() }),
            (
                0,
                Message::Welcome {
                    id: 2,
                    players: roster.clone(),
                },
            ),
            (0, Message::Roster { players: roster }),
            (0, Message::Reject(RejectReason::Full)),
            (0, Message::Reject(RejectReason::Kicked)),
            (
                0,
                Message::PlayerJoined {
                    id: 4,
                    name: "Bo".into(),
                },
            ),
            (0, Message::PlayerLeft { id: 4 }),
            (2, Message::Leave),
            (
                2,
                Message::Ping {
                    nonce: 7,
                    sent_ms: 99,
                },
            ),
            (
                0,
                Message::Pong {
                    nonce: 7,
                    sent_ms: 99,
                },
            ),
            (2, Message::State(snap)),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (player, msg))| Packet {
            player,
            seq: 1000 + i as u32,
            msg,
        })
        .collect()
    }

    #[test]
    fn every_message_round_trips() {
        for p in all() {
            let bytes = encode(&p);
            assert!(bytes.len() <= MAX_PACKET);
            let back = decode(&bytes).unwrap();
            // The snapshot's angle and speed are quantised; the rest is exact.
            match (&p.msg, &back.msg) {
                (Message::State(a), Message::State(b)) => {
                    assert_eq!(
                        (a.t_ms, a.pos, a.flags, a.vehicle),
                        (b.t_ms, b.pos, b.flags, b.vehicle)
                    );
                    assert!(
                        (a.heading - b.heading).abs() < 1e-3,
                        "{} {}",
                        a.heading,
                        b.heading
                    );
                    assert!((a.speed - b.speed).abs() < 0.011);
                    assert!((a.pitch - b.pitch).abs() < 0.001 && (a.roll - b.roll).abs() < 0.001);
                    assert_eq!((a.wanted, a.motion, a.clock_s, a.weather), (b.wanted, b.motion, b.clock_s, b.weather));
                    assert_eq!((p.player, p.seq), (back.player, back.seq));
                }
                _ => assert_eq!(p, back),
            }
        }
        assert_eq!(
            encode(&all().pop().unwrap()).len(),
            HEADER_LEN + Snapshot::WIRE_LEN
        );
    }

    #[test]
    fn heading_is_taken_modulo_a_turn() {
        let at = |h: f32| {
            let s = Snapshot {
                heading: h,
                ..Snapshot::at(0, [0.0; 3])
            };
            let p = Packet {
                player: 1,
                seq: 1,
                msg: Message::State(s),
            };
            match decode(&encode(&p)).unwrap().msg {
                Message::State(s) => s.heading,
                _ => unreachable!(),
            }
        };
        assert!((at(-0.5) - (TAU - 0.5)).abs() < 1e-3);
        assert!((at(TAU + 0.25) - 0.25).abs() < 1e-3);
        assert!(at(100.0) < TAU);
    }

    #[test]
    fn garbage_is_refused() {
        let good = encode(&all()[10]);
        assert_eq!(decode(&good[..4]), Err(DecodeError::TooShort));
        let mut bad = good.clone();
        bad[0] = b'X';
        assert_eq!(decode(&bad), Err(DecodeError::BadMagic));
        let mut bad = good.clone();
        bad[2] = 1;
        assert_eq!(decode(&bad), Err(DecodeError::BadVersion(1)), "a version 1 peer is told apart");
        let mut bad = good.clone();
        bad[3] = 99;
        assert_eq!(decode(&bad), Err(DecodeError::BadKind(99)));
        assert_eq!(decode(&good[..good.len() - 1]), Err(DecodeError::Truncated));
        let mut long = good.clone();
        long.push(0);
        assert_eq!(decode(&long), Err(DecodeError::TooLong));
        assert_eq!(
            decode(&vec![0u8; MAX_PACKET + 1]),
            Err(DecodeError::TooLong)
        );
        // A position that is NaN, infinite or absurd.
        for v in [f32::NAN, f32::INFINITY, 2.0e6] {
            let mut bad = good.clone();
            bad[HEADER_LEN + 4..HEADER_LEN + 8].copy_from_slice(&v.to_le_bytes());
            assert_eq!(decode(&bad), Err(DecodeError::NotFinite), "{v}");
        }
        // A name that is not text, or has control characters.
        let mut join = encode(&all()[0]);
        join[HEADER_LEN + 1] = 0xff;
        assert_eq!(decode(&join), Err(DecodeError::BadText));
        join[HEADER_LEN + 1] = 0x07;
        assert_eq!(decode(&join), Err(DecodeError::BadText));
    }

    #[test]
    fn random_bytes_never_panic() {
        let mut x = 0x2545_f491_4f6c_dd1du64;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let valid: Vec<Vec<u8>> = all().iter().map(encode).collect();
        for i in 0..20_000 {
            let mut bytes = if i % 2 == 0 {
                valid[(next() % valid.len() as u64) as usize].clone()
            } else {
                (0..(next() % 80)).map(|_| next() as u8).collect()
            };
            for _ in 0..(next() % 4) {
                if !bytes.is_empty() {
                    let at = (next() % bytes.len() as u64) as usize;
                    bytes[at] = next() as u8;
                }
            }
            let _ = decode(&bytes);
        }
    }

    #[test]
    fn newer_wraps() {
        assert!(newer(2, 1));
        assert!(!newer(1, 2));
        assert!(!newer(5, 5));
        assert!(newer(0, u32::MAX));
        assert!(newer(10, u32::MAX - 10));
        assert!(!newer(u32::MAX, 0));
    }

    #[test]
    fn names_are_cleaned() {
        assert_eq!(clean_name("  Ann;\n"), "Ann");
        assert_eq!(clean_name(""), "Player");
        assert_eq!(clean_name(&"é".repeat(60)).chars().count(), MAX_NAME);
        // Even the longest name fits the datagram.
        let players: Vec<(u8, String)> =
            (0..8).map(|i| (i, "\u{1f600}".repeat(MAX_NAME))).collect();
        assert!(
            encode(&Packet {
                player: 0,
                seq: 0,
                msg: Message::Roster { players }
            })
            .len()
                <= MAX_PACKET
        );
    }
}
