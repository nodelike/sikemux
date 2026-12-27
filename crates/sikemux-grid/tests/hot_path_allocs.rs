use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

use sikemux_grid::{
    decode_frame, Color, Cursor, Frame, FrameHeader, FrameWriter, Op, Screen, SpanStyle,
    FRAME_RESET, NAMED_BACKGROUND, NAMED_FOREGROUND, STYLE_BOLD,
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

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn encode_sample(writer: &mut FrameWriter, header: &FrameHeader, out: &mut Vec<u8>) {
    let plain = SpanStyle {
        fg: Color::Named(NAMED_FOREGROUND),
        bg: Color::Named(NAMED_BACKGROUND),
        flags: 0,
        underline_color: None,
        link: None,
    };
    let bold_green = SpanStyle {
        fg: Color::Indexed(2),
        bg: Color::Named(NAMED_BACKGROUND),
        flags: STYLE_BOLD,
        underline_color: None,
        link: None,
    };
    writer.reset();
    writer.copy(0, 1, 20);
    writer.clear(21, 1);
    writer.row(22, false);
    writer.span(&bold_green, false, false, "ok ");
    writer.span(&plain, false, false, "frame payload 0123456789");
    writer.end_row();
    writer.finish_frame_into(header, out);
}

#[test]
fn warm_frame_writer_reuse_is_zero_alloc_and_matches_owning_encode() {
    let mut header = FrameHeader {
        frame: 1,
        flags: 0,
        cols: 80,
        rows: 24,
        epoch: 1,
        history_end: 100,
        history_len: 100,
        cursor: Cursor {
            row: 22,
            col: 27,
            shape: sikemux_grid::CURSOR_BLOCK,
        },
        modes: 0,
        palette: Vec::new(),
    };
    let mut writer = FrameWriter::new();
    let mut out = Vec::with_capacity(2048);

    // Warm up internal tables and output buffer.
    encode_sample(&mut writer, &header, &mut out);

    let (digest, allocs) = count_allocs(|| {
        let mut last = 0u64;
        for frame in 2..=25 {
            header.frame = frame;
            encode_sample(&mut writer, &header, &mut out);
            last = fnv1a(&out);
        }
        last
    });
    assert_eq!(
        allocs, 0,
        "warm FrameWriter::reset + finish_frame_into must perform 0 heap allocations"
    );

    // Byte-for-byte parity with the owning `finish_frame` path.
    let mut owning = FrameWriter::new();
    let plain = SpanStyle {
        fg: Color::Named(NAMED_FOREGROUND),
        bg: Color::Named(NAMED_BACKGROUND),
        flags: 0,
        underline_color: None,
        link: None,
    };
    let bold_green = SpanStyle {
        fg: Color::Indexed(2),
        bg: Color::Named(NAMED_BACKGROUND),
        flags: STYLE_BOLD,
        underline_color: None,
        link: None,
    };
    owning.copy(0, 1, 20);
    owning.clear(21, 1);
    owning.row(22, false);
    owning.span(&bold_green, false, false, "ok ");
    owning.span(&plain, false, false, "frame payload 0123456789");
    owning.end_row();
    let reference = owning.finish_frame(&header);
    assert_eq!(out, reference);
    assert_eq!(digest, fnv1a(&reference));
    assert!(decode_frame(&out).is_some());
}

#[test]
fn warm_screen_apply_clear_and_reset_is_zero_alloc() {
    let mut screen = Screen::default();
    let base_header = FrameHeader {
        frame: 1,
        flags: FRAME_RESET,
        cols: 80,
        rows: 24,
        ..FrameHeader::default()
    };
    // Warm up `Screen::rows` capacity and the shared blank row `OnceLock`.
    screen.apply(Frame {
        header: base_header.clone(),
        ops: Vec::new(),
    });

    let frames: Vec<Frame> = (2..=11)
        .map(|n| Frame {
            header: FrameHeader {
                frame: n,
                flags: if n % 2 == 0 { 0 } else { FRAME_RESET },
                cols: 80,
                rows: 24,
                ..FrameHeader::default()
            },
            ops: if n % 2 == 0 {
                vec![Op::Clear { row: 0, count: 24 }]
            } else {
                Vec::new()
            },
        })
        .collect();

    let ((), allocs) = count_allocs(|| {
        for frame in frames {
            screen.apply(frame);
        }
    });
    assert_eq!(
        allocs, 0,
        "warm Screen::apply without copy/new rows must perform 0 heap allocations"
    );
    assert_eq!(screen.rows.len(), 24);
}
