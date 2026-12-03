//! Page dialogs on Windows held in Rust without OS modal popups, answered by the agent or
//! the inline tab UI.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Instant;

use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    take_pwstr, BasicAuthenticationRequestedEventHandler, ScriptDialogOpeningEventHandler,
};
use windows::core::{Interface, HSTRING, PWSTR};

use super::{ui, Page};
use crate::burst::Burst;
use crate::{AuthChallenge, PageDialog, TabEvents};

struct Open {
    args: ICoreWebView2ScriptDialogOpeningEventArgs,
    deferral: ICoreWebView2Deferral,
    default_text: Option<String>,
    events: Arc<dyn TabEvents>,
}

struct OpenAuth {
    args: ICoreWebView2BasicAuthenticationRequestedEventArgs,
    deferral: ICoreWebView2Deferral,
    challenge: AuthChallenge,
    events: Arc<dyn TabEvents>,
}

impl OpenAuth {
    fn page_dialog(&self) -> PageDialog {
        self.challenge.page_dialog(None)
    }
}

thread_local! {
    static OPEN: RefCell<HashMap<String, Open>> = RefCell::new(HashMap::new());
    static OPEN_AUTH: RefCell<HashMap<String, VecDeque<OpenAuth>>> = RefCell::new(HashMap::new());
}

pub(super) fn listen(page: &Page, tab_id: &str, events: Arc<dyn TabEvents>) -> Result<(), String> {
    let dialog_tab = tab_id.to_owned();
    let dialog_events = events.clone();
    let flood = RefCell::new(Burst::new(crate::DIALOG_LIMIT, crate::DIALOG_WINDOW));
    let mut token = 0;
    // SAFETY: registers a handler on the live webview, on the window's thread.
    unsafe {
        page.webview.add_ScriptDialogOpening(
            &ScriptDialogOpeningEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else {
                    return Ok(());
                };
                let mut kind = COREWEBVIEW2_SCRIPT_DIALOG_KIND::default();
                args.Kind(&mut kind)?;
                if kind == COREWEBVIEW2_SCRIPT_DIALOG_KIND_BEFOREUNLOAD {
                    let _ = args.Accept();
                    return Ok(());
                }
                if !flood.borrow_mut().admit(Instant::now()) {
                    return Ok(());
                }
                let (mut message, mut default_text) = (PWSTR::null(), PWSTR::null());
                args.Message(&mut message)?;
                args.DefaultText(&mut default_text)?;
                let deferral = args.GetDeferral()?;
                let kind = match kind {
                    COREWEBVIEW2_SCRIPT_DIALOG_KIND_CONFIRM => "confirm",
                    COREWEBVIEW2_SCRIPT_DIALOG_KIND_PROMPT => "prompt",
                    _ => "alert",
                };
                let default_text = take_pwstr(default_text);
                let default_text = (kind == "prompt").then_some(default_text);
                let described = PageDialog {
                    kind,
                    message: take_pwstr(message),
                    default_text: default_text.clone(),
                    auth: None,
                };
                let previous = OPEN.with_borrow_mut(|open| {
                    open.insert(
                        dialog_tab.clone(),
                        Open {
                            args,
                            deferral,
                            default_text,
                            events: dialog_events.clone(),
                        },
                    )
                });
                if let Some(previous) = previous {
                    let _ = previous.deferral.Complete();
                }
                dialog_events.dialog(Some(described));
                Ok(())
            })),
            &mut token,
        )
    }
    .map_err(|error| error.message())?;

    if let Ok(webview10) = page.webview.cast::<ICoreWebView2_10>() {
        let auth_tab = tab_id.to_owned();
        let auth_events = events;
        let mut auth_token = 0;
        // SAFETY: registers a handler on the live ICoreWebView2_10, on the window's thread.
        unsafe {
            webview10.add_BasicAuthenticationRequested(
                &BasicAuthenticationRequestedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    if !auth_events.accepts_auth_challenges() {
                        let _ = args.SetCancel(true);
                        return Ok(());
                    }
                    let (mut uri, mut header) = (PWSTR::null(), PWSTR::null());
                    args.Uri(&mut uri)?;
                    args.Challenge(&mut header)?;
                    let uri = take_pwstr(uri);
                    let header = take_pwstr(header);
                    let deferral = args.GetDeferral()?;
                    let (scheme, realm) = crate::parse_www_authenticate(&header);
                    let parsed = url::Url::parse(&uri).ok();
                    let host = parsed
                        .as_ref()
                        .and_then(|u| u.host_str())
                        .unwrap_or_default()
                        .to_owned();
                    let port = parsed.as_ref().and_then(|u| u.port());
                    let challenge = AuthChallenge {
                        scheme,
                        host,
                        port,
                        realm,
                        is_proxy: false,
                        previous_failures: 0,
                    };
                    let entry = OpenAuth {
                        args,
                        deferral,
                        challenge,
                        events: auth_events.clone(),
                    };
                    let shown = entry.page_dialog();
                    let has_js_dialog = OPEN.with_borrow(|open| open.contains_key(&auth_tab));
                    let became_front = OPEN_AUTH.with_borrow_mut(|open| {
                        let queue = open.entry(auth_tab.clone()).or_default();
                        let was_empty = queue.is_empty();
                        queue.push_back(entry);
                        was_empty
                    });
                    if became_front && !has_js_dialog {
                        auth_events.dialog(Some(shown));
                    }
                    Ok(())
                })),
                &mut auth_token,
            )
        }
        .map_err(|error| error.message())?;
    }
    Ok(())
}

