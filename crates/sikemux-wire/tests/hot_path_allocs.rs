use std::alloc::{GlobalAlloc, Layout, System};
use std::borrow::Cow;
use std::cell::Cell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{json, Value};
use sikemux_wire::protocol::{
    compress_frame, decode_grid, decode_input, decode_lines, encode_grid, encode_input,
    encode_lines, AgentGroup, AgentState, AgentStateEvent, AgentStatus, Attention, AttentionKind,
    BuildChannel, BuildIdentity, ChatAttachment, ChatInfo, ChatStart, ChatState, Event,
    FrameCompression, HostRegistration, PermissionChoices, PermissionMode, RemoteStatus, Response,
    ServerMessage, COMPRESS_THRESHOLD,
};

struct CountingAlloc;

static ACTIVE: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

#[inline]
fn record_alloc() {
    if ACTIVE.load(Ordering::Relaxed) != 0 {
        let _ = COUNTING.try_with(|flag| {
            if flag.get() {
                let _ = ALLOCS.try_with(|count| count.set(count.get() + 1));
            }
        });
    }
}

// SAFETY: Delegates directly to `std::alloc::System` with per-thread accounting.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record_alloc();
        // SAFETY: Forwarded unchanged to the system allocator.
        unsafe { System.alloc(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record_alloc();
        // SAFETY: Forwarded unchanged to the system allocator.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: Forwarded unchanged to the system allocator.
        unsafe { System.dealloc(ptr, layout) }
    }
}

struct CountGuard;

impl Drop for CountGuard {
    fn drop(&mut self) {
        let _ = COUNTING.try_with(|flag| flag.set(false));
        ACTIVE.fetch_sub(1, Ordering::SeqCst);
    }
}

fn count_allocs<T>(f: impl FnOnce() -> T) -> (T, usize) {
    ALLOCS.with(|count| count.set(0));
    ACTIVE.fetch_add(1, Ordering::SeqCst);
    COUNTING.with(|flag| flag.set(true));
    let guard = CountGuard;
    let result = f();
    drop(guard);
    (result, ALLOCS.with(Cell::get))
}

#[test]
fn warm_binary_frame_decode_and_compress_passthrough_is_zero_alloc() {
    let grid_wire = encode_grid(7, b"grid-frame-bytes");
    let input_wire = encode_input(42, 9, b"ls -la\r");
    let lines_wire = encode_lines(99, b"history-page-bytes");
    let grid_payload = grid_wire.get(5..).unwrap_or_default();
    let input_payload = input_wire.get(5..).unwrap_or_default();
    let lines_payload = lines_wire.get(5..).unwrap_or_default();
    assert!(grid_payload.len() < COMPRESS_THRESHOLD);

    let (checked, allocs) = count_allocs(|| {
        let mut ok = 0usize;
        for _ in 0..32 {
            if let Some((stream, body)) = decode_grid(grid_payload) {
                if stream == 7 && body == b"grid-frame-bytes" {
                    ok += 1;
                }
            }
            if let Some((req, sid, body)) = decode_input(input_payload) {
                if req == 42 && sid == 9 && body == b"ls -la\r" {
                    ok += 1;
                }
            }
            if let Some((req, body)) = decode_lines(lines_payload) {
                if req == 99 && body == b"history-page-bytes" {
                    ok += 1;
                }
            }
            if matches!(
                compress_frame(FrameCompression::None, &grid_wire),
                Cow::Borrowed(_)
            ) {
                ok += 1;
            }
            if matches!(
                compress_frame(FrameCompression::Deflate, &grid_wire),
                Cow::Borrowed(_)
            ) {
                ok += 1;
            }
        }
        ok
    });

    assert_eq!(checked, 32 * 5);
    assert_eq!(
        allocs, 0,
        "binary frame decode and uncompressed/sub-threshold compress_frame must perform 0 heap allocations"
    );
}

