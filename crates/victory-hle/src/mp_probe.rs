//! `VICTORY_MP_PROBE=1` (off by default): writes the player's ped to the log,
//! so that its position and heading can be found from a run (the multiplayer
//! mod, `docs/multiplayer-plan.md`, step 3A, needs them and this repo has
//! only the ped's forward vector, +0x50).
//!
//! It only **reads** our own process's memory (`ReadProcessMemory`, which
//! fails instead of faulting) and calls nothing of the game's. About once a
//! second, on the game's update (the settings update hook, as the cheats
//! use), it logs the first [`PED_BYTES`] of the ped `[+0xab56e38]` as 32-bit
//! words, and the first [`LINK_BYTES`] of each object the ped's first
//! [`LINK_SCAN`] bytes point to (so a transform kept in a component is found
//! too). Words are hex, 16 to a line, little endian: decode a word as an
//! `f32` offline. A run to log: stand still, walk straight ahead, turn on the
//! spot, get in a car and drive; note the times.
//!
//! `VICTORY_MP_PROBE_MS` (default 1000) is the time between samples,
//! `VICTORY_MP_PROBE_SAMPLES` (default 60) how many are taken.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// `[+0xab56e38]`: the player's ped (as `title_cheats`).
const PLAYER_PED: usize = 0xab5_6e38;
/// `[+0xab760c8]`: the player's vehicle (as `title_cheats`).
const PLAYER_VEHICLE: usize = 0xab7_60c8;
const PED_BYTES: usize = 0x400;
const VEHICLE_BYTES: usize = 0x400;
const LINK_SCAN: usize = 0x200;
const LINK_BYTES: usize = 0x80;
const MAX_LINKS: usize = 24;
/// How far past the image's base its own addresses (vtables, globals) reach;
/// pointers into it are not objects to look into.
const IMAGE_SPAN: usize = 0x0c00_0000;

struct Settings {
    every: Duration,
    samples: u32,
}

fn settings() -> Option<&'static Settings> {
    static S: OnceLock<Option<Settings>> = OnceLock::new();
    S.get_or_init(|| {
        let on = std::env::var("VICTORY_MP_PROBE").is_ok_and(|v| v.trim() == "1");
        let num = |k: &str, d: u64| {
            std::env::var(k)
                .ok()
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(d)
        };
        on.then(|| Settings {
            every: Duration::from_millis(num("VICTORY_MP_PROBE_MS", 1000).max(100)),
            samples: num("VICTORY_MP_PROBE_SAMPLES", 60).clamp(1, 600) as u32,
        })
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

fn qword(bytes: &[u8], at: usize) -> usize {
    bytes
        .get(at..at + 8)
        .and_then(|b| b.try_into().ok())
        .map_or(0, u64::from_le_bytes) as usize
}

/// `bytes` as log lines of 16 words, each with its offset from `start`.
fn lines(what: &str, bytes: &[u8]) -> Vec<String> {
    bytes
        .chunks(64)
        .enumerate()
        .map(|(i, row)| {
            let words: Vec<String> = row
                .chunks(4)
                .map(|w| {
                    w.iter()
                        .rev()
                        .map(|b| format!("{b:02x}"))
                        .collect::<String>()
                })
                .collect();
            format!("{what}+{:#05x}: {}", i * 64, words.join(" "))
        })
        .collect()
}

/// Whether `p` could be an object of the game's (not in its image, in the
/// user range, aligned).
fn plausible(p: usize, base: usize) -> bool {
    (0x1_0000..0x0000_7fff_ffff_0000).contains(&p)
        && p.is_multiple_of(8)
        && !(base..base + IMAGE_SPAN).contains(&p)
}

/// Starts the sampling thread (when the probe is on): a thread of ours, as
/// the probe only reads, and the game's settings update, which the first
/// version hung on, stops being called once the world is running (2026-12-02:
/// three calls, then none).
pub(crate) fn start(base: usize) {
    let Some(cfg) = settings() else { return };
    if base == 0 {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("victory-mp-probe".into())
        .spawn(move || {
            let mut taken = 0;
            let begun = Instant::now();
            while taken < cfg.samples {
                std::thread::sleep(cfg.every);
                if sample(base, taken + 1, begun.elapsed().as_millis() as u64) {
                    taken += 1;
                } else {
                    std::thread::sleep(Duration::from_secs(3));
                }
            }
            tracing::info!(samples = taken, "mp probe: done");
        });
}

/// One sample; false where the ped is not there to read yet.
fn sample(base: usize, n: u32, now: u64) -> bool {
    let Some(ped) = read(base + PLAYER_PED, 8)
        .map(|b| qword(&b, 0))
        .filter(|&p| p != 0)
    else {
        tracing::info!("mp probe: no player ped yet");
        return false;
    };
    let Some(ped_bytes) = read(ped, PED_BYTES) else {
        tracing::info!(
            ped = format_args!("{ped:#x}"),
            "mp probe: the ped is not readable"
        );
        return false;
    };
    tracing::info!(
        sample = n,
        ms = now,
        ped = format_args!("{ped:#x}"),
        "mp probe: sample"
    );
    for l in lines("ped", &ped_bytes) {
        tracing::info!("mp probe: {l}");
    }
    // The objects the ped points to, once each.
    let mut seen: Vec<usize> = Vec::new();
    for off in (0..LINK_SCAN).step_by(8) {
        let p = qword(&ped_bytes, off);
        if !plausible(p, base) || seen.contains(&p) || seen.len() >= MAX_LINKS {
            continue;
        }
        seen.push(p);
        if let Some(obj) = read(p, LINK_BYTES) {
            tracing::info!(
                at = format_args!("ped+{off:#x}"),
                ptr = format_args!("{p:#x}"),
                "mp probe: link"
            );
            for l in lines("link", &obj) {
                tracing::info!("mp probe: {l}");
            }
        }
    }
    // The player's vehicle, when in one.
    if let Some(veh) = read(base + PLAYER_VEHICLE, 8)
        .map(|b| qword(&b, 0))
        .filter(|&p| p != 0)
        && let Some(bytes) = read(veh, VEHICLE_BYTES)
    {
        tracing::info!(ptr = format_args!("{veh:#x}"), "mp probe: vehicle");
        for l in lines("veh", &bytes) {
            tracing::info!("mp probe: {l}");
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_printed_as_the_cpu_reads_them() {
        let mut bytes = vec![0u8; 64];
        bytes[..4].copy_from_slice(&1.0f32.to_le_bytes());
        let l = lines("ped", &bytes);
        assert_eq!(l.len(), 1);
        assert!(l[0].starts_with("ped+0x000: 3f800000 00000000"), "{}", l[0]);
        assert_eq!(l[0].split(' ').count(), 17);
    }

    #[test]
    fn only_objects_are_followed() {
        let base = 0x7ff6_0000_0000usize;
        assert!(!plausible(0, base));
        assert!(!plausible(base + 0x1000, base), "inside the image");
        assert!(!plausible(0x1_2345, base), "misaligned or tiny");
        assert!(plausible(0x1f0_1234_5000, base));
        assert!(!plausible(0xffff_ffff_ffff_fff8, base));
    }
}
