//! A request body anyone can POST to the MCP endpoint, `/api/mcp`.
//!
//! Besides what `indice_lib::fuzz::mcp` checks, the log the request writes,
//! under the filter `indice -v` ships with, must be one line per event with
//! no control characters in it: a body that splits an event across lines
//! could forge a log line, and an escape byte would reach an operator's
//! terminal.
#![no_main]

use std::io::Write;
use std::sync::Once;

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    static LOG: Once = Once::new();
    LOG.call_once(|| {
        let filter = indice_lib::LOG_DIRECTIVES
            .iter()
            .fold(tracing_subscriber::EnvFilter::new("debug"), |f, d| {
                f.add_directive(d.parse().expect("a valid log directive"))
            });
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_env_filter(filter)
            .with_writer(|| OneLine)
            .finish();
        tracing::subscriber::set_global_default(subscriber).expect("one subscriber");
    });
    indice_lib::fuzz::mcp(data);
});

/// A log sink that checks each event as it is written: the formatter writes
/// an event whole, ending in its one newline.
struct OneLine;

impl Write for OneLine {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let line = buf.strip_suffix(b"\n").unwrap_or(buf);
        assert!(
            !line.iter().any(|&b| b < b' ' || b == 0x7f),
            "a log event holds a control character: {:?}",
            String::from_utf8_lossy(buf)
        );
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