pub fn answer(tab_id: &str, accept: bool, text: Option<&str>) -> Result<(), String> {
    if !ui::here() {
        return Err("a dialog is answered on the window's thread".into());
    }
    let Some(open) = OPEN.with_borrow_mut(|open| open.remove(tab_id)) else {
        return Err("this tab has no open dialog".into());
    };
    let next_auth = OPEN_AUTH.with_borrow(|open| {
        open.get(tab_id)
            .and_then(|queue| queue.front())
            .map(OpenAuth::page_dialog)
    });
    open.events.dialog(next_auth);
    // SAFETY: answers the live dialog on the window's thread, once.
    unsafe {
        if accept {
            if let Some(reply) = text.or(open.default_text.as_deref()) {
                let _ = open.args.SetResultText(&HSTRING::from(reply));
            }
            let _ = open.args.Accept();
        }
        let _ = open.deferral.Complete();
    }
    Ok(())
}

pub fn answer_auth(tab_id: &str, credentials: Option<(&str, &str)>) -> Result<(), String> {
    if !ui::here() {
        return Err("an HTTP auth challenge is answered on the window's thread".into());
    }
    let (batch, next_dialog, events) = OPEN_AUTH.with_borrow_mut(|open| {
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
    if !OPEN.with_borrow(|open| open.contains_key(tab_id)) {
        events.dialog(next_dialog);
    }
    for item in batch {
        // SAFETY: answers the live deferred BasicAuthenticationRequested event on the window's thread.
        unsafe {
            match credentials {
                Some((username, password)) => {
                    if let Ok(response) = item.args.Response() {
                        let _ = response.SetUserName(&HSTRING::from(username));
                        let _ = response.SetPassword(&HSTRING::from(password));
                    }
                }
                None => {
                    let _ = item.args.SetCancel(true);
                }
            }
            let _ = item.deferral.Complete();
        }
    }
    Ok(())
}

pub(super) fn forget(tab_id: &str) {
    if let Some(open) = OPEN.with_borrow_mut(|open| open.remove(tab_id)) {
        open.events.dialog(None);
        // SAFETY: completes the deferred dialog on the window's thread when its tab closes.
        unsafe {
            let _ = open.deferral.Complete();
        }
    }
    if let Some(queue) = OPEN_AUTH.with_borrow_mut(|open| open.remove(tab_id)) {
        if let Some(first) = queue.front() {
            first.events.dialog(None);
        }
        for item in queue {
            // SAFETY: cancels and completes deferred auth events on the window's thread when closed.
            unsafe {
                let _ = item.args.SetCancel(true);
                let _ = item.deferral.Complete();
            }
        }
    }
}
