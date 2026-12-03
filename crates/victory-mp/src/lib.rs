//! Experimental multiplayer layer (`VICTORY_MP=1`): shares where each player
//! is between friends' copies of the game, over UDP, on a LAN or a host's
//! own server. Our own code in our own thread; it adds nothing to what the
//! title can reach, and it makes no game calls at all (a caller gives it
//! the local player's snapshot and takes the others' to show).
//!
//! * [`proto`]: the wire format.
//! * [`interp`]: smoothing what arrives.
//! * [`Host`] and [`Client`]: the two sides as state machines with no
//!   sockets or clocks of their own (so tests drive them through a simulated
//!   network with loss, duplicates and reordering).
//! * [`Session`]: a thread that runs one of them on a UDP socket.
//! * [`Config`]: what the launcher's `VICTORY_MP_*` variables say.

pub mod client;
pub mod config;
pub mod host;
pub mod interp;
pub mod proto;
pub mod savepack;
pub mod saves;
pub mod session;

pub use client::Client;
pub use config::{Config, Role};
pub use host::Host;
pub use interp::{Interpolator, Sample};
pub use proto::{RejectReason, Snapshot};
pub use session::{Impair, PlayerView, Session, Status};

use std::net::SocketAddr;

/// A time in milliseconds on one side's own clock (from its start).
pub type Ms = u64;

/// A datagram to send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Out {
    pub to: SocketAddr,
    pub bytes: Vec<u8>,
}

/// Why a client is no longer in a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gone {
    /// The host did not answer, or went quiet, for [`TIMEOUT_MS`].
    TimedOut,
    Rejected(RejectReason),
    /// We left.
    Left,
}

/// Something that happened, for the caller to show (a chat line, the HUD).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// A client: let in as this player.
    Connected {
        id: u8,
    },
    PlayerJoined {
        id: u8,
        name: String,
    },
    PlayerLeft {
        id: u8,
        name: String,
    },
    /// A client: out of the session.
    Disconnected(Gone),
}

/// How long nothing heard from the other side ends a session or a join.
pub const TIMEOUT_MS: Ms = 5000;
/// How often snapshots go out (20 Hz).
pub const TICK_MS: Ms = 50;
/// How often a player is pinged.
pub const PING_MS: Ms = 1000;

/// A player as another sees them.
#[derive(Debug)]
pub struct Remote {
    pub id: u8,
    pub name: String,
    pub interp: Interpolator,
    pub rtt_ms: Option<u32>,
    /// The newest `State` sequence number taken.
    pub(crate) last_seq: Option<u32>,
}

impl Remote {
    pub(crate) fn new(id: u8, name: String) -> Remote {
        Remote {
            id,
            name,
            interp: Interpolator::new(),
            rtt_ms: None,
            last_seq: None,
        }
    }

    /// A `State` with `seq` from this player: kept if newer than what was
    /// taken (this drops duplicates and anything out of order).
    pub(crate) fn take(&mut self, seq: u32, s: Snapshot, now: Ms) -> bool {
        if self.last_seq.is_some_and(|last| !proto::newer(seq, last)) {
            return false;
        }
        self.last_seq = Some(seq);
        self.interp.push(s, now)
    }
}
