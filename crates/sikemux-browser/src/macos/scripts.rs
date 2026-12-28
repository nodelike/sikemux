//! Scripts a tab runs in its page, and how their answers come back. WebKit
//! crashed the app on macOS 26 while describing a failed script to a completion
//! handler, so no script is given one: each posts its answer to a message
//! handler under an id of its own, and a script that never answers is left to
//! its caller's time limit.

use std::cell::RefCell;
use std::collections::HashMap;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{define_class, msg_send, MainThreadMarker, MainThreadOnly};
use objc2_foundation::{NSArray, NSObject, NSObjectProtocol, NSString};
use objc2_web_kit::{
    WKContentWorld, WKScriptMessage, WKScriptMessageHandler, WKUserContentController, WKUserScript,
    WKUserScriptInjectionTime, WKWebView, WKWebViewConfiguration,
};

use super::{view_key, World};

const HANDLER: &str = "sikemuxAnswer";
const READY_HANDLER: &str = "sikemuxReady";
const LOGIN_HANDLER: &str = "sikemuxLogin";
const READY_SCRIPT: &str = "(() => { const h = window.webkit && window.webkit.messageHandlers && \
     window.webkit.messageHandlers.sikemuxReady; if (h) h.postMessage(1); })();";

/// A function posting `[id, value as JSON]` to the answer handler, or `[id]` when the
/// value has no JSON form. WebKit drops a message holding anything else without a word.
const POST: &str = "((handler, stringify) => { const post = handler.postMessage.bind(handler); \
     return (id, value) => { let json; try { json = stringify(value); } catch {} \
     post(typeof json === \"string\" ? [id, json] : [id]); }; })\
     (window.webkit.messageHandlers.sikemuxAnswer, JSON.stringify)";

/// The page's own scripts can replace anything a later script would reach
/// for, so each document gets the poster before they run, on a global they
/// can neither change nor shadow.
const PAGE_POSTER: &str = "__sikemuxAnswer";

thread_local! {
    static ANSWERS: RefCell<Option<Retained<Answers>>> = const { RefCell::new(None) };
    static READY: RefCell<Option<Retained<DocumentReady>>> = const { RefCell::new(None) };
    static LOGIN: RefCell<Option<Retained<LoginMessage>>> = const { RefCell::new(None) };
    static WAITING: RefCell<HashMap<String, Waiting>> = RefCell::new(HashMap::new());
    /// WebKit tears a named world down once nothing holds it, and the element
    /// numbers the agent was given go with it.
    static HELPER_WORLD: RefCell<Option<Retained<WKContentWorld>>> = const { RefCell::new(None) };
}

/// What to do with a script's value as JSON, or why the script was aborted before answering.
type Answered = Box<dyn FnOnce(Result<Option<String>, String>)>;

struct Waiting {
    view: usize,
    answered: Answered,
}

define_class!(
    // SAFETY: a plain NSObject subclass that adds no dealloc and is only used on the
    // main thread.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct Answers;

    // SAFETY: every NSObject subclass already conforms to NSObjectProtocol.
    unsafe impl NSObjectProtocol for Answers {}

    // SAFETY: the method has the signature WebKit declares, and WebKit calls it on the
    // main thread with the script's message.
    unsafe impl WKScriptMessageHandler for Answers {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn received(&self, _controller: &WKUserContentController, message: &WKScriptMessage) {
            // SAFETY: main thread, and WebKit keeps `message` alive for the call.
            let body = unsafe { message.body() };
            let Some(parts) = body.downcast_ref::<NSArray>() else {
                return;
            };
            let Some(id) = (parts.count() > 0)
                .then(|| parts.objectAtIndex(0))
                .and_then(|id| id.downcast::<NSString>().ok())
            else {
                return;
            };
            let json = (parts.count() > 1)
                .then(|| parts.objectAtIndex(1))
                .and_then(|json| json.downcast::<NSString>().ok())
                .map(|json| json.to_string());
            let waiting = WAITING.with(|waiting| waiting.borrow_mut().remove(&id.to_string()));
            if let Some(waiting) = waiting {
                (waiting.answered)(Ok(json));
            }
        }
    }
);

impl Answers {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let answers = mtm.alloc::<Answers>().set_ivars(());
        // SAFETY: NSObject's `init` takes nothing and returns the object it was sent to.
        unsafe { msg_send![super(answers), init] }
    }
}

fn answers(mtm: MainThreadMarker) -> Retained<Answers> {
    ANSWERS.with(|slot| {
        slot.borrow_mut()
            .get_or_insert_with(|| Answers::new(mtm))
            .clone()
    })
}

