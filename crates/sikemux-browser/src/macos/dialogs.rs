//! Page dialogs held in Rust without OS modal popups, answered by the agent or inline tab UI.

use super::*;

pub(super) struct TabUiDelegateIvars {
    tab_id: String,
    dialogs: RefCell<Burst>,
    prints: RefCell<Burst>,
    events: Arc<dyn TabEvents>,
}

/// WebKit aborts the process if a JS dialog completion handler is dropped unanswered, so
/// `Drop` always resolves it with Cancel if the tab closes or another dialog replaces it.
struct PendingDialog {
    answer: Option<Box<dyn FnOnce(bool, String)>>,
    events: Arc<dyn TabEvents>,
    default_text: Option<String>,
}

impl PendingDialog {
    fn resolve(mut self, accept: bool, text: Option<&str>) {
        if let Some(answer) = self.answer.take() {
            let reply = match (accept, text, self.default_text.take()) {
                (true, Some(text), _) => text.to_owned(),
                (true, None, Some(default)) => default,
                _ => String::new(),
            };
            self.events.dialog(None);
            answer(accept, reply);
        }
    }
}

impl Drop for PendingDialog {
    fn drop(&mut self) {
        if let Some(answer) = self.answer.take() {
            self.events.dialog(None);
            answer(false, String::new());
        }
    }
}

enum AuthReply<'a> {
    Use(&'a str, &'a str),
    Cancel,
    Abort,
}

