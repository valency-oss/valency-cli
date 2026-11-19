//! Not SIGPIPE's default action instead: rustls writes to sockets with `writev`, which raises
//! it, so a connection dropped mid-request would kill the process instead of returning an error.

use std::fmt;
use std::io::{self, Write};

pub const CLOSED_EARLY: i32 = 141;

macro_rules! outln {
    ($($arg:tt)*) => { $crate::output::stdout(format_args!("{}\n", format_args!($($arg)*))) };
}

macro_rules! err {
    ($($arg:tt)*) => { $crate::output::stderr(format_args!($($arg)*)) };
}

macro_rules! errln {
    ($($arg:tt)*) => { $crate::output::stderr(format_args!("{}\n", format_args!($($arg)*))) };
}

pub(crate) use {err, errln, outln};

pub fn stdout(args: fmt::Arguments<'_>) {
    write(&mut io::stdout().lock(), args, "stdout");
}

pub fn stderr(args: fmt::Arguments<'_>) {
    write(&mut io::stderr().lock(), args, "stderr");
}

fn write(to: &mut impl Write, args: fmt::Arguments<'_>, name: &str) {
    written(to.write_fmt(args).and_then(|()| to.flush()), name);
}

/// For output written by other crates, such as clap's help and usage errors.
pub fn written(result: io::Result<()>, name: &str) {
    match result {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => std::process::exit(CLOSED_EARLY),
        Err(err) => panic!("failed printing to {name}: {err}"),
    }
}
