use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

use sikemux_grid::{decode_frame, TerminalColors};
use sikemux_pty::screen::Screen;
use sikemux_pty::terminal::{Terminal, View};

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
fn warm_terminal_process_and_frame_into_is_zero_alloc() {
    let colors = TerminalColors::default();
    let mut term = Terminal::new(24, 80);
    let mut view = View::default();
    let mut out = Vec::with_capacity(8192);

    // Warm up on alternate screen with styled rows and a scroll so every scratch
    // buffer (`writer`, `text`, `old`, `rows`, `out`) reaches steady-state capacity.
    let _ = term.process(b"\x1b[?1049h", &colors);
    for row in 1..=24 {
        let line = format!("\x1b[{row};1H\x1b[32mline {row:02}\x1b[0m steady payload\x1b[K");
        let _ = term.process(line.as_bytes(), &colors);
    }
    assert!(term.frame_into(&mut view, &mut out));
    // Trigger one scroll + copy frame during warmup so `old` HashMap and `writer` are sized.
    let _ = term.process(
        b"\x1b[1S\x1b[24;1H\x1b[32mscrolled warmup\x1b[0m\x1b[K",
        &colors,
    );
    assert!(term.frame_into(&mut view, &mut out));

    let updates: [&[u8]; 4] = [
        b"\x1b[2;1H\x1b[32mstatus: running 0001\x1b[0m\x1b[K",
        b"\x1b[3;1H\x1b[32mstatus: running 0002\x1b[0m\x1b[K",
        b"\x1b[1S\x1b[24;1H\x1b[32mstatus: scrolled 0003\x1b[0m\x1b[K",
        b"\x1b[10;1H\x1b[K\x1b[11;1H\x1b[K",
    ];

    let (emitted, allocs) = count_allocs(|| {
        let mut count = 0usize;
        for _ in 0..5 {
            for chunk in updates {
                let _ = term.process(chunk, &colors);
                if term.frame_into(&mut view, &mut out) {
                    count += 1;
                }
            }
        }
        count
    });

    assert_eq!(emitted, 20);
    assert_eq!(
        allocs, 0,
        "steady-state Terminal::process + frame_into (including scroll/copy/clear) must perform 0 heap allocations"
    );
    assert!(decode_frame(&out).is_some());
}

#[test]
fn warm_screen_process_is_zero_alloc() {
    let colors = TerminalColors::default();
    let mut screen = Screen::new(24, 80, false);
    let _ = screen.process(b"\x1b[?1049h\x1b[1;1Hwarm line", &colors);

    let ((), allocs) = count_allocs(|| {
        for _ in 0..20 {
            let _ = screen.process(b"\x1b[1;1Hwarm steady frame\x1b[K", &colors);
        }
    });
    assert_eq!(
        allocs, 0,
        "steady-state Screen::process must perform 0 heap allocations"
    );
}

#[test]
fn frame_into_matches_owning_frame_byte_for_byte() {
    let colors = TerminalColors::default();
    let mut a = Terminal::new(24, 80);
    let mut b = Terminal::new(24, 80);
    let mut view_a = View::default();
    let mut view_b = View::default();
    let mut buf = Vec::new();

    let script: [&[u8]; 4] = [
        b"alpha\r\nbeta\r\ngamma\r\n",
        b"\x1b[1;1H\x1b[1;34mheader\x1b[0m\x1b[K",
        b"\x1b[3;1H\x1b[K",
        b"\x1b[24;1Hdelta\r\nepsilon\r\n",
    ];

    for chunk in script {
        let _ = a.process(chunk, &colors);
        let _ = b.process(chunk, &colors);
        let got_a = a.frame_into(&mut view_a, &mut buf);
        let got_b = b.frame(&mut view_b);
        assert_eq!(got_a, got_b.is_some());
        if let Some(bytes_b) = got_b {
            assert_eq!(buf, bytes_b);
        }
    }
}
