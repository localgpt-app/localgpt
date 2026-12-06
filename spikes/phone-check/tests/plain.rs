//! Steps 14 and 15's client against a stand-in for today's listener
//! (`crates/app/src/webui/remote.rs`): `POST /pair`, then `/remote` with
//! hello, welcome, ready and a snapshot. The client sends no `Origin`, and
//! nothing but `hello` and `ready`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use spike_phone_check::client::{LocalGptTarget, localgpt};
use tungstenite::Message;

const CODE: &str = "0123456789abcdef0123456789abcdef";
const KEY: &str = "a-test-key";

#[derive(Default)]
struct Seen {
    origins: Vec<Option<String>>,
    from_device: Vec<String>,
}

/// A hang ends the process after a minute instead of holding the queue.
fn watchdog() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(60));
            eprintln!("plain tests: still running after 60 s, a test hangs");
            std::process::exit(101);
        });
    });
}

fn stand_in() -> (SocketAddr, Arc<Mutex<Seen>>) {
    watchdog();
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = socket.local_addr().unwrap();
    let seen: Arc<Mutex<Seen>> = Default::default();
    let shared = Arc::clone(&seen);
    std::thread::spawn(move || {
        for stream in socket.incoming().flatten() {
            let seen = Arc::clone(&shared);
            std::thread::spawn(move || serve(stream, seen));
        }
    });
    (addr, seen)
}

fn serve(stream: TcpStream, seen: Arc<Mutex<Seen>>) {
    let mut head = [0u8; 16];
    let n = stream.peek(&mut head).unwrap_or(0);
    if head[..n].starts_with(b"POST /pair") {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let (mut length, mut origin) = (0, None);
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                match k.to_ascii_lowercase().as_str() {
                    "content-length" => length = v.trim().parse().unwrap(),
                    "origin" => origin = Some(v.trim().to_string()),
                    _ => {}
                }
            }
        }
        seen.lock().unwrap().origins.push(origin);
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        let ask: Value = serde_json::from_slice(&body).unwrap();
        let (status, reply) = if ask["code"] == CODE {
            (
                "200 OK",
                json!({"device": "0a1b2c3d", "name": ask["name"], "key": KEY}),
            )
        } else {
            (
                "403 Forbidden",
                json!({"error": "That code is used or expired: show a new one on the computer."}),
            )
        };
        let reply = reply.to_string();
        let mut stream = stream;
        let _ = write!(
            stream,
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{reply}",
            reply.len()
        );
        return;
    }
    let origin = Arc::new(Mutex::new(None));
    let o = Arc::clone(&origin);
    let check = move |r: &tungstenite::handshake::server::Request, resp| {
        *o.lock().unwrap() = r
            .headers()
            .get("origin")
            .map(|v| v.to_str().unwrap().to_string());
        Ok(resp)
    };
    let mut ws = tungstenite::accept_hdr(stream, check).unwrap();
    seen.lock()
        .unwrap()
        .origins
        .push(origin.lock().unwrap().clone());
    let Ok(Message::Text(hello)) = ws.read() else {
        return;
    };
    let hello: Value = serde_json::from_str(&hello).unwrap();
    seen.lock()
        .unwrap()
        .from_device
        .push(hello["t"].as_str().unwrap().into());
    if hello["key"] != KEY {
        let _ = ws.send(Message::text(
            json!({"t": "remote.denied", "why": "not paired"}).to_string(),
        ));
        return;
    }
    ws.send(Message::text(
        json!({"t": "remote.welcome", "device": "0a1b2c3d", "name": "x"}).to_string(),
    ))
    .unwrap();
    while let Ok(m) = ws.read() {
        if let Message::Text(text) = m {
            let v: Value = serde_json::from_str(&text).unwrap();
            let t = v["t"].as_str().unwrap_or_default().to_string();
            seen.lock().unwrap().from_device.push(t.clone());
            if t == "ready" {
                let _ = ws.send(Message::text(json!({"t": "clock", "s": 0}).to_string()));
                let _ = ws.send(Message::text(
                    json!({"t": "scene", "view": null}).to_string(),
                ));
            }
        }
    }
}

#[test]
fn pairs_says_hello_and_waits_for_a_snapshot_then_says_hello_again_by_key() {
    let (addr, seen) = stand_in();
    let first = localgpt(&LocalGptTarget {
        addr,
        code: Some(CODE.into()),
        key: None,
        name: "check".into(),
    });
    assert!(first.ok, "{}", first.record);
    assert_eq!(first.new_key.as_deref(), Some(KEY));
    assert_eq!(first.record["pair"]["ok"], true);
    assert_eq!(first.record["sent"], json!(["hello", "ready"]));
    assert_eq!(
        first.record["got"],
        json!(["remote.welcome", "clock", "scene"])
    );
    assert_eq!(first.record["snapshot"], "scene");
    assert_eq!(first.record["key_source"], "pairing");
    // The record never holds the key or the code.
    let text = first.record.to_string();
    assert!(!text.contains(KEY) && !text.contains(CODE), "{text}");

    let again = localgpt(&LocalGptTarget {
        addr,
        code: None,
        key: Some(KEY.into()),
        name: "check".into(),
    });
    assert!(again.ok, "{}", again.record);
    assert!(again.new_key.is_none());
    assert!(again.record["pair"].is_null());
    assert_eq!(again.record["key_source"], "keychain");

    std::thread::sleep(std::time::Duration::from_millis(100));
    let seen = seen.lock().unwrap();
    assert!(
        seen.origins.iter().all(Option::is_none),
        "an Origin was sent"
    );
    assert_eq!(seen.from_device, ["hello", "ready", "hello", "ready"]);
}

#[test]
fn a_used_code_is_reported_without_the_code() {
    let (addr, _) = stand_in();
    let r = localgpt(&LocalGptTarget {
        addr,
        code: Some("ffffffffffffffffffffffffffffffff".into()),
        key: None,
        name: "check".into(),
    });
    assert!(!r.ok);
    assert_eq!(r.record["pair"]["status"], 403);
    assert!(!r.record.to_string().contains("ffffffff"));
}