#[test]
fn boxed_wire_variants_preserve_flat_json_shape() {
    let agent_state = Event::AgentState(Box::new(AgentStateEvent {
        agent_id: "a1".into(),
        state: AgentState::Working,
        sequence: 3,
        source: "chat".into(),
        confidence: "high".into(),
        reason: "running".into(),
        matched_rule: None,
    }));
    let encoded = serde_json::to_value(&agent_state);
    assert!(encoded.is_ok());
    if let Ok(val) = encoded {
        assert_eq!(val.get("kind"), Some(&json!("agentState")));
        assert_eq!(val.get("agentId"), Some(&json!("a1")));
        assert!(serde_json::from_value::<Event>(val).is_ok());
    }

    let remote = Event::Remote {
        status: Box::new(RemoteStatus {
            enabled: false,
            core_id: "core-1".into(),
            addresses: Vec::new(),
            devices: Vec::new(),
            connected: Vec::new(),
            pending: Vec::new(),
            owner: None,
            account: None,
            update_required: None,
            notifications: Vec::new(),
            require_approval: false,
            tailnet_only: false,
            held: None,
        }),
    };
    let encoded = serde_json::to_value(&remote);
    assert!(encoded.is_ok());
    if let Ok(val) = encoded {
        assert_eq!(val.get("kind"), Some(&json!("remote")));
        assert!(val.get("status").is_some_and(Value::is_object));
        assert!(serde_json::from_value::<Event>(val).is_ok());
    }

    let attention = Event::Attention {
        attention: Box::new(Attention {
            id: "att-1".into(),
            kind: AttentionKind::Permission,
            agent_id: "a1".into(),
            provider: "claude".into(),
            cwd: PathBuf::from("/tmp"),
            request: json!({ "tool": "bash" }),
            at: 1,
            choices: PermissionChoices::default(),
        }),
    };
    let encoded = serde_json::to_value(&attention);
    assert!(encoded.is_ok());
    if let Ok(val) = encoded {
        assert_eq!(val.get("kind"), Some(&json!("attention")));
        assert!(val.get("attention").is_some_and(Value::is_object));
        assert!(serde_json::from_value::<Event>(val).is_ok());
    }

    let begun = Event::ChatBegun {
        chat: Box::new(ChatInfo {
            agent_id: "a1".into(),
            name: None,
            provider: "claude".into(),
            title: None,
            cwd: PathBuf::from("/tmp"),
            session_id: None,
            state: ChatState::Ready,
            running: false,
            pending_permissions: Vec::new(),
            subagents: 0,
            tasks: 0,
            reconnecting: None,
            started_by: None,
            launcher: None,
            permission_mode: PermissionMode::WorkspaceWrite,
            model: None,
            model_provider: None,
            effort: None,
            unread: false,
            active_at: None,
            group: AgentGroup::Idle,
            status: AgentStatus::Idle,
            next_trigger: None,
            called_at: None,
            attention_rank: 0,
        }),
    };
    let encoded = serde_json::to_value(&begun);
    assert!(encoded.is_ok());
    if let Ok(val) = encoded {
        assert_eq!(val.get("kind"), Some(&json!("chatBegun")));
        assert!(val.get("chat").is_some_and(Value::is_object));
        assert!(serde_json::from_value::<Event>(val).is_ok());
    }

    let hello = ServerMessage::HelloAck {
        protocol: "sikemux".into(),
        version: 1,
        pid: 123,
        build: Box::new(BuildIdentity {
            version: "0.6.2".into(),
            commit: "abc".into(),
            built_at: 1,
            source: "dev".into(),
        }),
        compress: None,
    };
    let encoded = serde_json::to_value(&hello);
    assert!(encoded.is_ok());
    if let Ok(val) = encoded {
        assert_eq!(val.get("type"), Some(&json!("helloAck")));
        assert!(val.get("build").is_some_and(Value::is_object));
        assert!(serde_json::from_value::<ServerMessage>(val).is_ok());
    }

    let responses = [
        Response::ChatStarted {
            start: Box::new(ChatStart {
                session_id: "s1".into(),
                capabilities: Value::Null,
                setup: Value::Null,
            }),
        },
        Response::ChatAttached {
            attachment: Box::new(ChatAttachment::Missing),
        },
        Response::ChatBegun {
            agent_id: "a1".into(),
            start: Box::new(ChatStart {
                session_id: "s1".into(),
                capabilities: Value::Null,
                setup: Value::Null,
            }),
        },
        Response::Registration {
            registration: Box::new(HostRegistration {
                key: "k".into(),
                name: "n".into(),
                channel: BuildChannel::Dev,
                signature: "sig".into(),
            }),
        },
    ];
    for response in responses {
        let encoded = serde_json::to_value(&response);
        assert!(encoded.is_ok());
        if let Ok(val) = encoded {
            assert!(serde_json::from_value::<Response>(val).is_ok());
        }
    }
}
