//! A stream the runtime can end by itself.
//!
//! The SSH library reads its own queue only between key exchanges, and after a
//! disconnect it waits for the client to hang up. So a client decides when its
//! connection ends, unless the stream below it ends first.

use std::future::Future as _;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::oneshot;

/// Ends the stream it was made with. Dropping it does not.
pub(crate) struct Cutter(oneshot::Sender<()>);

impl Cutter {
    pub(crate) fn cut(self) {
        let _ = self.0.send(());
    }
}

pub(crate) struct CutStream<S> {
    stream: S,
    /// `None` when nothing can cut it any more.
    order: Option<oneshot::Receiver<()>>,
    cut: bool,
}

impl<S> CutStream<S> {
    pub(crate) fn new(stream: S) -> (Self, Cutter) {
        let (cutter, order) = oneshot::channel();
        let stream = Self {
            stream,
            order: Some(order),
            cut: false,
        };
        (stream, Cutter(cutter))
    }

    fn check(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
        if let Some(order) = &mut self.order {
            if let Poll::Ready(order) = Pin::new(order).poll(cx) {
                self.cut = order.is_ok();
                self.order = None;
            }
        }
        if self.cut {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        Ok(())
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for CutStream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.check(cx)?;
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for CutStream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.check(cx)?;
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.check(cx)?;
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.check(cx)?;
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    #[tokio::test]
    async fn a_cut_stream_ends_a_waiting_read_and_a_full_write() {
        for full in [false, true] {
            let (near, mut far) = tokio::io::duplex(16);
            let (mut stream, cutter) = CutStream::new(near);
            far.write_all(b"in").await.unwrap();
            let mut buf = [0u8; 2];
            stream.read_exact(&mut buf).await.unwrap();
            let waiting = tokio::spawn(async move {
                if full {
                    stream.write_all(&[0; 64]).await.map(|()| 0)
                } else {
                    stream.read(&mut [0u8; 8]).await
                }
            });
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            assert!(!waiting.is_finished());
            cutter.cut();
            let err = waiting.await.unwrap().unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::ConnectionAborted);
        }
    }

    #[tokio::test]
    async fn a_dropped_cutter_leaves_the_stream_alone() {
        let (near, mut far) = tokio::io::duplex(16);
        let (mut stream, cutter) = CutStream::new(near);
        drop(cutter);
        far.write_all(b"in").await.unwrap();
        let mut buf = [0u8; 2];
        stream.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"in");
    }
}
