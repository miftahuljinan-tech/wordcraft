use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use super::*;

#[test]
fn encoding_round_trips_and_base64_matches_the_standard() {
    let odd = "a b&c=d/é~-_.";
    assert_eq!(decode(&encode(odd)), odd);
    assert!(!encode(odd).contains(['&', '=', ' ', '/']));
    assert_eq!(decode("a+b%2"), "a b%2", "a cut-off escape stays as it is");
    assert_eq!(base64(b""), "");
    assert_eq!(base64(b"f"), "Zg==");
    assert_eq!(base64(b"fo"), "Zm8=");
    assert_eq!(base64(b"foo"), "Zm9v");
    assert_eq!(base64(b"user:secret"), "dXNlcjpzZWNyZXQ=");
}

#[test]
fn the_sign_in_address_carries_the_application_and_the_state() {
    let url = authorize_url(&Endpoints::default(), "123", "s t");
    assert!(url.contains("client_id=123"), "{url}");
    assert!(url.contains("response_type=code"), "{url}");
    assert!(url.contains("redirect_uri=http%3A%2F%2Flocalhost%3A8585%2Fcallback"), "{url}");
    assert!(url.ends_with("state=s%20t"), "{url}");
}

#[test]
fn request_lines_give_path_and_query() {
    let (path, pairs) = request_target("GET /callback?code=a%2Fb&state=x HTTP/1.1").unwrap();
    assert_eq!(path, "/callback");
    assert_eq!(pairs, [("code".to_string(), "a/b".to_string()), ("state".to_string(), "x".to_string())]);
    assert!(request_target("POST /callback HTTP/1.1").is_none());
    assert!(request_target("").is_none());
    assert_eq!(request_target("GET /favicon.ico HTTP/1.1").unwrap().0, "/favicon.ico");
}

#[test]
fn the_next_page_comes_from_the_link_header_and_nothing_else() {
    let h = "<https://api.example.org/documents?marker=2>; rel=\"next\", <https://api.example.org/documents?marker=9>; rel=\"last\"";
    assert_eq!(next_link(h).as_deref(), Some("https://api.example.org/documents?marker=2"));
    assert_eq!(next_link("<https://x.org/a>; rel=\"last\""), None);
    assert_eq!(next_link("garbage"), None);
    assert_eq!(origin_of("https://api.example.org/documents?x=1").as_deref(), Some("https://api.example.org"));
    assert_eq!(origin_of("http://127.0.0.1:99/a").as_deref(), Some("http://127.0.0.1:99"));
    assert_eq!(origin_of("nonsense"), None);
}

#[test]
fn credentials_never_print_their_secret() {
    let c = Credentials { client_id: "id".into(), client_secret: "hunter2".into() };
    let shown = format!("{c:?}");
    assert!(shown.contains("id") && !shown.contains("hunter2"), "{shown}");
}

/// Answers `n` requests, each with `handler(request text) -> (status line, headers, body)`.
fn fake_server(n: usize, handler: impl Fn(&str) -> (u16, String, String) + Send + 'static) -> (String, std::thread::JoinHandle<Vec<String>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let h = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for _ in 0..n {
            let (mut s, _) = l.accept().unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 2048];
            // Headers, then the body the Content-Length names.
            loop {
                let got = s.read(&mut chunk).unwrap();
                buf.extend_from_slice(&chunk[..got]);
                let text = String::from_utf8_lossy(&buf).into_owned();
                if let Some(end) = text.find("\r\n\r\n") {
                    let want = text
                        .lines()
                        .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0)))
                        .unwrap_or(0);
                    if buf.len() >= end + 4 + want {
                        break;
                    }
                }
                if got == 0 {
                    break;
                }
            }
            let req = String::from_utf8_lossy(&buf).into_owned();
            let (status, headers, body) = handler(&req);
            write!(
                s,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
                body.len()
            )
            .unwrap();
            seen.push(req);
        }
        seen
    });
    (base, h)
}

/// The value of a request header, whatever the case of its name.
fn header(req: &str, name: &str) -> Option<String> {
    req.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.eq_ignore_ascii_case(name).then(|| v.trim().to_string())
    })
}

