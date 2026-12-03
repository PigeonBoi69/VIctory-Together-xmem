//! The multiplayer mod's game side (`VICTORY_MP=1`, off by default; the
//! launcher's Multiplayer tab sets it; `docs/multiplayer-plan.md`, step A).
//!
//! It **reads** the local player's position and heading from the ped
//! `[+0xab56e38]` and hands them to `victory_mp`'s session (our own thread
//! and UDP socket); the other players come back as rows in the overlay
//! menu's title tab (name, distance, ping). It calls nothing of the game's
//! and writes nothing to it, and the game's own network policy
//! (`modules::net`: loopback only for the title) is not touched.
//!
//! The ped's layout was found from a logged run of `VICTORY_MP_PROBE`
//! (2026-12-02; standing, walking, turning, driving): a transform whose rows
//! are 0x40 right, 0x50 forward (known before), 0x60 up, and at 0x70 the
//! position, as three floats that are **local to a 32 m cell**: x and y
//! lie in (-32, 0] and wrap by one cell when the ped crosses a boundary,
//! the cell's index being the 16-bit pair packed in the word at 0x7c (x in
//! the low half, y in the high half). World = 32 * cell + local gave a track
//! of 1 m/s on foot and 9-13 m/s in a car, with no step at the wraps; z (2.4
//! to 8.1 there) is not in a cell. The player's vehicle `[+0xab760c8]` was
//! null on foot and the car when driving. *One run, one area of the map: the
//! cell size and signs were fitted to it.* The ped's pointer global is read
//! only if the game's code that loads it is the expected (`title_cheats`).

use std::time::{Duration, Instant};

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use crate::mp_feed::{self as feed, CameraBasis, MarkerPlayer, PlayerRow};
use victory_mp::proto::{self, flags, motion};
use victory_mp::{Config, Event, Impair, Role, Session, Snapshot};

const PLAYER_PED: usize = 0xab5_6e38;
const PLAYER_VEHICLE: usize = 0xab7_60c8;
const FORWARD: usize = 0x50;
const POSITION: usize = 0x70;
const CELL: usize = 0x7c;
/// What of the ped is read (through the cell word).
const READ_BYTES: usize = 0x80;
const CELL_M: f32 = 32.0;
/// A remote player this near (metres) is in the world the game has streamed in, where pedestrians
/// are; farther, only the drawn figure shows them.
const PUPPET_MAX_M: f32 = 150.0;/// `[+0xabbe2e8]`: a camera object (found by `VICTORY_MP_CAMPROBE`, 2026-12-02:
/// one run): at +0x90 three rows of 16 bytes, right, forward and up, then the
/// camera's position, in the ped's cell-local frame (it turns with the view and
/// follows the player). Its field of view was not found.
const CAMERA: usize = 0xabb_e2e8;
const CAMERA_MATRIX: usize = 0x90;
/// A camera farther than this from the ped is not read as the player's. The game's idle
/// ("screensaver") camera, which pulls away when the player stands still, really is far:
/// 48 m was seen on 2026-12-02 and the marker was in the right place then, so this is
/// wide, only a guard against a read of something else.
const CAMERA_NEAR_M: f32 = 300.0;
/// How many camera reads worked and how many did not, and the last one that did
/// not (0 none, 1 no ped, 2 camera object unreadable, 3 not a rotation, 4 far from the ped);
/// said in the status line, since the overlay's thread cannot log each frame.
static CAMERA_OK: AtomicUsize = AtomicUsize::new(0);
static CAMERA_FAIL: AtomicUsize = AtomicUsize::new(0);
static CAMERA_WHY: AtomicUsize = AtomicUsize::new(0);
/// How many reads were dropped for being too far from the ped, and the farthest camera
/// kept since the last status line (an `f32`'s bits: positive ones sort as numbers).
static CAMERA_FAR: AtomicUsize = AtomicUsize::new(0);
static CAMERA_MAX_BITS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static CAMERA_LAST: std::sync::Mutex<Option<CameraBasis>> = std::sync::Mutex::new(None);
/// The image base, for [`read_camera`] (called from the overlay's thread).
static BASE: AtomicUsize = AtomicUsize::new(0);

/// How often the local player is handed to the session.
const READ_EVERY: Duration = Duration::from_millis(50);
const SHOW_EVERY: Duration = Duration::from_millis(250);
const LOG_EVERY: Duration = Duration::from_secs(10);
const SECTION: &str = "Multiplayer (VICTORY_MP)";

