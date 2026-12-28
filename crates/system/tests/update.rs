//! A whole update with made-up releases on this computer. This program plays the app too: a copy
//! named blinkcap.exe updates itself. What is written behind the end of the file tells a copy which
//! version it is.

use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use blinkcap_system::update::{Setup, Started, State, Updater, how_started, started_well};
use minisign::{KeyAlgorithm, KeyPair};
use sha2::{Digest, Sha256};

const LIMIT: Duration = Duration::from_secs(60);

fn main() {
    let exe = env::current_exe().unwrap();
    if exe
        .file_stem()
        .is_some_and(|name| name.to_string_lossy().starts_with("blinkcap"))
    {
        return play_app(&exe);
    }
    update(b"GOOD", "new after update");
    update(b"FAIL", "old after failure");
    println!("both updates went as they should");
}

/// Runs an update to a program that ends with `kind` and compares what the app says at the end.
fn update(kind: &[u8], expected: &str) {
    let name = format!("blinkcap-update-{}-{}", std::process::id(), kind[0]);
    let dir = env::temp_dir().join(name);
    fs::create_dir_all(&dir).unwrap();
    let exe = dir.join("blinkcap.exe");
    fs::copy(env::current_exe().unwrap(), &exe).unwrap();
    let old = fs::read(&exe).unwrap();
    let mut new = old.clone();
    new.extend_from_slice(kind);

    let pair = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).unwrap();
    let sha256: String = Sha256::digest(&new)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let manifest = format!(
        r#"{{"version":"9.0.0","notes":"Better","asset":"blinkcap.exe","size":{},"sha256":"{sha256}"}}"#,
        new.len()
    );
    let signature = minisign::sign(None, &pair.sk, manifest.as_bytes(), None, None).unwrap();
    let site = site(HashMap::from([
        ("/latest/download/latest.json".into(), manifest.into_bytes()),
        (
            "/latest/download/latest.json.minisig".into(),
            signature.into_string().into_bytes(),
        ),
        ("/download/v9.0.0/blinkcap.exe".into(), new.clone()),
    ]));
    fs::write(dir.join("site.txt"), site).unwrap();
    fs::write(dir.join("key.txt"), pair.pk.to_box().unwrap().into_string()).unwrap();

    let status = Command::new(&exe).status().unwrap();
    assert!(status.success());
    let said = dir.join("said.txt");
    let started = Instant::now();
    while !said.exists() {
        assert!(
            started.elapsed() < LIMIT,
            "nothing was said after {expected:?} was expected"
        );
        thread::sleep(Duration::from_millis(50));
    }
    // The writer may not be done.
    thread::sleep(Duration::from_millis(300));
    assert_eq!(fs::read_to_string(&said).unwrap(), expected);
    let is_new = expected.starts_with("new");
    assert!(fs::read(&exe).unwrap() == if is_new { new } else { old });
    assert_eq!(dir.join("updates/bad.txt").exists(), !is_new);
    assert!(!dir.join("blinkcap.new.exe").exists());
    fs::remove_dir_all(&dir).unwrap();
}

fn play_app(exe: &Path) {
    let dir = exe.parent().unwrap();
    let say = |text: &str| fs::write(dir.join("said.txt"), text).unwrap();
    let program = fs::read(exe).unwrap();
    let started = how_started(env::args_os().skip(1));
    if program.ends_with(b"FAIL") {
        std::process::exit(3);
    }
    let is_new = program.ends_with(b"GOOD");
    match started {
        Started::AfterUpdate(_) if is_new => {
            started_well(&started);
            return say("new after update");
        }
        Started::UpdateFailed(_) if !is_new => return say("old after failure"),
        Started::Normally if !is_new => {}
        _ => return say("started in a wrong way"),
    }

    let read = |name: &str| fs::read_to_string(dir.join(name)).unwrap();
    let setup = Setup {
        releases: read("site.txt"),
        key: read("key.txt"),
        present: "0.1.0".into(),
        exe: PathBuf::from(exe),
        updates: dir.join("updates"),
    };
    let (send, states) = mpsc::channel();
    let updater = Updater::with(Some(setup), true, move |state| {
        let _ = send.send(state);
    });
    let ready = loop {
        match states.recv_timeout(LIMIT).unwrap() {
            State::Downloading { .. } => {}
            state => break state,
        }
    };
    let expected = State::Ready {
        version: "9.0.0".into(),
        notes: "Better".into(),
    };
    if ready != expected {
        return say(&format!("{ready:?}"));
    }
    let error = updater.apply(&mut None, || {});
    say(&format!("apply came back: {error}"));
}

/// Returns the address of a server that has these pages.
fn site(pages: HashMap<String, Vec<u8>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            let first = lines.next().unwrap().unwrap();
            while lines
                .next()
                .is_some_and(|line| line.is_ok_and(|line| !line.is_empty()))
            {}
            let page = first.split(' ').nth(1).and_then(|path| pages.get(path));
            let (status, body) = page.map_or(("404 Not Found", &[][..]), |body| ("200 OK", body));
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream
                .write_all(head.as_bytes())
                .and_then(|()| stream.write_all(body));
        }
    });
    address
}