type AuthAnswer = Box<dyn FnOnce(AuthReply<'_>)>;

/// WebKit throws an Objective-C exception if an auth completion handler is dropped unanswered, so
/// `Drop` always cancels it when a tab closes mid-challenge.
struct PendingAuth {
    challenge: AuthChallenge,
    proposed_username: Option<String>,
    answer: Option<AuthAnswer>,
    events: Arc<dyn TabEvents>,
}

impl PendingAuth {
    fn page_dialog(&self) -> PageDialog {
        self.challenge.page_dialog(self.proposed_username.clone())
    }

    fn resolve(mut self, reply: AuthReply<'_>) {
        if let Some(answer) = self.answer.take() {
            answer(reply);
        }
    }
}

impl Drop for PendingAuth {
    fn drop(&mut self) {
        if let Some(answer) = self.answer.take() {
            answer(AuthReply::Abort);
        }
    }
}

thread_local! {
    static OPEN_DIALOGS: RefCell<HashMap<String, PendingDialog>> = RefCell::new(HashMap::new());
    static OPEN_AUTH: RefCell<HashMap<String, VecDeque<PendingAuth>>> = RefCell::new(HashMap::new());
}

define_class!(
    // SAFETY: a plain NSObject subclass that adds no dealloc and is only used on the
    // main thread.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TabUiDelegateIvars]
    pub(super) struct TabUiDelegate;

    // SAFETY: every NSObject subclass already conforms to NSObjectProtocol.
    unsafe impl NSObjectProtocol for TabUiDelegate {}

    // SAFETY: each method below has the signature WebKit declares for its selector, and
    // WebKit calls them on the main thread with a live webview and arguments.
    unsafe impl WKUIDelegate for TabUiDelegate {
        #[unsafe(method(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:))]
        unsafe fn alert(
            &self,
            _webview: &WKWebView,
            message: &NSString,
            _frame: &WKFrameInfo,
            handler: &block2::DynBlock<dyn Fn()>,
        ) {
            let done = handler.copy();
            hold_dialog(
                self.ivars(),
                &message.to_string(),
                DialogKind::Alert,
                move |_, _| {
                    done.call(());
                },
            );
        }

        #[unsafe(method(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:))]
        unsafe fn confirm(
            &self,
            _webview: &WKWebView,
            message: &NSString,
            _frame: &WKFrameInfo,
            handler: &block2::DynBlock<dyn Fn(Bool)>,
        ) {
            let done = handler.copy();
            hold_dialog(
                self.ivars(),
                &message.to_string(),
                DialogKind::Confirm,
                move |accepted, _| {
                    done.call((Bool::new(accepted),));
                },
            );
        }

        #[unsafe(method(webView:runJavaScriptTextInputPanelWithPrompt:defaultText:initiatedByFrame:completionHandler:))]
        unsafe fn prompt(
            &self,
            _webview: &WKWebView,
            prompt: &NSString,
            default_text: Option<&NSString>,
            _frame: &WKFrameInfo,
            handler: &block2::DynBlock<dyn Fn(*mut NSString)>,
        ) {
            let done = handler.copy();
            let default = default_text
                .map(|text| text.to_string())
                .unwrap_or_default();
            hold_dialog(
                self.ivars(),
                &prompt.to_string(),
                DialogKind::Prompt(default),
                move |accepted, text| {
                    if accepted {
                        let answer = NSString::from_str(&text);
                        done.call((Retained::as_ptr(&answer) as *mut NSString,));
                    } else {
                        done.call((std::ptr::null_mut(),));
                    }
                },
            );
        }

        #[unsafe(method(webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:decisionHandler:))]
        unsafe fn media_capture(
            &self,
            _webview: &WKWebView,
            _origin: &WKSecurityOrigin,
            _frame: &WKFrameInfo,
            _kind: WKMediaCaptureType,
            decision: &block2::DynBlock<dyn Fn(WKPermissionDecision)>,
        ) {
            decision.call((WKPermissionDecision::Deny,));
        }

        #[unsafe(method(webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:))]
        unsafe fn open_panel(
            &self,
            webview: &WKWebView,
            parameters: &WKOpenPanelParameters,
            frame: &WKFrameInfo,
            handler: &block2::DynBlock<
                dyn Fn(*const objc2_foundation::NSArray<objc2_foundation::NSURL>),
            >,
        ) {
            let cross_origin_frame = is_cross_origin_subframe(webview, frame);
            if let Some(mut paths) = self.ivars().events.upload(cross_origin_frame) {
                if !parameters.allowsMultipleSelection() {
                    paths.truncate(1);
                }
                let urls: Vec<Retained<objc2_foundation::NSURL>> = paths
                    .iter()
                    .map(|path| {
                        objc2_foundation::NSURL::fileURLWithPath(&NSString::from_str(
                            &path.to_string_lossy(),
                        ))
                    })
                    .collect();
                let chosen = objc2_foundation::NSArray::from_retained_slice(&urls);
                handler.call((Retained::as_ptr(&chosen),));
                return;
            }
            // The file chooser blocks the whole app and brings it to the front, so
            // an agent uploads through `browser_upload` instead.
            if crate::input::agent_input_is_latest() {
                handler.call((std::ptr::null(),));
                return;
            }
            let panel = NSOpenPanel::openPanel(webview.mtm());
            panel.setCanChooseFiles(true);
            panel.setAllowsMultipleSelection(parameters.allowsMultipleSelection());
            panel.setCanChooseDirectories(parameters.allowsDirectories());
            if panel.runModal() == NSModalResponseOK {
                let chosen = panel.URLs();
                handler.call((Retained::as_ptr(&chosen),));
            } else {
                handler.call((std::ptr::null(),));
            }
        }

        /* The new tab's page must be made from `configuration` and handed back, or the
        page that opened it loses its link to it, and a sign-in popup can never post
        its answer back. */
        #[unsafe(method_id(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        unsafe fn create_web_view(
            &self,
            _webview: &WKWebView,
            configuration: &WKWebViewConfiguration,
            action: &WKNavigationAction,
            _features: &WKWindowFeatures,
        ) -> Option<Retained<WKWebView>> {
            // SAFETY: main thread, and WebKit keeps `action` alive for the callback.
            let url = unsafe { action.request() }
                .URL()
                .and_then(|url| url.absoluteString())
                .map(|url| url.to_string())
                .unwrap_or_default();
            let opener = Opener(configuration.retain());
            self.ivars()
                .events
                .new_window(url, Some(opener))
                .and_then(|tab| tab.webview_here())
        }

        #[unsafe(method(webViewDidClose:))]
        unsafe fn did_close(&self, _webview: &WKWebView) {
            self.ivars().events.closed();
        }
    }

    impl TabUiDelegate {
        // SAFETY: matches WebKit's private `WKUIDelegatePrivate` print callback, invoked on the
        // main thread when web content calls `window.print()`.
        #[unsafe(method(_webView:printFrame:pdfFirstPageSize:completionHandler:))]
        unsafe fn print_frame_with_completion(
            &self,
            webview: &WKWebView,
            _frame: *mut AnyObject,
            _pdf_first_page_size: NSSize,
            handler: &block2::DynBlock<dyn Fn()>,
        ) {
            self.handle_print(webview);
            handler.call(());
        }

        // SAFETY: legacy fallback selector from `WKUIDelegatePrivate` for `window.print()`.
        #[unsafe(method(_webView:printFrame:))]
        unsafe fn print_frame(&self, webview: &WKWebView, _frame: *mut AnyObject) {
            self.handle_print(webview);
        }
    }
);