define_class!(
    // SAFETY: a plain NSObject subclass that adds no dealloc and is only used on the
    // main thread.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct DocumentReady;

    // SAFETY: every NSObject subclass already conforms to NSObjectProtocol.
    unsafe impl NSObjectProtocol for DocumentReady {}

    // SAFETY: the method has the signature WebKit declares, and WebKit calls it on the
    // main thread when the main frame finishes parsing its document.
    unsafe impl WKScriptMessageHandler for DocumentReady {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn received(&self, _controller: &WKUserContentController, message: &WKScriptMessage) {
            // SAFETY: main thread, and WebKit keeps `message` alive for the call.
            let Some(webview) = (unsafe { message.webView() }) else {
                return;
            };
            if let Some(events) = super::events_for_view(&webview) {
                events.document(crate::DocumentEvent::Ready);
            }
        }
    }
);

impl DocumentReady {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let ready = mtm.alloc::<DocumentReady>().set_ivars(());
        // SAFETY: NSObject's `init` takes nothing and returns the object it was sent to.
        unsafe { msg_send![super(ready), init] }
    }
}

fn ready_handler(mtm: MainThreadMarker) -> Retained<DocumentReady> {
    READY.with(|slot| {
        slot.borrow_mut()
            .get_or_insert_with(|| DocumentReady::new(mtm))
            .clone()
    })
}

define_class!(
    // SAFETY: a plain NSObject subclass that adds no dealloc and is only used on the
    // main thread.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct LoginMessage;

    // SAFETY: every NSObject subclass already conforms to NSObjectProtocol.
    unsafe impl NSObjectProtocol for LoginMessage {}

    // SAFETY: the method has the signature WebKit declares, and WebKit calls it on the
    // main thread with the isolated helper world's login-capture message.
    unsafe impl WKScriptMessageHandler for LoginMessage {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn received(&self, _controller: &WKUserContentController, message: &WKScriptMessage) {
            // SAFETY: main thread, and WebKit keeps `message` alive for the call.
            let (webview, body, frame_url, is_main_frame, is_private) = unsafe {
                let Some(webview) = message.webView() else {
                    return;
                };
                let body = message.body();
                let Some(payload) = body.downcast_ref::<NSString>() else {
                    return;
                };
                let frame = message.frameInfo();
                let is_main_frame = frame.isMainFrame();
                let req_url = frame
                    .request()
                    .URL()
                    .and_then(|url| url.absoluteString())
                    .map(|url| url.to_string())
                    .unwrap_or_default();
                let frame_url = if req_url.starts_with("https://") || req_url.starts_with("http://")
                {
                    req_url
                } else {
                    let origin = frame.securityOrigin();
                    let proto = origin.protocol().to_string();
                    let host = origin.host().to_string();
                    if matches!(proto.as_str(), "https" | "http") && !host.is_empty() {
                        format!("{proto}://{host}/")
                    } else {
                        req_url
                    }
                };
                let is_private = !webview.configuration().websiteDataStore().isPersistent();
                (
                    webview,
                    zeroize::Zeroizing::new(payload.to_string()),
                    frame_url,
                    is_main_frame,
                    is_private,
                )
            };
            if let Some(events) = super::events_for_view(&webview) {
                events.login_message(frame_url, is_main_frame, is_private, body);
            }
        }
    }
);

impl LoginMessage {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let handler = mtm.alloc::<LoginMessage>().set_ivars(());
        // SAFETY: NSObject's `init` takes nothing and returns the object it was sent to.
        unsafe { msg_send![super(handler), init] }
    }
}

fn login_handler(mtm: MainThreadMarker) -> Retained<LoginMessage> {
    LOGIN.with(|slot| {
        slot.borrow_mut()
            .get_or_insert_with(|| LoginMessage::new(mtm))
            .clone()
    })
}

fn helper_world(mtm: MainThreadMarker) -> Retained<WKContentWorld> {
    HELPER_WORLD.with(|slot| {
        slot.borrow_mut()
            // SAFETY: main thread, as `mtm` proves; HELPER_WORLD keeps the world alive.
            .get_or_insert_with(|| unsafe {
                WKContentWorld::worldWithName(&NSString::from_str("sikemux"), mtm)
            })
            .clone()
    })
}

fn content_world(world: World, mtm: MainThreadMarker) -> Retained<WKContentWorld> {
    match world {
        // SAFETY: main thread, as `mtm` proves.
        World::Page => unsafe { WKContentWorld::pageWorld(mtm) },
        World::Helper => helper_world(mtm),
    }
}

