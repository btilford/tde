//! Reading one NDJSON line, at most [`MAX_LINE_BYTES`] long.

use std::io::{self, BufRead, Read, Write};

use tde_proto::ipc::MAX_LINE_BYTES;

/// One read.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Line {
    /// A line, in the buffer, without its newline.
    Text,
    /// The peer closed the connection.
    Eof,
    /// A line over [`MAX_LINE_BYTES`]. The rest of it is unread: close.
    TooLong,
}

/// Read one line into `buf` (cleared first), without its `\n` or `\r\n`. A last
/// line without a newline counts as a line.
pub(crate) fn read_line<R: BufRead>(r: &mut R, buf: &mut Vec<u8>) -> io::Result<Line> {
    buf.clear();
    // The cap plus `\r\n`: a line of exactly the cap still fits with its ending.
    let cap = u64::try_from(MAX_LINE_BYTES).unwrap_or(u64::MAX) + 2;
    let n = r.by_ref().take(cap).read_until(b'\n', buf)?;
    if n == 0 {
        return Ok(Line::Eof);
    }
    if buf.last() == Some(&b'\n') {
        buf.pop();
        if buf.last() == Some(&b'\r') {
            buf.pop();
        }
    }
    if buf.len() > MAX_LINE_BYTES {
        return Ok(Line::TooLong);
    }
    Ok(Line::Text)
}

/// `value` as one line: its JSON and a `\n`.
pub(crate) fn encode(value: &impl serde::Serialize) -> io::Result<Vec<u8>> {
    let mut line = serde_json::to_vec(value)?;
    line.push(b'\n');
    Ok(line)
}

/// Write `line` and flush it.
pub(crate) fn send<W: Write>(w: &mut W, line: &[u8]) -> io::Result<()> {
    w.write_all(line)?;
    w.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(input: &[u8]) -> Vec<(Line, Vec<u8>)> {
        let mut r = io::BufReader::new(input);
        let mut out = Vec::new();
        let mut buf = Vec::new();
        loop {
            let l = read_line(&mut r, &mut buf).expect("read");
            let done = l != Line::Text;
            out.push((l, buf.clone()));
            if done {
                return out;
            }
        }
    }

    #[test]
    fn splits_on_newlines_and_drops_them() {
        let got = lines(b"a\nbc\r\nd");
        assert_eq!(got[0], (Line::Text, b"a".to_vec()));
        assert_eq!(got[1], (Line::Text, b"bc".to_vec()));
        assert_eq!(got[2], (Line::Text, b"d".to_vec()));
        assert_eq!(got[3].0, Line::Eof);
    }

    #[test]
    fn a_line_of_exactly_the_cap_is_taken_and_one_byte_more_is_not() {
        let mut ok = vec![b'x'; MAX_LINE_BYTES];
        ok.push(b'\n');
        assert_eq!(lines(&ok)[0].0, Line::Text);
        let mut ok_crlf = vec![b'x'; MAX_LINE_BYTES];
        ok_crlf.extend_from_slice(b"\r\n");
        assert_eq!(lines(&ok_crlf)[0].0, Line::Text);

        let long = vec![b'x'; MAX_LINE_BYTES + 1];
        assert_eq!(lines(&long)[0].0, Line::TooLong);
        let mut long_nl = long;
        long_nl.push(b'\n');
        assert_eq!(lines(&long_nl)[0].0, Line::TooLong);
    }
}
