//! `VICTORY_MP_CAMPROBE=1` (off by default): looks for the game's camera so
//! that the multiplayer mod can put names over players (step B of
//! `docs/multiplayer-plan.md`). Read only, no call of the game's, and the log
//! gets nothing but candidate rotation matrices.
//!
//! What it reads (own process, `ReadProcessMemory`, which fails instead of
//! faulting): the image's global data between [`WINDOW`] (image offsets, around
//! the player's ped and vehicle globals), and the first [`OBJECT_BYTES`] of each
//! object a pointer in that window points to. In each it looks for a
//! *rotation matrix*: three rows of three `f32` (rows 16 or 12 bytes apart)
//! of unit length and at right angles to each other, not the identity or any
//! other all-axis-aligned one. Each such place is a candidate with a key
//! (`g+0x…` for the window itself, `g+0x…->+0x…` for an object reached through
//! a global), found once, a few seconds after the player's ped exists; then
//! about once a second the same places are read again and their three rows
//! logged, with the 16 bytes after them. Offline, the camera is the candidate
//! whose rows turn when the camera is turned with the player standing still,
//! and its neighbours show its position and field of view.
//!
//! `VICTORY_MP_CAMPROBE_RANGE=START-END` (hex image offsets) sets the window,
//! `VICTORY_MP_CAMPROBE_SAMPLES` (default 45) how many reads are logged.

use std::collections::HashSet;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// The default window: around `[+0xab56e38]` (ped), `[+0xab760c8]` (vehicle).
const WINDOW: (usize, usize) = (0xab0_0000, 0xad0_0000);
const PLAYER_PED: usize = 0xab5_6e38;
const OBJECT_BYTES: usize = 0x600;
const CHUNK: usize = 0x1_0000;
/// Most candidates kept (the rest are counted).
const MAX_CANDIDATES: usize = 1500;
/// Most objects looked into.
const MAX_OBJECTS: usize = 300_000;
const IMAGE_SPAN: usize = 0x0c00_0000;

struct Settings {
    window: (usize, usize),
    samples: u32,
}

fn settings() -> Option<&'static Settings> {
    static S: OnceLock<Option<Settings>> = OnceLock::new();
    S.get_or_init(|| {
        if !std::env::var("VICTORY_MP_CAMPROBE").is_ok_and(|v| v.trim() == "1") {
            return None;
        }
        let window = std::env::var("VICTORY_MP_CAMPROBE_RANGE")
            .ok()
            .and_then(|v| {
                let (a, b) = v.split_once('-')?;
                let hex =
                    |s: &str| usize::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok();
                Some((hex(a)?, hex(b)?)).filter(|(a, b)| a < b && b - a <= 0x400_0000)
            })
            .unwrap_or(WINDOW);
        let samples = std::env::var("VICTORY_MP_CAMPROBE_SAMPLES")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(45);
        Some(Settings { window, samples })
    })
    .as_ref()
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
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            at as *const _,
            out.as_mut_ptr().cast(),
            n,
            &mut done,
        )
    };
    (ok != 0 && done == n).then_some(out)
}

fn qword(b: &[u8], at: usize) -> usize {
    b.get(at..at + 8)
        .and_then(|w| w.try_into().ok())
        .map_or(0, u64::from_le_bytes) as usize
}

fn float(b: &[u8], at: usize) -> Option<f32> {
    b.get(at..at + 4)
        .and_then(|w| w.try_into().ok())
        .map(f32::from_le_bytes)
}

