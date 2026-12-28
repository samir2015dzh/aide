//! How the MCP go-sdk reads a POST's JSON (its internal/json: a depth
//! check, then segmentio/encoding's Decoder, which reads one value and
//! leaves what follows): which bodies it takes, and the error texts of
//! those it refuses, as the malformed-payload answer quotes them.

const MAX_DEPTH: usize = 1000;

/// segmentio's `prefix`: at most 32 bytes, then "...".
fn prefix(b: &[u8]) -> String {
    if b.len() < 32 {
        String::from_utf8_lossy(b).into_owned()
    } else {
        format!("{}...", String::from_utf8_lossy(&b[..32]))
    }
}

/// `syntaxError`.
fn syntax(b: &[u8], msg: &str) -> String {
    format!("json: {msg}: {}", prefix(b))
}

const UNEXPECTED_END: &str = "unexpected end of JSON input";

/// A parse failure: the message, and how much of the input is left where
/// it stopped (none: the input ended, and the Decoder wants more).
type Fail<'a> = (String, &'a [u8]);

fn skip_spaces(b: &[u8]) -> &[u8] {
    let n = b.iter().take_while(|c| matches!(c, b' ' | b'\t' | b'\n' | b'\r')).count();
    &b[n..]
}

fn ch(c: u8) -> char {
    c as char
}

fn parse_literal<'a>(b: &'a [u8], lit: &str) -> Result<&'a [u8], Fail<'a>> {
    if b.starts_with(lit.as_bytes()) {
        return Ok(&b[lit.len()..]);
    }
    if b.len() < lit.len() {
        return Err((syntax(b, UNEXPECTED_END), &b[b.len()..]));
    }
    Err((syntax(b, &format!("expected '{lit}' but found invalid token")), b))
}

fn parse_number(b: &[u8]) -> Result<&[u8], Fail<'_>> {
    if b.is_empty() {
        return Err((syntax(b, UNEXPECTED_END), b));
    }
    let mut i = 0;
    if b[i] == b'-' {
        i += 1;
    }
    if i == b.len() {
        return Err((syntax(b, "missing number value after sign"), &b[i..]));
    }
    if !b[i].is_ascii_digit() {
        return Err((syntax(b, &format!("expected digit but got '{}'", ch(b[i]))), &b[i..]));
    }
    if b[i] == b'0' {
        i += 1;
        if i == b.len() || (b[i] != b'.' && b[i] != b'e' && b[i] != b'E') {
            return Ok(&b[i..]);
        }
    }
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let start = i;
        while i < b.len() {
            let c = b[i];
            if !c.is_ascii_digit() {
                if i == start {
                    return Err((syntax(b, &format!("expected digit but found '{}'", ch(c))), &b[i..]));
                }
                break;
            }
            i += 1;
        }
        if i == start {
            return Err((syntax(b, "expected decimal part after '.'"), &b[i..]));
        }
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        if i == b.len() {
            return Err((syntax(b, "missing exponent in number"), &b[i..]));
        }
        let start = i;
        while i < b.len() {
            let c = b[i];
            if !c.is_ascii_digit() {
                if i == start {
                    // segmentio returns no rest here: the Decoder reads
                    // more, and the input ends.
                    return Err((syntax(b, &format!("expected digit but found '{}'", ch(c))), &[]));
                }
                break;
            }
            i += 1;
        }
    }
    Ok(&b[i..])
}

/// `parseUnicode` of what follows a `\u`: how far it went, or its failure.
fn parse_unicode(b: &[u8]) -> Result<usize, (String, usize)> {
    if b.len() < 4 {
        return Err((syntax(b, "unicode code point must have at least 4 characters"), b.len()));
    }
    let h = &b[..4];
    if !h[0].is_ascii_hexdigit() {
        let inner = syntax(h, &format!("expected hexadecimal digit but found '{}'", ch(h[0])));
        return Err((syntax(b, &format!("parsing unicode code point: {inner}")), 4));
    }
    if !h.iter().all(u8::is_ascii_hexdigit) {
        return Err((syntax(b, "invalid unicode code point"), 4));
    }
    Ok(4)
}

