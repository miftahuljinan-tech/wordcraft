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
//! The person registers their own application with the service and types its Application ID and
//! Secret in the dialog; WordCraft ships with neither. They are kept in the preferences on the
//! device, are never logged and never sent anywhere but the service.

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
    /// The document the import started in: the references go there, or nowhere.
    document: u64,
    /// How the last import ended.
    pub last: Option<Value>,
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
    let (tx, rx) = channel();
    let wake = ctx.clone();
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
            let result = net::run(&endpoints, &creds, &cancel, None, &open, &mut |step| {
                let _ = progress_tx.send(net::Event::Progress(step));
                if let Some(c) = &progress_wake {
                    c.request_repaint();
                }
            });
            let _ = tx.send(net::Event::Done(result));
            if let Some(c) = &wake {
                c.request_repaint();
            }
        }),
    );
    app.library.events = Some(rx);
    app.library.document = app.session.document_id();
    app.library.last = None;
    log::info!("online library: sign-in started");
    app.status(tl!("Waiting for you to sign in in the browser…"));
    Ok(json!({"started": true}))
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
    let Some(result) = done else { return };
    app.library.events = None;
    match result {
        Ok(text) if app.session.document_id() != app.library.document => {
            let _ = text;
            app.library.last = Some(json!({"error": "the document changed"}));
            app.status(tl!("The document changed while signing in; import again."));
        }
        Ok(text) => {
            let before = app.session.doc.sources.len();
            match app.run("references.sources", json!({"importLibrary": text})) {
                Ok(_) => {
                    let added = app.session.doc.sources.len().saturating_sub(before);
                    log::info!("online library: {added} references added");
                    app.library.last = Some(json!({"added": added, "sources": app.session.doc.sources.len()}));
                    let message = if added == 0 {
                        tl!("No new references in your library.").to_string()
                    } else {
                        crate::i18n::fmt(tl!("Added {count} references from your library."), &[("count", &added.to_string())])
                    };
                    app.status(message);
                }
                Err(e) => {
                    app.library.last = Some(json!({"error": e}));
                    app.status(format!("{}: {e}", tl!("Online library")));
                }
            }
        }
        Err(e) if e == "cancelled" => {
            app.library.last = Some(json!({"cancelled": true}));
            app.status(tl!("Sign-in cancelled."));
        }
        Err(e) => {
            log::warn!("online library: {e}");
            app.library.last = Some(json!({"error": e}));
            app.status(format!("{}: {e}", tl!("Online library")));
        }
    }
}

/// Opens the Import from online library dialog.
pub(crate) fn open(app: &mut WordApp, _name: &str, _params: &Value, parent: Option<DialogId>) -> Option<DialogId> {
    let ctx = app.ctx.clone().unwrap_or_default();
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
