//! A parser for server-sent events that also reports the form of the stream.

use crate::error::{Error, Result};

/// The largest event that the parser holds.
const MAX_EVENT: usize = 64 * 1024 * 1024;

fn check_size(held: usize, limit: usize) -> Result<()> {
    if held > limit {
        return Err(Error::protocol("event_too_large", "a server-sent event is too large"));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SseEvent {
    pub name: Option<String>,
    pub id: Option<String>,
    pub data: String,
}

#[derive(Debug)]
pub struct SseParser {
    line: Vec<u8>,
    after_cr: bool,
    started: bool,
    current: SseEvent,
    has_data: bool,
    /// True where a line ended with CR or CRLF.
    pub saw_cr: bool,
    limit: usize,
}

impl Default for SseParser {
    fn default() -> Self {
        Self::with_limit(MAX_EVENT)
    }
}

impl SseParser {
    fn with_limit(limit: usize) -> Self {
        Self {
            line: Vec::new(),
            after_cr: false,
            started: false,
            current: SseEvent::default(),
            has_data: false,
            saw_cr: false,
            limit,
        }
    }

    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<SseEvent>> {
        let mut events = Vec::new();
        for &byte in bytes {
            let after_cr = std::mem::take(&mut self.after_cr);
            match byte {
                b'\n' if after_cr => {}
                b'\n' => events.extend(self.end_line()?),
                b'\r' => {
                    self.saw_cr = true;
                    self.after_cr = true;
                    events.extend(self.end_line()?);
                }
                _ => self.line.push(byte),
            }
            check_size(self.line.len() + self.current.data.len(), self.limit)?;
        }
        Ok(events)
    }

    /// True where the stream ended inside an event.
    pub fn is_partial(&self) -> bool {
        self.has_data || !self.line.is_empty()
    }

    fn end_line(&mut self) -> Result<Option<SseEvent>> {
        let line = std::mem::take(&mut self.line);
        let mut line = std::str::from_utf8(&line)
            .map_err(|_| Error::protocol("not_utf8", "the event stream is not UTF-8"))?;
        if !std::mem::replace(&mut self.started, true) {
            line = line.strip_prefix('\u{feff}').unwrap_or(line);
        }
        if line.is_empty() {
            let event = std::mem::take(&mut self.current);
            return Ok(std::mem::take(&mut self.has_data).then_some(event));
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "data" => {
                if self.has_data {
                    self.current.data.push('\n');
                }
                self.has_data = true;
                self.current.data.push_str(value);
            }
            "event" => self.current.name = Some(value.to_owned()),
            "id" => self.current.id = Some(value.to_owned()),
            // A comment has an empty field name. Other fields have no meaning.
            _ => {}
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(chunks: &[&str]) -> (Vec<String>, SseParser) {
        let mut parser = SseParser::default();
        let events = chunks.iter().flat_map(|c| parser.push(c.as_bytes()).unwrap());
        let found = events.map(|e| e.data).collect();
        (found, parser)
    }

    #[test]
    fn events_survive_each_framing() {
        let cases: [(&[&str], &[&str]); 9] = [
            (&["data: a\n\ndata: b\n\n"], &["a", "b"]),
            (&["da", "ta: a\n", "\n"], &["a"]),
            (&["data: a\r\n\r\ndata:b\r\r"], &["a", "b"]),
            (&["data: a\r", "\n\r", "\n"], &["a"]),
            (&["data: a\ndata: b\n\n"], &["a\nb"]),
            (&[": keep-alive\n\nevent: x\nid: 1\nretry: 5\ndata: a\n\n"], &["a"]),
            (&["event: only\n\n"], &[]),
            (&["\u{feff}data: a\n\n"], &["a"]),
            (&["data\n\n"], &[""]),
        ];
        for (chunks, expected) in cases {
            assert_eq!(data(chunks).0, expected, "{chunks:?}");
        }
    }

    #[test]
    fn a_split_character_is_joined_and_bad_bytes_are_an_error() {
        let mut parser = SseParser::default();
        let bytes = "data: é\n\n".as_bytes();
        assert!(parser.push(&bytes[..7]).unwrap().is_empty());
        assert_eq!(parser.push(&bytes[7..]).unwrap()[0].data, "é");
        assert_eq!(parser.push(b"data: \xff\n").unwrap_err().code, "not_utf8");
    }

    #[test]
    fn an_event_has_a_limit() {
        for (text, fits) in [
            ("data: abcd\n\ndata: abcd\n\n", true),
            ("data: abcdefghijk", false),
            ("data: ab\ndata: ab\ndata: ab\ndata: ab\n", false),
        ] {
            let result = SseParser::with_limit(14).push(text.as_bytes());
            assert_eq!(result.is_ok(), fits, "{text:?}");
        }
    }

    #[test]
    fn the_parser_reports_the_form() {
        assert!(data(&["data: a\r\n\r\n"]).1.saw_cr);
        assert!(!data(&["data: a\n\n"]).1.saw_cr);
        assert!(data(&["data: a\n"]).1.is_partial());
        assert!(data(&["data: a"]).1.is_partial());
        assert!(!data(&["data: a\n\n: x\n"]).1.is_partial());
    }
}