fn parse_string(b: &[u8]) -> Result<&[u8], Fail<'_>> {
    if b.len() < 2 {
        return Err((syntax(b, UNEXPECTED_END), &b[b.len()..]));
    }
    if b[0] != b'"' {
        return Err((syntax(b, "expected '\"' at the beginning of a string value"), b));
    }
    let Some(close) = b[1..].iter().position(|&c| c == b'"') else {
        return Err((syntax(b, "missing '\"' at the end of a string value"), &b[b.len()..]));
    };
    let n = close + 2;
    let body = &b[1..n];
    if !body.contains(&b'\\') && body.iter().all(|&c| (0x20..0x7f).contains(&c)) {
        return Ok(&b[n..]);
    }
    let mut i = 1;
    while i < b.len() {
        match b[i] {
            b'\\' => {
                i += 1;
                if i < b.len() {
                    match b[i] {
                        b'"' | b'\\' | b'/' | b'n' | b'r' | b't' | b'f' | b'b' => {}
                        b'u' => match parse_unicode(&b[i + 1..]) {
                            Ok(n) => i += n,
                            Err((e, n)) => return Err((e, &b[i + 1 + n..])),
                        },
                        c => {
                            return Err((
                                syntax(b, &format!("invalid character '{}' in string escape code", ch(c))),
                                b,
                            ));
                        }
                    }
                }
            }
            b'"' => return Ok(&b[i + 1..]),
            c if c < 0x20 => {
                return Err((syntax(b, &format!("invalid character '{}' in string escape code", ch(c))), b));
            }
            _ => {}
        }
        i += 1;
    }
    Err((syntax(b, "missing '\"' at the end of a string value"), &b[b.len()..]))
}

fn parse_object(b: &[u8]) -> Result<&[u8], Fail<'_>> {
    if b.len() < 2 {
        return Err((syntax(b, UNEXPECTED_END), &b[b.len()..]));
    }
    let mut b = &b[1..];
    let mut i = 0;
    loop {
        b = skip_spaces(b);
        if b.is_empty() {
            return Err((syntax(b, "cannot decode object from empty input"), b));
        }
        if b[0] == b'}' {
            return Ok(&b[1..]);
        }
        if i != 0 {
            if b[0] != b',' {
                return Err((syntax(b, &format!("expected ',' after object field value but found '{}'", ch(b[0]))), b));
            }
            b = skip_spaces(&b[1..]);
            if b.is_empty() {
                return Err((syntax(b, UNEXPECTED_END), b));
            }
            if b[0] == b'}' {
                return Err((syntax(b, "unexpected trailing comma after object field"), b));
            }
        }
        b = parse_string(b)?;
        b = skip_spaces(b);
        if b.is_empty() {
            return Err((syntax(b, "unexpected EOF after object field key"), b));
        }
        if b[0] != b':' {
            return Err((syntax(b, &format!("expected ':' after object field key but found '{}'", ch(b[0]))), b));
        }
        b = skip_spaces(&b[1..]);
        b = parse_value(b)?;
        i += 1;
    }
}

fn parse_array(b: &[u8]) -> Result<&[u8], Fail<'_>> {
    if b.len() < 2 {
        return Err((syntax(b, UNEXPECTED_END), &b[b.len()..]));
    }
    let mut b = &b[1..];
    let mut i = 0;
    loop {
        b = skip_spaces(b);
        if b.is_empty() {
            return Err((syntax(b, "missing closing ']' after array value"), b));
        }
        if b[0] == b']' {
            return Ok(&b[1..]);
        }
        if i != 0 {
            if b[0] != b',' {
                return Err((syntax(b, &format!("expected ',' after array element but found '{}'", ch(b[0]))), b));
            }
            b = skip_spaces(&b[1..]);
            if b.is_empty() {
                return Err((syntax(b, UNEXPECTED_END), b));
            }
            if b[0] == b']' {
                return Err((syntax(b, "unexpected trailing comma after object field"), b));
            }
        }
        b = parse_value(b)?;
        i += 1;
    }
}

/// `parseValue`: what is left after one value.
fn parse_value(b: &[u8]) -> Result<&[u8], Fail<'_>> {
    let Some(&c) = b.first() else { return Err((syntax(b, UNEXPECTED_END), b)) };
    match c {
        b'{' => parse_object(b),
        b'[' => parse_array(b),
        b'"' => parse_string(b),
        b'n' => parse_literal(b, "null"),
        b't' => parse_literal(b, "true"),
        b'f' => parse_literal(b, "false"),
        b'-' | b'0'..=b'9' => parse_number(b),
        _ => Err((syntax(b, &format!("invalid character '{}' looking for beginning of value", ch(c))), b)),
    }
}

