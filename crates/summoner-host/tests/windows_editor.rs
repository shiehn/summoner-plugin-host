//! The editor windows on Windows, end to end through the supervisor and this child, with the lab's editor fixture
//! (`Summoner Lab Editor`, `testkit/plugins/vst3/lab_view_win32.cpp`, an HWND view): the window opens and the view is
//! attached at its size, the plugin's own resize request reaches the window and comes back as the view's new size, and
//! the close removes the view before the window goes. The window opens on the screen of whoever runs the test.
//!
//! What the fixture's controller chunk reports after "SASC", 1, kind: its view's w, h, attaches, removes and onSizes
//! (u32 each, little-endian). The child's `--counters` adds `editor_windows opened <n> closed <n> ...` at shutdown.
#![cfg(windows)]
#![forbid(unsafe_code)]

mod common;

use common::*;
use std::time::{Duration, Instant};
use summoner::supervisor::{Command, Event};

const KEY: u64 = 1;

/// The editor fixture's view, as its controller chunk reports it: (w, h, attaches, removes, onSizes).
fn view_of(blob: &[u8]) -> (u32, u32, u32, u32, u32) {
    let at = blob
        .windows(8)
        .rposition(|w| w == b"SASC\x01\0\0\0")
        .expect("the controller's chunk");
    let u = |i: usize| {
        let o = at + 12 + 4 * i;
        u32::from_le_bytes(blob[o..o + 4].try_into().unwrap())
    };
    (u(0), u(1), u(2), u(3), u(4))
}

/// The slot's state, read now.
fn read(rig: &mut Rig) -> (u32, u32, u32, u32, u32) {
    rig.send(Command::GetState { key: KEY, slot: 0 });
    match rig.wait(|e| matches!(e, Event::StateRead { key: KEY, .. })) {
        Event::StateRead { blob, .. } => view_of(&blob),
        _ => unreachable!(),
    }
}

/// Waits (up to 10 s) until the slot's view reads as `want`, re-reading every 50 ms; the last read otherwise.
fn read_until(
    rig: &mut Rig,
    want: impl Fn(&(u32, u32, u32, u32, u32)) -> bool,
) -> (u32, u32, u32, u32, u32) {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let v = read(rig);
        if want(&v) || Instant::now() >= until {
            return v;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A view opened, resized by the plugin, and closed: attached once at 320 x 200, the plugin's 640 x 480 request applied
/// to the window and told back to the view, then removed once at the close; the child counts one window opened and
/// closed.
#[test]
fn an_editor_window_opens_resizes_at_the_plugins_request_and_closes_in_order() {
    if lab_plugins::absent(
        "an_editor_window_opens_resizes_at_the_plugins_request_and_closes_in_order",
    ) {
        return;
    }
    let dir = scratch("windows-editor");
    let counters = dir.join("counters.txt");
    let mut rig = Rig::start_with(
        "windows-editor",
        vec!["--counters".into(), counters.clone().into()],
    );
    let xml = vst3_ref(
        &lab_plugins::at("vst3/summoner-lab-editor.vst3"),
        &lab_cid(1, 0x50, 0x45),
        "Summoner Lab Editor",
    );
    rig.send(Command::Load {
        key: KEY,
        spec: spec(&[&xml]),
        states: vec![],
    });
    match rig.wait(|e| {
        matches!(
            e,
            Event::ChainReady { key: KEY, .. } | Event::ChainDown { key: KEY, .. }
        )
    }) {
        Event::ChainReady { slots, .. } => assert!(slots[0].ok, "not hosted: {slots:?}"),
        e => panic!("the chain did not load: {e:?}"),
    }
    assert_eq!(
        read(&mut rig),
        (320, 200, 0, 0, 0),
        "no view before the open"
    );

    rig.send(Command::EditorOpen {
        key: KEY,
        slot: 0,
        guard_reset: false,
    });
    let (w, h, attaches, removes, _) = read_until(&mut rig, |v| v.2 == 1);
    assert_eq!(
        (w, h, attaches, removes),
        (320, 200, 1, 0),
        "the view attached once, at its size"
    );

    // The plugin's own resize: IPlugFrame::resizeView, through the window's set-size, then onSize at the size the
    // window now has.
    rig.send(Command::SetState {
        key: KEY,
        state: vst3_state(0, 1, b"UIRESIZE=640x480"),
    });
    let (w, h, attaches, removes, on_sizes) = read_until(&mut rig, |v| (v.0, v.1) == (640, 480));
    assert_eq!(
        (w, h, attaches, removes),
        (640, 480, 1, 0),
        "the plugin's resize applied"
    );
    assert!(on_sizes >= 1, "the view was told its new size");

    rig.send(Command::EditorClose {
        key: KEY,
        slot: Some(0),
    });
    rig.wait(|e| matches!(e, Event::EditorClosed { key: KEY, slot: 0 }));
    let (_, _, attaches, removes, _) = read(&mut rig);
    assert_eq!(
        (attaches, removes),
        (1, 1),
        "the view removed once at the close"
    );

    rig.send(Command::Unload { key: KEY });
    drop(rig);
    let until = Instant::now() + Duration::from_secs(10);
    let text = loop {
        let text = std::fs::read_to_string(&counters).unwrap_or_default();
        if text.contains("editor_windows opened") || Instant::now() >= until {
            break text;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(
        text.lines()
            .any(|l| l.starts_with("editor_windows opened 1 closed 1 ")),
        "the child's counters: {text}"
    );
}
