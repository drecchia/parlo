//! `multipart/form-data` bodies (RFC 7578), read as they come: a body may be
//! larger than all the memory a plugin has.

use memchr::memmem;

/// The headers of a part; the one of a file is a line or two.
const HEADERS: usize = 64 * 1024;

/// What a part says of itself.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Head {
    pub name: String,
    pub file_name: Option<String>,
    pub content_type: Option<String>,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Event<'a> {
    Part(Head),
    /// Some of the part's bytes.
    Data(&'a [u8]),
    /// The part is whole.
    End,
}

#[derive(Clone, Copy, PartialEq)]
enum Place {
    /// Before the first boundary.
    Before,
    /// Right after a boundary.
    Line,
    Headers,
    /// `named`: a part without a name is left out.
    Data {
        named: bool,
    },
    /// The part that is over still has to say so.
    Ended {
        named: bool,
    },
    After,
}

pub(crate) struct Parser {
    /// What a part ends with: a line break, two dashes and the boundary.
    close: Vec<u8>,
    buffer: Vec<u8>,
    /// What comes before is done with.
    at: usize,
    whole: bool,
    place: Place,
    /// Why this part is refused, once it is known to end.
    refused: Option<&'static str>,
}

/// The boundary a `Content-Type: multipart/form-data` header names.
pub(crate) fn boundary(content_type: &str) -> Option<String> {
    let (kind, parameters) = content_type.split_once(';')?;
    if !kind.trim().eq_ignore_ascii_case("multipart/form-data") {
        return None;
    }
    parameter(parameters, "boundary")
        .filter(|boundary| !boundary.is_empty() && boundary.len() <= 70)
}

impl Parser {
    pub fn new(boundary: &str) -> Self {
        Self {
            close: [b"\r\n--", boundary.as_bytes()].concat(),
            buffer: Vec::new(),
            at: 0,
            whole: false,
            place: Place::Before,
            refused: None,
        }
    }

    /// Takes the next bytes of the body.
    pub fn push(&mut self, bytes: &[u8]) {
        self.buffer.drain(..self.at);
        self.at = 0;
        self.buffer.extend_from_slice(bytes);
    }

    /// The body has no more bytes.
    pub fn end(&mut self) {
        self.whole = true;
    }

    /// What comes next, or nothing until more is pushed; after [`Parser::end`],
    /// nothing at the end of the form.
    pub fn next(&mut self) -> Result<Option<Event<'_>>, &'static str> {
        loop {
            match self.place {
                Place::Before => {
                    let opening = &self.close[2..];
                    if let Some(found) = memmem::find(&self.buffer[self.at..], opening) {
                        self.at += found + opening.len();
                        self.place = Place::Line;
                    } else if self.whole {
                        return Err("the body has no boundary");
                    } else {
                        // It may begin in the last bytes.
                        let kept = self.buffer.len().saturating_sub(opening.len() - 1);
                        self.at = self.at.max(kept);
                        return Ok(None);
                    }
                }
                Place::Line => {
                    let rest = &self.buffer[self.at..];
                    if rest.starts_with(b"--") {
                        self.place = Place::After;
                    } else if rest.starts_with(b"\r\n") {
                        self.at += 2;
                        self.place = Place::Headers;
                    } else if rest.len() < 2 && !self.whole {
                        return Ok(None);
                    } else {
                        return Err("a boundary line is malformed");
                    }
                }
                Place::Headers => {
                    let rest = &self.buffer[self.at..];
                    let (headers, length) = if rest.starts_with(b"\r\n") {
                        (&rest[..0], 2)
                    } else if let Some(end) = memmem::find(rest, b"\r\n\r\n") {
                        (&rest[..end], end + 4)
                    } else if self.whole || rest.len() > HEADERS {
                        return Err("a part's headers never end");
                    } else {
                        return Ok(None);
                    };
                    let headers = std::str::from_utf8(headers)
                        .map_err(|_| "a part's headers are not UTF-8")?;
                    let head = head(headers);
                    self.at += length;
                    let head = head.unwrap_or_else(|refused| {
                        self.refused = Some(refused);
                        None
                    });
                    self.place = Place::Data {
                        named: head.is_some(),
                    };
                    if let Some(head) = head {
                        return Ok(Some(Event::Part(head)));
                    }
                }
                Place::Data { named } => {
                    let from = self.at;
                    let (until, more) = self.data();
                    self.at = until;
                    match more {
                        More::Ended => {
                            self.at += self.close.len();
                            self.place = Place::Ended { named };
                        }
                        // The bytes before come out first, and may be many.
                        More::Cut if until == from => return Err("a part never ends"),
                        More::Wait if until == from => return Ok(None),
                        More::Cut | More::Wait => {}
                    }
                    if named && until > from {
                        return Ok(Some(Event::Data(&self.buffer[from..until])));
                    }
                }
                Place::Ended { named } => {
                    if let Some(refused) = self.refused.take() {
                        return Err(refused);
                    }
                    self.place = Place::Line;
                    if named {
                        return Ok(Some(Event::End));
                    }
                }
                Place::After => {
                    self.at = self.buffer.len();
                    return Ok(None);
                }
            }
        }
    }

