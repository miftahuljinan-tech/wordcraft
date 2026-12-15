//! The network side of the online reference library: sign in in the browser, take the answer on
//! the loopback address the app registered, trade the code for access, and read the documents.
//!
//! Written from the service's public description of OAuth 2.0 authorization-code sign-in and its
//! documents list, with no other program's code. Nothing here touches the document: [`run`]
//! returns the text of a JSON list of documents, which `references.sources` (`importLibrary`)
//! turns into sources.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;

/// How long the sign-in may take before the app stops waiting.
const SIGN_IN_WAIT: Duration = Duration::from_secs(180);
/// Documents asked for per page (the service's largest).
const PAGE_SIZE: usize = 500;
/// Pages read at most: a hostile answer cannot keep the app downloading.
const MAX_PAGES: usize = 40;
/// Documents kept at most.
const MAX_DOCS: usize = 20_000;
/// The largest answer read in one request.
const MAX_BODY: u64 = 64 << 20;

/// Where the service lives. The fields differ from the defaults only in tests.
#[derive(Clone, Debug)]
pub struct Endpoints {
    /// The page the browser opens to sign in.
    pub authorize: String,
    /// Where the code is traded for access.
    pub token: String,
    /// The documents list.
    pub documents: String,
    /// The loopback port the sign-in comes back to; the same address is registered with the
    /// service (`http://localhost:<port>/callback`).
    pub port: u16,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            authorize: "https://api.mendeley.com/oauth/authorize".into(),
            token: "https://api.mendeley.com/oauth/token".into(),
            documents: "https://api.mendeley.com/documents".into(),
            port: 8585,
        }
    }
}

/// The application the person registered with the service.
#[derive(Clone, Default)]
pub struct Credentials {
    pub client_id: String,
    pub client_secret: String,
}

impl std::fmt::Debug for Credentials {
    /// Never shows the secret, so a log line cannot leak it.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials").field("client_id", &self.client_id).field("client_secret", &"…").finish()
    }
}

/// A step the person can be told about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The browser is open; the app waits for the person to sign in.
    WaitingForSignIn,
    /// Signed in; the documents are being asked for.
    ReadingLibrary,
    /// This many documents have arrived.
    Downloaded(usize),
}

/// What the background work reports.
#[derive(Debug)]
pub enum Event {
    /// Something happened on the way.
    Progress(Step),
    /// The end: the text of a JSON list of documents, or why it failed.
    Done(Result<String, String>),
}

/// The address the service sends the person back to.
pub fn redirect_uri(port: u16) -> String {
    format!("http://localhost:{port}/callback")
}

