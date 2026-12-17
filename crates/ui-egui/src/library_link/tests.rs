use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use serde_json::json;
use wordcraft_doc::Document;
use wordcraft_engine::Session;

use super::net::Endpoints;
use crate::{Services, WordApp};

/// A library that answers the token request and one page of documents; returns its address.
fn fake_library(documents: &'static str) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || {
        for _ in 0..2 {
            let Ok((mut s, _)) = l.accept() else { return };
            let mut buf = Vec::new();
            let mut chunk = [0u8; 2048];
            loop {
                let got = s.read(&mut chunk).unwrap_or(0);
                buf.extend_from_slice(&chunk[..got]);
                let text = String::from_utf8_lossy(&buf).into_owned();
                let want = text
                    .lines()
                    .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0)))
                    .unwrap_or(0);
                if got == 0 || text.find("\r\n\r\n").is_some_and(|end| buf.len() >= end + 4 + want) {
                    break;
                }
            }
            let req = String::from_utf8_lossy(&buf).into_owned();
            let body = if req.starts_with("POST") { "{\"access_token\":\"tok\"}" } else { documents };
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    base
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn pump(app: &mut WordApp, ctx: &egui::Context) {
    for _ in 0..1000 {
        super::poll(app, ctx);
        if !app.library.busy() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("timed out");
}

#[test]
fn signing_in_adds_the_library_references_to_the_document_once() {
    let base = fake_library(
        "[{\"title\":\"Reading across traditions\",\"type\":\"journal\",\"year\":2021,\"authors\":[{\"first_name\":\"Aisha\",\"last_name\":\"Rahman\"}]}]",
    );
    let port = free_port();
    let mut app = WordApp::new(Session::new(Document::new()), Services::default());
    app.library.endpoints =
        Endpoints { authorize: format!("{base}/authorize"), token: format!("{base}/token"), documents: format!("{base}/documents"), port };
    let opened = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = opened.clone();
    // The browser: comes back to the app's address with the state it was given.
    app.library.opener = Some(Arc::new(move |url: &str| {
        seen.lock().unwrap().push(url.to_string());
        let state = url.split("state=").nth(1).unwrap_or_default().to_string();
        std::thread::spawn(move || {
            if let Ok(mut s) = TcpStream::connect(("127.0.0.1", port)) {
                let _ = write!(s, "GET /callback?code=c&state={state} HTTP/1.1\r\nHost: localhost\r\n\r\n");
                let mut answer = String::new();
                let _ = s.read_to_string(&mut answer);
            }
        });
    }));
    let ctx = egui::Context::default();
    app.ctx = Some(ctx.clone());
    assert!(app.run("ui.library.start", json!({})).is_err(), "no Application ID and Secret yet");
    assert_eq!(app.run("ui.library.start", json!({"clientId": "id", "clientSecret": "secret"})).unwrap(), json!({"started": true}));
    assert!(app.run("ui.library.start", json!({})).is_err(), "one sign-in at a time");
    pump(&mut app, &ctx);
    let sources = &app.session.doc.sources;
    assert_eq!(sources.len(), 1, "{:?}", app.library.last);
    assert_eq!(sources[0].title, "Reading across traditions");
    assert_eq!(sources[0].author, "Rahman, Aisha");
    assert_eq!(app.library.last.as_ref().unwrap()["added"], 1);
    assert!(opened.lock().unwrap()[0].contains("client_id=id"));
    // What was typed is kept for the next time, and the status never shows the secret.
    assert_eq!((app.ui.library_client_id.as_str(), app.ui.library_client_secret.as_str()), ("id", "secret"));
    assert!(!app.run("ui.library.status", json!({})).unwrap().to_string().contains("secret"));
}

#[test]
fn a_failed_sign_in_says_why_and_leaves_the_document_alone() {
    let port = free_port();
    let mut app = WordApp::new(Session::new(Document::new()), Services::default());
    // Nothing listens at the library's address: reaching it fails after the browser came back.
    let dead = free_port();
    app.library.endpoints = Endpoints {
        authorize: format!("http://127.0.0.1:{dead}/a"),
        token: format!("http://127.0.0.1:{dead}/t"),
        documents: format!("http://127.0.0.1:{dead}/d"),
        port,
    };
    app.library.opener = Some(Arc::new(move |url: &str| {
        let state = url.split("state=").nth(1).unwrap_or_default().to_string();
        std::thread::spawn(move || {
            if let Ok(mut s) = TcpStream::connect(("127.0.0.1", port)) {
                let _ = write!(s, "GET /callback?code=c&state={state} HTTP/1.1\r\nHost: localhost\r\n\r\n");
                let mut answer = String::new();
                let _ = s.read_to_string(&mut answer);
            }
        });
    }));
    let ctx = egui::Context::default();
    app.run("ui.library.start", json!({"clientId": "id", "clientSecret": "secret"})).unwrap();
    pump(&mut app, &ctx);
    assert!(app.session.doc.sources.is_empty());
    let error = app.library.last.as_ref().and_then(|l| l["error"].as_str()).unwrap_or_default().to_string();
    assert!(error.contains("could not reach"), "{error}");
    assert!(app.status.as_ref().is_some_and(|s| s.text.contains("could not reach")));
}

#[test]
fn cancelling_stops_the_wait() {
    let mut app = WordApp::new(Session::new(Document::new()), Services::default());
    app.library.endpoints = Endpoints { port: free_port(), ..Endpoints::default() };
    app.library.opener = Some(Arc::new(|_: &str| {}));
    let ctx = egui::Context::default();
    app.run("ui.library.start", json!({"clientId": "id", "clientSecret": "secret"})).unwrap();
    assert_eq!(app.run("ui.library.cancel", json!({})).unwrap(), json!({"cancelled": true}));
    pump(&mut app, &ctx);
    assert_eq!(app.library.last, Some(json!({"cancelled": true})));
    assert!(app.run("ui.library.nope", json!({})).is_err());
}

fn scratch_dir(tag: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or_default();
    let dir = std::env::temp_dir().join(format!("wordcraft-library-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn references_that_arrived_before_a_restart_are_added_once_and_noted() {
    let dir = scratch_dir("restart");
    std::fs::write(dir.join("library-result.json"), "[{\"title\":\"Saved before the restart\",\"type\":\"book\",\"year\":2019}]").unwrap();
    let mut app = WordApp::new(Session::new(Document::new()), Services::default());
    app.library.state_dir = Some(dir.clone());
    let ctx = egui::Context::default();
    super::poll(&mut app, &ctx);
    assert_eq!(app.session.doc.sources.len(), 1);
    assert_eq!(app.session.doc.sources[0].title, "Saved before the restart");
    assert!(!dir.join("library-result.json").exists(), "added once, then removed");
    let note = std::fs::read_to_string(dir.join("library-last.txt")).unwrap();
    assert!(note.contains('1'), "{note}");
    assert!(app.status.as_ref().is_some_and(|s| s.text.contains('1')));
    // Looking again finds nothing more to add.
    super::poll(&mut app, &ctx);
    assert_eq!(app.session.doc.sources.len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_finished_sign_in_leaves_a_note_and_no_leftover_file() {
    let base = fake_library("[{\"title\":\"One\",\"type\":\"book\"}]");
    let port = free_port();
    let dir = scratch_dir("note");
    let mut app = WordApp::new(Session::new(Document::new()), Services::default());
    app.library.state_dir = Some(dir.clone());
    app.library.endpoints =
        Endpoints { authorize: format!("{base}/authorize"), token: format!("{base}/token"), documents: format!("{base}/documents"), port };
    app.library.opener = Some(Arc::new(move |url: &str| {
        let state = url.split("state=").nth(1).unwrap_or_default().to_string();
        std::thread::spawn(move || {
            if let Ok(mut s) = TcpStream::connect(("127.0.0.1", port)) {
                let _ = write!(s, "GET /callback?code=c&state={state} HTTP/1.1\r\nHost: localhost\r\n\r\n");
                let mut answer = String::new();
                let _ = s.read_to_string(&mut answer);
            }
        });
    }));
    let ctx = egui::Context::default();
    app.run("ui.library.start", json!({"clientId": "id", "clientSecret": "secret"})).unwrap();
    pump(&mut app, &ctx);
    assert_eq!(app.session.doc.sources.len(), 1);
    assert!(!dir.join("library-result.json").exists());
    let note = std::fs::read_to_string(dir.join("library-last.txt")).unwrap();
    assert!(note.contains('1') && !note.contains("secret"), "{note}");
    let _ = std::fs::remove_dir_all(&dir);
}
