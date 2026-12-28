//! The part of go.yaml.in/yaml/v3's `Node` that DSH's configuration
//! needs (dshpresets.go, dshproviders.go): a document read as nodes, each
//! with its tag (`!!str`, `!!bool`, and DSH's `!!js` expressions, kept as
//! written), and an overlay written back the way yaml.v3's Marshal writes
//! it (block style, four spaces a level). What is written reads as what
//! was read: values keep their tags and their strings; comments, anchors
//! and flow style are not kept.

use std::collections::HashMap;

use yaml_rust2::parser::{Event, MarkedEventReceiver, Parser, Tag};
use yaml_rust2::scanner::{Marker, TScalarStyle};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Scalar,
    Sequence,
    Mapping,
}

/// How a scalar was written (None: made here).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Style {
    None,
    Plain,
    Single,
    Double,
    Block,
}

/// `yaml.Node`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Node {
    pub kind: Kind,
    /// As yaml.v3 says it: "!!str", "!!bool", "!!int", "!!null", "!!map",
    /// "!!seq", or the tag written ("!!js", "!local", "!<verbatim>").
    pub tag: String,
    /// The tag was written, not resolved.
    pub explicit: bool,
    pub value: String,
    pub style: Style,
    /// A mapping's keys and values in turn, or a sequence's items.
    pub content: Vec<Node>,
}

impl Node {
    /// A string scalar made here.
    pub fn str(v: &str) -> Node {
        Node {
            kind: Kind::Scalar,
            tag: "!!str".into(),
            explicit: false,
            value: v.into(),
            style: Style::None,
            content: Vec::new(),
        }
    }

    /// An empty mapping made here.
    pub fn mapping() -> Node {
        Node {
            kind: Kind::Mapping,
            tag: "!!map".into(),
            explicit: false,
            value: String::new(),
            style: Style::None,
            content: Vec::new(),
        }
    }

    /// `value`: a mapping's value for key (None if none).
    pub fn get(&self, key: &str) -> Option<&Node> {
        if self.kind != Kind::Mapping {
            return None;
        }
        self.content.as_chunks::<2>().0.iter().find(|[k, _]| k.value == key).map(|[_, v]| v)
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut Node> {
        if self.kind != Kind::Mapping {
            return None;
        }
        self.content.as_chunks_mut::<2>().0.iter_mut().find(|[k, _]| k.value == key).map(|[_, v]| v)
    }

    /// A mapping's keys and values.
    pub fn pairs(&self) -> impl Iterator<Item = (&Node, &Node)> {
        self.content.as_chunks::<2>().0.iter().map(|[k, v]| (k, v))
    }

    pub fn is_true(&self) -> bool {
        self.kind == Kind::Scalar && self.tag == "!!bool" && self.value == "true"
    }
}

/// `get` on an optional node (Go's value(nil, key) is nil).
pub(crate) fn value<'a>(m: Option<&'a Node>, key: &str) -> Option<&'a Node> {
    m.and_then(|m| m.get(key))
}

/// `yaml.Unmarshal` into a Node: the first document's root, None for
/// none (an empty file).
pub(crate) fn parse(text: &str) -> Result<Option<Node>, String> {
    let mut b = Builder::default();
    let mut p = Parser::new_from_str(text);
    p.load(&mut b, false).map_err(|e| e.to_string())?;
    Ok(b.root)
}

#[derive(Default)]
struct Builder {
    stack: Vec<(Node, usize)>,
    anchors: HashMap<usize, Node>,
    root: Option<Node>,
}

impl Builder {
    fn add(&mut self, n: Node, anchor: usize) {
        if anchor > 0 {
            self.anchors.insert(anchor, n.clone());
        }
        match self.stack.last_mut() {
            Some((top, _)) => top.content.push(n),
            None => {
                if self.root.is_none() {
                    self.root = Some(n);
                }
            }
        }
    }
}