/// Where the local player is.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    /// World metres.
    pos: [f32; 3],
    /// Radians, `atan2(forward y, forward x)`.
    heading: f32,
    /// The cell's corner in world metres (what a cell-local position is added to).
    origin: [f32; 2],
}

fn f32_at(b: &[u8], at: usize) -> Option<f32> {
    b.get(at..at + 4).and_then(|w| w.try_into().ok()).map(f32::from_le_bytes)
}

/// The pose from the first [`READ_BYTES`] of a ped, or `None` where they
/// are not a ped's (not finite, a forward vector that is not a unit one, a
/// position outside its cell): a read of a ped being moved, or another build.
fn pose(ped: &[u8]) -> Option<Pose> {
    let at = |o| f32_at(ped, o);
    let local = [at(POSITION)?, at(POSITION + 4)?, at(POSITION + 8)?];
    let fwd = [at(FORWARD)?, at(FORWARD + 4)?, at(FORWARD + 8)?];
    let cell = u32::from_le_bytes(ped.get(CELL..CELL + 4)?.try_into().ok()?);
    if local.iter().chain(&fwd).any(|v| !v.is_finite()) {
        return None;
    }
    let len = (fwd[0] * fwd[0] + fwd[1] * fwd[1] + fwd[2] * fwd[2]).sqrt();
    // (The cell holds x and y in (-32, 0]; a little slack for the edges.)
    let in_cell = |v: f32| (-CELL_M - 1.0..=1.0).contains(&v);
    // (A ped still being made reads all zero but for a 1 at z: its first read
    // in the 2026-12-02 run was (0, 0, 1), which a cell never holds.)
    if local[0] == 0.0 && local[1] == 0.0 {
        return None;
    }
    if !(0.9..=1.1).contains(&len) || !in_cell(local[0]) || !in_cell(local[1]) || local[2].abs() > 5000.0 {
        return None;
    }
    let (cx, cy) = (f32::from(cell as u16 as i16), f32::from((cell >> 16) as u16 as i16));
    Some(Pose {
        pos: [cx * CELL_M + local[0], cy * CELL_M + local[1], local[2]],
        heading: fwd[1].atan2(fwd[0]),
        origin: [cx * CELL_M, cy * CELL_M],
    })
}

fn read(at: usize, n: usize) -> Option<Vec<u8>> {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if at == 0 {
        return None;
    }
    let mut out = vec![0u8; n];
    let mut done = 0usize;
    // SAFETY: the kernel copies at most `n` bytes into `out`, and fails where
    // there is nothing to read.
    let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), at as *const _, out.as_mut_ptr().cast(), n, &mut done) };
    (ok != 0 && done == n).then_some(out)
}

fn pointer(at: usize) -> usize {
    read(at, 8).and_then(|b| b.try_into().ok()).map_or(0, |b: [u8; 8]| u64::from_le_bytes(b) as usize)
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f32>().sqrt()
}

/// The camera's world position: its local position on its **own** cell, the packed
/// word after the position (+0x3c of the matrix: x in the low half, y in the high, as the
/// ped's at +0x7c). Its local numbers run past one cell (y = 15.3 in cell -173 is the
/// same spot as y = -16.7 in cell -172): taking the ped's cell for it, as the first
/// version did, was 32 m off in x and y when the two were in different cells (about 45 m:
/// a two-PC run drew a marker 49 m away that the list said was 5 m).
fn camera_world(matrix: &[u8], local: [f32; 3]) -> Option<[f32; 3]> {
    let cell = u32::from_le_bytes(matrix.get(0x3c..0x40)?.try_into().ok()?);
    let (cx, cy) = (f32::from(cell as u16 as i16), f32::from((cell >> 16) as u16 as i16));
    Some([cx * CELL_M + local[0], cy * CELL_M + local[1], local[2]])
}

/// The camera from its object's bytes (at [`CAMERA_MATRIX`]: rows right,
/// forward, up and the position) in the ped's world, or `None` where they are not
/// a camera (not a rotation, not finite, far from the ped).
fn camera_from(matrix: &[u8], pose: &Pose) -> Option<CameraBasis> {
    let v = |at: usize| Some([f32_at(matrix, at)?, f32_at(matrix, at + 4)?, f32_at(matrix, at + 8)?]);
    let (right, forward, up, local) = (v(0)?, v(0x10)?, v(0x20)?, v(0x30)?);
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let rows = [right, forward, up];
    if rows.iter().flatten().chain(&local).any(|x| !x.is_finite())
        || rows.iter().any(|r| !(0.96..=1.04).contains(&dot(*r, *r)))
        || dot(right, forward).abs() > 0.05
        || dot(right, up).abs() > 0.05
        || dot(forward, up).abs() > 0.05
    {
        return None;
    }
    let pos = camera_world(matrix, local)?;
    (distance(pos, pose.pos) <= CAMERA_NEAR_M).then_some(CameraBasis { pos, right, forward, up })
}

