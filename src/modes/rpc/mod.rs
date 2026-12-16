//! RPC mode (spec section 18): a headless JSONL protocol over stdin/stdout.
//!
//! stdin carries one command object per line; stdout carries `response` records
//! and, while a turn runs, agent `event` records. Diagnostics stay on stderr, and
//! this module is the only writer of protocol records.
//!
//! This module is only the JSONL transport. The command loop, the streaming
//! restrictions, the follow-up queue, and the turn handling live in
//! [`crate::modes::control`], which receives decoded commands and writes records
//! through replaceable seams. RPC keeps its exact wire behavior: one compact
//! JSON object per LF-terminated line, and EOF exits with code 0.

mod jsonl;
mod signals;
mod source;
mod writer;

use std::io::Write;
use std::sync::Arc;

use serde_json::Value;

use crate::cli::Cli;
use crate::config::Diagnostics;
use crate::config::trust::TrustContext;
use crate::error::AppError;
use crate::modes::control::{self, Output, Response};
use crate::modes::records::RecordWriter;
use crate::modes::setup;
use crate::provider::Provider;

pub use jsonl::Line;
use signals::Signals;
pub use source::{Incoming, Source};
use writer::SharedWriter;

/// Run RPC mode against the real HTTP provider.
pub fn run_blocking(cli: &Cli, diagnostics: &mut Diagnostics) -> Result<i32, AppError> {
    let provider = crate::provider::HttpProvider::new()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| AppError::runtime(format!("cannot start the async runtime: {err}")))?;
    let input = Source::from_reader(jsonl::Lines::new(std::io::BufReader::new(std::io::stdin())));
    runtime.block_on(run(cli, &provider, input, std::io::stdout(), diagnostics))
}

/// Serve commands until the command stream ends.
pub async fn run<W>(
    cli: &Cli,
    provider: &dyn Provider,
    mut input: Source,
    out: W,
    diagnostics: &mut Diagnostics,
) -> Result<i32, AppError>
where
    W: Write + Send + 'static,
{
    let base = setup::prepare_base(cli, TrustContext::NON_INTERACTIVE, diagnostics)?;
    let out = Arc::new(SharedWriter::new(Box::new(out)));
    let signals = Signals::install();
    let interrupts = signals
        .as_deref()
        .map(|signals| signals as &dyn control::Interrupts);
    let mut control = control::Control::new(base, provider, &*out, interrupts);
    control.serve(&mut input).await
}

impl Output for SharedWriter {
    fn event(&self, value: &Value) -> Result<(), AppError> {
        RecordWriter::record(self, value)
    }

    fn respond(&self, response: &Response) -> Result<(), AppError> {
        RecordWriter::record(self, &response.to_record())
    }
}

#[cfg(test)]
mod tests {
    /// Protocol records may only be written through the injected writer.
    ///
    /// A stray stdout print macro would interleave with JSONL and break every
    /// client, so this guard fails the build if one appears in the transport or
    /// the control layer.
    #[test]
    fn protocol_modules_never_print_directly() {
        for (name, source) in [
            ("mod.rs", include_str!("mod.rs")),
            ("jsonl.rs", include_str!("jsonl.rs")),
            ("source.rs", include_str!("source.rs")),
            ("writer.rs", include_str!("writer.rs")),
            ("../control/mod.rs", include_str!("../control/mod.rs")),
            ("../control/turn.rs", include_str!("../control/turn.rs")),
        ] {
            // Assembled at runtime so this test's own source does not trip it.
            for needle in [["print", "ln!"].concat(), ["print", "!"].concat()] {
                assert!(
                    !source.contains(&needle),
                    "{name} must write protocol records through the injected writer, not {needle}"
                );
            }
        }
    }
}
