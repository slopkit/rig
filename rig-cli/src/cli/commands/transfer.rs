//! Streaming pieces shared by the commands that upload an image or overlay.
//!
//! The archive encoders and unsealers are blocking writers, while the HTTP
//! clients take an async byte stream. A [`ChannelWriter`] feeds a bounded
//! channel from the encoder's thread and [`body_from_chunks`] turns the
//! receiving end into a request body, so a transfer never buffers the whole
//! file in memory.

use std::io;

/// Bytes per channel chunk.
pub(crate) const CHUNK: usize = 256 * 1024;

/// A blocking writer feeding the async upload in chunks.
pub(crate) struct ChannelWriter {
    pub(crate) tx: tokio::sync::mpsc::Sender<io::Result<Vec<u8>>>,
    pub(crate) buf: Vec<u8>,
}

impl io::Write for ChannelWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(data);
        if self.buf.len() >= CHUNK {
            self.flush()?;
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let chunk = std::mem::replace(&mut self.buf, Vec::with_capacity(CHUNK));
        self.tx
            .blocking_send(Ok(chunk))
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "the runtime closed the import"))
    }
}

/// Turn a chunk channel into the request body for one upload.
pub(crate) fn body_from_chunks(
    rx: tokio::sync::mpsc::Receiver<io::Result<Vec<u8>>>,
) -> reqwest::Body {
    reqwest::Body::wrap_stream(futures_util::stream::unfold(rx, |mut rx| async {
        rx.recv().await.map(|chunk| (chunk, rx))
    }))
}

/// Counts what a push wrote, redrawing one progress line on a terminal.
pub(crate) struct Progress<W> {
    pub(crate) inner: W,
    pub(crate) sent: u64,
    pub(crate) total: u64,
    pub(crate) shown: u64,
    pub(crate) show: bool,
}

impl<W: io::Write> io::Write for Progress<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.sent += n as u64;
        if self.show && self.sent - self.shown >= 1 << 20 {
            self.shown = self.sent;
            eprint!(
                "\r  {} / {}",
                human_bytes(self.sent.min(self.total)),
                human_bytes(self.total)
            );
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// A byte count in the decimal units people read (`1.5 MB`, not `1.5 MiB`).
pub(crate) fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit + 1 < UNITS.len() {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_read_like_a_person_wrote_them() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(119_667_712), "119.7 MB");
    }
}
