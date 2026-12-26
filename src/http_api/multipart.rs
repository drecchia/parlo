//! `multipart/form-data` bodies (RFC 7578), read whole: the server has
//! already capped the body's size.

/// One field of the form.
#[derive(Debug, PartialEq)]
pub(super) struct Part {
    pub name: String,
    pub file_name: Option<String>,
    pub content_type: Option<String>,
    pub data: Vec<u8>,
}

/// The boundary a `Content-Type: multipart/form-data` header names.
pub(super) fn boundary(content_type: &str) -> Option<String> {
    let (kind, parameters) = content_type.split_once(';')?;
    if !kind.trim().eq_ignore_ascii_case("multipart/form-data") {
        return None;
    }
    parameter(parameters, "boundary")
        .filter(|boundary| !boundary.is_empty() && boundary.len() <= 70)
}

/// The form's fields, in order. Fields without a name are left out.
pub(super) fn parse(body: &[u8], boundary: &str) -> Result<Vec<Part>, &'static str> {
    let delimiter = [b"--", boundary.as_bytes()].concat();
    let close = [b"\r\n--", boundary.as_bytes()].concat();
    let mut position =
        find(body, &delimiter, 0).ok_or("the body has no boundary")? + delimiter.len();
    let mut parts = Vec::new();
    loop {
        let rest = &body[position..];
        if rest.starts_with(b"--") {
            return Ok(parts);
        }
        if !rest.starts_with(b"\r\n") {
            return Err("a boundary line is malformed");
        }
        let start = position + 2;
        let (headers, data_start) = if body[start..].starts_with(b"\r\n") {
            ("", start + 2)
        } else {
            let end = find(body, b"\r\n\r\n", start).ok_or("a part's headers never end")?;
            let headers = std::str::from_utf8(&body[start..end])
                .map_err(|_| "a part's headers are not UTF-8")?;
            (headers, end + 4)
        };
        let data_end = part_end(body, &close, data_start).ok_or("a part never ends")?;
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
        if let Some(name) = name {
            parts.push(Part {
                name,
                file_name,
                content_type,
                data: body[data_start..data_end].to_vec(),
            });
        }
        position = data_end + close.len();
    }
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

fn find(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    haystack
        .get(from..)?
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|index| from + index)
}

/// Where a part's data ends: the next `close` that is a whole delimiter
/// line, followed by a line break, or by `--` and then a line break or the
/// end of the body. The same bytes with anything else after them are data.
fn part_end(body: &[u8], close: &[u8], from: usize) -> Option<usize> {
    let mut from = from;
    loop {
        let found = find(body, close, from)?;
        let after = &body[found + close.len()..];
        if after.starts_with(b"\r\n") || after == b"--" || after.starts_with(b"--\r\n") {
            return Some(found);
        }
        from = found + 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_fields_and_files_with_any_bytes() {
        let body = b"preamble\r\n--XyZ\r\n\
            Content-Disposition: form-data; name=\"to\"\r\n\r\n\
            +5511999990000\r\n--XyZ\r\n\
            Content-Disposition: form-data; name=\"file\"; filename=\"a \\\"b\\\".jpg\"\r\n\
            Content-Type: image/jpeg\r\n\r\n\
            \xff\xd8\r\n--Xy\r\n\x00\r\n--XyZabc\r\n--XyZ\x01\r\n--XyZ--x\r\n--XyZ--\r\n";
        let parts = parse(body, "XyZ").unwrap();
        assert_eq!(
            parts,
            vec![
                Part {
                    name: "to".into(),
                    file_name: None,
                    content_type: None,
                    data: b"+5511999990000".to_vec(),
                },
                Part {
                    name: "file".into(),
                    file_name: Some("a \"b\".jpg".into()),
                    content_type: Some("image/jpeg".into()),
                    // Lines that only start like the boundary are data.
                    data: b"\xff\xd8\r\n--Xy\r\n\x00\r\n--XyZabc\r\n--XyZ\x01\r\n--XyZ--x".to_vec(),
                },
            ]
        );
    }

    #[test]
    fn refuses_truncated_bodies() {
        assert!(
            parse(
                b"--b\r\nContent-Disposition: form-data; name=\"x\"\r\n\r\nvalue",
                "b"
            )
            .is_err()
        );
        assert!(parse(b"--b\r\nContent-Disposition: form-data; name=\"x\"", "b").is_err());
        assert!(parse(b"no boundary here", "b").is_err());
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
