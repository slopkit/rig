//! Lines from a process that nobody vouches for: read whole, stored only up to
//! a limit, so one endless line does not fill the runtime's memory.

use tokio::io::{AsyncBufRead, AsyncBufReadExt as _};

/// One line without its `\n`.
#[derive(Debug, PartialEq, Eq)]
pub struct Line {
    pub bytes: Vec<u8>,
    /// Whether the line was longer than the limit. `bytes` is its start.
    pub cut: bool,
}

/// The next line of `reader`, of which at most `limit` bytes are kept. The rest
/// of a longer line is read and dropped. `None` at the end.
pub async fn next_line<R>(reader: &mut R, limit: usize) -> std::io::Result<Option<Line>>
where
    R: AsyncBufRead + Unpin,
{
    let mut line = Line {
        bytes: Vec::new(),
        cut: false,
    };
    let mut started = false;
    loop {
        let chunk = reader.fill_buf().await?;
        if chunk.is_empty() {
            return Ok(started.then_some(line));
        }
        started = true;
        let end = chunk.iter().position(|byte| *byte == b'\n');
        let part = &chunk[..end.unwrap_or(chunk.len())];
        let room = limit - line.bytes.len();
        line.bytes.extend_from_slice(&part[..part.len().min(room)]);
        line.cut |= part.len() > room;
        let read = end.map_or(chunk.len(), |end| end + 1);
        reader.consume(read);
        if end.is_some() {
            return Ok(Some(line));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_line_is_cut_at_the_limit_and_the_next_one_is_whole() {
        let text = b"short\n\nexact\nmuch too long\nafter\nlast".as_slice();
        // A small buffer: lines arrive in pieces.
        let mut reader = tokio::io::BufReader::with_capacity(3, text);
        let mut seen = Vec::new();
        while let Some(line) = next_line(&mut reader, 5).await.unwrap() {
            seen.push((String::from_utf8(line.bytes).unwrap(), line.cut));
        }
        let want = [
            ("short", false),
            ("", false),
            ("exact", false),
            ("much ", true),
            ("after", false),
            ("last", false),
        ];
        assert_eq!(seen, want.map(|(text, cut)| (text.to_string(), cut)));
    }

    #[tokio::test]
    async fn an_endless_line_keeps_the_limit_only() {
        use tokio::io::AsyncReadExt as _;
        let endless = tokio::io::repeat(b'x').take(64 << 20);
        let mut reader = tokio::io::BufReader::new(endless);
        let line = next_line(&mut reader, 1024).await.unwrap().unwrap();
        assert!(line.cut);
        assert_eq!(line.bytes.len(), 1024);
        assert!(line.bytes.capacity() <= 16 * 1024);
        assert_eq!(next_line(&mut reader, 1024).await.unwrap(), None);
    }
}
