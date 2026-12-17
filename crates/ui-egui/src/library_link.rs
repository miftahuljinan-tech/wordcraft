//! The online reference library in the app: sign in to the service the person keeps their
//! references in, read them, and add them to the document's sources (References › Insert
//! Citation › Import from online library…).
//!
//! `ui.library.start {"clientId", "clientSecret"}` opens the sign-in in the browser and, once the
//! person has signed in, adds the references the document does not have yet. `ui.library.status`
//! says how it stands and `ui.library.cancel` stops waiting. The work runs on a background
//! thread ([`net`]); [`poll`] hears it each frame and gives the references to
//! `references.sources` (`importLibrary`), so the sources land in the document the way an
//! imported BibTeX file's do, and agents get the same result without the dialog.
//!
//! Android may close the app while the browser is in front, and the status bar only shows a
//! message for a few seconds, so the work does not depend on the screen: the references are
//! saved to a file next to the preferences as soon as they arrive, and added to the open document
//! the next time the app looks (including after a restart); the last step is written to a note the
//! dialog shows the next time it opens.
//!
//! The person registers their own application with the service and types its Application ID and
//! Secret in the dialog; WordCraft ships with neither. They are kept in the preferences on the
//! device, are never logged and never sent anywhere but the service.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use egui::Context;
use serde_json::{Value, json};

use craft::ui::contract::Bind;
use craft::ui::dialog::DialogId;
use craft::ui::patterns::form_dialogs::{DialogFields, HostedParamDialog, Param, ParamDialog, ParamKind, ParamResult};
use craft::ui::runtime::env::Label;

use crate::WordApp;
use crate::dialogs::host::{DialogHooks, Settle, open_with};

#[cfg(not(target_arch = "wasm32"))]
pub mod net;

/// What opens the sign-in page; the browser unless a test says otherwise.
#[cfg(not(target_arch = "wasm32"))]
pub type Opener = Arc<dyn Fn(&str) + Send + Sync>;

/// The app's state of the online library.
#[derive(Default)]
pub struct LibraryLink {
    /// Where the service lives.
    #[cfg(not(target_arch = "wasm32"))]
    pub endpoints: net::Endpoints,
    /// Opens the sign-in page; `None` is the browser.
    #[cfg(not(target_arch = "wasm32"))]
    pub opener: Option<Opener>,
    #[cfg(not(target_arch = "wasm32"))]
    events: Option<std::sync::mpsc::Receiver<net::Event>>,
    cancel: Arc<AtomicBool>,
    /// The folder next to the preferences, where the references wait and the last step is noted.
    state_dir: Option<PathBuf>,
    /// Whether references saved by an earlier run have been looked for.
    checked_pending: bool,
    /// The document the import started in: the references go there, or nowhere.
    document: u64,
    /// How the last import ended.
    pub last: Option<Value>,
}

/// The references that arrived and are not in a document yet.
const PENDING_FILE: &str = "library-result.json";
/// The last step, in words, for the person to read later.
const NOTE_FILE: &str = "library-last.txt";

fn write_note(dir: &Option<PathBuf>, text: &str) {
    if let Some(dir) = dir {
        let _ = std::fs::write(dir.join(NOTE_FILE), text);
    }
}

fn read_note(dir: &Option<PathBuf>) -> Option<String> {
    let text = std::fs::read_to_string(dir.as_deref()?.join(NOTE_FILE)).ok()?;
    Some(text.trim().to_string()).filter(|t| !t.is_empty())
}

fn pending_path(dir: &Path) -> PathBuf {
    dir.join(PENDING_FILE)
}

impl LibraryLink {
    /// Whether an import is in flight.
    pub fn busy(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.events.is_some()
        }
        #[cfg(target_arch = "wasm32")]
        {
            false
        }
    }
}

/// Handle `ui.library.*`. `None` when `id` isn't one.
pub fn command(app: &mut WordApp, id: &str, params: &Value, ctx: Option<&Context>) -> Option<Result<Value, String>> {
    let name = id.strip_prefix("ui.library.")?;
    Some(match name {
        "status" => Ok(json!({"busy": app.library.busy(), "last": app.library.last})),
        "cancel" => {
            app.library.cancel.store(true, Ordering::Relaxed);
            Ok(json!({"cancelled": app.library.busy()}))
        }
        "start" => start(app, params, ctx.cloned()),
        _ => Err(format!("unknown library command `{name}`; use start, status or cancel")),
    })
}

#[cfg(target_arch = "wasm32")]
fn start(_app: &mut WordApp, _params: &Value, _ctx: Option<Context>) -> Result<Value, String> {
    Err("the online reference library works with the WordCraft app, not the web version".into())
}