/// The three rows at `at` (`stride` bytes apart) when they are a rotation
/// matrix that is not axis-aligned.
fn rotation(b: &[u8], at: usize, stride: usize) -> Option<[[f32; 3]; 3]> {
    let mut m = [[0f32; 3]; 3];
    for (r, row) in m.iter_mut().enumerate() {
        for (c, v) in row.iter_mut().enumerate() {
            *v = float(b, at + r * stride + 4 * c)?;
            if !v.is_finite() || v.abs() > 1.01 {
                return None;
            }
        }
    }
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let unit = m.iter().all(|r| (0.96..=1.04).contains(&dot(*r, *r)));
    let square = dot(m[0], m[1]).abs() < 0.04
        && dot(m[0], m[2]).abs() < 0.04
        && dot(m[1], m[2]).abs() < 0.04;
    let aligned = m
        .iter()
        .flatten()
        .all(|v| v.abs() < 1e-6 || (v.abs() - 1.0).abs() < 1e-6);
    (unit && square && !aligned).then_some(m)
}

/// Every place in `b` (4-byte steps, strides 16 and 12) that holds a rotation.
fn find(b: &[u8]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for at in (0..b.len().saturating_sub(35)).step_by(4) {
        for stride in [16, 12] {
            if rotation(b, at, stride).is_some() {
                out.push((at, stride));
            }
        }
    }
    out
}

/// Whether `p` could be an object (as in `mp_probe`).
fn plausible(p: usize, base: usize) -> bool {
    (0x1_0000..0x0000_7fff_ffff_0000).contains(&p)
        && p.is_multiple_of(8)
        && !(base..base + IMAGE_SPAN).contains(&p)
}

/// Where a candidate is: in the window itself, or in the object a global
/// points to.
#[derive(Clone, Copy)]
enum Place {
    Direct(usize),
    Via { global: usize, off: usize },
}

struct Candidate {
    place: Place,
    stride: usize,
}

impl Candidate {
    fn key(&self) -> String {
        match self.place {
            Place::Direct(g) => format!("g+{g:#x}/{}", self.stride),
            Place::Via { global, off } => format!("g+{global:#x}->+{off:#x}/{}", self.stride),
        }
    }

    fn address(&self, base: usize) -> Option<usize> {
        match self.place {
            Place::Direct(g) => Some(base + g),
            Place::Via { global, off } => {
                Some(qword(&read(base + global, 8)?, 0) + off).filter(|&a| a > off)
            }
        }
    }
}

/// The candidates of the window and of what its pointers lead to.
fn discover(base: usize, (start, end): (usize, usize)) -> (Vec<Candidate>, usize, usize) {
    let (mut found, mut total) = (Vec::new(), 0usize);
    let mut pointers: Vec<(usize, usize)> = Vec::new();
    let mut seen: HashSet<usize> = HashSet::new();
    let mut keep = |c: Candidate, found: &mut Vec<Candidate>| {
        total += 1;
        if found.len() < MAX_CANDIDATES {
            found.push(c);
        }
    };
    let mut at = start;
    while at < end {
        // (A little past the chunk, so that nothing is cut in two.)
        let Some(b) = read(base + at, CHUNK + 64).or_else(|| read(base + at, CHUNK)) else {
            at += CHUNK;
            continue;
        };
        for (off, stride) in find(&b[..b.len().min(CHUNK + 32)])
            .into_iter()
            .filter(|(o, _)| *o < CHUNK)
        {
            keep(
                Candidate {
                    place: Place::Direct(at + off),
                    stride,
                },
                &mut found,
            );
        }
        for off in (0..CHUNK.min(b.len().saturating_sub(7))).step_by(8) {
            let p = qword(&b, off);
            if plausible(p, base) && seen.insert(p) && pointers.len() < MAX_OBJECTS {
                pointers.push((at + off, p));
            }
        }
        at += CHUNK;
    }
    let objects = pointers.len();
    for (global, p) in pointers {
        let Some(b) = read(p, OBJECT_BYTES) else {
            continue;
        };
        for (off, stride) in find(&b) {
            keep(
                Candidate {
                    place: Place::Via { global, off },
                    stride,
                },
                &mut found,
            );
        }
    }
    (found, total, objects)
}

