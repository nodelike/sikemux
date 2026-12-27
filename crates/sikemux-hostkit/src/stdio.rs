//! Stdout and stderr writes that ignore broken pipes instead of panicking.
//!
//! Rust ignores `SIGPIPE` on Unix so socket disconnects surface as `BrokenPipe`
//! rather than killing the process, which makes `print!` / `println!` /
//! `eprintln!` panic whenever a caller closes its stdout or stderr pipe.

use std::fmt::Arguments;
use std::io::{self, Write};

pub fn write_out(args: Arguments<'_>) {
    let mut out = io::stdout().lock();
    let _ = out.write_fmt(args).and_then(|()| out.flush());
}

pub fn write_outln(args: Arguments<'_>) {
    let mut out = io::stdout().lock();
    let _ = out.write_fmt(args).and_then(|()| out.write_all(b"\n"));
}

pub fn write_errln(args: Arguments<'_>) {
    let mut err = io::stderr().lock();
    let _ = err.write_fmt(args).and_then(|()| err.write_all(b"\n"));
}

#[macro_export]
macro_rules! out {
    ($($arg:tt)*) => {
        $crate::stdio::write_out(format_args!($($arg)*))
    };
}

#[macro_export]
macro_rules! outln {
    () => {
        $crate::stdio::write_outln(format_args!(""))
    };
    ($($arg:tt)*) => {
        $crate::stdio::write_outln(format_args!($($arg)*))
    };
}

#[macro_export]
macro_rules! errln {
    () => {
        $crate::stdio::write_errln(format_args!(""))
    };
    ($($arg:tt)*) => {
        $crate::stdio::write_errln(format_args!($($arg)*))
    };
}
