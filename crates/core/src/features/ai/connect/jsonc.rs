//! Edits one member of a JSON (or JSONC) file in place: every other byte of
//! the file stays as it was, so a person's own keys, order, comments and
//! formatting survive. `serde_json` here sorts keys on a round trip, which
//! would rewrite the whole of `~/.claude.json`; this splices text instead.
//!
//! The scanner accepts comments (`//` and `/* */`) and trailing commas only
//! when asked (VS Code's `mcp.json` is JSONC). Every edit is checked by
//! scanning the result again.

use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError(pub String);

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A value's byte range in the text.
#[derive(Debug, Clone)]
pub enum Node {
    Object { start: usize, end: usize, members: Vec<Member> },
    Other { start: usize, end: usize },
}

impl Node {
    pub fn start(&self) -> usize {
        match self {
            Node::Object { start, .. } | Node::Other { start, .. } => *start,
        }
    }
    /// One past the value's last byte.
    pub fn end(&self) -> usize {
        match self {
            Node::Object { end, .. } | Node::Other { end, .. } => *end,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Member {
    pub key: String,
    pub key_start: usize,
    pub value: Node,
}

struct Scanner<'a> {
    s: &'a [u8],
    i: usize,
    jsonc: bool,
}

impl<'a> Scanner<'a> {
    fn err<T>(&self, what: &str) -> Result<T, ParseError> {
        let line = self.s[..self.i.min(self.s.len())].iter().filter(|&&b| b == b'\n').count() + 1;
        Err(ParseError(format!("{what} (line {line})")))
    }

    fn skip_ws(&mut self) -> Result<(), ParseError> {
        loop {
            match self.s.get(self.i) {
                Some(b' ' | b'\t' | b'\n' | b'\r') => self.i += 1,
                Some(b'/') if self.jsonc => match self.s.get(self.i + 1) {
                    Some(b'/') => {
                        while self.i < self.s.len() && self.s[self.i] != b'\n' {
                            self.i += 1;
                        }
                    }
                    Some(b'*') => {
                        self.i += 2;
                        loop {
                            if self.i + 1 >= self.s.len() {
                                return self.err("an unclosed comment");
                            }
                            if self.s[self.i] == b'*' && self.s[self.i + 1] == b'/' {
                                self.i += 2;
                                break;
                            }
                            self.i += 1;
                        }
                    }
                    _ => return Ok(()),
                },
                // A byte-order mark at the very start.
                Some(0xEF) if self.i == 0 && self.s.starts_with(&[0xEF, 0xBB, 0xBF]) => self.i += 3,
                _ => return Ok(()),
            }
        }
    }

    fn string(&mut self) -> Result<(usize, usize), ParseError> {
        let start = self.i;
        self.i += 1;
        loop {
            match self.s.get(self.i) {
                None => return self.err("an unclosed string"),
                Some(b'"') => {
                    self.i += 1;
                    return Ok((start, self.i));
                }
                Some(b'\\') => self.i += 2,
                Some(b) if *b < 0x20 => return self.err("a control character in a string"),
                Some(_) => self.i += 1,
            }
        }
    }

    fn value(&mut self, depth: usize) -> Result<Node, ParseError> {
        if depth > 128 {
            return self.err("nesting too deep");
        }
        self.skip_ws()?;
        let start = self.i;
        match self.s.get(self.i) {
            None => self.err("a value is missing"),
            Some(b'{') => self.object(depth),
            Some(b'[') => {
                self.i += 1;
                let mut first = true;
                loop {
                    self.skip_ws()?;
                    match self.s.get(self.i) {
                        Some(b']') => {
                            self.i += 1;
                            return Ok(Node::Other { start, end: self.i });
                        }
                        Some(b',') if !first => {
                            self.i += 1;
                            self.skip_ws()?;
                            if self.s.get(self.i) == Some(&b']') {
                                if !self.jsonc {
                                    return self.err("a trailing comma");
                                }
                                continue;
                            }
                            self.value(depth + 1)?;
                        }
                        Some(_) if first => {
                            self.value(depth + 1)?;
                            first = false;
                        }
                        _ => return self.err("a comma or ] is missing"),
                    }
                }
            }
            Some(b'"') => {
                let (s, e) = self.string()?;
                Ok(Node::Other { start: s, end: e })
            }
            Some(b't') => self.word(b"true", start),
            Some(b'f') => self.word(b"false", start),
            Some(b'n') => self.word(b"null", start),
            Some(b'-' | b'0'..=b'9') => {
                while let Some(b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') = self.s.get(self.i) {
                    self.i += 1;
                }
                let text = std::str::from_utf8(&self.s[start..self.i]).unwrap_or("");
                if serde_json::from_str::<serde_json::Number>(text).is_err() {
                    return self.err("a bad number");
                }
                Ok(Node::Other { start, end: self.i })
            }
            Some(_) => self.err("an unexpected character"),
        }
    }

    fn word(&mut self, w: &[u8], start: usize) -> Result<Node, ParseError> {
        if self.s[self.i..].starts_with(w) {
            self.i += w.len();
            Ok(Node::Other { start, end: self.i })
        } else {
            self.err("an unexpected word")
        }
    }

    fn object(&mut self, depth: usize) -> Result<Node, ParseError> {
        let start = self.i;
        self.i += 1;
        let mut members = Vec::new();
        loop {
            self.skip_ws()?;
            match self.s.get(self.i) {
                Some(b'}') => {
                    self.i += 1;
                    return Ok(Node::Object { start, end: self.i, members });
                }
                Some(b',') if !members.is_empty() => {
                    self.i += 1;
                    self.skip_ws()?;
                    if self.s.get(self.i) == Some(&b'}') {
                        if !self.jsonc {
                            return self.err("a trailing comma");
                        }
                        continue;
                    }
                    members.push(self.member(depth)?);
                }
                Some(b'"') if members.is_empty() => members.push(self.member(depth)?),
                _ => return self.err("a comma or } is missing"),
            }
        }
    }

    fn member(&mut self, depth: usize) -> Result<Member, ParseError> {
        if self.s.get(self.i) != Some(&b'"') {
            return self.err("a key is missing");
        }
        let (ks, ke) = self.string()?;
        let key: String = serde_json::from_slice(&self.s[ks..ke]).map_err(|e| ParseError(format!("a bad key: {e}")))?;
        self.skip_ws()?;
        if self.s.get(self.i) != Some(&b':') {
            return self.err("a colon is missing");
        }
        self.i += 1;
        let value = self.value(depth + 1)?;
        Ok(Member { key, key_start: ks, value })
    }
}

/// Scans a whole document; its root must be an object.
pub fn parse(text: &str, jsonc: bool) -> Result<Node, ParseError> {
    let mut sc = Scanner { s: text.as_bytes(), i: 0, jsonc };
    let root = sc.value(0)?;
    sc.skip_ws()?;
    if sc.i != sc.s.len() {
        return sc.err("text after the end");
    }
    if !matches!(root, Node::Object { .. }) {
        return Err(ParseError("the file is not a JSON object".into()));
    }
    Ok(root)
}

fn members(n: &Node) -> &[Member] {
    match n {
        Node::Object { members, .. } => members,
        Node::Other { .. } => &[],
    }
}

/// The last member called `key` (as JSON parsers read duplicates).
pub fn find<'n>(n: &'n Node, key: &str) -> Option<&'n Member> {
    members(n).iter().rev().find(|m| m.key == key)
}