/// The camera now (the overlay calls this as it draws a frame).
fn read_camera() -> Option<CameraBasis> {
    let base = BASE.load(Relaxed);
    let ped = pointer(base + PLAYER_PED);
    let fail = |why: usize| {
        CAMERA_FAIL.fetch_add(1, Relaxed);
        CAMERA_WHY.store(why, Relaxed);
        None
    };
    let Some(pose) = read(ped, READ_BYTES).and_then(|b| pose(&b)) else { return fail(1) };
    let Some(matrix) = read(pointer(base + CAMERA) + CAMERA_MATRIX, 0x40) else { return fail(2) };
    let Some(cam) = camera_from(&matrix, &pose) else {
        let near = distance_ok(&matrix, &pose);
        if !near {
            CAMERA_FAR.fetch_add(1, Relaxed);
        }
        return fail(if near { 3 } else { 4 });
    };
    CAMERA_MAX_BITS.fetch_max(distance(cam.pos, pose.pos).to_bits(), Relaxed);
    CAMERA_OK.fetch_add(1, Relaxed);
    *CAMERA_LAST.lock().unwrap_or_else(|e| e.into_inner()) = Some(cam);
    Some(cam)
}

/// Whether the camera's position in `matrix` is near the ped (to tell the two
/// ways [`camera_from`] says no apart).
fn distance_ok(matrix: &[u8], pose: &Pose) -> bool {
    let v = |at: usize| f32_at(matrix, 0x30 + at).unwrap_or(f32::NAN);
    camera_world(matrix, [v(0), v(4), v(8)]).is_some_and(|pos| distance(pos, pose.pos) <= CAMERA_NEAR_M)
}

/// Starts the mod when `VICTORY_MP` asks for it.
pub(crate) fn start(base: usize) {
    if base == 0 {
        return;
    }
    let cfg = match Config::from_vars(|k| std::env::var(k).ok()) {
        Ok(None) => return,
        Ok(Some(cfg)) => cfg,
        Err(why) => {
            tracing::warn!(%why, "multiplayer: not started");
            return;
        }
    };
    BASE.store(base, Relaxed);
    let _ = std::thread::Builder::new().name("victory-mp-game".into()).spawn(move || run(base, &cfg));
}

