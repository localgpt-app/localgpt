//! The channel's conformance tests (design 6.1 item 2, the spike's cut):
//! phone and computer in one process, with the listener on loopback where a
//! socket matters.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use spike_phone_check::channel::{
    self, ChannelError, Initiator, Keypair, MAX_FROM_COMPUTER, MAX_FROM_PHONE, MAX_PIECE, Session,
    hex,
};
use spike_phone_check::client::{self, Command, Event, ListenerTarget};
use spike_phone_check::listener::{Config, Listener};
use spike_phone_check::retry::Attempt;
use tungstenite::Message;
use tungstenite::client::IntoClientRequest;

fn key(byte: u8) -> Keypair {
    Keypair::from_private([byte; 32])
}

fn pair() -> (Session, Session) {
    let phone = key(0x11);
    let computer = key(0x22);
    let (init, m1) = Initiator::start(&phone, &computer.public).unwrap();
    let (responder, m2) = channel::respond(&computer, &m1).unwrap();
    (init.finish(&m2).unwrap(), responder)
}

fn open_all(session: &mut Session, pieces: &[Vec<u8>]) -> Result<Option<Vec<u8>>, ChannelError> {
    let mut last = None;
    for p in pieces {
        last = session.open(p)?;
    }
    Ok(last)
}