impl MarkedEventReceiver for Builder {
    fn on_event(&mut self, ev: Event, _mark: Marker) {
        match ev {
            Event::Scalar(v, style, anchor, tag) => {
                let n = scalar(v, style, tag);
                self.add(n, anchor);
            }
            Event::Alias(id) => {
                // yaml.v3 keeps the alias; the value it names reads the same.
                let n = self.anchors.get(&id).cloned().unwrap_or_else(|| Node::str(""));
                self.add(n, 0);
            }
            Event::SequenceStart(anchor, tag) => self.stack.push((collection(Kind::Sequence, tag), anchor)),
            Event::MappingStart(anchor, tag) => self.stack.push((collection(Kind::Mapping, tag), anchor)),
            Event::SequenceEnd | Event::MappingEnd => {
                if let Some((n, anchor)) = self.stack.pop() {
                    self.add(n, anchor);
                }
            }
            _ => {}
        }
    }
}

/// A tag as written ("!!js" for tag:yaml.org,2002:js).
fn tag_text(t: &Tag) -> String {
    match (t.handle.as_str(), t.suffix.as_str()) {
        ("tag:yaml.org,2002:", s) => format!("!!{s}"),
        ("!", s) => format!("!{s}"),
        ("", "!") => "!".into(),
        (h, s) => format!("!<{h}{s}>"),
    }
}

fn collection(kind: Kind, tag: Option<Tag>) -> Node {
    let (tag, explicit) = match tag {
        Some(t) => (tag_text(&t), true),
        None => ((if kind == Kind::Mapping { "!!map" } else { "!!seq" }).to_string(), false),
    };
    Node { kind, tag, explicit, value: String::new(), style: Style::None, content: Vec::new() }
}

fn scalar(v: String, style: TScalarStyle, tag: Option<Tag>) -> Node {
    let style = match style {
        TScalarStyle::Plain => Style::Plain,
        TScalarStyle::SingleQuoted => Style::Single,
        TScalarStyle::DoubleQuoted => Style::Double,
        TScalarStyle::Literal | TScalarStyle::Folded => Style::Block,
    };
    let (tag, explicit) = match tag {
        Some(t) => (tag_text(&t), true),
        None if style == Style::Plain => (resolve(&v).to_string(), false),
        None => ("!!str".to_string(), false),
    };
    Node { kind: Kind::Scalar, tag, explicit, value: v, style, content: Vec::new() }
}

/// The tag yaml.v3 resolves a plain scalar to.
fn resolve(v: &str) -> &'static str {
    static INT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^(?:[-+]?[0-9][0-9_]*|0x[0-9a-fA-F_]+|0o[0-7_]+|0b[01_]+)$").expect("int")
    });
    static FLOAT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^(?:[-+]?(?:\.[0-9]+|[0-9][0-9_]*(?:\.[0-9_]*)?)(?:[eE][-+]?[0-9]+)?|[-+]?\.(?:inf|Inf|INF)|\.(?:nan|NaN|NAN))$")
            .expect("float")
    });
    match v {
        "" | "~" | "null" | "Null" | "NULL" => "!!null",
        "true" | "True" | "TRUE" | "false" | "False" | "FALSE" => "!!bool",
        _ if INT.is_match(v) => "!!int",
        _ if FLOAT.is_match(v) => "!!float",
        _ => "!!str",
    }
}

/// `yaml.Marshal([]any{map[string]any{"id": id, "config": config}})`: a
/// --patch overlay's one row (a map's keys in order: config, id).
pub(crate) fn marshal_row(id: &str, config: &Node) -> String {
    let mut row = Node::mapping();
    row.content = vec![Node::str("config"), config.clone(), Node::str("id"), Node::str(id)];
    let mut list = collection(Kind::Sequence, None);
    list.content.push(row);
    marshal(&list)
}

