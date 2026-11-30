//! Page dialogs on Linux held in Rust without OS modal popups, answered by the agent or
//! the inline tab UI. Everything here runs on the GTK thread that owns the page.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Instant;

use gtk::prelude::*;
use webkit2gtk::glib::translate::{ToGlibPtr, ToGlibPtrMut};
use webkit2gtk::{
    AuthenticationRequest, AuthenticationRequestExt, AuthenticationScheme, Credential,
    CredentialPersistence, FileChooserRequest, FileChooserRequestExt, ScriptDialog,
    ScriptDialogType, WebView, WebViewExt,
};

use crate::burst::Burst;
use crate::{AuthChallenge, PageDialog, TabEvents};

thread_local! {
    static OPEN: RefCell<HashMap<String, Open>> = RefCell::new(HashMap::new());
    static OPEN_AUTH: RefCell<HashMap<String, VecDeque<OpenAuth>>> = RefCell::new(HashMap::new());
}

struct Open {
    page: ScriptDialog,
    default_text: Option<String>,
    events: Arc<dyn TabEvents>,
}

struct OpenAuth {
    request: AuthenticationRequest,
    challenge: AuthChallenge,
    proposed_username: Option<String>,
    events: Arc<dyn TabEvents>,
}

impl OpenAuth {
    fn page_dialog(&self) -> PageDialog {
        self.challenge.page_dialog(self.proposed_username.clone())
    }
}

pub(crate) fn attach(webview: &WebView, tab_id: &str, events: Arc<dyn TabEvents>) {
    let flood = RefCell::new(Burst::new(crate::DIALOG_LIMIT, crate::DIALOG_WINDOW));
    let uploads = events.clone();
    let auth_events = events.clone();
    let auth_tab = tab_id.to_owned();
    let (asking, told) = (tab_id.to_owned(), events);
    webview.connect_script_dialog(move |_view, dialog| {
        match dialog.dialog_type() {
            ScriptDialogType::Alert | ScriptDialogType::Confirm | ScriptDialogType::Prompt => {}
            // WebKit on macOS leaves a page without asking, and so does this.
            ScriptDialogType::BeforeUnloadConfirm => {
                dialog.confirm_set_confirmed(true);
                return true;
            }
            _ => return false,
        }
        if !flood.borrow_mut().admit(Instant::now()) {
            dialog.confirm_set_confirmed(false);
            return true;
        }
        hold(dialog, &asking, told.clone());
        true
    });
    webview.connect_authenticate(move |_view, request| {
        let scheme = match request.scheme() {
            AuthenticationScheme::HttpBasic => "basic",
            AuthenticationScheme::HttpDigest => "digest",
            _ => return false,
        };
        if !auth_events.accepts_auth_challenges() {
            request.cancel();
            return true;
        }
        hold_auth(request, scheme, &auth_tab, auth_events.clone());
        true
    });
    let gone = tab_id.to_owned();
    webview.connect_destroy(move |_| forget(&gone));
    webview.connect_run_file_chooser(move |_view, request| choose_files(request, &uploads));
}

/// Hands the page the files an agent offered through `browser_upload`. With none offered,
/// WebKit shows its own chooser for the person.
fn choose_files(request: &FileChooserRequest, events: &Arc<dyn TabEvents>) -> bool {
    let Some(mut paths) = events.upload() else {
        return false;
    };
    if !request.selects_multiple() {
        paths.truncate(1);
    }
    let paths: Vec<String> = (paths.iter())
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    request.select_files(&paths);
    true
}

fn hold(dialog: &ScriptDialog, tab_id: &str, events: Arc<dyn TabEvents>) {
    let kind = dialog.dialog_type();
    let message = dialog.message().map(String::from).unwrap_or_default();
    let default_text = (kind == ScriptDialogType::Prompt).then(|| {
        dialog
            .prompt_get_default_text()
            .map(String::from)
            .unwrap_or_default()
    });
    let described = PageDialog {
        kind: match kind {
            ScriptDialogType::Confirm => "confirm",
            ScriptDialogType::Prompt => "prompt",
            _ => "alert",
        },
        message,
        default_text: default_text.clone(),
        auth: None,
    };
    let previous = OPEN.with(|open| {
        open.borrow_mut().insert(
            tab_id.to_owned(),
            Open {
                page: dialog.clone(),
                default_text,
                events: events.clone(),
            },
        )
    });
    if let Some(previous) = previous {
        previous.page.confirm_set_confirmed(false);
        previous.page.close();
    }
    events.dialog(Some(described));
}