fn run(base: usize, cfg: &Config) {
    // The cheats' code check runs a second after the start; so does ours.
    std::thread::sleep(Duration::from_secs(2));
    if !crate::title_cheats::player_ped_code_ok(base) {
        tracing::warn!("multiplayer: the game's code that loads the player's ped is not the one expected (another build?); the local player is not read");
        return;
    }
    let session = match Session::start(cfg, Impair::default()) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(error = %e, "multiplayer: the session could not start");
            return;
        }
    };
    tracing::info!(role = ?cfg.role, name = %cfg.name, addr = %session.local_addr(), "multiplayer: started; the local player is read from the ped, the others are shown in the menu's title tab");
    // The shared save (VICTORY_MP_SHARED_SAVE=1, joining a server that keeps one): each
    // save the game writes goes back to it.
    if cfg.role == Role::Join && std::env::var("VICTORY_MP_SHARED_SAVE").is_ok_and(|v| v.trim() == "1") {
        match cfg.socket_addr() {
            Ok(server) => send_saves(server),
            Err(e) => tracing::warn!(error = %e, "multiplayer: the shared save's server address"),
        }
    }
    feed::set_camera_reader(read_camera);
    let (mut last_show, mut last_log) = (Instant::now() - SHOW_EVERY, Instant::now());
    let mut previous: Option<(Instant, [f32; 3])> = None;
    let mut test_alive: Vec<bool> = Vec::new();
    let mut test_seen: std::collections::HashMap<usize, Instant> = std::collections::HashMap::new();
    let mut test_dumped: std::collections::HashSet<usize> = std::collections::HashSet::new();
    let mut local: Option<Pose> = None;
    let mut reads = 0u64;
    // Since when the player has been read without a break: the world is loaded.
    let mut in_world_since: Option<Instant> = None;
    loop {
        std::thread::sleep(READ_EVERY);
        let ped = pointer(base + PLAYER_PED);
        let read_now = read(ped, READ_BYTES).and_then(|b| pose(&b));
        if read_now.is_none() {
            in_world_since = None;
        }
        if let Some(p) = read_now {
            local = Some(p);
            in_world_since.get_or_insert_with(Instant::now);
            let now = Instant::now();
            // Speed from where the ped was last time (the game's own value is not known).
            let speed = previous.map_or(0.0, |(t, was)| {
                let dt = now.duration_since(t).as_secs_f32().max(0.001);
                (distance(p.pos, was) / dt).min(300.0)
            });
            previous = Some((now, p.pos));
            let vehicle = pointer(base + PLAYER_VEHICLE);
            let driving = vehicle != 0;
            // Driving: the car's own place, heading, tilt and model.
            let car = driving.then(|| read(vehicle, READ_BYTES)).flatten().and_then(|b| Some((pose(&b)?, tilt(&b)?)));
            let (at, heading, pitch, roll) = match car {
                Some((c, (pitch, roll))) => (c.pos, c.heading, pitch, roll),
                None => (p.pos, p.heading, 0.0, 0.0),
            };
            let model = if driving { crate::title_cheats::vehicle_model_hash(vehicle).unwrap_or(0) } else { 0 };
            if driving && model != 0 && !SAID_CAR.swap(true, Relaxed) {
                tracing::info!(model = format_args!("{model:#018x}"), pitch, roll, "multiplayer: driving: the car's model and tilt are sent (first time)");
            }
            session.set_local(Snapshot {
                vehicle: model,
                pitch,
                roll,
                flags: if driving { flags::IN_VEHICLE | flags::DRIVER } else { 0 },
                wanted: crate::title_cheats::local_wanted().unwrap_or(0),
                motion: motion_of(speed, driving),
                clock_s: crate::title_cheats::clock_now(base).unwrap_or(proto::NO_CLOCK),
                weather: crate::title_cheats::weather_now(base).unwrap_or([255, 255]),
                heading,
                speed,
                ..Snapshot::at(0, at)
            });
            reads += 1;
            if reads == 1 {
                tracing::info!(x = p.pos[0], y = p.pos[1], z = p.pos[2], heading = p.heading, "multiplayer: the local player was read from the ped (first time)");
            }
        }
        for e in session.drain_events() {
            match e {
                Event::Connected { id } => tracing::info!(id, "multiplayer: connected"),
                Event::PlayerJoined { id, name } => tracing::info!(id, %name, "multiplayer: player joined"),
                Event::PlayerLeft { id, name } => tracing::info!(id, %name, "multiplayer: player left"),
                Event::Disconnected(why) => tracing::warn!(?why, "multiplayer: out of the session"),
            }
        }
        // The test peds the cheats made (VICTORY_MP_SPAWNTEST): drawn where the game keeps them,
        // and said in the log when one goes (the vtable word of its slot changes) or comes back.
        crate::title_cheats::find_swapped();
        crate::title_cheats::spawn_census();
        let player_class = pointer(ped);
        let mut test_markers = Vec::new();
        for (i, tp) in crate::title_cheats::test_peds().into_iter().enumerate() {
            let alive = player_class != 0 && pointer(tp) == player_class;
            if alive != test_alive.get(i).copied().unwrap_or(false) {
                tracing::info!(ped = format_args!("{tp:#x}"), alive, "multiplayer: a test ped changed state");
                test_alive.resize(i + 1, false);
                test_alive[i] = alive;
            }
            // Four seconds on, once: what the game has changed in the ped since the spawn.
            if alive {
                let since = *test_seen.entry(tp).or_insert_with(Instant::now);
                if since.elapsed() > Duration::from_secs(4) && test_dumped.insert(tp) {
                    crate::title_cheats::dump_ped(&format!("made, later {tp:#x}"), tp);
                }
            }
            if let Some(p) = (alive && crate::title_cheats::test_markers_on()).then(|| read(tp, READ_BYTES).and_then(|b| pose(&b))).flatten() {
                test_markers.push(MarkerPlayer {
                    id: 6,
                    name: format!("Test ped {} (marker)", i + 1),
                    pos: p.pos,
                    dist: local.map(|me| distance(p.pos, me.pos)),
                    puppet: false,
                    in_vehicle: false,
                    speed: 0.0,
                });
            }
        }
        // The session's world: the clock and the weather of its first player (the host
        // when it plays; with a dedicated server the lowest id), and the wanted level of
        // any player near enough to share it (VICTORY_MP_SHARED_WANTED=0: not shared).
        // (Only once the player has been in the world a while: the game's clock and
        // weather functions are not ready while it loads.)
        if world_sync_on() && in_world_since.is_some_and(|t| t.elapsed() >= Duration::from_secs(15)) {
            crate::title_cheats::world_sync(world_want(&session, local));
        }
        // A real pedestrian of the game's for each player near enough to be in the streamed
        // world (VICTORY_MP_PUPPETS=1): the cheats' tick on the game's update puts it at the
        // position given here.
        // (A player driving gets a car of their model instead: `set_remote_cars`.)
        let near: Vec<(u8, victory_mp::Sample)> = session
            .players()
            .into_iter()
            .filter_map(|p| {
                let (s, me) = (p.sample?, local?);
                (distance(s.pos, me.pos) <= PUPPET_MAX_M).then_some((p.id, s))
            })
            .collect();
        let in_car = |s: &victory_mp::Sample| s.flags & flags::IN_VEHICLE != 0 && s.vehicle != 0;
        crate::title_cheats::set_puppets(near.iter().filter(|(_, s)| !in_car(s)).map(|(id, s)| (*id, s.pos, s.heading, s.speed)).collect());
        crate::title_cheats::set_remote_cars(
            near.iter()
                .filter(|(_, s)| in_car(s))
                .map(|(id, s)| crate::title_cheats::CarTarget { player: *id, hash: s.vehicle, pos: s.pos, heading: s.heading, pitch: s.pitch, roll: s.roll })
                .collect(),
        );
        // Where each other player is drawn now, for the markers.
        feed::publish_marker_players(
            test_markers
                .into_iter()
                .chain(session.players().into_iter()
                .filter_map(|p| {
                    p.sample.map(|s| MarkerPlayer {
                        id: p.id,
                        name: p.name,
                        pos: s.pos,
                        dist: local.map(|me| distance(s.pos, me.pos)),
                        puppet: crate::title_cheats::puppet_active(p.id),
                        in_vehicle: s.flags & flags::IN_VEHICLE != 0,
                        speed: s.speed,
                    })
                }))
                .collect(),
        );
        if last_show.elapsed() >= SHOW_EVERY {
            last_show = Instant::now();
            feed::publish(SECTION, rows(&session, local));
            let (state, list) = list(&session, local);
            feed::publish_player_list(state, list);
        }
        if last_log.elapsed() >= LOG_EVERY {
            last_log = Instant::now();
            let st = session.status();
            let cam = *CAMERA_LAST.lock().unwrap_or_else(|e| e.into_inner());
            tracing::info!(
                reads,
                connected = st.connected,
                players = st.players,
                ping_ms = ?st.ping_ms,
                x = ?local.map(|p| p.pos[0]),
                y = ?local.map(|p| p.pos[1]),
                z = ?local.map(|p| p.pos[2]),
                camera_ok = CAMERA_OK.load(Relaxed),
                camera_failed = CAMERA_FAIL.load(Relaxed),
                camera_last_failure = CAMERA_WHY.load(Relaxed),
                camera_far_dropped = CAMERA_FAR.load(Relaxed),
                camera_max_dist_m = f32::from_bits(CAMERA_MAX_BITS.swap(0, Relaxed)),
                camera_z = ?cam.map(|c| c.pos[2]),
                camera_pitch_deg = ?cam.map(|c| c.forward[2].asin().to_degrees()),
                "multiplayer: status"
            );
        }
    }
}