/// Starts the probe's thread (when it is on).
pub(crate) fn start(base: usize) {
    if base == 0 {
        return;
    }
    if let Some(cfg) = settings() {
        let _ = std::thread::Builder::new()
            .name("victory-mp-camprobe".into())
            .spawn(move || run(base, cfg));
    }
    if std::env::var("VICTORY_MP_CAMDUMP").is_ok_and(|v| v.trim() == "1") {
        let _ = std::thread::Builder::new()
            .name("victory-mp-camdump".into())
            .spawn(move || camdump(base));
    }
}

/// The two camera objects the first search found (2026-12-02, one run: rows
/// right, forward, up, then the position, in the ped's cell-local frame, at
/// +0x90 of `[+0xabbe2e8]` and +0xa0 of `[+0xabbe808]`; they turn with the view
/// and stay within 2 m of the player).
const CAMERAS: [(usize, usize); 2] = [(0xabb_e2e8, 0x90), (0xabb_e808, 0xa0)];
/// How much of each camera object is logged (`VICTORY_MP_CAMDUMP=1`): all of
/// it as words, once a second, to find the field of view (turn it by aiming
/// or zooming) next to the matrix.
const CAMERA_BYTES: usize = 0x400;

fn camdump(base: usize) {
    while qword(&read(base + PLAYER_PED, 8).unwrap_or_default(), 0) == 0 {
        std::thread::sleep(Duration::from_secs(2));
    }
    tracing::info!(
        "mp cam: the dump of the two camera objects starts in 15 s (stand still; zoom or aim, turn the camera, walk)"
    );
    std::thread::sleep(Duration::from_secs(15));
    let samples = std::env::var("VICTORY_MP_CAMDUMP_SAMPLES")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(60);
    for n in 1..=samples {
        std::thread::sleep(Duration::from_secs(1));
        for (i, (global, off)) in CAMERAS.iter().enumerate() {
            let p = qword(&read(base + global, 8).unwrap_or_default(), 0);
            let Some(b) = read(p, CAMERA_BYTES) else {
                continue;
            };
            if n == 1 {
                tracing::info!(
                    camera = i,
                    global = format_args!("{global:#x}"),
                    matrix_at = format_args!("+{off:#x}"),
                    ptr = format_args!("{p:#x}"),
                    "mp cam: camera object"
                );
            }
            for (row, chunk) in b.chunks(64).enumerate() {
                let words: Vec<String> = chunk
                    .chunks(4)
                    .map(|w| {
                        w.iter()
                            .rev()
                            .map(|x| format!("{x:02x}"))
                            .collect::<String>()
                    })
                    .collect();
                tracing::info!(
                    "mp cam: dump {n} cam{i}+{:#05x}: {}",
                    row * 64,
                    words.join(" ")
                );
            }
        }
    }
    tracing::info!("mp cam: dump done");
}