/// `s` percent-encoded for a URL query or a form body.
fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `s` with its `%XX` escapes and `+` undone; bytes that are not UTF-8 become �.
fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while let Some(&c) = b.get(i) {
        match c {
            b'+' => out.push(b' '),
            b'%' => {
                let hex = b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
                match hex {
                    Some(v) => {
                        out.push(v);
                        i += 2;
                    }
                    None => out.push(b'%'),
                }
            }
            _ => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Standard base64 with padding, for the `Basic` sign of the token request.
fn base64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, &b)| n | (u32::from(b) << (16 - 8 * i)));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(A[((n >> (18 - 6 * i)) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// A value nobody can guess, to tie the sign-in answer to the sign-in this app started.
fn random_state() -> String {
    use std::hash::{BuildHasher, Hasher};
    let keys = std::collections::hash_map::RandomState::new();
    (0..2u8)
        .map(|i| {
            let mut h = keys.build_hasher();
            h.write_u8(i);
            format!("{:016x}", h.finish())
        })
        .collect()
}

/// The page the browser opens to sign in.
pub fn authorize_url(ep: &Endpoints, client_id: &str, state: &str) -> String {
    format!(
        "{}?client_id={}&redirect_uri={}&response_type=code&scope=all&state={}",
        ep.authorize,
        encode(client_id),
        encode(&redirect_uri(ep.port)),
        encode(state)
    )
}

/// The path and query pairs of a request line (`GET /callback?code=x HTTP/1.1`).
fn request_target(line: &str) -> Option<(String, Vec<(String, String)>)> {
    let mut parts = line.split_whitespace();
    if parts.next()? != "GET" {
        return None;
    }
    let target = parts.next()?;
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let pairs = query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| p.split_once('=').map_or_else(|| (decode(p), String::new()), |(k, v)| (decode(k), decode(v))))
        .collect();
    Some((path.to_string(), pairs))
}

const PAGE: &str = "<!doctype html><meta charset=utf-8><title>WordCraft</title><body style=\"font-family:sans-serif;margin:2em\"><p>";

fn respond(stream: &mut TcpStream, status: &str, message: &str) {
    let body = format!("{PAGE}{message}</p></body>");
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.flush();
}

/// Answers one request to the loopback address. `None` for a request that is not the sign-in
/// coming back (a browser asking for its icon, say); otherwise the code or why there is none.
fn serve_one(stream: &mut TcpStream, state: &str) -> Option<Result<String, String>> {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    while buf.len() < 8192 && !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(chunk.get(..n)?),
        }
    }
    let text = String::from_utf8_lossy(&buf);
    let Some((path, pairs)) = text.lines().next().and_then(request_target) else {
        respond(stream, "400 Bad Request", "Not a sign-in answer.");
        return None;
    };
    if path != "/callback" {
        respond(stream, "404 Not Found", "Not found.");
        return None;
    }
    let get = |k: &str| pairs.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str());
    if let Some(e) = get("error") {
        respond(stream, "200 OK", "Sign-in was not completed. You can close this tab and return to WordCraft.");
        return Some(Err(format!("the library did not allow the sign-in ({e})")));
    }
    if get("state") != Some(state) {
        respond(stream, "400 Bad Request", "This sign-in answer does not belong to this WordCraft window.");
        return Some(Err("the sign-in answer did not match the request; try again".into()));
    }
    match get("code").filter(|c| !c.is_empty()) {
        Some(code) => {
            respond(stream, "200 OK", "Signed in. You can close this tab and return to WordCraft.");
            Some(Ok(code.to_string()))
        }
        None => {
            respond(stream, "400 Bad Request", "No sign-in code came back.");
            Some(Err("the sign-in answer had no code".into()))
        }
    }
}

/// Waits for the browser to come back with the code.
fn wait_for_code(listener: &TcpListener, state: &str, wait: Duration, cancel: &AtomicBool) -> Result<String, String> {
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let deadline = Instant::now() + wait;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        if Instant::now() >= deadline {
            return Err("the sign-in took too long; try again".into());
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                if let Some(r) = serve_one(&mut stream, state) {
                    return r;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(format!("the sign-in listener failed: {e}")),
        }
    }
}

fn agent() -> ureq::Agent {
    // The system checks the certificates, as the updater does (the Android build vendors a
    // verifier that works there).
    let tls = ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(Duration::from_secs(60)))
        .http_status_as_error(false)
        .user_agent("WordCraft")
        .build()
        .new_agent()
}

/// What an answer said about a failure: its `error_description` or `error`, else the status.
fn refusal(status: u16, body: &str) -> String {
    let said = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.get("error_description").or_else(|| v.get("error")).and_then(Value::as_str).map(str::to_string))
        .unwrap_or_default();
    match status {
        400 | 401 => format!(
            "the library did not accept the sign-in (HTTP {status}{}); check the Application ID and Secret",
            if said.is_empty() { String::new() } else { format!(": {said}") }
        ),
        429 => "the library asks for a pause (HTTP 429); try again in a few minutes".into(),
        _ => format!("the library answered HTTP {status}{}", if said.is_empty() { String::new() } else { format!(": {said}") }),
    }
}

fn read_body(resp: &mut ureq::http::Response<ureq::Body>) -> Result<String, String> {
    resp.body_mut().with_config().limit(MAX_BODY).read_to_string().map_err(|e| format!("reading the library's answer failed: {e}"))
}