/// Lets scripts in pages made with `configuration` answer, from either world. A page
/// another page opens is made with a copy that shares this one's handlers.
pub(super) fn listen(configuration: &WKWebViewConfiguration, mtm: MainThreadMarker) {
    let source = format!("Object.defineProperty(window, \"{PAGE_POSTER}\", {{ value: {POST} }});");
    // SAFETY: main thread, as `mtm` proves; the configuration is fresh and only ours, and
    // ANSWERS lives as long as the thread, so the controller's strong hold on it is safe.
    unsafe {
        let controller = configuration.userContentController();
        let script = WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
            WKUserScript::alloc(mtm),
            &NSString::from_str(&source),
            WKUserScriptInjectionTime::AtDocumentStart,
            true,
        );
        controller.addUserScript(&script);
        let helper_world = helper_world(mtm);
        let helper = WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
            WKUserScript::alloc(mtm),
            &NSString::from_str(crate::PAGE_SCRIPT),
            WKUserScriptInjectionTime::AtDocumentStart,
            true,
            &helper_world,
        );
        controller.addUserScript(&helper);
        let ready_script =
            WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
                WKUserScript::alloc(mtm),
                &NSString::from_str(READY_SCRIPT),
                WKUserScriptInjectionTime::AtDocumentEnd,
                true,
                &helper_world,
            );
        controller.addUserScript(&ready_script);
        let login_script =
            WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
                WKUserScript::alloc(mtm),
                &NSString::from_str(crate::LOGIN_SCRIPT),
                WKUserScriptInjectionTime::AtDocumentStart,
                false,
                &helper_world,
            );
        controller.addUserScript(&login_script);
        let answers = answers(mtm);
        for world in [World::Page, World::Helper] {
            controller.addScriptMessageHandler_contentWorld_name(
                ProtocolObject::from_ref(&*answers),
                &content_world(world, mtm),
                &NSString::from_str(HANDLER),
            );
        }
        let ready = ready_handler(mtm);
        controller.addScriptMessageHandler_contentWorld_name(
            ProtocolObject::from_ref(&*ready),
            &helper_world,
            &NSString::from_str(READY_HANDLER),
        );
        let login = login_handler(mtm);
        controller.addScriptMessageHandler_contentWorld_name(
            ProtocolObject::from_ref(&*login),
            &helper_world,
            &NSString::from_str(LOGIN_HANDLER),
        );
    }
}

/// Removes every handler and user script installed by [`listen`], breaking `WKUserContentController`'s
/// strong references once the last tab sharing this controller closes.
pub(super) fn unlisten(controller: &WKUserContentController, mtm: MainThreadMarker) {
    // SAFETY: main thread, as `mtm` proves; removing a handler name that is absent is a no-op.
    unsafe {
        let helper_world = helper_world(mtm);
        for world in [World::Page, World::Helper] {
            controller.removeScriptMessageHandlerForName_contentWorld(
                &NSString::from_str(HANDLER),
                &content_world(world, mtm),
            );
        }
        controller.removeScriptMessageHandlerForName_contentWorld(
            &NSString::from_str(READY_HANDLER),
            &helper_world,
        );
        controller.removeScriptMessageHandlerForName_contentWorld(
            &NSString::from_str(LOGIN_HANDLER),
            &helper_world,
        );
        controller.removeAllUserScripts();
    }
}

/// Starts in `world` of the page's main frame the script `source` makes from a poster
/// and an id, which it must answer by calling the poster with that id.
fn start(
    webview: &WKWebView,
    world: World,
    source: impl FnOnce(&str, &str) -> String,
    answered: Answered,
) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let id = uuid::Uuid::new_v4().simple().to_string();
    let poster = match world {
        World::Page => format!("(typeof {PAGE_POSTER} === \"function\" ? {PAGE_POSTER} : {POST})"),
        World::Helper => POST.to_owned(),
    };
    let source = source(&poster, &id);
    WAITING.with(|waiting| {
        waiting.borrow_mut().insert(
            id,
            Waiting {
                view: view_key(webview),
                answered,
            },
        )
    });
    // SAFETY: main thread, as `mtm` proves, and `webview` and the world are alive.
    unsafe {
        webview.evaluateJavaScript_inFrame_inContentWorld_completionHandler(
            &NSString::from_str(&source),
            None,
            &content_world(world, mtm),
            None,
        );
    }
}

/// Lets go of the answers a closed tab's scripts still owed, returning how many were pending.
pub(super) fn forget(view: usize) -> usize {
    WAITING.with(|waiting| {
        let mut waiting = waiting.borrow_mut();
        let before = waiting.len();
        waiting.retain(|_, entry| entry.view != view);
        before - waiting.len()
    })
}