fn run(base: usize, cfg: &Settings) {
    // Wait for the player's ped, then a little longer (the world settles).
    while qword(&read(base + PLAYER_PED, 8).unwrap_or_default(), 0) == 0 {
        std::thread::sleep(Duration::from_secs(2));
    }
    tracing::info!("mp cam: the ped exists; the search starts in 15 s (stand still in the open)");
    std::thread::sleep(Duration::from_secs(15));
    let began = Instant::now();
    let (found, total, objects) = discover(base, cfg.window);
    tracing::info!(
        window = format_args!("{:#x}-{:#x}", cfg.window.0, cfg.window.1),
        objects,
        candidates = total,
        kept = found.len(),
        secs = began.elapsed().as_secs_f32(),
        "mp cam: the search is done; the candidates' rows follow once a second (turn the camera with the player standing still, then walk)"
    );
    for n in 1..=cfg.samples {
        std::thread::sleep(Duration::from_secs(1));
        // The ped's own pose, to compare with (first 0x80 bytes: forward, position, cell).
        let ped = qword(&read(base + PLAYER_PED, 8).unwrap_or_default(), 0);
        if let Some(b) = read(ped, 0x80) {
            let f = |o| float(&b, o).unwrap_or(f32::NAN);
            tracing::info!(
                "mp cam: sample {n} ped fwd=({:.3} {:.3} {:.3}) local=({:.2} {:.2} {:.2}) cell={:08x}",
                f(0x50),
                f(0x54),
                f(0x58),
                f(0x70),
                f(0x74),
                f(0x78),
                u32::from_le_bytes(b[0x7c..0x80].try_into().unwrap_or_default())
            );
        }
        for (i, c) in found.iter().enumerate() {
            let Some(at) = c.address(base) else { continue };
            let Some(b) = read(at, 3 * c.stride + 16) else {
                continue;
            };
            let Some(m) = rotation(&b, 0, c.stride) else {
                continue;
            };
            let tail: Vec<String> = (0..4)
                .filter_map(|k| float(&b, 2 * c.stride + 12 + 4 * k))
                .map(|v| format!("{v:.3}"))
                .collect();
            tracing::info!(
                "mp cam: c{i} {} {:.3} {:.3} {:.3} | {:.3} {:.3} {:.3} | {:.3} {:.3} {:.3} | {}",
                c.key(),
                m[0][0],
                m[0][1],
                m[0][2],
                m[1][0],
                m[1][1],
                m[1][2],
                m[2][0],
                m[2][1],
                m[2][2],
                tail.join(" ")
            );
        }
    }
    tracing::info!("mp cam: done");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(b: &mut [u8], at: usize, v: f32) {
        b[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }

    /// A matrix turned `a` radians about z, rows `stride` bytes apart.
    fn turned(b: &mut [u8], at: usize, stride: usize, a: f32) {
        let (s, c) = a.sin_cos();
        for (r, row) in [[c, s, 0.0], [-s, c, 0.0], [0.0, 0.0, 1.0]]
            .iter()
            .enumerate()
        {
            for (k, v) in row.iter().enumerate() {
                put(b, at + r * stride + 4 * k, *v);
            }
        }
    }

    #[test]
    fn a_turned_matrix_is_found_where_it_is() {
        for stride in [16, 12] {
            let mut b = vec![0u8; 256];
            turned(&mut b, 64, stride, 0.7);
            let hits = find(&b);
            assert!(hits.contains(&(64, stride)), "{stride}: {hits:?}");
        }
    }

    #[test]
    fn the_identity_zeroes_and_scaled_rows_are_not_candidates() {
        let mut b = vec![0u8; 128];
        assert!(find(&b).is_empty(), "zeroes");
        turned(&mut b, 0, 16, 0.0);
        assert!(find(&b).is_empty(), "the identity (axis-aligned)");
        turned(&mut b, 0, 16, std::f32::consts::FRAC_PI_2);
        assert!(find(&b).is_empty(), "a quarter turn is still axis-aligned");
        turned(&mut b, 0, 16, 0.5);
        put(&mut b, 0, 2.0);
        assert!(rotation(&b, 0, 16).is_none(), "not a unit row");
        // Rows that are unit but not at right angles.
        let mut c = vec![0u8; 64];
        for (r, row) in [[0.6f32, 0.8, 0.0], [0.6, 0.8, 0.0], [0.0, 0.0, 1.0]]
            .iter()
            .enumerate()
        {
            for (k, v) in row.iter().enumerate() {
                put(&mut c, r * 16 + 4 * k, *v);
            }
        }
        assert!(rotation(&c, 0, 16).is_none());
        // Not a number.
        let mut d = vec![0u8; 64];
        turned(&mut d, 0, 16, 0.4);
        put(&mut d, 4, f32::NAN);
        assert!(rotation(&d, 0, 16).is_none());
    }

    #[test]
    fn keys_say_where_a_candidate_is() {
        assert_eq!(
            Candidate {
                place: Place::Direct(0xab5_6e90),
                stride: 16
            }
            .key(),
            "g+0xab56e90/16"
        );
        assert_eq!(
            Candidate {
                place: Place::Via {
                    global: 0xab5_6e38,
                    off: 0x40
                },
                stride: 12
            }
            .key(),
            "g+0xab56e38->+0x40/12"
        );
    }
}