/// A member's value, decoded (comments inside it are skipped).
pub fn decode(text: &str, n: &Node, jsonc: bool) -> Option<Value> {
    let slice = &text[n.start()..n.end()];
    serde_json::from_str(slice)
        .ok()
        .or_else(|| if jsonc { serde_json::from_str(&strip_comments(slice)).ok() } else { None })
}

/// Replaces comments with spaces and drops trailing commas, for decoding.
fn strip_comments(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'"' => {
                let st = i;
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                i = (i + 1).min(b.len());
                out.extend_from_slice(&b[st..i]);
            }
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i += 2;
            }
            b',' => {
                let mut j = i + 1;
                loop {
                    while j < b.len() && b[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if b.get(j) == Some(&b'/') && b.get(j + 1) == Some(&b'/') {
                        while j < b.len() && b[j] != b'\n' {
                            j += 1;
                        }
                    } else if b.get(j) == Some(&b'/') && b.get(j + 1) == Some(&b'*') {
                        j += 2;
                        while j + 1 < b.len() && !(b[j] == b'*' && b[j + 1] == b'/') {
                            j += 1;
                        }
                        j += 2;
                    } else {
                        break;
                    }
                }
                if !matches!(b.get(j), Some(b'}' | b']')) {
                    out.push(b',');
                }
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_default()
}

/// The whitespace that starts the line holding byte `at`, if only
/// whitespace comes before it on that line.
fn line_indent(text: &str, at: usize) -> Option<&str> {
    let line_start = text[..at].rfind('\n').map(|p| p + 1).unwrap_or(0);
    let lead = &text[line_start..at];
    lead.chars().all(|c| c == ' ' || c == '\t').then_some(lead)
}

/// The whitespace that starts the line holding byte `at`.
fn line_lead(text: &str, at: usize) -> &str {
    let line_start = text[..at].rfind('\n').map(|p| p + 1).unwrap_or(0);
    let lead_len = text[line_start..at].bytes().take_while(|b| *b == b' ' || *b == b'\t').count();
    &text[line_start..line_start + lead_len]
}

/// The file's indent unit: the first root member's indent, else 2 spaces.
fn indent_unit(text: &str, root: &Node) -> String {
    members(root)
        .first()
        .and_then(|m| line_indent(text, m.key_start))
        .filter(|s| !s.is_empty())
        .unwrap_or("  ")
        .to_string()
}

fn newline(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

/// `v` pretty-printed with `unit`, every line after the first starting
/// with `base`.
fn render<T: Serialize + ?Sized>(v: &T, unit: &str, base: &str, nl: &str) -> String {
    let mut buf = Vec::new();
    let fmt = serde_json::ser::PrettyFormatter::with_indent(unit.as_bytes());
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, fmt);
    v.serialize(&mut ser).expect("an entry always serializes");
    let s = String::from_utf8(buf).expect("serde_json writes UTF-8");
    let mut out = String::new();
    for (i, line) in s.split('\n').enumerate() {
        if i > 0 {
            out.push_str(nl);
            out.push_str(base);
        }
        out.push_str(line);
    }
    out
}

fn key_json(k: &str) -> String {
    serde_json::to_string(k).expect("a string serializes")
}

/// Sets `root[container][key] = value`, making the container when it is
/// missing. Only that member's text changes. An empty `text` starts a new
/// file. Errors when the file does not scan, or the container is there but
/// is not an object.
pub fn set_member<T: Serialize + ?Sized>(
    text: &str,
    container: &str,
    key: &str,
    value: &T,
    jsonc: bool,
) -> Result<String, ParseError> {
    if text.trim().is_empty() {
        let inner = wrapped(key, value, "  ", "  ", "\n");
        return Ok(format!("{{\n  {}: {inner}\n}}\n", key_json(container)));
    }
    let root = parse(text, jsonc)?;
    let unit = indent_unit(text, &root);
    let nl = newline(text);
    let out = match find(&root, container) {
        Some(Member { value: obj @ Node::Object { .. }, .. }) => match find(obj, key) {
            Some(m) => {
                let base = line_lead(text, m.key_start).to_string();
                let rendered = render(value, &unit, &base, nl);
                splice(text, m.value.start(), m.value.end(), &rendered)
            }
            None => insert_member(text, obj, key, &Rendered::Value(value), &unit, nl),
        },
        Some(_) => return Err(ParseError(format!("\"{container}\" is there but is not an object"))),
        None => insert_member(text, &root, container, &Rendered::Wrapped(key, value), &unit, nl),
    };
    parse(&out, jsonc)?;
    Ok(out)
}

/// `{ "key": value }` pretty-printed, the braces at `base`.
fn wrapped<T: Serialize + ?Sized>(key: &str, value: &T, unit: &str, base: &str, nl: &str) -> String {
    let inner = format!("{base}{unit}");
    format!("{{{nl}{inner}{}: {}{nl}{base}}}", key_json(key), render(value, unit, &inner, nl))
}

enum Rendered<'a, T: ?Sized> {
    Value(&'a T),
    Wrapped(&'a str, &'a T),
}

impl<T: Serialize + ?Sized> Rendered<'_, T> {
    fn pretty(&self, unit: &str, base: &str, nl: &str) -> String {
        match self {
            Rendered::Value(v) => render(*v, unit, base, nl),
            Rendered::Wrapped(k, v) => wrapped(k, *v, unit, base, nl),
        }
    }
    fn compact(&self) -> String {
        match self {
            Rendered::Value(v) => serde_json::to_string(v).expect("serializes"),
            Rendered::Wrapped(k, v) => {
                format!("{{{}: {}}}", key_json(k), serde_json::to_string(v).expect("serializes"))
            }
        }
    }
}