/// Plays the browser: goes to the redirect address with `query`.
fn browser_returns(port: u16, query: &str) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(s, "GET /callback?{query} HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
    let mut answer = String::new();
    let _ = s.read_to_string(&mut answer);
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

#[test]
fn a_full_sign_in_trades_the_code_and_collects_every_page() {
    use std::sync::{Arc, Mutex};
    let base_cell: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let seen_cell = base_cell.clone();
    let (base, server) = fake_server(3, move |req: &str| {
        if req.starts_with("POST /token") {
            assert_eq!(header(req, "authorization").as_deref(), Some("Basic dXNlcjpzZWNyZXQ="), "{req}");
            assert!(req.contains("grant_type=authorization_code") && req.contains("code=the-code"), "{req}");
            return (200, String::new(), "{\"access_token\":\"tok\"}".into());
        }
        assert_eq!(header(req, "authorization").as_deref(), Some("Bearer tok"), "{req}");
        let base = seen_cell.lock().unwrap().clone();
        if req.contains("marker=2") {
            (200, String::new(), "[{\"title\":\"B\"}]".into())
        } else {
            (200, format!("Link: <{base}/documents?marker=2>; rel=\"next\"\r\n"), "[{\"title\":\"A\"}]".into())
        }
    });
    *base_cell.lock().unwrap() = base.clone();
    let port = free_port();
    let ep = Endpoints { authorize: format!("{base}/authorize"), token: format!("{base}/token"), documents: format!("{base}/documents"), port };
    let creds = Credentials { client_id: "user".into(), client_secret: "secret".into() };
    let cancel = AtomicBool::new(false);
    let opened = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = opened.clone();
    let mut steps: Vec<Step> = Vec::new();
    // The browser: reads the state out of the sign-in address and comes back with it.
    let text = run(
        &ep,
        &creds,
        &cancel,
        Some(Duration::from_secs(10)),
        &move |url: &str| {
            seen.lock().unwrap().push(url.to_string());
            let state = url.split("state=").nth(1).unwrap().to_string();
            std::thread::spawn(move || browser_returns(port, &format!("code=the-code&state={state}")));
        },
        &mut |s: Step| steps.push(s),
    )
    .unwrap();
    server.join().unwrap();
    let list: Vec<Value> = serde_json::from_str(&text).unwrap();
    assert_eq!(list.iter().map(|d| d["title"].as_str().unwrap()).collect::<Vec<_>>(), ["A", "B"]);
    assert!(opened.lock().unwrap()[0].starts_with(&format!("{base}/authorize?client_id=user")));
    assert_eq!(steps.first(), Some(&Step::WaitingForSignIn));
    assert!(steps.contains(&Step::ReadingLibrary) && steps.contains(&Step::Downloaded(2)), "{steps:?}");
}

#[test]
fn an_answer_with_the_wrong_state_or_an_error_is_refused() {
    for (query, expect) in [("code=c&state=forged", "did not match"), ("error=access_denied&state=x", "access_denied")] {
        let port = free_port();
        let ep = Endpoints { port, ..Endpoints::default() };
        let creds = Credentials { client_id: "i".into(), client_secret: "s".into() };
        let cancel = AtomicBool::new(false);
        let q = query.to_string();
        let r = run(
            &ep,
            &creds,
            &cancel,
            Some(Duration::from_secs(10)),
            &move |_| {
                let q = q.clone();
                std::thread::spawn(move || browser_returns(port, &q));
            },
            &mut |_: Step| {},
        );
        let e = r.unwrap_err();
        assert!(e.contains(expect), "{e}");
    }
}

#[test]
fn waiting_ends_on_cancel_and_on_time_and_empty_credentials_never_start() {
    let port = free_port();
    let ep = Endpoints { port, ..Endpoints::default() };
    let creds = Credentials { client_id: "i".into(), client_secret: "s".into() };
    let cancel = AtomicBool::new(true);
    assert_eq!(run(&ep, &creds, &cancel, Some(Duration::from_secs(10)), &|_| {}, &mut |_: Step| {}).unwrap_err(), "cancelled");
    let cancel = AtomicBool::new(false);
    let e = run(&ep, &creds, &cancel, Some(Duration::from_millis(200)), &|_| {}, &mut |_: Step| {}).unwrap_err();
    assert!(e.contains("too long"), "{e}");
    let none = Credentials::default();
    assert!(run(&ep, &none, &cancel, None, &|_| panic!("must not open the browser"), &mut |_: Step| {}).unwrap_err().contains("Application ID"));
}

#[test]
fn a_refused_token_names_the_likely_cause() {
    let (base, server) = fake_server(1, |_| (401, String::new(), "{\"error\":\"invalid_client\"}".into()));
    let port = free_port();
    let ep = Endpoints { authorize: format!("{base}/authorize"), token: format!("{base}/token"), documents: format!("{base}/documents"), port };
    let creds = Credentials { client_id: "i".into(), client_secret: "wrong".into() };
    let cancel = AtomicBool::new(false);
    let e = run(
        &ep,
        &creds,
        &cancel,
        Some(Duration::from_secs(10)),
        &move |url: &str| {
            let state = url.split("state=").nth(1).unwrap().to_string();
            std::thread::spawn(move || browser_returns(port, &format!("code=c&state={state}")));
        },
        &mut |_: Step| {},
    )
    .unwrap_err();
    server.join().unwrap();
    assert!(e.contains("401") && e.contains("invalid_client") && e.contains("Secret"), "{e}");
}