#[test]
fn fixed_keys_give_the_checked_in_transcript() {
    let phone = key(0x11);
    let computer = key(0x22);
    let (init, m1) = Initiator::start_with(&phone, &computer.public, Some(&[0x33; 32])).unwrap();
    let (mut responder, m2) = channel::respond_with(&computer, &m1, Some(&[0x44; 32])).unwrap();
    let mut session = init.finish(&m2).unwrap();
    let hello = session.seal(br#"{"t":"hello"}"#).unwrap();
    assert_eq!(hello.len(), 1);
    assert_eq!(
        open_all(&mut responder, &hello).unwrap().unwrap(),
        br#"{"t":"hello"}"#
    );
    let got = json!({
        "pattern": channel::PATTERN,
        "prologue": String::from_utf8_lossy(channel::PROLOGUE),
        "message_1": hex(&m1),
        "message_2": hex(&m2),
        "hello": hex(&hello[0]),
    });
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/ik-fixed.json");
    if std::env::var_os("PHONE_CHECK_WRITE_FIXED").is_some() {
        std::fs::write(path, serde_json::to_string_pretty(&got).unwrap() + "\n").unwrap();
    }
    let want: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(got, want, "the pattern, suite, prologue or framing changed");
    // Message 1 is e, es, s, ss with no payload: 32 + (32 + 16) + 16.
    assert_eq!(m1.len(), 96);
    // Message 2 is e, ee, se with no payload: 32 + 16.
    assert_eq!(m2.len(), 48);
}

#[test]
fn another_computer_key_cannot_read_message_1() {
    let phone = key(0x11);
    let pinned = key(0x22);
    let remade = key(0x23);
    let (_, m1) = Initiator::start(&phone, &pinned.public).unwrap();
    assert_eq!(
        channel::respond(&remade, &m1).err(),
        Some(ChannelError::Handshake)
    );
}

#[test]
fn an_invented_message_2_does_not_read() {
    let (init, _) = Initiator::start(&key(0x11), &key(0x22).public).unwrap();
    assert!(init.finish(&[7u8; 48]).is_err());
}

#[test]
fn a_replayed_first_message_never_carries_the_phones_messages() {
    let phone = key(0x11);
    let computer = key(0x22);
    let (init, m1) = Initiator::start(&phone, &computer.public).unwrap();
    let (mut first, m2) = channel::respond(&computer, &m1).unwrap();
    let mut session = init.finish(&m2).unwrap();
    let hello = session.seal(br#"{"t":"hello"}"#).unwrap();
    assert!(open_all(&mut first, &hello).unwrap().is_some());
    // The same message 1 opens a fresh responder (IK's message 1 can be
    // replayed), but the recorded hello does not open on it.
    let (mut fresh, _) = channel::respond(&computer, &m1).unwrap();
    assert_eq!(open_all(&mut fresh, &hello), Err(ChannelError::Open));
}

#[test]
fn replayed_reordered_reflected_or_altered_messages_break_the_session() {
    // Repeated.
    let (mut phone, mut computer) = pair();
    let a = phone.seal(b"one").unwrap();
    assert!(open_all(&mut computer, &a).unwrap().is_some());
    assert_eq!(open_all(&mut computer, &a), Err(ChannelError::Open));
    // And nothing opens after the first failure.
    let b = phone.seal(b"two").unwrap();
    assert_eq!(open_all(&mut computer, &b), Err(ChannelError::Broken));

    // Reordered.
    let (mut phone, mut computer) = pair();
    let a = phone.seal(b"one").unwrap();
    let b = phone.seal(b"two").unwrap();
    assert_eq!(open_all(&mut computer, &b), Err(ChannelError::Open));
    assert_eq!(open_all(&mut computer, &a), Err(ChannelError::Broken));

    // Sent back to its sender.
    let (mut phone, _computer) = pair();
    let a = phone.seal(b"one").unwrap();
    assert_eq!(open_all(&mut phone, &a), Err(ChannelError::Open));

    // One bit changed, anywhere.
    for bit in [0usize, 7, 40, 8 * 18] {
        let (mut phone, mut computer) = pair();
        let mut a = phone.seal(b"a message of some length").unwrap();
        a[0][bit / 8] ^= 1 << (bit % 8);
        assert_eq!(
            open_all(&mut computer, &a),
            Err(ChannelError::Open),
            "bit {bit}"
        );
    }

    // Dropped: the next one does not open.
    let (mut phone, mut computer) = pair();
    let _lost = phone.seal(b"one").unwrap();
    let b = phone.seal(b"two").unwrap();
    assert_eq!(open_all(&mut computer, &b), Err(ChannelError::Open));
}

#[test]
fn long_messages_travel_in_pieces_and_limits_hold() {
    // 3 MB from the computer arrives whole.
    let (mut phone, mut computer) = pair();
    let big: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    let pieces = computer.seal(&big).unwrap();
    assert_eq!(pieces.len(), big.len().div_ceil(MAX_PIECE));
    assert!(pieces.iter().all(|p| p.len() <= channel::MAX_NOISE));
    let mut whole = None;
    for (i, p) in pieces.iter().enumerate() {
        let got = phone.open(p).unwrap();
        assert_eq!(got.is_some(), i == pieces.len() - 1);
        whole = got.or(whole);
    }
    assert_eq!(whole.unwrap(), big);

    // Past 16 MiB, the phone's side breaks.
    let (mut phone, mut computer) = pair();
    let pieces = computer.seal(&vec![b'x'; MAX_FROM_COMPUTER + 1]).unwrap();
    assert_eq!(open_all(&mut phone, &pieces), Err(ChannelError::TooLarge));

    // Past 1 MiB from a device, the computer's side breaks.
    let (mut phone, mut computer) = pair();
    let pieces = phone.seal(&vec![b'x'; MAX_FROM_PHONE + 1]).unwrap();
    assert_eq!(
        open_all(&mut computer, &pieces),
        Err(ChannelError::TooLarge)
    );
    let (mut phone, mut computer) = pair();
    let pieces = phone.seal(&vec![b'x'; MAX_FROM_PHONE]).unwrap();
    assert!(open_all(&mut computer, &pieces).unwrap().is_some());

    // A flag that is neither 0 nor 1, either way.
    let (mut phone, mut computer) = pair();
    let bad = phone.seal_raw(b"\x02{}").unwrap();
    assert_eq!(computer.open(&bad), Err(ChannelError::Flag));
    let bad = computer.seal_raw(b"\xff{}").unwrap();
    assert_eq!(phone.open(&bad), Err(ChannelError::Flag));
}

// ---------------------------------------------------------------- sockets

/// Every socket test is over in seconds; a hang (a lock, a socket that
/// never answers) ends the whole process after a minute instead of holding
/// the machine's build queue.
fn watchdog() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(60));
            eprintln!("channel tests: still running after 60 s, a test hangs");
            std::process::exit(101);
        });
    });
}