    /// Until where the bytes are the part's, and what is there. It ends at a
    /// whole delimiter line: one followed by a line break, or by `--` and then
    /// a line break or the end of the body. The same bytes with anything else
    /// after them are data.
    fn data(&self) -> (usize, More) {
        let finder = memmem::Finder::new(&self.close);
        let mut from = self.at;
        while let Some(found) = finder.find(&self.buffer[from..]) {
            let found = from + found;
            let after = &self.buffer[found + self.close.len()..];
            let known = after.len() >= 4 || self.whole;
            if after.starts_with(b"\r\n") || after.starts_with(b"--\r\n") {
                return (found, More::Ended);
            }
            if known && after == b"--" {
                return (found, More::Ended);
            }
            if !known && (b"--\r\n".starts_with(after) || b"\r\n".starts_with(after)) {
                return (found, More::Wait);
            }
            from = found + 1;
        }
        if self.whole {
            return (self.buffer.len(), More::Cut);
        }
        // It may begin in the last bytes.
        let kept = self.buffer.len().saturating_sub(self.close.len() - 1);
        (from.max(kept), More::Wait)
    }
}

enum More {
    /// The delimiter is there.
    Ended,
    /// Only the bytes to come say it.
    Wait,
    /// The body ends without one.
    Cut,
}

/// None for a part without a name.
fn head(headers: &str) -> Result<Option<Head>, &'static str> {
    let mut name = None;
    let mut file_name = None;
    let mut content_type = None;
    for line in headers.split("\r\n") {
        let Some((header, value)) = line.split_once(':') else {
            continue;
        };
        let header = header.trim();
        if header.eq_ignore_ascii_case("content-disposition") {
            let (disposition, parameters) = value.split_once(';').unwrap_or((value, ""));
            if !disposition.trim().eq_ignore_ascii_case("form-data") {
                return Err("a part is not form data");
            }
            name = parameter(parameters, "name");
            file_name = parameter(parameters, "filename");
        } else if header.eq_ignore_ascii_case("content-type") {
            content_type = Some(value.trim().to_owned());
        }
    }
    Ok(name.map(|name| Head {
        name,
        file_name,
        content_type,
    }))
}

