//! A turn whose store commit fails: its commands stay unsent, its events never reach the app,
//! and the engine stops (`turn.rs`), with the real agent on the in-memory relay.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, unbounded};

use super::Dir;
use crate::agent::client::{AgentClient, SystemWallClock};
use crate::agent::testing::{FakeConnector, FakeSmp};
use crate::engine::log::Log;
use crate::engine::{Engine, NativeAgent, SystemClock};
use crate::store::Store;
use crate::types::model::ChatRef;
use crate::types::{Event, Request};

const WAIT: Duration = Duration::from_secs(10);
const LOST: &str = "a text whose turn never commits";

struct Side {
    requests: Sender<Request>,
    events: Receiver<Event>,
    thread: JoinHandle<()>,
}

/// An engine named `name` on `smp`, run as the client runs it; while `fail` is on, its store's
/// commits fail.
fn side(dir: &Dir, name: &str, smp: &Arc<FakeSmp>, fail: Arc<AtomicBool>) -> Side {
    let mut config = dir.hello(name);
    config.dir = dir.0.join(name);
    config.relays = vec![smp.address().to_string()];
    let smp = Arc::clone(smp);
    let (requests, requests_rx) = unbounded();
    let (events_tx, events) = unbounded();
    let thread = std::thread::spawn(move || {
        std::fs::create_dir_all(&config.dir).unwrap();
        let path = config.dir.join("chat.db");
        let store = Store::open_with_commit_switch(&path, super::KEY, fail).unwrap();
        let (tx, rx) = unbounded();
        let agent = NativeAgent::with_client(&config.relays, Log::discard(), |cfg| {
            AgentClient::with_parts(
                cfg,
                tx,
                Arc::new(FakeConnector(smp)),
                Arc::new(crate::smp::SystemClock::new()),
                Arc::new(SystemWallClock),
            )
        })
        .without_relay_tests();
        let mut engine = Engine::new(store, agent, Box::new(SystemClock), Log::discard());
        engine.start(&config).unwrap();
        crate::engine::run::run(engine, &requests_rx, rx, &events_tx);
    });
    Side {
        requests,
        events,
        thread,
    }
}

/// The first event `pick` takes from `side`; each event comes within `WAIT`.
fn wait_for<T>(side: &Side, mut pick: impl FnMut(Event) -> Option<T>) -> T {
    loop {
        let e = side.events.recv_timeout(WAIT).expect("the awaited event");
        if let Some(t) = pick(e) {
            return t;
        }
    }
}

/// The id of a friend ready to chat, from a chat list `side` puts out.
fn ready_friend(side: &Side) -> i64 {
    wait_for(side, |e| match e {
        Event::Chats { friends, .. } => friends.iter().find(|f| f.ready).map(|f| f.id),
        _ => None,
    })
}

/// The relay's SEND count once it has stopped changing for a while.
fn settled_sends(smp: &FakeSmp) -> usize {
    let mut last = smp.count("SEND");
    loop {
        std::thread::sleep(Duration::from_millis(300));
        let now = smp.count("SEND");
        if now == last {
            return now;
        }
        last = now;
    }
}

#[test]
fn a_turn_whose_commit_fails_sends_nothing_tells_the_app_nothing_and_stops_the_engine() {
    let dir = Dir::new();
    let smp = FakeSmp::new();
    let fail = Arc::new(AtomicBool::new(false));
    let alice = side(&dir, "alice", &smp, Arc::clone(&fail));
    let bob = side(&dir, "bob", &smp, Arc::new(AtomicBool::new(false)));
    alice.requests.send(Request::CreateInvite).unwrap();
    let link = wait_for(&alice, |e| match e {
        Event::Invite(link) => Some(link),
        _ => None,
    });
    bob.requests.send(Request::Connect(link)).unwrap();
    let friend = ready_friend(&alice);
    ready_friend(&bob);
    // Bob goes away, so every SEND from here on would be Alice's.
    drop(bob.requests);
    bob.thread.join().unwrap();
    let sends = settled_sends(&smp);
    while alice.events.try_recv().is_ok() {}

    fail.store(true, Ordering::SeqCst);
    let send = Request::Send {
        chat: ChatRef::Direct(friend),
        text: LOST.into(),
        reply_to: None,
        mentions: Vec::new(),
    };
    alice.requests.send(send).unwrap();
    // Up to `WAIT`, in steps of 10 ms.
    for _ in 0..1_000 {
        if alice.thread.is_finished() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        alice.thread.is_finished(),
        "the engine went on after a failed commit"
    );
    alice.thread.join().unwrap();

    let told: Vec<Event> = alice.events.try_iter().collect();
    assert!(
        !told.iter().any(|e| format!("{e:?}").contains(LOST)),
        "the failed turn's events reached the app: {told:?}"
    );
    assert!(
        !told.iter().any(|e| matches!(e, Event::SendStatus { .. })),
        "the failed turn's send status reached the app: {told:?}"
    );
    assert_eq!(smp.count("SEND"), sends, "the failed turn's SEND went out");
    assert!(
        alice.requests.send(Request::CreateInvite).is_err(),
        "the engine still takes requests"
    );
}