#[cfg(not(target_arch = "wasm32"))]
fn start(app: &mut WordApp, params: &Value, ctx: Option<Context>) -> Result<Value, String> {
    use std::sync::mpsc::channel;
    if app.library.busy() {
        return Err("the online library is still working; finish the sign-in in the browser or cancel it".into());
    }
    // What the person typed is kept for the next time.
    for (key, slot) in [("clientId", &mut app.ui.library_client_id), ("clientSecret", &mut app.ui.library_client_secret)] {
        if let Some(v) = params.get(key).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty()) {
            *slot = v.to_string();
        }
    }
    let creds = net::Credentials { client_id: app.ui.library_client_id.clone(), client_secret: app.ui.library_client_secret.clone() };
    if creds.client_id.is_empty() || creds.client_secret.is_empty() {
        return Err("enter the Application ID and the Secret of your registered application".into());
    }
    app.library.state_dir = app.library.state_dir.take().or_else(|| state_dir_of(app));
    let (tx, rx) = channel();
    let wake = ctx.clone();
    let dir = app.library.state_dir.clone();
    let endpoints = app.library.endpoints.clone();
    let opener = app.library.opener.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    app.library.cancel = cancel.clone();
    app.host.jobs().spawn(
        "library",
        Box::new(move || {
            let open = |url: &str| match (&opener, &wake) {
                (Some(open), _) => open(url),
                (None, Some(c)) => {
                    c.open_url(egui::OpenUrl::new_tab(url));
                    c.request_repaint();
                }
                (None, None) => {}
            };
            let progress_tx = tx.clone();
            let progress_wake = wake.clone();
            let note_dir = dir.clone();
            let result = net::run(&endpoints, &creds, &cancel, None, &open, &mut |step| {
                write_note(&note_dir, step_note(step));
                let _ = progress_tx.send(net::Event::Progress(step));
                if let Some(c) = &progress_wake {
                    c.request_repaint();
                }
            });
            // Saved before anyone is told, so a closed app loses nothing that arrived.
            match (&result, &dir) {
                (Ok(text), Some(dir)) if std::fs::write(pending_path(dir), text).is_ok() => {
                    write_note(&dir.clone().into(), "The references arrived and wait to be added to the document.")
                }
                (Err(e), _) => write_note(&dir, &format!("It stopped: {e}")),
                _ => {}
            }
            let _ = tx.send(net::Event::Done(result));
            if let Some(c) = &wake {
                c.request_repaint();
            }
        }),
    );
    app.library.events = Some(rx);
    app.library.checked_pending = true;
    app.library.document = app.session.document_id();
    app.library.last = None;
    log::info!("online library: sign-in started");
    app.status(tl!("Waiting for you to sign in in the browser…"));
    Ok(json!({"started": true}))
}

/// The folder next to the preferences, if the preferences are kept in one.
fn state_dir_of(app: &WordApp) -> Option<PathBuf> {
    app.settings.as_ref().and_then(|s| s.lock().dir().map(Path::to_path_buf))
}

/// What a step is, in words, for the note.
#[cfg(not(target_arch = "wasm32"))]
fn step_note(step: net::Step) -> &'static str {
    match step {
        net::Step::WaitingForSignIn => "Waiting for the sign-in in the browser.",
        net::Step::ReadingLibrary => "Signed in. Reading the references.",
        net::Step::Downloaded(_) => "Downloading the references.",
    }
}

/// Hear the background work (each frame).
#[cfg(target_arch = "wasm32")]
pub fn poll(_app: &mut WordApp, _ctx: &Context) {}

/// Hear the background work (each frame).
#[cfg(not(target_arch = "wasm32"))]
pub fn poll(app: &mut WordApp, _ctx: &Context) {
    use net::{Event, Step};
    let mut done = None;
    while let Some(event) = app.library.events.as_ref().and_then(|rx| rx.try_recv().ok()) {
        match event {
            Event::Progress(Step::WaitingForSignIn) => app.status(tl!("Waiting for you to sign in in the browser…")),
            Event::Progress(Step::ReadingLibrary) => app.status(tl!("Signed in. Reading your references…")),
            Event::Progress(Step::Downloaded(n)) => app.status(crate::i18n::fmt(tl!("Downloaded {count} references…"), &[("count", &n.to_string())])),
            Event::Done(r) => done = Some(r),
        }
    }
    // A thread that ended without a word (it panicked) leaves the channel closed.
    if done.is_none()
        && let Some(rx) = &app.library.events
        && matches!(rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Disconnected))
    {
        done = Some(Err("the sign-in stopped unexpectedly".into()));
    }
    if let Some(result) = done {
        app.library.events = None;
        finish(app, result);
        return;
    }
    // References that arrived while the app was closed or away: add them to what is open now.
    if !app.library.checked_pending && !app.library.busy() {
        app.library.checked_pending = true;
        app.library.state_dir = app.library.state_dir.take().or_else(|| state_dir_of(app));
        if let Some(text) = app.library.state_dir.as_deref().and_then(|d| std::fs::read_to_string(pending_path(d)).ok()) {
            app.library.document = app.session.document_id();
            finish(app, Ok(text));
        }
    }
}