/// A `key=value` or `key="quoted value"` among `;`-separated parameters.
fn parameter(parameters: &str, key: &str) -> Option<String> {
    let mut rest = parameters;
    loop {
        rest = rest.trim_start_matches([';', ' ', '\t']);
        if rest.is_empty() {
            return None;
        }
        let equals = rest.find('=')?;
        let name = rest[..equals].trim();
        rest = &rest[equals + 1..];
        let value = if let Some(quoted) = rest.strip_prefix('"') {
            let mut value = String::new();
            let mut chars = quoted.char_indices();
            let mut end = quoted.len();
            while let Some((index, char)) = chars.next() {
                match char {
                    '\\' => {
                        if let Some((_, escaped)) = chars.next() {
                            value.push(escaped);
                        }
                    }
                    '"' => {
                        end = index + 1;
                        break;
                    }
                    other => value.push(other),
                }
            }
            rest = &quoted[end..];
            value
        } else {
            let end = rest.find(';').unwrap_or(rest.len());
            let value = rest[..end].trim().to_owned();
            rest = &rest[end..];
            value
        };
        if name.eq_ignore_ascii_case(key) {
            return Some(value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Parts = Vec<(Head, Vec<u8>)>;

    /// Reads a body that comes in pieces of this size.
    fn parse(body: &[u8], boundary: &str, piece: usize) -> Result<Parts, &'static str> {
        let mut parser = Parser::new(boundary);
        let mut parts = Parts::new();
        let mut open = false;
        let mut pieces = body.chunks(piece);
        loop {
            match pieces.next() {
                Some(piece) => parser.push(piece),
                None => parser.end(),
            }
            while let Some(event) = parser.next()? {
                match event {
                    Event::Part(head) => {
                        assert!(!open);
                        open = true;
                        parts.push((head, Vec::new()));
                    }
                    Event::Data(bytes) => parts.last_mut().unwrap().1.extend_from_slice(bytes),
                    Event::End => {
                        assert!(open);
                        open = false;
                    }
                }
            }
            if parser.whole {
                assert!(!open);
                return Ok(parts);
            }
        }
    }

    #[test]
    fn reads_fields_and_files_with_any_bytes_in_pieces_of_any_size() {
        let body = b"preamble\r\n--XyZ\r\n\
            Content-Disposition: form-data; name=\"to\"\r\n\r\n\
            +5511999990000\r\n--XyZ\r\n\
            Content-Disposition: form-data; name=\"file\"; filename=\"a \\\"b\\\".jpg\"\r\n\
            Content-Type: image/jpeg\r\n\r\n\
            \xff\xd8\r\n--Xy\r\n\x00\r\n--XyZabc\r\n--XyZ\x01\r\n--XyZ--x\r\n--XyZ--\r\n";
        for piece in 1..=body.len() {
            let parts = parse(body, "XyZ", piece).unwrap();
            assert_eq!(
                parts,
                vec![
                    (
                        Head {
                            name: "to".into(),
                            file_name: None,
                            content_type: None,
                        },
                        b"+5511999990000".to_vec(),
                    ),
                    (
                        Head {
                            name: "file".into(),
                            file_name: Some("a \"b\".jpg".into()),
                            content_type: Some("image/jpeg".into()),
                        },
                        // Lines that only start like the boundary are data.
                        b"\xff\xd8\r\n--Xy\r\n\x00\r\n--XyZabc\r\n--XyZ\x01\r\n--XyZ--x".to_vec(),
                    ),
                ],
                "in pieces of {piece}"
            );
        }
    }

    #[test]
    fn a_body_cut_anywhere_is_refused() {
        let body = b"--b\r\nContent-Disposition: form-data; name=\"x\"\r\n\r\nvalue\r\n--b--";
        for length in 0..body.len() {
            for piece in [1, 7, 1000] {
                assert!(parse(&body[..length], "b", piece).is_err(), "at {length}");
            }
        }
        assert_eq!(parse(body, "b", 3).unwrap()[0].1, b"value");
    }

    #[test]
    fn what_a_file_holds_is_not_kept() {
        let mut parser = Parser::new("b");
        parser.push(b"--b\r\nContent-Disposition: form-data; name=\"file\"\r\n\r\n");
        assert!(matches!(parser.next(), Ok(Some(Event::Part(_)))));
        for _ in 0..100 {
            parser.push(&[b'\r'; 10_000]);
            let mut read = 0;
            while let Some(Event::Data(bytes)) = parser.next().unwrap() {
                read += bytes.len();
            }
            assert!(read > 9_000 && parser.buffer.len() < 11_000);
        }
    }

    #[test]
    fn finds_the_boundary_quoted_or_not() {
        assert_eq!(
            boundary("multipart/form-data; boundary=----abc").as_deref(),
            Some("----abc")
        );
        assert_eq!(
            boundary("Multipart/Form-Data; charset=utf-8; boundary=\"a b\"").as_deref(),
            Some("a b")
        );
        assert_eq!(boundary("application/json"), None);
        assert_eq!(boundary("multipart/mixed; boundary=x"), None);
    }
}