impl TabUiDelegate {
    pub(super) fn new(
        mtm: MainThreadMarker,
        tab_id: String,
        events: Arc<dyn TabEvents>,
    ) -> Retained<Self> {
        let delegate = mtm.alloc::<TabUiDelegate>().set_ivars(TabUiDelegateIvars {
            tab_id,
            dialogs: RefCell::new(Burst::new(crate::DIALOG_LIMIT, crate::DIALOG_WINDOW)),
            prints: RefCell::new(Burst::new(crate::DIALOG_LIMIT, crate::DIALOG_WINDOW)),
            events,
        });
        // SAFETY: `delegate` is freshly allocated with its ivars set, and NSObject's `init`
        // takes nothing and returns that same object.
        unsafe { msg_send![super(delegate), init] }
    }

    fn handle_print(&self, webview: &WKWebView) {
        if !print::can_print(webview, true) {
            return;
        }
        if !self.ivars().prints.borrow_mut().admit(Instant::now()) {
            return;
        }
        print::print_webview(webview);
    }
}

enum DialogKind {
    Alert,
    Confirm,
    Prompt(String),
}

fn hold_dialog(
    tab: &TabUiDelegateIvars,
    message: &str,
    kind: DialogKind,
    answer: impl FnOnce(bool, String) + 'static,
) {
    if !tab.dialogs.borrow_mut().admit(Instant::now()) {
        answer(false, String::new());
        return;
    }
    let default_text = match &kind {
        DialogKind::Prompt(default) => Some(default.clone()),
        _ => None,
    };
    let described = PageDialog {
        kind: match &kind {
            DialogKind::Alert => "alert",
            DialogKind::Confirm => "confirm",
            DialogKind::Prompt(_) => "prompt",
        },
        message: message.to_owned(),
        default_text: default_text.clone(),
        auth: None,
    };
    let pending = PendingDialog {
        answer: Some(Box::new(answer)),
        events: tab.events.clone(),
        default_text,
    };
    let previous = OPEN_DIALOGS.with(|open| open.borrow_mut().insert(tab.tab_id.clone(), pending));
    drop(previous);
    tab.events.dialog(Some(described));
}

/// WebKit wraps `NSURLAuthenticationChallenge` in `WKNSURLAuthenticationChallenge` (`WKObject`,
/// an `NSProxy` subclass) which forwards selectors via `forwardingTargetForSelector:`. In debug
/// builds `objc2` checks `class_getInstanceMethod` before sending, so unwrap the proxy target first.
fn unwrap_auth_challenge(
    challenge: &NSURLAuthenticationChallenge,
) -> &NSURLAuthenticationChallenge {
    let obj: &AnyObject = challenge;
    if obj.class().instance_method(sel!(protectionSpace)).is_none()
        && obj
            .class()
            .instance_method(sel!(forwardingTargetForSelector:))
            .is_some()
    {
        // SAFETY: `WKObject` implements `forwardingTargetForSelector:` returning the live
        // underlying `NSURLAuthenticationChallenge` for the duration of the callback.
        let target: *const NSURLAuthenticationChallenge =
            unsafe { msg_send![obj, forwardingTargetForSelector: sel!(protectionSpace)] };
        // SAFETY: `target` is either null or points to the live Obj-C object returned above.
        if let Some(real) = unsafe { target.as_ref() } {
            return real;
        }
    }
    challenge
}