/// Settles pending scripts for `view` immediately when a navigation tears down or replaces its
/// JS context, instead of waiting for the caller's timeout.
pub(super) fn abort_for_navigation(view: usize) {
    abort_view(view, crate::native::EVAL_NAVIGATED);
}

pub(super) fn abort_for_crash(view: usize) {
    abort_view(view, "the tab's page crashed while the script ran");
}

fn abort_view(view: usize, reason: &str) {
    let cancelled: Vec<Waiting> = WAITING.with(|waiting| {
        let mut waiting = waiting.borrow_mut();
        let ids: Vec<String> = waiting
            .iter()
            .filter(|(_, entry)| entry.view == view)
            .map(|(id, _)| id.clone())
            .collect();
        ids.into_iter()
            .filter_map(|id| waiting.remove(&id))
            .collect()
    });
    for entry in cancelled {
        (entry.answered)(Err(reason.to_owned()));
    }
}

/// Runs the expression `script` in the page's own world and hands back its value as
/// JSON, or nothing when it has none or throws.
pub fn evaluate(webview: &WKWebView, script: &str, done: Box<dyn FnOnce(String) + Send>) {
    let source = |post: &str, id: &str| {
        format!(
            "(() => {{ let value; try {{ value = (\n{script}\n); }} catch {{}} \
             {post}(\"{id}\", value); }})();"
        )
    };
    let answered = Box::new(move |result: Result<Option<String>, String>| {
        done(result.ok().flatten().unwrap_or_default());
    });
    start(webview, World::Page, source, answered);
}

/// Runs `body` as the body of an async function in the page, awaiting any
/// promise it returns. The body must return a string; what it throws comes
/// back as the error.
pub fn call_async(
    webview: &WKWebView,
    body: &str,
    world: World,
    done: Box<dyn FnOnce(Result<String, String>) + Send>,
) {
    call_async_inner(webview, body, world, done);
}

pub(super) fn call_helper_main(
    webview: &WKWebView,
    body: &str,
    done: Box<dyn FnOnce(Result<String, String>)>,
) {
    call_async_inner(webview, body, World::Helper, done);
}

pub(super) fn run_in_helper(webview: &WKWebView, source: &str) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    // SAFETY: main thread, as `mtm` proves, and `webview` and the helper world are alive.
    unsafe {
        webview.evaluateJavaScript_inFrame_inContentWorld_completionHandler(
            &NSString::from_str(source),
            None,
            &helper_world(mtm),
            None,
        );
    }
}

fn call_async_inner(
    webview: &WKWebView,
    body: &str,
    world: World,
    done: Box<dyn FnOnce(Result<String, String>)>,
) {
    let source = |post: &str, id: &str| {
        format!(
            "(async () => {{ let answer; \
             try {{ const value = await (async () => {{\n{body}\n}})(); \
             answer = typeof value === \"string\" ? \"o\" + value : \"n\"; }} \
             catch (error) {{ try {{ answer = \"e\" + String((error && error.message) || error); }} \
             catch {{ answer = \"ethe script threw\"; }} }} \
             {post}(\"{id}\", answer); }})();"
        )
    };
    let answered = Box::new(move |result: Result<Option<String>, String>| {
        let json = match result {
            Ok(json) => json,
            Err(error) => return done(Err(error)),
        };
        let answer = json
            .and_then(|json| serde_json::from_str::<String>(&json).ok())
            .unwrap_or_default();
        done(match answer.split_at_checked(1) {
            Some(("o", text)) => Ok(text.to_owned()),
            Some(("e", message)) => Err(message.to_owned()),
            _ => Err("the script returned nothing readable".into()),
        });
    });
    start(webview, world, source, answered);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn navigation_immediately_settles_pending_evals_for_that_view_only() {
        let navigated_result = Arc::new(Mutex::new(None));
        let other_result = Arc::new(Mutex::new(None));
        let nav_slot = Arc::clone(&navigated_result);
        let other_slot = Arc::clone(&other_result);

        WAITING.with(|waiting| {
            let mut waiting = waiting.borrow_mut();
            waiting.insert(
                "eval-nav".into(),
                Waiting {
                    view: 101,
                    answered: Box::new(move |res| *nav_slot.lock().unwrap() = Some(res)),
                },
            );
            waiting.insert(
                "eval-other".into(),
                Waiting {
                    view: 202,
                    answered: Box::new(move |res| *other_slot.lock().unwrap() = Some(res)),
                },
            );
        });

        abort_for_navigation(101);

        assert_eq!(
            *navigated_result.lock().unwrap(),
            Some(Err(crate::native::EVAL_NAVIGATED.to_owned()))
        );
        assert_eq!(*other_result.lock().unwrap(), None);

        forget(202);
    }
}