fn hold_auth(
    request: &AuthenticationRequest,
    scheme: &'static str,
    tab_id: &str,
    events: Arc<dyn TabEvents>,
) {
    let host = request.host().map(String::from).unwrap_or_default();
    let port = u16::try_from(request.port()).ok().filter(|&p| p > 0);
    let realm = request.realm().map(String::from).filter(|r| !r.is_empty());
    let is_proxy = request.is_for_proxy();
    let previous_failures = u32::from(request.is_retry());
    let proposed_username = request
        .proposed_credential()
        .and_then(|mut cred| cred.username())
        .map(String::from)
        .filter(|user| !user.is_empty());
    let challenge = AuthChallenge {
        scheme,
        host,
        port,
        realm,
        is_proxy,
        previous_failures,
    };
    let entry = OpenAuth {
        request: request.clone(),
        challenge,
        proposed_username,
        events: events.clone(),
    };
    let shown = entry.page_dialog();
    let cancel_tab = tab_id.to_owned();
    let cancel_events = events.clone();
    request.connect_cancelled(move |cancelled| {
        let next = OPEN_AUTH.with(|open| {
            let mut open = open.borrow_mut();
            let Some(queue) = open.get_mut(&cancel_tab) else {
                return None;
            };
            let was_front = queue.front().is_some_and(|item| item.request == *cancelled);
            queue.retain(|item| item.request != *cancelled);
            let next = queue.front().map(OpenAuth::page_dialog);
            if queue.is_empty() {
                open.remove(&cancel_tab);
            }
            was_front.then_some(next)
        });
        if let Some(next_dialog) = next {
            if !OPEN.with(|open| open.borrow().contains_key(&cancel_tab)) {
                cancel_events.dialog(next_dialog);
            }
        }
    });
    let has_js_dialog = OPEN.with(|open| open.borrow().contains_key(tab_id));
    let became_front = OPEN_AUTH.with(|open| {
        let mut open = open.borrow_mut();
        let queue = open.entry(tab_id.to_owned()).or_default();
        let was_empty = queue.is_empty();
        queue.push_back(entry);
        was_empty
    });
    if became_front && !has_js_dialog {
        events.dialog(Some(shown));
    }
}

pub fn answer(tab_id: &str, accept: bool, text: Option<&str>) -> Result<(), String> {
    if !OPEN.with(|open| open.borrow().contains_key(tab_id)) {
        return Err("this tab has no open dialog".into());
    }
    finish(tab_id, accept, text);
    Ok(())
}

pub fn answer_auth(tab_id: &str, credentials: Option<(&str, &str)>) -> Result<(), String> {
    let (batch, next_dialog, events) = OPEN_AUTH.with(|open| {
        let mut open = open.borrow_mut();
        let Some(queue) = open.get_mut(tab_id) else {
            return Err("this tab has no open HTTP auth challenge".to_owned());
        };
        let Some(first) = queue.pop_front() else {
            open.remove(tab_id);
            return Err("this tab has no open HTTP auth challenge".to_owned());
        };
        let key = first.challenge.space_key();
        let events = first.events.clone();
        let mut batch = vec![first];
        let mut remaining = VecDeque::new();
        while let Some(item) = queue.pop_front() {
            if item.challenge.space_key() == key {
                batch.push(item);
            } else {
                remaining.push_back(item);
            }
        }
        let next = remaining.front().map(OpenAuth::page_dialog);
        if remaining.is_empty() {
            open.remove(tab_id);
        } else {
            *queue = remaining;
        }
        Ok((batch, next, events))
    })?;
    if !OPEN.with(|open| open.borrow().contains_key(tab_id)) {
        events.dialog(next_dialog);
    }
    for item in batch {
        match credentials {
            Some((username, password)) => {
                let mut cred =
                    Credential::new(username, password, CredentialPersistence::ForSession);
                // SAFETY: valid live WebKitAuthenticationRequest and WebKitCredential on the GTK thread.
                unsafe {
                    webkit2gtk::ffi::webkit_authentication_request_authenticate(
                        item.request.to_glib_none().0,
                        cred.to_glib_none_mut().0,
                    );
                }
            }
            None => item.request.cancel(),
        }
    }
    Ok(())
}

fn finish(tab_id: &str, accept: bool, text: Option<&str>) {
    let Some(open) = OPEN.with(|open| open.borrow_mut().remove(tab_id)) else {
        return;
    };
    match open.page.dialog_type() {
        ScriptDialogType::Confirm => open.page.confirm_set_confirmed(accept),
        ScriptDialogType::Prompt if accept => {
            let typed = text.or(open.default_text.as_deref()).unwrap_or_default();
            open.page.prompt_set_text(typed);
        }
        _ => {}
    }
    let next_auth = OPEN_AUTH.with(|open| {
        open.borrow()
            .get(tab_id)
            .and_then(|queue| queue.front())
            .map(OpenAuth::page_dialog)
    });
    open.events.dialog(next_auth);
    open.page.close();
}

fn forget(tab_id: &str) {
    finish(tab_id, false, None);
    if let Some(queue) = OPEN_AUTH.with(|open| open.borrow_mut().remove(tab_id)) {
        if let Some(first) = queue.front() {
            first.events.dialog(None);
        }
        for item in queue {
            item.request.cancel();
        }
    }
}