pub(super) fn handle_auth_challenge(
    tab_id: &str,
    events: &Arc<dyn TabEvents>,
    challenge: &NSURLAuthenticationChallenge,
    handler: &block2::DynBlock<dyn Fn(NSURLSessionAuthChallengeDisposition, *mut NSURLCredential)>,
) {
    let challenge = unwrap_auth_challenge(challenge);
    let space = challenge.protectionSpace();
    let method = space.authenticationMethod();
    // SAFETY: Apple's Foundation authentication method constants are immutable static NSStrings.
    let scheme = unsafe {
        if *method == *NSURLAuthenticationMethodHTTPBasic {
            "basic"
        } else if *method == *NSURLAuthenticationMethodHTTPDigest {
            "digest"
        } else {
            handler.call((
                NSURLSessionAuthChallengeDisposition::PerformDefaultHandling,
                std::ptr::null_mut(),
            ));
            return;
        }
    };
    if !events.accepts_auth_challenges() {
        handler.call((
            NSURLSessionAuthChallengeDisposition::PerformDefaultHandling,
            std::ptr::null_mut(),
        ));
        return;
    }

    let host = space.host().to_string();
    let port = u16::try_from(space.port()).ok().filter(|&p| p > 0);
    let realm = space
        .realm()
        .map(|r| r.to_string())
        .filter(|r| !r.is_empty());
    let is_proxy = space.isProxy();
    let previous_failures = u32::try_from(challenge.previousFailureCount()).unwrap_or(0);
    let proposed_username = challenge
        .proposedCredential()
        .and_then(|cred| cred.user())
        .map(|user| user.to_string())
        .filter(|user| !user.is_empty());

    let described = AuthChallenge {
        scheme,
        host,
        port,
        realm,
        is_proxy,
        previous_failures,
    };
    let done = handler.copy();
    let pending = PendingAuth {
        challenge: described,
        proposed_username,
        answer: Some(Box::new(move |reply| match reply {
            AuthReply::Use(username, password) => {
                let cred = NSURLCredential::credentialWithUser_password_persistence(
                    &NSString::from_str(username),
                    &NSString::from_str(password),
                    NSURLCredentialPersistence::ForSession,
                );
                done.call((
                    NSURLSessionAuthChallengeDisposition::UseCredential,
                    Retained::as_ptr(&cred) as *mut NSURLCredential,
                ));
            }
            AuthReply::Cancel => {
                done.call((
                    NSURLSessionAuthChallengeDisposition::PerformDefaultHandling,
                    std::ptr::null_mut(),
                ));
            }
            AuthReply::Abort => {
                done.call((
                    NSURLSessionAuthChallengeDisposition::CancelAuthenticationChallenge,
                    std::ptr::null_mut(),
                ));
            }
        })),
        events: events.clone(),
    };
    let shown = pending.page_dialog();
    let has_js_dialog = OPEN_DIALOGS.with(|open| open.borrow().contains_key(tab_id));
    let became_front = OPEN_AUTH.with(|open| {
        let mut open = open.borrow_mut();
        let queue = open.entry(tab_id.to_owned()).or_default();
        let was_empty = queue.is_empty();
        queue.push_back(pending);
        was_empty
    });
    if became_front && !has_js_dialog {
        events.dialog(Some(shown));
    }
}

/// Resolves the tab's pending dialog with `accept` and optional prompt `text`.
pub fn answer_dialog(tab_id: &str, accept: bool, text: Option<&str>) -> Result<(), String> {
    let pending = OPEN_DIALOGS
        .with(|open| open.borrow_mut().remove(tab_id))
        .ok_or("this tab has no open dialog")?;
    let next_auth = OPEN_AUTH.with(|open| {
        open.borrow()
            .get(tab_id)
            .and_then(|queue| queue.front())
            .map(|auth| (auth.events.clone(), auth.page_dialog()))
    });
    pending.resolve(accept, text);
    if let Some((events, dialog)) = next_auth {
        events.dialog(Some(dialog));
    }
    Ok(())
}