/// `yaml.Marshal` of a node.
pub(crate) fn marshal(n: &Node) -> String {
    let mut out = String::new();
    match n.kind {
        Kind::Scalar => {
            out.push_str(&scalar_text(n));
            out.push('\n');
        }
        _ if n.content.is_empty() => {
            out.push_str(&empty_text(n));
            out.push('\n');
        }
        Kind::Sequence => sequence(&mut out, n, 0, false),
        Kind::Mapping => mapping(&mut out, n, 0, 4, false),
    }
    out
}

fn pad(out: &mut String, col: usize) {
    out.extend(std::iter::repeat_n(' ', col));
}

fn tag_prefix(n: &Node) -> String {
    if n.explicit { format!("{} ", n.tag) } else { String::new() }
}

fn empty_text(n: &Node) -> String {
    let e = if n.kind == Kind::Mapping { "{}" } else { "[]" };
    format!("{}{e}", tag_prefix(n))
}

/// A sequence, its dashes at column dash; the first on the line begun.
fn sequence(out: &mut String, n: &Node, dash: usize, inline: bool) {
    for (i, it) in n.content.iter().enumerate() {
        if i > 0 || !inline {
            pad(out, dash);
        }
        out.push('-');
        match it.kind {
            Kind::Scalar => line_value(out, it),
            _ if it.content.is_empty() => {
                out.push(' ');
                out.push_str(&empty_text(it));
                out.push('\n');
            }
            _ if it.explicit => {
                out.push(' ');
                out.push_str(&it.tag);
                out.push('\n');
                nested(out, it, dash + 2, dash + 4, false);
            }
            _ => {
                out.push(' ');
                nested(out, it, dash + 2, dash + 4, true);
            }
        }
    }
}

/// A sequence item's or a mapping value's collection.
fn nested(out: &mut String, n: &Node, at: usize, child: usize, inline: bool) {
    match n.kind {
        Kind::Mapping => mapping(out, n, at, child, inline),
        _ => sequence(out, n, at, inline),
    }
}

/// A mapping, its keys at column key and what they hold at column child;
/// the first on the line begun.
fn mapping(out: &mut String, n: &Node, key: usize, child: usize, inline: bool) {
    for (i, (k, v)) in n.pairs().enumerate() {
        if i > 0 || !inline {
            pad(out, key);
        }
        out.push_str(&scalar_text(k));
        out.push(':');
        match v.kind {
            Kind::Scalar => line_value(out, v),
            _ if v.content.is_empty() => {
                out.push(' ');
                out.push_str(&empty_text(v));
                out.push('\n');
            }
            Kind::Mapping => {
                if v.explicit {
                    out.push(' ');
                    out.push_str(&v.tag);
                }
                out.push('\n');
                mapping(out, v, child, child + 4, false);
            }
            Kind::Sequence => {
                if v.explicit {
                    out.push(' ');
                    out.push_str(&v.tag);
                }
                out.push('\n');
                sequence(out, v, child, false);
            }
        }
    }
}

/// A scalar after "-" or "key:", and the line's end.
fn line_value(out: &mut String, v: &Node) {
    let t = scalar_text(v);
    if !t.is_empty() {
        out.push(' ');
        out.push_str(&t);
    }
    out.push('\n');
}

/// A scalar as written: its tag when it was written, and its value as
/// it was quoted (a value that cannot stay so, double-quoted).
fn scalar_text(n: &Node) -> String {
    let v = &n.value;
    let multi = v.contains('\n') || v.chars().any(|c| c.is_control() && c != '\t');
    let body = match n.style {
        Style::Plain if v.is_empty() => {
            if n.explicit {
                "\"\"".into()
            } else {
                String::new()
            }
        }
        Style::Plain if !multi => v.clone(),
        Style::Single if !multi && !v.contains('\t') => format!("'{}'", v.replace('\'', "''")),
        Style::None if plain_safe(v) && (n.explicit || resolve(v) == n.tag) => v.clone(),
        _ => double_quoted(v),
    };
    if body.is_empty() { tag_prefix(n).trim_end().to_string() } else { format!("{}{body}", tag_prefix(n)) }
}