/// Trades the sign-in code for the access the library documents are read with.
fn exchange(agent: &ureq::Agent, ep: &Endpoints, creds: &Credentials, code: &str) -> Result<String, String> {
    let basic = base64(format!("{}:{}", creds.client_id, creds.client_secret).as_bytes());
    let form = format!("grant_type=authorization_code&code={}&redirect_uri={}", encode(code), encode(&redirect_uri(ep.port)));
    let mut resp = agent
        .post(&ep.token)
        .header("Authorization", format!("Basic {basic}"))
        .content_type("application/x-www-form-urlencoded")
        .send(form.as_str())
        .map_err(|e| format!("could not reach the library: {e}"))?;
    let status = resp.status().as_u16();
    let body = read_body(&mut resp)?;
    if status != 200 {
        return Err(refusal(status, &body));
    }
    serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|v| v.get("access_token").and_then(Value::as_str).map(str::to_string))
        .filter(|t| !t.is_empty())
        .ok_or_else(|| "the library's answer had no access".to_string())
}

/// `scheme://host[:port]` of an address.
fn origin_of(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let host = rest.split(['/', '?', '#']).next().filter(|h| !h.is_empty())?;
    Some(format!("{scheme}://{host}"))
}

/// The address of the next page in a `Link` header, if it names one.
fn next_link(header: &str) -> Option<String> {
    header.split(',').find_map(|part| {
        let (target, params) = part.split_once(';')?;
        let url = target.trim().strip_prefix('<')?.strip_suffix('>')?;
        let is_next = params.split(';').filter_map(|p| p.split_once('=')).any(|(k, v)| {
            k.trim().eq_ignore_ascii_case("rel") && v.trim().trim_matches('"').split_whitespace().any(|r| r.eq_ignore_ascii_case("next"))
        });
        is_next.then(|| url.to_string())
    })
}

/// Every document of the signed-in person, page by page.
fn fetch_documents(agent: &ureq::Agent, ep: &Endpoints, token: &str, progress: &mut dyn FnMut(Step)) -> Result<Vec<Value>, String> {
    let origin = origin_of(&ep.documents).ok_or("the documents address is not valid")?;
    let mut url = format!("{}?view=all&limit={PAGE_SIZE}", ep.documents);
    let mut docs: Vec<Value> = Vec::new();
    for _ in 0..MAX_PAGES {
        let mut resp = agent
            .get(&url)
            .header("Authorization", format!("Bearer {token}"))
            .header("Accept", "application/vnd.mendeley-document.1+json")
            .call()
            .map_err(|e| format!("could not reach the library: {e}"))?;
        let status = resp.status().as_u16();
        let next = resp.headers().get("link").and_then(|v| v.to_str().ok()).and_then(next_link);
        let body = read_body(&mut resp)?;
        if status != 200 {
            return Err(refusal(status, &body));
        }
        let page: Value = serde_json::from_str(&body).map_err(|e| format!("the library's answer is not valid JSON: {e}"))?;
        let Some(list) = page.as_array() else {
            return Err("the library's answer is not a list of documents".into());
        };
        docs.extend(list.iter().cloned());
        docs.truncate(MAX_DOCS);
        progress(Step::Downloaded(docs.len()));
        match next {
            // The access is only ever sent to the library's own address.
            Some(n) if n.starts_with(&format!("{origin}/")) && docs.len() < MAX_DOCS => url = n,
            _ => break,
        }
    }
    Ok(docs)
}

/// Signs in and reads the library: `open` shows the sign-in page in the browser, `progress`
/// hears each step. Returns the text of a JSON list of documents.
pub fn run(
    ep: &Endpoints,
    creds: &Credentials,
    cancel: &AtomicBool,
    wait: Option<Duration>,
    open: &dyn Fn(&str),
    progress: &mut dyn FnMut(Step),
) -> Result<String, String> {
    if creds.client_id.trim().is_empty() || creds.client_secret.trim().is_empty() {
        return Err("enter the Application ID and the Secret first".into());
    }
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, ep.port)))
        .map_err(|e| format!("port {} is busy ({e}); close the other sign-in and try again", ep.port))?;
    let state = random_state();
    progress(Step::WaitingForSignIn);
    open(&authorize_url(ep, creds.client_id.trim(), &state));
    let code = wait_for_code(&listener, &state, wait.unwrap_or(SIGN_IN_WAIT), cancel)?;
    drop(listener);
    let agent = agent();
    progress(Step::ReadingLibrary);
    let token =
        exchange(&agent, ep, &Credentials { client_id: creds.client_id.trim().into(), client_secret: creds.client_secret.trim().into() }, &code)?;
    let docs = fetch_documents(&agent, ep, &token, progress)?;
    serde_json::to_string(&Value::Array(docs)).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests;
