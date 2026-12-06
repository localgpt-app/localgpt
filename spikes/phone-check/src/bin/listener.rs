//! The check's listener, run on the Mac (README.md): port 9890, the
//! `#camera=` link and the short key, `k` to swap its key, one line a
//! second while samples arrive, a verdict for each step, and
//! `phone-check-log.jsonl` in the folder it is started from.
//!
//! ```text
//! cargo run --bin listener [-- --port 9890]
//! ```
//!
//! Type a letter and press Return: `k` swaps the key for the other one and
//! back, `n` prints a fresh link, `f` forgets the paired phones, `q` quits.

use std::io::BufRead;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::time::Duration;

use spike_phone_check::listener::{Config, Listener, PORT, lan_ip, short};

const LOG: &str = "phone-check-log.jsonl";

fn main() {
    let mut port = PORT;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" => port = args.next().and_then(|p| p.parse().ok()).unwrap_or(PORT),
            other => {
                eprintln!("listener: unknown option {other}; usage: listener [--port N]");
                std::process::exit(2);
            }
        }
    }
    // The keys and the paired phones live under the spike's own target
    // folder (ignored by Git), readable by the owner alone.
    let state = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/phone-check/listener.json");
    let listener = match Listener::start(Config {
        bind: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        port,
        state: Some(state),
        log: Some(PathBuf::from(LOG)),
        print: true,
    }) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("listener: couldn't listen on port {port}: {e}");
            std::process::exit(1);
        }
    };
    let Some(ip) = lan_ip() else {
        eprintln!("listener: this Mac has no address on a network; join the phone's Wi-Fi first");
        std::process::exit(1);
    };
    print_link(&listener, ip);
    println!(
        "Type k and Return to swap the key (step 2), n for a fresh link, f to forget the phones, q to quit."
    );
    println!("The log is {LOG}, here.");

    std::thread::scope(|scope| {
        scope.spawn(|| {
            loop {
                if let Some(line) = listener.second() {
                    println!("{line}");
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        });
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            match line.trim() {
                "k" => {
                    if listener.swap_key() {
                        println!(
                            "listener: now using ANOTHER key: the phone should refuse it (type k again to swap back)"
                        );
                    } else {
                        println!(
                            "listener: back on its own key {}",
                            short(&listener.public())
                        );
                    }
                }
                "n" => print_link(&listener, ip),
                "f" => {
                    listener.forget_phones();
                    println!("listener: forgot every paired phone");
                }
                "q" => std::process::exit(0),
                "" => {}
                other => println!("listener: {other:?}? k, n, f or q"),
            }
        }
        std::process::exit(0);
    });
}

fn print_link(listener: &Listener, ip: IpAddr) {
    let code = listener.new_code();
    println!();
    println!("Copy this link to the phone (it works once, for ten minutes):");
    println!();
    println!("    {}", listener.link(ip, &code));
    println!();
    println!(
        "This computer's key is {}: the phone shows it before you tap Pair.",
        short(&listener.public())
    );
    println!();
}
