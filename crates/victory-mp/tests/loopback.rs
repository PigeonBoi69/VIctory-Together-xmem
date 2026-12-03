//! Real UDP sockets on 127.0.0.1, with loss, duplicates and reordering put
//! on what each side sends. Real time, so it waits for things to happen
//! (and gives up after a few seconds).

use std::time::{Duration, Instant};

use victory_mp::{Event, Impair, Role, Session, Snapshot};

fn wait(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    done()
}

fn moving(x: f32) -> Snapshot {
    Snapshot {
        speed: 5.0,
        heading: 1.0,
        ..Snapshot::at(0, [x, 2.0, 3.0])
    }
}

#[test]
fn a_host_and_two_clients_over_a_lossy_loopback() {
    let bad = |seed| Impair {
        loss: 0.2,
        duplicate: 0.1,
        max_delay_ms: 30,
        seed,
    };
    let host = Session::host("127.0.0.1:0".parse().unwrap(), "Host", 8, bad(1)).unwrap();
    let server = host.local_addr();
    let ann = Session::join(server, "Ann", bad(2)).unwrap();
    let bo = Session::join(server, "Bo", bad(3)).unwrap();

    // Everyone in, everyone sees the others by name.
    let see_all = || {
        [&host, &ann, &bo]
            .iter()
            .all(|s| s.status().players == 3 && s.players().len() == 2)
    };
    assert!(
        wait(Duration::from_secs(8), see_all),
        "{:?} {:?} {:?}",
        host.status(),
        ann.status(),
        bo.status()
    );
    assert_eq!(
        (host.status().role, ann.status().role),
        (Role::Host, Role::Join)
    );
    let mut names: Vec<String> = ann.players().into_iter().map(|p| p.name).collect();
    names.sort();
    assert_eq!(names, ["Bo", "Host"]);

    // Ann walks along x; Bo and the host should see her within a few metres
    // of where she is (about 5 m/s for a second or two, 100 ms behind).
    let t0 = Instant::now();
    let seen = wait(Duration::from_secs(4), || {
        let x = t0.elapsed().as_secs_f32() * 5.0;
        ann.set_local(moving(x));
        host.set_local(moving(-50.0));
        bo.set_local(moving(50.0));
        let at = |s: &Session, name: &str| {
            s.players()
                .into_iter()
                .find(|p| p.name == name)
                .and_then(|p| p.sample)
        };
        match (at(&bo, "Ann"), at(&host, "Ann"), at(&ann, "Host")) {
            (Some(b), Some(h), Some(a)) => {
                (b.pos[0] - x).abs() < 4.0
                    && (h.pos[0] - x).abs() < 4.0
                    && a.pos[0] == -50.0
                    && t0.elapsed() > Duration::from_secs(2)
            }
            _ => false,
        }
    });
    assert!(seen, "Ann was not seen where she was");
    let s = ann
        .players()
        .into_iter()
        .find(|p| p.name == "Host")
        .unwrap()
        .sample
        .unwrap();
    assert_eq!((s.pos[1], s.pos[2]), (2.0, 3.0));
    assert!((s.heading - 1.0).abs() < 1e-3 && (s.speed - 5.0).abs() < 0.02);

    // A ping has been answered.
    assert!(
        wait(Duration::from_secs(5), || bo.status().ping_ms.is_some()),
        "no ping"
    );
    assert!(bo.status().ping_ms.unwrap() < 1000);

    // Ann goes: the host and Bo hear of it.
    drop(ann);
    assert!(wait(Duration::from_secs(8), || host.status().players == 2
        && bo.players().len() == 1));
    let events = host.drain_events();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::PlayerLeft { name, .. } if name == "Ann")),
        "{events:?}"
    );
}

#[test]
fn a_client_with_no_host_gives_up() {
    // A port nobody listens on (bound, then closed).
    let port = {
        let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        s.local_addr().unwrap()
    };
    let client = Session::join(port, "Lonely", Impair::default()).unwrap();
    assert!(wait(Duration::from_secs(9), || client
        .status()
        .gone
        .is_some()));
    assert!(!client.status().connected);
}