/// Puts the outcome in the document, tells the person, and notes it for later.
#[cfg(not(target_arch = "wasm32"))]
fn finish(app: &mut WordApp, result: Result<String, String>) {
    let dir = app.library.state_dir.clone();
    let (last, message) = match result {
        Ok(_) if app.session.document_id() != app.library.document => {
            // The text stays in its file, so it is not lost.
            (json!({"error": "the document changed"}), tl!("The document changed while signing in; import again.").to_string())
        }
        Ok(text) => {
            if let Some(dir) = &dir {
                let _ = std::fs::remove_file(pending_path(dir));
            }
            let before = app.session.doc.sources.len();
            match app.run("references.sources", json!({"importLibrary": text})) {
                Ok(_) => {
                    let added = app.session.doc.sources.len().saturating_sub(before);
                    log::info!("online library: {added} references added");
                    let message = if added == 0 {
                        tl!("No new references in your library.").to_string()
                    } else {
                        crate::i18n::fmt(tl!("Added {count} references from your library."), &[("count", &added.to_string())])
                    };
                    (json!({"added": added, "sources": app.session.doc.sources.len()}), message)
                }
                Err(e) => (json!({"error": e}), format!("{}: {e}", tl!("Online library"))),
            }
        }
        Err(e) if e == "cancelled" => (json!({"cancelled": true}), tl!("Sign-in cancelled.").to_string()),
        Err(e) => {
            log::warn!("online library: {e}");
            (json!({"error": e}), format!("{}: {e}", tl!("Online library")))
        }
    };
    write_note(&dir, &message);
    app.library.last = Some(last);
    app.status_long(message);
}

/// Opens the Import from online library dialog.
pub(crate) fn open(app: &mut WordApp, _name: &str, _params: &Value, parent: Option<DialogId>) -> Option<DialogId> {
    let ctx = app.ctx.clone().unwrap_or_default();
    app.library.state_dir = app.library.state_dir.take().or_else(|| state_dir_of(app));
    if !app.library.busy()
        && let Some(note) = read_note(&app.library.state_dir)
    {
        app.status_long(format!("{}: {note}", tl!("Last sign-in attempt")));
    }
    let fields = DialogFields::from_pairs([("clientId", app.ui.library_client_id.clone()), ("clientSecret", app.ui.library_client_secret.clone())]);
    let dialog = HostedParamDialog::new(&ctx, "referenceLibrary", fields, |fields| {
        let params = vec![
            Param::new("clientId", tl!("Application ID").to_string(), ParamKind::text("")).max_chars(200),
            Param::new("clientSecret", tl!("Secret").to_string(), ParamKind::text("")).max_chars(200),
        ];
        ParamDialog::command("referenceLibrary", tl!("Import from online library").to_string(), params)
            .ok_label(Label::from(tl!("Sign in and import")))
            .values(Bind::bound(fields))
            .alt_resets(false)
    });
    Some(open_with(app, parent, dialog.held_ok(), DialogHooks { prepare: None, settle }))
}

/// Starts the import with what the dialog holds and answers the dialog with the outcome.
fn settle(app: &mut WordApp, ctx: &Context, id: DialogId) -> Settle {
    let Some(dialog) = app.dialog_host.get_mut_by_id::<HostedParamDialog>(id) else {
        return Settle::Done;
    };
    let Some(result) = dialog.take_ok() else {
        return Settle::Keep;
    };
    let answer = begin(app, ctx, &result).map_err(Label::from);
    if let Some(dialog) = app.dialog_host.get_mut_by_id::<HostedParamDialog>(id) {
        dialog.answer_ok(answer);
    }
    Settle::Keep
}

fn begin(app: &mut WordApp, ctx: &Context, result: &ParamResult) -> Result<(), String> {
    let text = |key: &str| result.fields.text(key).unwrap_or_default().trim().to_string();
    let params = json!({"clientId": text("clientId"), "clientSecret": text("clientSecret")});
    command(app, "ui.library.start", &params, Some(ctx)).unwrap_or_else(|| Err("the online library is not available".into())).map(|_| ())
}

#[cfg(test)]
mod tests;
