use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::json;
use sikemux_fold::{ChatEventKind, Fold, PreparedQuery, Query};
use sikemux_wire::protocol::PermissionMode;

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
fn warm_prepared_query_prefilter_is_zero_alloc() {
    let queries = [
        PreparedQuery::new(&Query {
            text: "sikemux-grid".into(),
            match_case: false,
            whole_word: false,
        }),
        PreparedQuery::new(&Query {
            text: "FrameWriter".into(),
            match_case: true,
            whole_word: true,
        }),
    ];
    let samples = [
        "The **hot path** in `crates/sikemux-grid` avoids allocations per frame.",
        "Regular markdown paragraph without any target token at all.",
        "```rust\nlet mut writer = FrameWriter::new();\n```",
        "Another neutral line describing layout invariants and compile-time size checks.",
    ];

    let (hits, allocs) = count_allocs(|| {
        let mut hits = 0usize;
        for _ in 0..25 {
            for query in &queries {
                for sample in samples {
                    if query.might_match_markdown(sample) {
                        hits += 1;
                    }
                }
            }
        }
        hits
    });

    // Zero-false-negative pre-filter matches at least the 2 true hits per pass
    // while rejecting non-matching samples without allocating.
    assert!(
        (50..200).contains(&hits),
        "unexpected prefilter hit count: {hits}"
    );
    assert_eq!(
        allocs, 0,
        "PreparedQuery::might_match_markdown pre-filter must perform 0 heap allocations"
    );
}

#[test]
fn warm_streaming_session_update_is_zero_alloc() {
    let mut fold = Fold::new(PermissionMode::WorkspaceWrite);
    let ready = json!({ "sessionId": "s1" });
    fold.apply(1, ChatEventKind::Ready, &ready, 1_000);
    let start = json!({ "at": 1_010 });
    fold.apply(2, ChatEventKind::TurnStarted, &start, 1_010);

    // Seed an assistant message with a large initial chunk so the text String's
    // backing buffer has spare capacity, then apply incremental streamed chunks.
    let seed_text = "x".repeat(4096);
    let seed = json!({
        "sessionId": "s1",
        "update": {
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": seed_text }
        }
    });
    fold.apply(3, ChatEventKind::SessionUpdate, &seed, 1_020);
    // Flush once so the initial `touched` entry is populated on the next warm batch,
    // then push one warm chunk so `touched` already holds the open row id.
    let _ = fold.flush();

    let chunk = json!({
        "sessionId": "s1",
        "update": {
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": " token" }
        }
    });
    fold.apply(4, ChatEventKind::SessionUpdate, &chunk, 1_030);

    let ((), allocs) = count_allocs(|| {
        for step in 0..20u64 {
            fold.apply(
                5 + step,
                ChatEventKind::SessionUpdate,
                &chunk,
                1_040 + step * 16,
            );
        }
    });
    assert_eq!(
        allocs, 0,
        "warm streaming SessionUpdate into an open assistant row must perform 0 heap allocations"
    );
}
