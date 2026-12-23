//! Splits a byte stream into server-sent events.
use serde_json::Value;

/// No provider sends events anywhere near this large; past it we stop waiting for the end.
const MAX_EVENT: usize = 32 * 1024 * 1024;

#[derive(Default)]
pub struct Splitter {
    buf: Vec<u8>,
    /// Everything before this has been searched already.
    scanned: usize,
}

impl Splitter {
    /// Calls `f` with each complete event, including the blank line that ends it.
    pub fn push(&mut self, chunk: &[u8], mut f: impl FnMut(&[u8])) {
        self.buf.extend_from_slice(chunk);
        let mut start = 0;
        let mut i = self.scanned;
        while let Some(n) = self.buf[i..].iter().position(|b| *b == b'\n') {
            let line_end = i + n + 1;
            let rest = &self.buf[line_end..];
            let blank = match rest {
                [b'\n', ..] => 1,
                [b'\r', b'\n', ..] => 2,
                // The next bytes decide, so come back to this newline.
                [] | [b'\r'] => {
                    i = line_end - 1;
                    break;
                }
                _ => 0,
            };
            i = line_end + blank;
            if blank > 0 {
                f(&self.buf[start..i]);
                start = i;
            }
        }
        if !self.buf[i..].contains(&b'\n') {
            i = self.buf.len();
        }
        if self.buf.len() - start > MAX_EVENT {
            f(&self.buf[start..]);
            start = self.buf.len();
        }
        self.buf.drain(..start);
        self.scanned = i.max(start) - start;
    }

    /// The last event, if the stream ended without a blank line.
    pub fn finish(&mut self, f: impl FnOnce(&[u8])) {
        if !self.buf.is_empty() {
            f(&std::mem::take(&mut self.buf));
        }
        self.scanned = 0;
    }
}

/// The JSON payload of an event. None for comments, `[DONE]` and anything unreadable.
pub fn json(event: &[u8]) -> Option<Value> {
    serde_json::from_slice(&data(event)?).ok()
}

/// A field other than `data`, such as `id`.
pub fn field(event: &[u8], name: &str) -> Option<String> {
    let line = event.split(|b| *b == b'\n').find_map(|l| l.strip_prefix(name.as_bytes())?.strip_prefix(b":"))?;
    let text = std::str::from_utf8(line).ok()?;
    Some(text.strip_prefix(' ').unwrap_or(text).trim_end_matches('\r').into()).filter(|t: &String| !t.is_empty())
}

pub fn data(event: &[u8]) -> Option<Vec<u8>> {
    let mut out: Option<Vec<u8>> = None;
    for line in event.split(|b| *b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if let Some(d) = line.strip_prefix(b"data:") {
            let d = d.strip_prefix(b" ").unwrap_or(d);
            match &mut out {
                Some(o) => {
                    o.push(b'\n');
                    o.extend_from_slice(d);
                }
                None => out = Some(d.to_vec()),
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_the_same_way_wherever_chunks_break() {
        let text = b"event: a\ndata: {\"x\":1}\n\ndata: two\r\ndata: lines\r\n\r\n: ping\n\ndata: [DONE]";
        for size in 1..=text.len() {
            let mut s = Splitter::default();
            let mut events = Vec::new();
            for c in text.chunks(size) {
                s.push(c, |e| events.push(e.to_vec()));
            }
            s.finish(|e| events.push(e.to_vec()));
            assert_eq!(events.concat(), text, "size {size}");
            let data: Vec<_> = events.iter().filter_map(|e| data(e)).collect();
            assert_eq!(data, [&b"{\"x\":1}"[..], b"two\nlines", b"[DONE]"], "size {size}");
        }
    }
}