fn splice(text: &str, from: usize, to: usize, with: &str) -> String {
    let mut s = String::with_capacity(text.len() + with.len());
    s.push_str(&text[..from]);
    s.push_str(with);
    s.push_str(&text[to..]);
    s
}

fn insert_member<T: Serialize + ?Sized>(
    text: &str,
    obj: &Node,
    key: &str,
    value: &Rendered<'_, T>,
    unit: &str,
    nl: &str,
) -> String {
    let Node::Object { start, end, members } = obj else { unreachable!("only objects get members") };
    match members.last() {
        Some(last) => match line_indent(text, last.key_start) {
            // One member per line: a new line with the same indent.
            Some(base) => {
                let piece = format!(",{nl}{base}{}: {}", key_json(key), value.pretty(unit, base, nl));
                splice(text, last.value.end(), last.value.end(), &piece)
            }
            // All on one line: stay on it.
            None => {
                let piece = format!(", {}: {}", key_json(key), value.compact());
                splice(text, last.value.end(), last.value.end(), &piece)
            }
        },
        None => {
            let outer = line_lead(text, *start).to_string();
            let base = format!("{outer}{unit}");
            let inner = &text[start + 1..end - 1];
            let piece = format!("{nl}{base}{}: {}{nl}{outer}", key_json(key), value.pretty(unit, &base, nl));
            if inner.trim().is_empty() {
                splice(text, start + 1, end - 1, &piece)
            } else {
                // Only comments inside: keep them, add after the brace.
                splice(text, start + 1, start + 1, &piece)
            }
        }
    }
}

