//! Drive the real supervisor with a fake peer that delays an already applied Unpark receipt.
fn main() {
    use std::sync::Arc;
    use std::sync::mpsc::{Receiver, sync_channel};
    use std::time::{Duration, Instant};

    use runecraft_contracts::digest::NoStateHash;
    use summoner::clock::ManualClock;
    use summoner::supervisor::{Bridge, ChainSpec, Command, Config, Event};
    use summoner_proto::{codec::Role, layout::Geometry};

    const KEY: u64 = 1;
    const TIMEOUT: Duration = Duration::from_secs(5);

    fn event(events: &Receiver<Event>, matches: impl Fn(&Event) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let observed = events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("expected event before the wall-clock failure bound");
            assert!(
                !matches!(
                    observed,
                    Event::ChainDown { .. } | Event::ChildExited { .. }
                ),
                "unexpected child failure: {observed:?}"
            );
            if matches(&observed) {
                return;
            }
        }
    }

    fn sync(bridge: &Bridge) {
        let (tx, rx) = sync_channel(1);
        bridge.send(Command::Barrier(tx)).expect("send barrier");
        rx.recv_timeout(TIMEOUT).expect("supervisor tick");
    }

    // The same executable runs as the fake child when spawned with this flag (on Windows after the two pipe names
    // the supervisor passes first).
    if std::env::args_os().any(|a| a == "--hold-first-unparked") {
        summoner_testkit::fake_host::main();
        return;
    }

    let clock = ManualClock::new();
    let mut config = Config::new(
        std::env::current_exe().expect("test executable"),
        48_000.0,
        Arc::new(NoStateHash),
    );
    config.args.push("--hold-first-unparked".into());
    config.clock = clock.clone();
    let (event_tx, events) = sync_channel(config.event_bound);
    let bridge = Bridge::start(config, event_tx).expect("start supervisor");

    bridge
        .send(Command::Load {
            key: KEY,
            spec: ChainSpec::new(Geometry::stereo(64), Role::Live, vec![None]),
            states: Vec::new(),
        })
        .expect("load live chain");
    event(&events, |e| matches!(e, Event::ChainReady { key: KEY, .. }));
    sync(&bridge);
    assert_eq!(bridge.counters().chains_active(), 1);

    bridge.send(Command::Park { key: KEY }).expect("first Park");
    event(&events, |e| matches!(e, Event::Parked { key: KEY }));
    sync(&bridge);
    assert_eq!(bridge.counters().chains_active(), 0);

    bridge
        .send(Command::Unpark { key: KEY, group: 1 })
        .expect("old Unpark");
    bridge.send(Command::Park { key: KEY }).expect("later Park");
    event(&events, |e| {
        assert!(
            !matches!(e, Event::Parked { key: KEY }),
            "wire order changed"
        );
        matches!(e, Event::Unparked { key: KEY, group: 1 })
    });
    event(&events, |e| matches!(e, Event::Parked { key: KEY }));
    // The real loop publishes the gauge after dispatch. A barrier after Parked means both events
    // and a full watchdog tick are settled before we check the shared parked bit via the gauge.
    clock.advance(Duration::from_secs(2));
    sync(&bridge);
    assert_eq!(
        bridge.counters().chains_active(),
        0,
        "stale Unparked must not make a later parked chain active"
    );

    bridge
        .send(Command::Unpark { key: KEY, group: 2 })
        .expect("fresh Unpark");
    event(&events, |e| {
        matches!(e, Event::Unparked { key: KEY, group: 2 })
    });
    sync(&bridge);
    assert_eq!(bridge.counters().chains_active(), 1);
    bridge.shutdown();
}