/// The newest change of any file under `dir`.
fn newest_change(dir: &std::path::Path) -> Option<std::time::SystemTime> {
    let mut newest = None;
    let mut todo = vec![dir.to_owned()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let Ok(meta) = e.metadata() else { continue };
            if meta.is_dir() {
                todo.push(e.path());
            } else if let Ok(t) = meta.modified() {
                newest = newest.max(Some(t));
            }
        }
    }
    newest
}

/// Sends the game's saves to the server's shared save each time the game has written
/// them (checked every 10 s; sent once they have been still for 5 s). What was there at
/// the start (the shared save the launcher took) is not sent back.
fn send_saves(server: std::net::SocketAddr) {
    let _ = std::thread::Builder::new().name("mp-shared-save".into()).spawn(move || {
        let title = crate::runtime::title();
        let saves = title.saves();
        let name = format!("{:08X}", title.id);
        let mut sent = newest_change(&saves);
        tracing::info!(%server, saves = %saves.display(), "multiplayer: the game's saves go to the server's shared save after each save");
        let mut failed_once = false;
        loop {
            std::thread::sleep(Duration::from_secs(10));
            let Some(now) = newest_change(&saves) else { continue };
            if Some(now) <= sent || now.elapsed().unwrap_or_default() < Duration::from_secs(5) {
                continue;
            }
            let result = victory_mp::savepack::pack_bytes(&name, &saves, "the session's shared save")
                .and_then(|(info, bytes)| victory_mp::saves::upload(server, &bytes, Duration::from_secs(10)).map(|()| (info, bytes.len())));
            match result {
                Ok((info, len)) => {
                    sent = Some(now);
                    tracing::info!(files = info.files, kb = len / 1024, "multiplayer: the game's save was sent to the server's shared save");
                }
                Err(e) if !failed_once => {
                    failed_once = true;
                    tracing::warn!(error = %format!("{e:#}"), "multiplayer: the save could not be sent to the server (tried again after the next save)");
                    sent = Some(now);
                }
                Err(_) => sent = Some(now),
            }
        }
    });
}

