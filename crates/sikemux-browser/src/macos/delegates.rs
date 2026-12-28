//! What WebKit tells a tab as it navigates and downloads.

use super::*;

pub(super) struct TabNavigationDelegateIvars {
    tab_id: String,
    events: Arc<dyn TabEvents>,
    download: Retained<TabDownloadDelegate>,
    pending_drop: PendingFileDrop,
}

define_class!(
    /// Decides where the page may go and hears how each top-level load goes.
    // SAFETY: a plain NSObject subclass that adds no dealloc and is only used on the
    // main thread.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TabNavigationDelegateIvars]
    pub(super) struct TabNavigationDelegate;

    // SAFETY: every NSObject subclass already conforms to NSObjectProtocol.
    unsafe impl NSObjectProtocol for TabNavigationDelegate {}

    // SAFETY: each method below has the signature WebKit declares for its selector, and
    // WebKit calls them on the main thread with a live webview and arguments.
    unsafe impl WKNavigationDelegate for TabNavigationDelegate {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        unsafe fn decide(
            &self,
            _webview: &WKWebView,
            action: &WKNavigationAction,
            handler: &block2::DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            // SAFETY: main thread, and WebKit keeps `action` alive for the callback.
            let (download, main_frame, file_path, url) = unsafe {
                let request = action.request();
                let ns_url = request.URL();
                let main_frame = match action.targetFrame() {
                    Some(frame) => frame.isMainFrame(),
                    None => true,
                };
                let file_path = ns_url.as_deref().and_then(file_path_of);
                let url = ns_url
                    .and_then(|url| url.absoluteString())
                    .map(|url| url.to_string())
                    .unwrap_or_default();
                (action.shouldPerformDownload(), main_frame, file_path, url)
            };
            if main_frame {
                if let Some(paths) = file_path
                    .as_deref()
                    .and_then(|path| self.ivars().pending_drop.take_matching(path))
                {
                    self.ivars().events.dropped_files(paths);
                    handler.call((WKNavigationActionPolicy::Cancel,));
                    return;
                }
            }
            let policy = navigation_action_policy(self.ivars().events.may_load(&url), download);
            handler.call((policy,));
        }

        #[unsafe(method(webView:didStartProvisionalNavigation:))]
        unsafe fn started(&self, webview: &WKWebView, navigation: Option<&WKNavigation>) {
            scripts::abort_for_navigation(view_key(webview));
            let events = &self.ivars().events;
            events.health(None);
            events.document(DocumentEvent::Started {
                navigation: navigation_id(navigation),
                url: address_of(webview),
            });
        }

        #[unsafe(method(webView:decidePolicyForNavigationResponse:decisionHandler:))]
        unsafe fn responded(
            &self,
            _webview: &WKWebView,
            response: &WKNavigationResponse,
            handler: &block2::DynBlock<dyn Fn(WKNavigationResponsePolicy)>,
        ) {
            // SAFETY: main thread, and WebKit keeps `response` alive for the callback.
            if unsafe { response.isForMainFrame() } {
                // SAFETY: same live response, same thread.
                let answer = unsafe { response.response() };
                let status = answer
                    .downcast_ref::<objc2_foundation::NSHTTPURLResponse>()
                    .and_then(|http| u16::try_from(http.statusCode()).ok());
                self.ivars().events.document(DocumentEvent::Responded {
                    url: answer
                        .URL()
                        .and_then(|url| url.absoluteString())
                        .map(|url| url.to_string())
                        .unwrap_or_default(),
                    status,
                    mime_type: answer
                        .MIMEType()
                        .map(|mime| mime.to_string())
                        .unwrap_or_default(),
                });
            }
            // SAFETY: same live response, same thread.
            let policy = if unsafe { response.canShowMIMEType() } {
                WKNavigationResponsePolicy::Allow
            } else {
                WKNavigationResponsePolicy::Download
            };
            handler.call((policy,));
        }

        #[unsafe(method(webView:didCommitNavigation:))]
        unsafe fn committed(&self, webview: &WKWebView, _navigation: Option<&WKNavigation>) {
            scripts::abort_for_navigation(view_key(webview));
            self.ivars().events.loaded(page_load(webview, true));
        }

        #[unsafe(method(webView:didFinishNavigation:))]
        unsafe fn finished(&self, webview: &WKWebView, navigation: Option<&WKNavigation>) {
            let events = &self.ivars().events;
            events.document(DocumentEvent::Finished {
                navigation: navigation_id(navigation),
            });
            events.loaded(page_load(webview, false));
        }

        #[unsafe(method(webView:navigationAction:didBecomeDownload:))]
        unsafe fn action_downloads(
            &self,
            _webview: &WKWebView,
            _action: &WKNavigationAction,
            download: &WKDownload,
        ) {
            // SAFETY: main thread; the tab keeps the download delegate alive.
            unsafe {
                download.setDelegate(Some(ProtocolObject::from_ref(&*self.ivars().download)))
            };
        }

        #[unsafe(method(webView:navigationResponse:didBecomeDownload:))]
        unsafe fn response_downloads(
            &self,
            _webview: &WKWebView,
            _response: &WKNavigationResponse,
            download: &WKDownload,
        ) {
            // SAFETY: as above.
            unsafe {
                download.setDelegate(Some(ProtocolObject::from_ref(&*self.ivars().download)))
            };
        }

        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        unsafe fn crashed(&self, webview: &WKWebView) {
            scripts::abort_for_crash(view_key(webview));
            self.ivars().events.health(Some(TabStall::Crashed));
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        unsafe fn failed_before_commit(
            &self,
            webview: &WKWebView,
            navigation: Option<&WKNavigation>,
            error: &NSError,
        ) {
            self.ivars().events.document(DocumentEvent::Failed {
                navigation: navigation_id(navigation),
                url: failing_url(error, webview),
                error: load_error(error),
                provisional: true,
            });
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        unsafe fn failed(
            &self,
            webview: &WKWebView,
            navigation: Option<&WKNavigation>,
            error: &NSError,
        ) {
            self.ivars().events.document(DocumentEvent::Failed {
                navigation: navigation_id(navigation),
                url: failing_url(error, webview),
                error: load_error(error),
                provisional: false,
            });
        }

        #[unsafe(method(webView:didReceiveAuthenticationChallenge:completionHandler:))]
        unsafe fn authentication_challenge(
            &self,
            _webview: &WKWebView,
            challenge: &NSURLAuthenticationChallenge,
            handler: &block2::DynBlock<
                dyn Fn(NSURLSessionAuthChallengeDisposition, *mut NSURLCredential),
            >,
        ) {
            dialogs::handle_auth_challenge(
                &self.ivars().tab_id,
                &self.ivars().events,
                challenge,
                handler,
            );
        }
    }
);

impl TabNavigationDelegate {
    pub(super) fn new(
        mtm: MainThreadMarker,
        tab_id: String,
        events: Arc<dyn TabEvents>,
        download: Retained<TabDownloadDelegate>,
        pending_drop: PendingFileDrop,
    ) -> Retained<Self> {
        let delegate = mtm
            .alloc::<TabNavigationDelegate>()
            .set_ivars(TabNavigationDelegateIvars {
                tab_id,
                events,
                download,
                pending_drop,
            });
        // SAFETY: `delegate` is freshly allocated with its ivars set, and NSObject's `init`
        // takes nothing and returns that same object.
        unsafe { msg_send![super(delegate), init] }
    }
}

pub(super) struct TabDownloadDelegateIvars {
    events: Arc<dyn TabEvents>,
}

define_class!(
    /// Asks where each file a page saves goes, and says when it is done.
    // SAFETY: a plain NSObject subclass that adds no dealloc and is only used on the
    // main thread.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TabDownloadDelegateIvars]
    pub(super) struct TabDownloadDelegate;

    // SAFETY: every NSObject subclass already conforms to NSObjectProtocol.
    unsafe impl NSObjectProtocol for TabDownloadDelegate {}

    // SAFETY: each method below has the signature WebKit declares for its selector, and
    // WebKit calls them on the main thread with a live download.
    unsafe impl WKDownloadDelegate for TabDownloadDelegate {
        #[unsafe(method(download:decideDestinationUsingResponse:suggestedFilename:completionHandler:))]
        unsafe fn destination(
            &self,
            download: &WKDownload,
            _response: &NSURLResponse,
            suggested: &NSString,
            handler: &block2::DynBlock<dyn Fn(*mut NSURL)>,
        ) {
            let suggested = std::path::PathBuf::from(suggested.to_string());
            match self
                .ivars()
                .events
                .download_started(download_address(download), &suggested)
            {
                Some(path) => {
                    let file = NSURL::fileURLWithPath_isDirectory(
                        &NSString::from_str(&path.to_string_lossy()),
                        false,
                    );
                    handler.call((Retained::as_ptr(&file) as *mut NSURL,));
                }
                None => handler.call((std::ptr::null_mut(),)),
            }
        }

        #[unsafe(method(downloadDidFinish:))]
        unsafe fn finished(&self, download: &WKDownload) {
            self.ivars()
                .events
                .download_finished(download_address(download), true);
        }

        #[unsafe(method(download:didFailWithError:resumeData:))]
        unsafe fn failed(&self, download: &WKDownload, _error: &NSError, _resume: Option<&NSData>) {
            self.ivars()
                .events
                .download_finished(download_address(download), false);
        }
    }
);

impl TabDownloadDelegate {
    pub(super) fn new(mtm: MainThreadMarker, events: Arc<dyn TabEvents>) -> Retained<Self> {
        let delegate = mtm
            .alloc::<TabDownloadDelegate>()
            .set_ivars(TabDownloadDelegateIvars { events });
        // SAFETY: `delegate` is freshly allocated with its ivars set, and NSObject's `init`
        // takes nothing and returns that same object.
        unsafe { msg_send![super(delegate), init] }
    }
}

pub(super) fn download_address(download: &WKDownload) -> String {
    // SAFETY: main thread, and WebKit keeps `download` alive for the callback.
    unsafe { download.originalRequest() }
        .and_then(|request| request.URL())
        .and_then(|url| url.absoluteString())
        .map(|url| url.to_string())
        .unwrap_or_default()
}

pub(super) fn address_of(webview: &WKWebView) -> String {
    // SAFETY: main thread, and WebKit keeps `webview` alive for the callback.
    unsafe { webview.URL() }
        .and_then(|url| url.absoluteString())
        .map(|url| url.to_string())
        .unwrap_or_default()
}

pub(super) fn page_load(webview: &WKWebView, started: bool) -> PageLoad {
    let (can_go_back, can_go_forward) = history_state(webview);
    PageLoad {
        started,
        url: address_of(webview),
        can_go_back,
        can_go_forward,
    }
}

pub(super) fn navigation_id(navigation: Option<&WKNavigation>) -> usize {
    navigation.map_or(0, |navigation| navigation as *const WKNavigation as usize)
}

pub(super) fn failing_url(error: &NSError, webview: &WKWebView) -> Option<String> {
    let info = error.userInfo();
    for key in [
        "NSErrorFailingURLStringKey",
        "NSURLErrorFailingURLStringErrorKey",
    ] {
        if let Some(value) = info.objectForKey(&NSString::from_str(key)) {
            if let Some(text) = value.downcast_ref::<NSString>() {
                let s = text.to_string();
                if !s.is_empty() {
                    return Some(s);
                }
            }
        }
    }
    if let Some(value) = info.objectForKey(&NSString::from_str("NSErrorFailingURLKey")) {
        if let Some(url) = value.downcast_ref::<NSURL>() {
            if let Some(text) = url.absoluteString() {
                let s = text.to_string();
                if !s.is_empty() {
                    return Some(s);
                }
            }
        }
    }
    let current = address_of(webview);
    (!current.is_empty() && current != crate::BLANK_URL).then_some(current)
}

/// WebKit's description of why a load failed, with its code, since the same
/// words cover several causes. A load stopped for another is only "cancelled".
pub(super) fn load_error(error: &NSError) -> String {
    let (domain, code) = (error.domain().to_string(), error.code());
    if domain == "NSURLErrorDomain" && code == -999 {
        return "cancelled".into();
    }
    format!("{} ({domain} {code})", error.localizedDescription())
}

fn navigation_action_policy(may_load: bool, download: bool) -> WKNavigationActionPolicy {
    if !may_load {
        WKNavigationActionPolicy::Cancel
    } else if download {
        WKNavigationActionPolicy::Download
    } else {
        WKNavigationActionPolicy::Allow
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_action_policy_blocks_disallowed_downloads() {
        assert_eq!(
            navigation_action_policy(false, true),
            WKNavigationActionPolicy::Cancel
        );
        assert_eq!(
            navigation_action_policy(false, false),
            WKNavigationActionPolicy::Cancel
        );
        assert_eq!(
            navigation_action_policy(true, true),
            WKNavigationActionPolicy::Download
        );
        assert_eq!(
            navigation_action_policy(true, false),
            WKNavigationActionPolicy::Allow
        );
    }
}