/// Whether s, written plain, reads back as s in block context.
fn plain_safe(s: &str) -> bool {
    let Some(first) = s.chars().next() else { return false };
    if s.starts_with(' ') || s.ends_with(' ') || s.chars().any(|c| c.is_control()) {
        return false;
    }
    if "-?:,[]{}#&*!|>'\"%@`".contains(first) {
        let next = s[first.len_utf8()..].chars().next();
        // "-x", "?x", ":x" are plain; the others never start one.
        if !("-?:".contains(first) && next.is_some_and(|c| c != ' ')) {
            return false;
        }
    }
    !(s.contains(": ") || s.contains(" #") || s.ends_with(':'))
}

/// `"..."` with YAML's escapes.
fn double_quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\0"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => out.push_str(&format!("\\x{:02X}", c as u32)),
            '\u{feff}' | '\u{2028}' | '\u{2029}' | '\u{85}' => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marshal_as_yaml_v3() {
        // A row made here: yaml.v3's layout exactly.
        let mut config = Node::mapping();
        config.content = vec![Node::str("defaultPreset"), Node::str("danger-full-access")];
        assert_eq!(marshal_row("perm", &config), "- config:\n    defaultPreset: danger-full-access\n  id: perm\n");
        // Read and written back: the layout yaml.v3 gives (block style), tags and
        // quoting kept, every value as it was.
        let src = "presets:\n  read-only:\n    sandbox: read-only\n  danger:\n    description: !!js \"'Full ' + 'access'\"\n    mode: !!js process.env.X ?? 'workspace-write'\n    nested:\n      - id: v4\n        x: 1\n        m:\n          k: 1\n          s:\n            - a\n        l:\n          - x\n      - plain\n      - - inner\n        - two\n    empty: {}\n    emptyl: []\n    quoted: \"true\"\n    sq: 'it''s'\n    multi: |\n      line one\n    s: \"with: colon\"\n    local: !foo bar\n    nl: \"a\\nb\"\n    uni: \"中文\"\n";
        let n = parse(src).unwrap().unwrap();
        let got = marshal_row("x", &n);
        let want = "- config:\n    presets:\n        read-only:\n            sandbox: read-only\n        danger:\n            description: !!js \"'Full ' + 'access'\"\n            mode: !!js process.env.X ?? 'workspace-write'\n            nested:\n                - id: v4\n                  x: 1\n                  m:\n                    k: 1\n                    s:\n                        - a\n                  l:\n                    - x\n                - plain\n                - - inner\n                  - two\n            empty: {}\n            emptyl: []\n            quoted: \"true\"\n            sq: 'it''s'\n            multi: \"line one\\n\"\n            s: \"with: colon\"\n            local: !foo bar\n            nl: \"a\\nb\"\n            uni: \"中文\"\n  id: x\n";
        assert_eq!(got, want);
        // Read back, the same values with the same tags (block scalars come
        // back double-quoted).
        let back = parse(&got).unwrap().unwrap();
        fn same(a: &Node, b: &Node) -> bool {
            a.kind == b.kind
                && a.tag == b.tag
                && a.value == b.value
                && a.content.len() == b.content.len()
                && a.content.iter().zip(&b.content).all(|(x, y)| same(x, y))
        }
        assert!(same(value(back.content.first(), "config").unwrap(), &n), "read back:\n{got}");
        // Tags as yaml.v3 resolves them.
        let t = parse("a: true\nb: \"true\"\nc: !!js x\nd: 1\ne:\nf: yes\n").unwrap().unwrap();
        let tags: Vec<&str> = t.pairs().map(|(_, v)| v.tag.as_str()).collect();
        assert_eq!(tags, ["!!bool", "!!str", "!!js", "!!int", "!!null", "!!str"]);
        assert!(parse("").unwrap().is_none());
        assert!(parse("a: [").is_err());
    }
}