/// `checkMaxDepth`.
fn check_depth(data: &[u8]) -> Result<(), String> {
    let (mut depth, mut in_string, mut escaped) = (0usize, false, false);
    for &b in data {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' | b'[' => {
                depth += 1;
                if depth > MAX_DEPTH {
                    return Err(format!("json: exceeded maximum nesting depth of {MAX_DEPTH}"));
                }
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    Ok(())
}

/// The one value internal/json's Unmarshal decodes from data (what follows
/// it is left), or why it fails before it decodes it.
pub(crate) fn read_value(data: &[u8]) -> Result<&[u8], String> {
    check_depth(data)?;
    let b = skip_spaces(data);
    if b.is_empty() {
        return Err("EOF".into());
    }
    match parse_value(b) {
        Ok(rest) => Ok(&b[..b.len() - rest.len()]),
        Err((_, [])) => Err("unexpected EOF".into()),
        Err((e, _)) => Err(e),
    }
}

/// The members of an object value (one read_value took), each key and
/// the input from its value on, in order.
pub(crate) fn members(v: &[u8]) -> Vec<(String, &[u8])> {
    let mut out = Vec::new();
    let mut b = skip_spaces(&v[1..]);
    while let Some(&c) = b.first() {
        if c == b'}' {
            break;
        }
        if c == b',' {
            b = skip_spaces(&b[1..]);
        }
        let Ok(rest) = parse_string(b) else { break };
        let key = match crate::goval::Val::parse(&b[..b.len() - rest.len()]) {
            Some(crate::goval::Val::Str(k)) => k,
            _ => break,
        };
        b = skip_spaces(rest);
        if b.first() != Some(&b':') {
            break;
        }
        b = skip_spaces(&b[1..]);
        let Ok(rest) = parse_value(b) else { break };
        out.push((key, b));
        b = skip_spaces(rest);
    }
    out
}

/// `unmarshalTypeError` into a Go value of type t.
pub(crate) fn type_error(b: &[u8], t: &str) -> String {
    format!("json: cannot unmarshal {} into Go value of type {t}", crate::clients::go_quote(&prefix(b)))
}

/// `unmarshalTypeError` into a struct's field: b is the input from the
/// field's value on.
pub(crate) fn field_error(b: &[u8], strukt: &str, field: &str, t: &str) -> String {
    format!(
        "json: cannot unmarshal {} into Go struct field {strukt}.{field} of type {t}",
        crate::clients::go_quote(&prefix(b))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the probe of segmentio v0.5.4 answered (internal/json's
    /// Unmarshal into the jsonrpc2 envelope, its syntax pass).
    #[test]
    fn reads_as_segmentio() {
        for (input, want) in [
            ("{", Err("unexpected EOF")),
            ("  ", Err("EOF")),
            ("[", Err("unexpected EOF")),
            ("[1,", Err("unexpected EOF")),
            (r#"{"jsonrpc":"2.0","id":1,"method":"pi"#, Err("unexpected EOF")),
            (
                r#"{"jsonrpc":"2.0","id":1,"method":"ping",}"#,
                Err("json: unexpected trailing comma after object field: }"),
            ),
            (
                r#"{"jsonrpc":"2.0","id":1 "method":"ping"}"#,
                Err(r#"json: expected ',' after object field value but found '"': "method":"ping"}"#),
            ),
            ("x", Err("json: invalid character 'x' looking for beginning of value: x")),
            (r#"{"a":tru}"#, Err("json: expected 'true' but found invalid token: tru}")),
            (r#"{"a":01}"#, Err("json: expected ',' after object field value but found '1': 1}")),
            (r#"{"a":"\x"}"#, Err(r#"json: invalid character 'x' in string escape code: "\x"}"#)),
            (r#"{"params":nul}"#, Err("json: expected 'null' but found invalid token: nul}")),
            (r#"{"a":1} x"#, Ok(r#"{"a":1}"#)),
            (r#"{"a":1}{}"#, Ok(r#"{"a":1}"#)),
            ("null", Ok("null")),
            (r#" "s" "#, Ok(r#""s""#)),
        ] {
            let got = read_value(input.as_bytes()).map(|v| String::from_utf8(v.to_vec()).unwrap());
            assert_eq!(got, want.map(String::from).map_err(String::from), "{input}");
        }
        assert_eq!(
            type_error(br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#, "[]json.RawMessage"),
            r#"json: cannot unmarshal "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\"..." into Go value of type []json.RawMessage"#
        );
    }
}
