//! The command source for RPC mode.
//!
//! stdin is read on a dedicated OS thread and forwarded over an async channel.
//! Reading it with tokio's own blocking pool would keep the runtime alive after
//! the host decided to exit (a pending blocking read cannot be cancelled), so
//! `SIGTERM` would not end the process until the client wrote another byte.

use std::io::BufRead;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::jsonl::{Line, Lines};
use crate::modes::control::{self, Command, Input};

/// One item read from the command stream.
pub enum Incoming {
    Line(Line),
    /// The stream ended normally.
    End,
    /// Reading failed.
    Error(String),
}

/// An async command source.
pub struct Source {
    rx: UnboundedReceiver<Incoming>,
}

impl Source {
    /// A source plus the handle a test uses to send commands.
    pub fn channel() -> (UnboundedSender<Incoming>, Self) {
        let (tx, rx) = unbounded_channel();
        (tx, Self { rx })
    }

    /// A source that replays a fixed command script.
    pub fn from_commands(text: &str) -> Self {
        let (tx, source) = Self::channel();
        let mut lines = Lines::new(std::io::BufReader::new(text.as_bytes()));
        while let Ok(Some(line)) = lines.next_line() {
            if tx.send(Incoming::Line(line)).is_err() {
                break;
            }
        }
        let _ = tx.send(Incoming::End);
        source
    }

    /// Read `lines` on its own thread.
    pub fn from_reader<R: BufRead + Send + 'static>(mut lines: Lines<R>) -> Self {
        let (tx, source) = Self::channel();
        std::thread::spawn(move || {
            loop {
                let item = match lines.next_line() {
                    Ok(Some(line)) => Incoming::Line(line),
                    Ok(None) => Incoming::End,
                    Err(err) => Incoming::Error(err.to_string()),
                };
                let stop = !matches!(item, Incoming::Line(_));
                if tx.send(item).is_err() || stop {
                    return;
                }
            }
        });
        source
    }

    /// The next item, or [`Incoming::End`] when the sender is gone.
    pub async fn next(&mut self) -> Incoming {
        self.rx.recv().await.unwrap_or(Incoming::End)
    }
}

/// Decode JSONL records into the transport-neutral command stream.
///
/// Framing and decoding stay here: the control layer only sees a [`Command`], a
/// protocol error, or the end of the stream.
impl control::CommandSource for Source {
    async fn next(&mut self) -> Input {
        loop {
            match Source::next(self).await {
                Incoming::Line(Line::Record(text)) => {
                    if text.trim().is_empty() {
                        continue;
                    }
                    return match Command::parse(&text) {
                        Ok(command) => Input::Command(command),
                        Err(message) => Input::Invalid(message),
                    };
                }
                Incoming::Line(Line::TooLong) => {
                    return Input::Invalid(format!(
                        "Failed to parse command: the line exceeds {} bytes",
                        super::jsonl::MAX_RECORD_BYTES
                    ));
                }
                Incoming::Line(Line::InvalidUtf8) => {
                    return Input::Invalid(
                        "Failed to parse command: the line is not valid UTF-8".to_string(),
                    );
                }
                Incoming::End => return Input::End,
                Incoming::Error(message) => return Input::Failed(message),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_script_replays_then_ends() {
        let mut source = Source::from_commands("{\"a\":1}\n{\"b\":2}\n");
        assert!(matches!(
            source.next().await,
            Incoming::Line(Line::Record(_))
        ));
        assert!(matches!(
            source.next().await,
            Incoming::Line(Line::Record(_))
        ));
        assert!(matches!(source.next().await, Incoming::End));
    }

    #[tokio::test]
    async fn a_reader_thread_forwards_and_ends() {
        let lines = Lines::new(std::io::BufReader::new(&b"one\ntwo\n"[..]));
        let mut source = Source::from_reader(lines);
        for _ in 0..2 {
            assert!(matches!(source.next().await, Incoming::Line(_)));
        }
        assert!(matches!(source.next().await, Incoming::End));
    }

    #[tokio::test]
    async fn a_dropped_sender_ends_the_source() {
        let (tx, mut source) = Source::channel();
        drop(tx);
        assert!(matches!(source.next().await, Incoming::End));
    }
}