/// Said once: the first drive's model and tilt.
static SAID_CAR: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A body's nose-up pitch and right roll from its rows (+0x40 right, +0x50 forward, +0x60 up).
fn tilt(b: &[u8]) -> Option<(f32, f32)> {
    let (fz, rz, uz) = (f32_at(b, 0x58)?, f32_at(b, 0x48)?, f32_at(b, 0x68)?);
    if ![fz, rz, uz].iter().all(|v| v.is_finite() && v.abs() <= 1.01) {
        return None;
    }
    Some((fz.clamp(-1.0, 1.0).asin(), (-rz).atan2(uz)))
}

/// How a player moves, from their speed (m/s).
fn motion_of(speed: f32, driving: bool) -> u8 {
    match speed {
        _ if driving => motion::STILL,
        s if s < 0.4 => motion::STILL,
        s if s < 2.6 => motion::WALK,
        s if s < 5.5 => motion::RUN,
        _ => motion::SPRINT,
    }
}

/// Whether the clock, the weather and the wanted level are shared (on unless
/// `VICTORY_MP_WORLD=0`).
fn world_sync_on() -> bool {
    std::env::var("VICTORY_MP_WORLD").map_or(true, |v| v.trim() != "0")
}

/// Players nearer than this (metres) share a wanted level.
const SHARED_WANTED_M: f32 = 250.0;

/// What the session asks of this game: the first player's clock and weather when that is
/// not us, and the highest wanted level of the players near us.
fn world_want(session: &Session, local: Option<Pose>) -> crate::title_cheats::WorldWant {
    let me = session.status().id;
    let players = session.players();
    let first = players.iter().filter(|p| p.sample.is_some_and(|s| s.clock_s != proto::NO_CLOCK)).min_by_key(|p| p.id);
    let leader = first.filter(|p| me.is_none_or(|me| p.id < me)).and_then(|p| p.sample);
    let shared = std::env::var("VICTORY_MP_SHARED_WANTED").map_or(true, |v| v.trim() != "0");
    let wanted_at_least = if shared {
        players
            .iter()
            .filter_map(|p| p.sample)
            .filter(|s| local.is_some_and(|me| distance(s.pos, me.pos) <= SHARED_WANTED_M))
            .map(|s| s.wanted)
            .max()
            .unwrap_or(0)
    } else {
        0
    };
    crate::title_cheats::WorldWant {
        clock_s: leader.map(|s| s.clock_s),
        weather: leader.map(|s| s.weather).filter(|w| w[1] != 255),
        wanted_at_least,
    }
}

/// The top-right list: one line of state and each other player with their
/// distance from us and ping.
fn list(session: &Session, local: Option<Pose>) -> (String, Vec<PlayerRow>) {
    let st = session.status();
    let state = match (st.role, st.connected, st.gone) {
        (Role::Host, ..) => format!("Hosting · {} in session", st.players),
        (Role::Join, true, _) => format!("Joined · ping {}", st.ping_ms.map_or("-".to_owned(), |p| format!("{p} ms"))),
        (Role::Join, false, Some(why)) => format!("Out of the session ({why:?})"),
        (Role::Join, false, None) => "Joining...".to_owned(),
    };
    let rows = session
        .players()
        .into_iter()
        .map(|p| {
            let mut parts = Vec::new();
            if let (Some(s), Some(me)) = (p.sample, local) {
                parts.push(format!("{:.0} m", distance(s.pos, me.pos)));
            }
            if let Some(r) = p.rtt_ms {
                parts.push(format!("{r} ms"));
            }
            if let Some(stars) = p.sample.map(|s| s.wanted).filter(|w| *w > 0) {
                parts.push("★".repeat(usize::from(stars)));
            }
            PlayerRow { name: p.name, detail: parts.join(" · ") }
        })
        .collect();
    (state, rows)
}

