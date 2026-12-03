//! A headless peer for trying the multiplayer layer without the game (one
//! copy of the game takes 30 GB, so two will not fit on one PC):
//!
//! ```text
//! victory-mp-test serve [--bind 0.0.0.0:47770] [--name Host] [--circle] [--center X,Y,Z]
//! victory-mp-test bot   --addr 127.0.0.1:47770 [--name Bot] [--radius 20] [--seconds 30]
//!                       [--clock HH:MM] [--weather N] [--wanted 0-5]   (what the bot says of its game)
//!                       [--vehicle HASH]   (driving a car of that model hash, hex)
//!                       [--loss 0.1] [--dup 0.05] [--delay 40]
//! ```
//!
//! Either one walks a circle (a bot always does; `serve` stands still unless
//! `--circle`) and prints the others it sees each second. `--loss`, `--dup`
//! and `--delay` damage what it sends, to see how the other side copes.
//! Private sessions only; it is our own protocol and talks to nothing else.

use std::time::{Duration, Instant};

use victory_mp::{Impair, Session, Snapshot};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(mode) = args.first().map(String::as_str) else {
        return usage();
    };
    let opt = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let flag = |name: &str| args.iter().any(|a| a == name);
    let num = |name: &str, default: f32| {
        opt(name)
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(default)
    };
    let impair = Impair {
        loss: num("--loss", 0.0),
        duplicate: num("--dup", 0.0),
        max_delay_ms: num("--delay", 0.0) as u64,
        seed: 1,
    };
    let session = match mode {
        "serve" => {
            let bind = opt("--bind").unwrap_or_else(|| "0.0.0.0:47770".to_owned());
            let Ok(bind) = bind.parse() else {
                return eprintln!("`{bind}` is not an address like 0.0.0.0:47770");
            };
            Session::host(
                bind,
                &opt("--name").unwrap_or_else(|| "Host".to_owned()),
                8,
                impair,
            )
        }
        "bot" => {
            let Some(addr) = opt("--addr") else {
                return usage();
            };
            let Ok(addr) = addr.parse() else {
                return eprintln!("`{addr}` is not an address like 127.0.0.1:47770");
            };
            Session::join(
                addr,
                &opt("--name").unwrap_or_else(|| "Bot".to_owned()),
                impair,
            )
        }
        _ => return usage(),
    };
    let session = match session {
        Ok(s) => s,
        Err(e) => return eprintln!("could not start: {e}"),
    };
    println!(
        "listening on {} ({:?})",
        session.local_addr(),
        session.role()
    );
    let circle = mode == "bot" || flag("--circle");
    let radius = num("--radius", 20.0);
    let speed = num("--speed", 5.0);
    // Where the circle is centred (world metres): `--center X,Y,Z`, to walk round the
    // real player's spot (the game logs it) instead of the map's origin.
    let center: [f32; 3] = opt("--center")
        .map(|v| {
            v.split(',')
                .filter_map(|p| p.trim().parse().ok())
                .collect::<Vec<f32>>()
        })
        .filter(|v| v.len() == 3)
        .map_or([0.0; 3], |v| [v[0], v[1], v[2]]);
    println!(
        "{} at ({:.1}, {:.1}, {:.1}){}",
        if circle {
            "walking a circle round"
        } else {
            "standing"
        },
        center[0] + if circle { 0.0 } else { radius },
        center[1],
        center[2],
        if center == [0.0; 3] {
            "  <- the map's origin; give --center X,Y,Z to put it near the player"
        } else {
            ""
        }
    );
    let clock0: Option<u32> = opt("--clock").and_then(|v| {
        let (h, m) = v.split_once(':')?;
        Some(h.parse::<u32>().ok()? % 24 * 3600 + m.parse::<u32>().ok()? % 60 * 60)
    });
    let weather = opt("--weather").and_then(|v| v.parse::<u8>().ok()).unwrap_or(255);
    let vehicle = opt("--vehicle").and_then(|v| u64::from_str_radix(v.trim_start_matches("0x"), 16).ok()).unwrap_or(0);
    let wanted = opt("--wanted").and_then(|v| v.parse::<u8>().ok()).unwrap_or(0).min(5);
    let limit = opt("--seconds")
        .and_then(|v| v.parse::<f32>().ok())
        .map(Duration::from_secs_f32);
    let start = Instant::now();
    let mut last_report = Duration::ZERO;
    loop {
        let t = start.elapsed();
        if limit.is_some_and(|l| t > l) {
            break;
        }
        // `--speed` m/s (5) round a circle of `radius` metres.
        let a = if circle {
            t.as_secs_f32() * speed / radius
        } else {
            0.0
        };
        let (x, y) = (radius * a.cos(), radius * a.sin());
        // A game clock running 30 times faster than real time (a game minute is two
        // seconds), from `--clock HH:MM`.
        let clock_s = clock0.map_or(victory_mp::proto::NO_CLOCK, |c0| (c0 + (t.as_secs_f32() * 30.0) as u32) % 86_400);
        session.set_local(Snapshot {
            vehicle,
            flags: if vehicle != 0 { victory_mp::proto::flags::IN_VEHICLE | victory_mp::proto::flags::DRIVER } else { 0 },
            clock_s,
            weather: [weather, weather],
            wanted,
            speed: if circle { speed } else { 0.0 },
            heading: a + std::f32::consts::FRAC_PI_2,
            ..Snapshot::at(0, [center[0] + x, center[1] + y, center[2]])
        });
        for e in session.drain_events() {
            println!("[{:6.1}s] {e:?}", t.as_secs_f32());
        }
        if t - last_report >= Duration::from_secs(1) {
            last_report = t;
            let st = session.status();
            println!(
                "[{:6.1}s] {:?} connected={} players={} ping={:?}",
                t.as_secs_f32(),
                st.role,
                st.connected,
                st.players,
                st.ping_ms
            );
            for p in session.players() {
                match p.sample {
                    Some(s) => println!(
                        "          #{} {:<12} at ({:7.1}, {:7.1}, {:5.1}) {:.1} m/s{}",
                        p.id,
                        p.name,
                        s.pos[0],
                        s.pos[1],
                        s.pos[2],
                        s.speed,
                        if s.extrapolated { " (late)" } else { "" }
                    ),
                    None => println!("          #{} {:<12} (nothing yet)", p.id, p.name),
                }
            }
            if let Some(why) = st.gone {
                println!("out of the session: {why:?}");
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn usage() {
    eprintln!(
        "usage:\n  victory-mp-test serve [--bind ADDR:PORT] [--name N] [--circle]\n  victory-mp-test bot --addr ADDR:PORT [--name N] [--radius M] [--seconds S] [--speed M/S]\n  (both: --center X,Y,Z --radius M; --loss 0-1 --dup 0-1 --delay MS to damage what is sent)"
    );
}