fn listener() -> Listener {
    watchdog();
    Listener::start(Config {
        bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
        port: 0,
        state: None,
        log: None,
        print: false,
    })
    .unwrap()
}

fn target(l: &Listener, keys: &Keypair, code: Option<String>) -> ListenerTarget {
    ListenerTarget {
        addr: SocketAddr::from(([127, 0, 0, 1], l.port)),
        pin: l.public(),
        keys: keys.clone(),
        pair_code: code,
        name: "test phone".into(),
    }
}

fn wait<T>(what: &str, f: impl Fn() -> Option<T>) -> T {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < until, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn next_event(events: &Receiver<Event>, want: impl Fn(&Event) -> bool) -> Event {
    let until = Instant::now() + Duration::from_secs(15);
    loop {
        let left = until.saturating_duration_since(Instant::now());
        let e = events.recv_timeout(left).expect("an event in time");
        if want(&e) {
            return e;
        }
    }
}

#[test]
fn pairing_then_hello_over_the_channel() {
    let l = listener();
    let phone = Keypair::generate();
    let code = l.new_code();
    let (_ws, _s, _, verdict) = client::open_channel(&target(&l, &phone, Some(code.clone())))
        .ok()
        .unwrap();
    assert!(matches!(verdict, client::Verdict::Welcome(_)));
    // The code worked once.
    let other = Keypair::generate();
    let (_ws, _s, _, verdict) = client::open_channel(&target(&l, &other, Some(code)))
        .ok()
        .unwrap();
    assert!(matches!(verdict, client::Verdict::Denied { ref reason, .. } if reason == "bad-code"));
    // The paired key says hello; an unknown one is told so, sealed.
    let (_ws, _s, _, verdict) = client::open_channel(&target(&l, &phone, None))
        .ok()
        .unwrap();
    assert!(matches!(verdict, client::Verdict::Welcome(_)));
    let (_ws, _s, _, verdict) = client::open_channel(&target(&l, &other, None))
        .ok()
        .unwrap();
    assert!(matches!(verdict, client::Verdict::Denied { ref reason, .. } if reason == "unknown"));
    let c = l.counters();
    assert_eq!(
        (c.paired, c.welcomed, c.denied, c.handshake_failed),
        (1, 2, 2, 0)
    );
}

#[test]
fn a_rekeyed_computer_closes_with_4001_and_the_phone_stops_after_three() {
    let l = listener();
    let phone = Keypair::generate();
    let shared: client::Handle = Default::default();
    let (_readings_tx, readings) = std::sync::mpsc::channel();
    let (net, events) = client::spawn(shared, readings);
    net.send(Command::Listener(target(&l, &phone, Some(l.new_code()))))
        .unwrap();
    next_event(&events, |e| {
        matches!(
            e,
            Event::Welcome {
                paired_now: true,
                ..
            }
        )
    });

    // `k`: the listener now holds another key, as one whose file was remade.
    assert!(l.swap_key());
    net.send(Command::Disconnect).unwrap();
    net.send(Command::Listener(target(&l, &phone, None)))
        .unwrap();
    for n in 1..=3 {
        let e = next_event(&events, |e| matches!(e, Event::Strike { .. }));
        assert!(
            matches!(e, Event::Strike { strikes } if strikes == n),
            "{e:?}"
        );
    }
    next_event(&events, |e| matches!(e, Event::Stopped));
    // Stopped: no fourth attempt, and nothing sent after message 1.
    std::thread::sleep(Duration::from_millis(1500));
    let c = l.counters();
    assert_eq!(c.handshake_failed, 3);
    assert_eq!(c.sent_after_failure, 0);
    assert_eq!(c.welcomed, 1);

    // Its own key back, and Retry: welcomed by hello.
    assert!(!l.swap_key());
    net.send(Command::Retry).unwrap();
    let e = next_event(&events, |e| matches!(e, Event::Welcome { .. }));
    assert!(matches!(
        e,
        Event::Welcome {
            paired_now: false,
            ..
        }
    ));
    assert_eq!(l.counters().handshake_failed, 3);
}

#[test]
fn one_attempt_against_another_key_is_a_strike() {
    let l = listener();
    let phone = Keypair::generate();
    let mut t = target(&l, &phone, None);
    t.pin = Keypair::generate().public;
    let Err((attempt, why)) = client::open_channel(&t) else {
        panic!("connected")
    };
    assert_eq!(attempt, Attempt::Strike);
    assert_eq!(why, "handshake failed");
    wait("the listener's count", || {
        (l.counters().handshake_failed == 1).then_some(())
    });
}

/// A raw WebSocket to the listener, with headers of the test's choosing.
fn raw(
    l: &Listener,
    headers: &[(&'static str, &str)],
) -> Result<tungstenite::WebSocket<TcpStream>, String> {
    let mut request = format!("ws://127.0.0.1:{}/channel", l.port)
        .into_client_request()
        .unwrap();
    for (k, v) in headers {
        request.headers_mut().insert(*k, v.parse().unwrap());
    }
    let stream = TcpStream::connect(("127.0.0.1", l.port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    tungstenite::client(request, stream)
        .map(|(ws, _)| ws)
        .map_err(|e| e.to_string())
}

#[test]
fn a_recorded_first_message_replayed_gets_no_welcome() {
    let l = listener();
    let phone = Keypair::generate();
    // A real pairing, recorded.
    let code = l.new_code();
    let (init, m1) = Initiator::start(&phone, &l.public()).unwrap();
    let mut ws = raw(&l, &[]).unwrap();
    ws.send(Message::Binary(m1.clone().into())).unwrap();
    let Message::Binary(m2) = ws.read().unwrap() else {
        panic!()
    };
    let mut session = init.finish(&m2).unwrap();
    let pair_pieces = session
        .seal(
            json!({"t": "pair", "code": code, "name": "x"})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
    for p in &pair_pieces {
        ws.send(Message::Binary(p.clone().into())).unwrap();
    }
    let Message::Binary(_welcome) = ws.read().unwrap() else {
        panic!()
    };
    assert_eq!(l.counters().welcomed, 1);
    drop(ws);
    // Replayed: message 1, then the recorded sealed message.
    let mut ws = raw(&l, &[]).unwrap();
    ws.send(Message::Binary(m1.into())).unwrap();
    let Message::Binary(_) = ws.read().unwrap() else {
        panic!()
    };
    for p in &pair_pieces {
        let _ = ws.send(Message::Binary(p.clone().into()));
    }
    let next = ws.read();
    assert!(
        !matches!(next, Ok(Message::Binary(_))),
        "answered a replay: {next:?}"
    );
    assert_eq!(l.counters().welcomed, 1);
}

#[test]
fn plain_text_another_origin_or_a_name_for_host_are_refused() {
    let l = listener();
    let mut ws = raw(&l, &[]).unwrap();
    ws.send(Message::text("{\"t\":\"hello\"}")).unwrap();
    assert!(!matches!(ws.read(), Ok(Message::Binary(_))));
    assert!(raw(&l, &[("origin", "http://evil.example")]).is_err());
    let host = format!("evil.example:{}", l.port);
    assert!(raw(&l, &[("host", host.as_str())]).is_err());
    let host = format!("localhost:{}", l.port);
    assert!(raw(&l, &[("host", host.as_str())]).is_ok());
}