/// The menu's rows: our state, where we are, and each other player.
fn rows(session: &Session, local: Option<Pose>) -> Vec<(String, String)> {
    let st = session.status();
    let state = match (st.role, st.connected, st.gone) {
        (Role::Host, ..) => format!("Hosting, {} player(s)", st.players),
        (Role::Join, true, _) => format!("Joined as #{}, {} player(s), ping {}", st.id.unwrap_or(0), st.players, st.ping_ms.map_or("-".to_owned(), |p| format!("{p} ms"))),
        (Role::Join, false, Some(why)) => format!("Out of the session: {why:?}"),
        (Role::Join, false, None) => "Joining...".to_owned(),
    };
    let mut rows = vec![("Status".to_owned(), state)];
    rows.push((
        "You".to_owned(),
        local.map_or("the player is not read yet".to_owned(), |p| format!("{:.0}, {:.0}, {:.0}", p.pos[0], p.pos[1], p.pos[2])),
    ));
    for p in session.players() {
        let at = match (p.sample, local) {
            (Some(s), Some(me)) => format!("{:.0} m", distance(s.pos, me.pos)),
            (Some(_), None) => "here".to_owned(),
            (None, _) => "nothing received yet".to_owned(),
        };
        let ping = p.rtt_ms.map_or(String::new(), |r| format!(", {r} ms"));
        rows.push((format!("#{} {}", p.id, p.name), format!("{at}{ping}")));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A ped as the probe saw it: forward, position within the cell, cell word.
    fn ped(local: [f32; 3], fwd: [f32; 3], cell: u32) -> Vec<u8> {
        let mut b = vec![0u8; READ_BYTES];
        for (i, v) in fwd.iter().enumerate() {
            b[FORWARD + 4 * i..FORWARD + 4 * i + 4].copy_from_slice(&v.to_le_bytes());
        }
        for (i, v) in local.iter().enumerate() {
            b[POSITION + 4 * i..POSITION + 4 * i + 4].copy_from_slice(&v.to_le_bytes());
        }
        b[CELL..CELL + 4].copy_from_slice(&cell.to_le_bytes());
        b
    }

    #[test]
    fn a_pose_from_what_the_log_showed() {
        // Sample 2 of the run: local (-12.10, -27.59, 7.01), cell word 0xff54ffb7
        // (x cell -73, y cell -172), facing +y.
        let p = pose(&ped([-12.10, -27.59, 7.01], [0.0, 1.0, 0.0], 0xff54_ffb7)).unwrap();
        assert!((p.pos[0] - (-2348.10)).abs() < 1e-2 && (p.pos[1] - (-5531.59)).abs() < 1e-2 && p.pos[2] == 7.01, "{p:?}");
        assert!((p.heading - std::f32::consts::FRAC_PI_2).abs() < 1e-5);
    }

    #[test]
    fn the_track_has_no_step_where_the_cell_changes() {
        // Samples 28 and 29 of the run: y -31.07 in cell -172, then -0.17 in cell -173.
        let a = pose(&ped([-13.81, -31.07, 7.0], [0.08, -1.0, 0.0], 0xff54_ffb7)).unwrap();
        let b = pose(&ped([-13.79, -0.17, 7.0], [-0.04, -1.0, 0.0], 0xff53_ffb7)).unwrap();
        assert!(distance(a.pos, b.pos) < 1.5, "{:?} {:?}", a.pos, b.pos);
    }

    /// A camera's 0x40 bytes: rows right, forward, up, then the position and its cell
    /// word (the ped's cell of the run: x -73, y -172).
    fn camera_bytes(right: [f32; 3], forward: [f32; 3], up: [f32; 3], pos: [f32; 3]) -> Vec<u8> {
        camera_bytes_in(right, forward, up, pos, 0xff54_ffb7)
    }

    fn camera_bytes_in(right: [f32; 3], forward: [f32; 3], up: [f32; 3], pos: [f32; 3], cell: u32) -> Vec<u8> {
        let mut b = vec![0u8; 0x40];
        b[0x3c..0x40].copy_from_slice(&cell.to_le_bytes());
        for (row, vals) in [(0usize, right), (0x10, forward), (0x20, up), (0x30, pos)] {
            for (i, v) in vals.iter().enumerate() {
                b[row + 4 * i..row + 4 * i + 4].copy_from_slice(&v.to_le_bytes());
            }
        }
        b
    }

    #[test]
    fn the_camera_is_read_in_the_peds_world() {
        // Sample 4 of the camera run: the camera at local (-13.25, -16.70, 7.42),
        // 3.8 m from the ped at local (-16.71, -18.37, 7.02), looking at it.
        let p = pose(&ped([-16.71, -18.37, 7.02], [-0.01, 1.0, 0.0], 0xff54_ffb7)).unwrap();
        let b = camera_bytes([-0.48, 0.88, 0.0], [-0.88, -0.48, -0.02], [-0.02, -0.01, 1.0], [-13.25, -16.70, 7.42]);
        let c = camera_from(&b, &p).unwrap();
        assert!((c.pos[0] - (-2336.0 - 13.25)).abs() < 1e-2 && (c.pos[1] - (-5504.0 - 16.70)).abs() < 1e-2);
        assert!(distance(c.pos, p.pos) < 5.0);
        // It looks toward the ped.
        let to = [p.pos[0] - c.pos[0], p.pos[1] - c.pos[1]];
        assert!(to[0] * c.forward[0] + to[1] * c.forward[1] > 3.0);
        // Not a rotation, or far from the ped: not a camera.
        let skew = camera_bytes([1.0, 0.5, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [-13.0, -16.0, 7.0]);
        assert!(camera_from(&skew, &p).is_none());
        let far = camera_bytes([-0.48, 0.88, 0.0], [-0.88, -0.48, -0.02], [-0.02, -0.01, 1.0], [-13.25, 900.0, 7.42]);
        assert!(camera_from(&far, &p).is_none());
        assert!(camera_from(&[0u8; 0x40], &p).is_none());
    }

    #[test]
    fn the_camera_uses_its_own_cell_not_the_peds() {
        // Samples 3 and 6 of the camera run: the same place, y = -16.70 in cell -172 and
        // y = 15.30 in cell -173, while the ped stays in cell -172.
        let p = pose(&ped([-16.71, -18.37, 7.02], [-0.01, 1.0, 0.0], 0xff54_ffb7)).unwrap();
        let rows = ([-0.48, 0.88, 0.0], [-0.88, -0.48, -0.02], [-0.02, -0.01, 1.0]);
        let a = camera_from(&camera_bytes_in(rows.0, rows.1, rows.2, [-13.25, -16.70, 7.42], 0xff54_ffb7), &p).unwrap();
        let b = camera_from(&camera_bytes_in(rows.0, rows.1, rows.2, [-13.25, 15.30, 7.42], 0xff53_ffb7), &p).unwrap();
        assert!(distance(a.pos, b.pos) < 1e-2, "{:?} {:?}", a.pos, b.pos);
        assert!(distance(b.pos, p.pos) < 6.0, "the camera is near the ped, not 32 m off: {:?}", b.pos);
    }

    #[test]
    fn what_is_not_a_ped_is_refused() {
        let ok = ped([-5.0, -5.0, 2.0], [1.0, 0.0, 0.0], 0);
        assert!(pose(&ok).is_some());
        assert!(pose(&ped([f32::NAN, -5.0, 2.0], [1.0, 0.0, 0.0], 0)).is_none());
        assert!(pose(&ped([-5.0, -5.0, 2.0], [0.0, 0.0, 0.0], 0)).is_none(), "no forward");
        assert!(pose(&ped([-5.0, -5.0, 2.0], [5.0, 0.0, 0.0], 0)).is_none(), "not a unit vector");
        assert!(pose(&ped([100.0, -5.0, 2.0], [1.0, 0.0, 0.0], 0)).is_none(), "outside its cell");
        assert!(pose(&ok[..0x70]).is_none(), "too short");
        assert!(pose(&[0u8; READ_BYTES]).is_none(), "zeroes");
        assert!(pose(&ped([0.0, 0.0, 1.0], [0.0, 1.0, 0.0], 0)).is_none(), "a ped not made yet");
    }
}