/// Resolves the tab's pending HTTP Basic/Digest auth challenge (and any queued challenges for
/// the same protection space) with `Some((username, password))` or cancels with `None`.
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
        let next = remaining.front().map(PendingAuth::page_dialog);
        if remaining.is_empty() {
            open.remove(tab_id);
        } else {
            *queue = remaining;
        }
        Ok((batch, next, events))
    })?;
    let has_js_dialog = OPEN_DIALOGS.with(|open| open.borrow().contains_key(tab_id));
    if !has_js_dialog {
        events.dialog(next_dialog);
    }
    for item in batch {
        match credentials {
            Some((username, password)) => item.resolve(AuthReply::Use(username, password)),
            None => item.resolve(AuthReply::Cancel),
        }
    }
    Ok(())
}

pub(super) fn forget(tab_id: &str) {
    let pending_dialog = OPEN_DIALOGS.with(|open| open.borrow_mut().remove(tab_id));
    let pending_auth = OPEN_AUTH.with(|open| open.borrow_mut().remove(tab_id));
    if let Some(dialog) = pending_dialog {
        dialog.resolve(false, None);
    }
    if let Some(queue) = pending_auth {
        if let Some(first) = queue.front() {
            first.events.dialog(None);
        }
        drop(queue);
    }
}

fn is_cross_origin_subframe(webview: &WKWebView, frame: &WKFrameInfo) -> bool {
    // SAFETY: called on the main thread inside WebKit's open-panel delegate callback,
    // which keeps `webview`, `frame`, and its security origin alive for the call.
    let (main_url, protocol, host, port) = unsafe {
        if frame.isMainFrame() {
            return false;
        }
        let main_url = webview
            .URL()
            .and_then(|url| url.absoluteString())
            .map(|url| url.to_string());
        let origin = frame.securityOrigin();
        (
            main_url,
            origin.protocol().to_string(),
            origin.host().to_string(),
            origin.port(),
        )
    };
    let Some(main_url) = main_url else {
        return true;
    };
    !same_origin(&main_url, &protocol, &host, port)
}

fn same_origin(main_url: &str, protocol: &str, host: &str, port: isize) -> bool {
    if protocol.is_empty() || host.is_empty() {
        return false;
    }
    let Ok(url) = url::Url::parse(main_url) else {
        return false;
    };
    if !url.scheme().eq_ignore_ascii_case(protocol) {
        return false;
    }
    if !url
        .host_str()
        .is_some_and(|main_host| main_host.eq_ignore_ascii_case(host))
    {
        return false;
    }
    let origin_port = if port > 0 {
        u16::try_from(port).ok()
    } else if protocol.eq_ignore_ascii_case("http") {
        Some(80)
    } else if protocol.eq_ignore_ascii_case("https") {
        Some(443)
    } else {
        None
    };
    url.port_or_known_default() == origin_port
}

#[cfg(test)]
mod tests {
    use super::same_origin;

    #[test]
    fn same_origin_distinguishes_cross_origin_subframes() {
        assert!(same_origin(
            "https://play.google.com/console/developers",
            "https",
            "play.google.com",
            0
        ));
        assert!(same_origin(
            "https://play.google.com/console/developers",
            "https",
            "play.google.com",
            443
        ));
        assert!(same_origin(
            "http://127.0.0.1:8080/page",
            "http",
            "127.0.0.1",
            8080
        ));
        assert!(!same_origin(
            "https://play.google.com/console/developers",
            "https",
            "payments.google.com",
            0
        ));
        assert!(!same_origin(
            "http://127.0.0.1:8080/page",
            "http",
            "127.0.0.1",
            9090
        ));
        assert!(!same_origin(
            "https://play.google.com/console/developers",
            "http",
            "play.google.com",
            0
        ));
        assert!(!same_origin(
            "https://play.google.com/console/developers",
            "",
            "",
            0
        ));
    }
}