/// Removes every `root[container][key]`. None when there was none.
pub fn remove_member(text: &str, container: &str, key: &str, jsonc: bool) -> Result<Option<String>, ParseError> {
    let mut out = text.to_string();
    let mut changed = false;
    loop {
        let root = parse(&out, jsonc)?;
        let Some(Member { value: obj @ Node::Object { .. }, .. }) = find(&root, container) else { break };
        let Node::Object { start, end, members } = obj else { break };
        let Some(i) = members.iter().position(|m| m.key == key) else { break };
        out = if members.len() == 1 {
            // The only member: keep any comments around it, else `{}`.
            let rest = format!("{}{}", &out[start + 1..members[0].key_start], &out[members[0].value.end()..end - 1]);
            let rest = if rest.trim().is_empty() { String::new() } else { rest };
            splice(&out, start + 1, end - 1, &rest)
        } else if i + 1 < members.len() {
            splice(&out, members[i].key_start, members[i + 1].key_start, "")
        } else {
            splice(&out, members[i - 1].value.end(), members[i].value.end(), "")
        };
        changed = true;
    }
    if !changed {
        return Ok(None);
    }
    parse(&out, jsonc)?;
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn val(text: &str, jsonc: bool) -> Value {
        if jsonc { serde_json::from_str(&strip_comments(text)).unwrap() } else { serde_json::from_str(text).unwrap() }
    }

    #[test]
    fn new_file_gets_the_container_and_entry() {
        let out = set_member("", "mcpServers", "teambrew", &json!({"command": "/bin/teambrew"}), false).unwrap();
        assert_eq!(val(&out, false), json!({"mcpServers": {"teambrew": {"command": "/bin/teambrew"}}}));
        assert!(out.ends_with("}\n"));
    }

    #[test]
    fn adding_keeps_every_other_byte_and_key_order() {
        let text = "{\n    \"zeta\": 1,\n    \"alpha\": {\"x\": [1, 2]},\n    \"mcpServers\": {\n        \"other\": {\"command\": \"x\"}\n    }\n}\n";
        let out = set_member(text, "mcpServers", "teambrew", &json!({"command": "c", "args": ["mcp"]}), false).unwrap();
        // Everything before the insertion point is byte-identical.
        let at = text.find("\"x\"}\n").unwrap() + 4;
        assert_eq!(&out[..at], &text[..at]);
        assert!(out.ends_with("\n    }\n}\n"));
        let v = val(&out, false);
        assert_eq!(v["mcpServers"]["other"], json!({"command": "x"}));
        assert_eq!(v["mcpServers"]["teambrew"]["args"], json!(["mcp"]));
        // Order kept: zeta still before alpha; and the file's 4-space unit used.
        assert!(out.find("zeta").unwrap() < out.find("alpha").unwrap());
        assert!(
            out.contains("\n        \"teambrew\": {\n            \"args\": [\n                \"mcp\"\n            ],"),
            "{out}"
        );
    }

    #[test]
    fn replacing_changes_only_that_value() {
        let text = "{\"a\":1,\"mcpServers\":{\"teambrew\":{\"command\":\"old\"},\"b\":2},\"c\":3}";
        let out = set_member(text, "mcpServers", "teambrew", &json!({"command": "new"}), false).unwrap();
        assert!(out.starts_with("{\"a\":1,\"mcpServers\":{\"teambrew\":"));
        assert!(out.ends_with(",\"b\":2},\"c\":3}"));
        assert_eq!(val(&out, false)["mcpServers"]["teambrew"]["command"], "new");
    }

    #[test]
    fn missing_container_is_added_at_the_end_of_the_root() {
        let text = "{\n  \"numStartups\": 4,\n  \"projects\": {}\n}";
        let out = set_member(text, "mcpServers", "teambrew", &json!({"command": "c"}), false).unwrap();
        assert!(
            out.starts_with("{\n  \"numStartups\": 4,\n  \"projects\": {},\n  \"mcpServers\": {\n    \"teambrew\": {")
        );
        assert_eq!(val(&out, false)["projects"], json!({}));
    }

    #[test]
    fn empty_container_gets_indented_member() {
        let text = "{\n  \"servers\": {}\n}\n";
        let out = set_member(text, "servers", "teambrew", &json!({"type": "stdio"}), false).unwrap();
        assert_eq!(out, "{\n  \"servers\": {\n    \"teambrew\": {\n      \"type\": \"stdio\"\n    }\n  }\n}\n");
    }

    #[test]
    fn jsonc_comments_and_trailing_commas_survive() {
        let text = "// VS Code MCP servers\n{\n  /* mine */\n  \"servers\": {\n    \"git\": {\"type\": \"stdio\", \"command\": \"git-mcp\"}, // keep\n  },\n  \"inputs\": [],\n}\n";
        assert!(parse(text, false).is_err(), "strict JSON refuses comments");
        let out = set_member(text, "servers", "teambrew", &json!({"type": "stdio"}), true).unwrap();
        assert!(out.contains("// VS Code MCP servers") && out.contains("/* mine */") && out.contains("// keep"));
        let v = val(&out, true);
        assert_eq!(v["servers"]["git"]["command"], "git-mcp");
        assert_eq!(v["servers"]["teambrew"]["type"], "stdio");
        let back = remove_member(&out, "servers", "teambrew", true).unwrap().unwrap();
        assert_eq!(val(&back, true), val(text, true));
        assert!(back.contains("// keep"));
    }

    #[test]
    fn remove_first_middle_last_and_only() {
        let text = "{\n  \"mcpServers\": {\n    \"a\": 1,\n    \"teambrew\": {\"x\": 1},\n    \"b\": 2\n  }\n}\n";
        let out = remove_member(text, "mcpServers", "teambrew", false).unwrap().unwrap();
        assert_eq!(out, "{\n  \"mcpServers\": {\n    \"a\": 1,\n    \"b\": 2\n  }\n}\n");
        let out = remove_member(&out, "mcpServers", "b", false).unwrap().unwrap();
        assert_eq!(out, "{\n  \"mcpServers\": {\n    \"a\": 1\n  }\n}\n");
        let out = remove_member(&out, "mcpServers", "a", false).unwrap().unwrap();
        assert_eq!(out, "{\n  \"mcpServers\": {}\n}\n");
        assert!(remove_member(&out, "mcpServers", "a", false).unwrap().is_none());
        let first = "{\"mcpServers\":{\"teambrew\":1,\"z\":2}}";
        assert_eq!(
            remove_member(first, "mcpServers", "teambrew", false).unwrap().unwrap(),
            "{\"mcpServers\":{\"z\":2}}"
        );
    }

    #[test]
    fn round_trip_is_byte_identical() {
        let text = "{\r\n\t\"a\": \"\\u00e9\\\"q\",\r\n\t\"mcpServers\": {\r\n\t\t\"x\": null\r\n\t}\r\n}\r\n";
        let added = set_member(text, "mcpServers", "teambrew", &json!({"env": {"K": "v"}}), false).unwrap();
        assert!(added.contains("\r\n\t\t\"teambrew\": {\r\n\t\t\t\"env\""), "{added:?}");
        assert_eq!(remove_member(&added, "mcpServers", "teambrew", false).unwrap().unwrap(), text);
    }

    #[test]
    fn duplicates_are_all_removed_and_the_last_is_read() {
        let text = "{\"mcpServers\":{\"t\":1,\"t\":2}}";
        let root = parse(text, false).unwrap();
        let servers = find(&root, "mcpServers").unwrap();
        let m = find(&servers.value, "t").map(|m| m.key_start);
        assert_eq!(m, Some(text.rfind("\"t\"").unwrap()));
        assert_eq!(remove_member(text, "mcpServers", "t", false).unwrap().unwrap(), "{\"mcpServers\":{}}");
    }

    #[test]
    fn refuses_what_it_cannot_scan() {
        for bad in ["[1]", "{\"a\": }", "{\"a\": 1,}", "{\"a\" 1}", "{\"mcpServers\": 5}", "{} x"] {
            assert!(set_member(bad, "mcpServers", "t", &json!(1), false).is_err(), "{bad}");
        }
        assert!(set_member("{\"mcpServers\": null}", "mcpServers", "t", &json!(1), false).is_err());
    }

    #[test]
    fn windows_paths_and_spaces_escape_correctly() {
        let p = r"C:\Program Files\Teambrew\teambrew.exe";
        let out = set_member("{}", "mcpServers", "teambrew", &json!({"command": p}), false).unwrap();
        assert!(out.contains(r#""C:\\Program Files\\Teambrew\\teambrew.exe""#));
        assert_eq!(val(&out, false)["mcpServers"]["teambrew"]["command"], p);
    }

    #[test]
    fn decode_reads_jsonc_values() {
        let text = "{\"servers\": {\"t\": {\"a\": 1, // c\n}}}";
        let root = parse(text, true).unwrap();
        let s = find(&root, "servers").unwrap();
        let t = find(&s.value, "t").unwrap();
        assert_eq!(decode(text, &t.value, true), Some(json!({"a": 1})));
    }
}
