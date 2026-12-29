//! aide-agy against Go's internal/agyignore and internal/agytools: the Go
//! helper (`testdata/goagy`, built from those packages) answers each case,
//! and the Rust answer must be the same byte for byte: the rules' verdicts,
//! slimmed text and its accounting, the tools' definitions as an MCP client
//! lists them, and each tool's text, error and ignore traces on one
//! workspace (rebuilt before each apply_edits run, Go's and Rust's, and the
//! files it leaves compared too).

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};

use aide_agy::agyignore;
use aide_agy::agytools::{self, Env, SlimOptions};
use serde_json::{Value, json};

struct GoAgy {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl GoAgy {
    fn start(dir: &Path) -> GoAgy {
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let bin = dir.join("goagy");
        let st = Command::new("go")
            .current_dir(&repo)
            .args(["build", "-o"])
            .arg(&bin)
            .arg("./rust/crates/aide-agy/tests/testdata/goagy")
            .status()
            .expect("go build");
        assert!(st.success(), "go build of goagy failed");
        let mut child = Command::new(&bin).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("goagy");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        GoAgy { child, stdin, stdout }
    }

    fn ask(&mut self, case: &Value) -> Value {
        writeln!(self.stdin, "{case}").unwrap();
        self.stdin.flush().unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("goagy answered {line:?}: {e}"))
    }
}

impl Drop for GoAgy {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn write(dir: &Path, rel: &str, body: impl AsRef<[u8]>) {
    let full = dir.join(rel);
    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
    std::fs::write(full, body).unwrap();
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-c", "commit.gpgsign=false", "-c", "user.email=t@example.com", "-c", "user.name=T"])
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_DATE", "2020-01-02T03:04:05Z")
        .env("GIT_COMMITTER_DATE", "2020-01-02T03:04:05Z")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

// --- agyignore ---

#[test]
fn ignore_rules_match_go() {
    let dir = tempfile::tempdir().unwrap();
    let mut go = GoAgy::start(dir.path());
    let rule_sets = [
        agyignore::DEFAULT_TEMPLATE.to_string(),
        "\u{feff}# c\r\n   \r\n\\#h.md\r\n\\!b.md\r\ntrail\\   \r\nlit\\*s.txt\r\n10-笔记/\r\n/Home.md\r\n*.pyc\r\ndraft-?.txt\r\n报告?.md\r\n".into(),
        "**/generated/*.pb.go\na/**/b\nlogs/**\n!logs/keep.log\nbuild/*\n!build/keep.txt\nlocked/\n!locked/x.txt\nre/\n!re/\n".into(),
        "[a-c]*.txt\n[!x]y\n[^z]w\n[]]q\n*.[ch]\n\\[lit]\nfoo/**/\n/**\n!*.keep\n".into(),
        "secret/\n*.log\n!important.log\n/root-only\nmid/dle/\n**\n!**/\n".into(),
        "# nothing\n\n   \n!\n/\n".into(),
        "src/**/*_test.go\n*~\n.*\n!.gitignore\nDOCS/\n".into(),
    ];
    let paths: Vec<(&str, bool)> = vec![
        ("node_modules", true),
        ("a/node_modules/x.js", false),
        ("dist", false),
        ("x.min.js", false),
        ("a/b.map", false),
        ("#h.md", false),
        ("!b.md", false),
        ("trail ", false),
        ("trail", false),
        ("lit*s.txt", false),
        ("litXs.txt", false),
        ("10-笔记", true),
        ("10-笔记/d.md", false),
        ("Home.md", false),
        ("n/Home.md", false),
        ("a/b/m.pyc", false),
        ("draft-1.txt", false),
        ("draft-12.txt", false),
        ("报告一.md", false),
        ("x/generated/a.pb.go", false),
        ("generated/a.pb.go", false),
        ("a/b", true),
        ("a/x/y/b", false),
        ("logs/keep.log", false),
        ("logs/z/a.log", false),
        ("build/keep.txt", false),
        ("build/x", false),
        ("locked/x.txt", false),
        ("re/a", false),
        ("re", true),
        ("b.txt", false),
        ("d.txt", false),
        ("zy", false),
        ("xy", false),
        ("zw", false),
        ("]q", false),
        ("m.c", false),
        ("m.h", false),
        ("[lit]", false),
        ("l", false),
        ("foo/a/b", true),
        ("foo", true),
        ("a.keep", false),
        ("secret", true),
        ("secret", false),
        ("x/secret/y", false),
        ("important.log", false),
        ("a/b.log", false),
        ("root-only", false),
        ("x/root-only", false),
        ("mid/dle", true),
        ("a/mid/dle/x", false),
        ("src/a/b_test.go", false),
        ("src/b_test.go", false),
        ("a~", false),
        (".env", false),
        (".gitignore", false),
        ("docs", true),
        ("DOCS/x", false),
        ("Ä/ſ", false),
        ("", false),
        ("./a", false),
        ("a//b", false),
    ];
    let jpaths: Vec<Value> = paths.iter().map(|(r, d)| json!({"rel": r, "dir": d})).collect();
    for rules in &rule_sets {
        let want = go.ask(&json!({"fn": "ignore", "in": rules, "paths": jpaths}));
        let r = agyignore::parse(rules);
        let got: Vec<bool> = paths.iter().map(|(rel, d)| r.ignored(rel, *d)).collect();
        assert_eq!(json!({"empty": r.empty(), "ignored": got}), want, "rules {rules:?}");
    }
}

// --- slim ---

fn slim_inputs() -> Vec<String> {
    let mut v: Vec<String> = vec![
        String::new(),
        "short".into(),
        "\x1b[31mred\x1b[0m text\r\n\x1b]0;title\x07next\r\n".into(),
        "progress 1%\rprogress 50%\rprogress 100%\nnext line\n".into(),
        "a\n\n\n\n\nb\n   \n\t\nc".into(),
        "中文行\n".repeat(3000),
    ];
    let mut noisy = String::new();
    for i in 0..400 {
        noisy += &format!("Downloading package-{i}.tar.gz\n[{i}/400] Compiling crate{i} v0.1.0\n");
        if i % 97 == 0 {
            noisy += &format!("error[E0{i}]: something failed at src/lib.rs:{i}:7\n");
        }
    }
    noisy += "test result: FAILED. 3 passed; 1 failed\n";
    v.push(noisy);
    let mut big = String::new();
    for i in 0..5000 {
        big += &format!("line {i:05} {}\n", "x".repeat(i % 50));
    }
    v.push(big.clone());
    v.push(format!("{big}\npanic: runtime error: index out of range\ngoroutine 1 [running]:\nmain.main()\n{big}"));
    v.push(format!(
        "{}{}",
        "ok ".repeat(40000),
        "Traceback (most recent call last):\n  File \"x.py\", line 1\nValueError: bad\n"
    ));
    v.push("npm WARN deprecated x@1\n".repeat(200) + "done\n");
    v.push("\u{1b}[2K\u{1b}[1G".repeat(10) + "é\u{301}".repeat(5000).as_str());
    v
}

#[test]
fn slim_matches_go() {
    let dir = tempfile::tempdir().unwrap();
    let mut go = GoAgy::start(dir.path());
    for raw in slim_inputs() {
        for (max, is_error) in
            [(0usize, false), (0, true), (500, false), (500, true), (3000, true), (40, false), (100_000, false)]
        {
            let want = go.ask(&json!({"fn": "slim", "in": raw, "max": max, "err": is_error, "tool": "t"}));
            let r = agytools::slim_tool_output(
                &raw,
                &SlimOptions { max_bytes: max, is_error, tool_name: "t".into(), ..Default::default() },
            );
            let got = json!({"text": r.text, "slimmed": r.slimmed, "raw": r.raw_bytes, "kept": r.kept_bytes, "noise": r.removed_noise_lines});
            assert_eq!(got, want, "max {max} err {is_error} raw {:?}", &raw[..raw.len().min(80)]);
        }
    }
}

// --- tools/list ---

#[test]
fn tool_definitions_match_go() {
    let dir = tempfile::tempdir().unwrap();
    let mut go = GoAgy::start(dir.path());
    let want = go.ask(&json!({"fn": "tools"}));
    let want: BTreeMap<String, Value> = want
        .as_array()
        .expect("tools")
        .iter()
        .map(|t| {
            let name = t["name"].as_str().unwrap().to_string();
            (name, json!({"title": t["title"], "description": t["description"], "inputSchema": t["inputSchema"]}))
        })
        .collect();
    let got: BTreeMap<String, Value> = agytools::tools()
        .into_iter()
        .map(|t| {
            (t.name.to_string(), json!({"title": t.title, "description": t.description, "inputSchema": t.input_schema}))
        })
        .collect();
    assert_eq!(got, want);
}

// --- the tools on a workspace ---

/// The workspace every tool case runs on, rebuilt from nothing.
fn fixture(root: &Path) {
    let w = root.join("ws");
    let p = root.join("proj");
    let _ = std::fs::remove_dir_all(&w);
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    write(&p, ".antigravityignore", "secret/\n*.log\n!keep.log\n");
    write(
        &w,
        "src/main.go",
        "package main\n\nimport \"fmt\"\n\n/* block { comment\n} */\ntype Server struct {\n\tPort int // {\n\tName string\n}\n\ntype Handler interface {\n\tServe() error\n}\n\ntype ID = string\n\nfunc (s *Server) Start(ctx context.Context) error {\n\traw := `{ not a brace`\n\treturn nil\n}\n\nfunc main() {\n\tfmt.Println(\"needle Needle NEEDLE\")\n\tif true {\n\t\tfmt.Println(\"}\")\n\t}\n}\n",
    );
    write(
        &w,
        "web/app.tsx",
        "import x from 'y';\nexport interface Props {\n  title: string;\n}\nexport type Mode = 'a' | 'b';\nexport type Box<T> = {\n  v: T;\n};\nexport enum Color { Red, Green }\nexport default class App extends Base {\n  private count = 0;\n  constructor(p: Props) {\n    super(p);\n  }\n  async load<T>(id: string): Promise<T> {\n    const s = `${id} }`;\n    return fetch(s);\n  }\n  if (x) {}\n  render() {\n    return <div className=\"needle\">{this.count}</div>;\n  }\n}\nexport const handler = async (req: Req) => {\n  return 1;\n};\nconst simple = v => v;\nexport function* gen() {\n  yield 1;\n}\n",
    );
    write(
        &w,
        "py/tool.py",
        "\"\"\"Module doc.\n\ndef not_real():\n\"\"\"\nimport os\n\n\nclass Tool(Base):\n    '''Doc.'''\n\n    def __init__(self, a,\n                 b):  # trailing\n        self.a = a\n\n    async def run(self) -> None:\n        s = \"def fake():\"\n        return None\n\n\n@decorator\ndef top_level(x: int = 1) -> str:\n    # needle in comment\n    return str(x)\n\n\ndef last():\n    pass\n",
    );
    write(
        &w,
        "lib/core.rs",
        "//! needle doc\nuse std::fmt;\n\npub(crate) struct Engine<'a> {\n    name: &'a str,\n}\n\nimpl<'a> Engine<'a> {\n    pub fn new(name: &'a str) -> Self {\n        let c = '{';\n        Engine { name }\n    }\n}\n\npub trait Run {\n    fn run(&self);\n}\n\nmod inner {\n    pub enum E { A, B }\n}\n\npub async unsafe fn danger() {}\n\nextern \"C\" fn ffi() {\n}\n",
    );
    write(
        &w,
        "java/Main.java",
        "package x;\n\npublic final class Main {\n    private static int counter = 0;\n    public static void main(String[] args) {\n        for (int i = 0; i < 3; i++) {\n            System.out.println(\"needle\");\n        }\n    }\n\n    protected List<String> names(Map<String, Integer> m)\n    {\n        return null;\n    }\n}\n\ninterface Shape {\n    double area();\n}\n",
    );
    write(
        &w,
        "c/x.c",
        "#include <stdio.h>\n\nstatic int add(int a, int b) {\n    return a + b;\n}\n\nstruct point {\n    int x;\n};\n\nint main(void)\n{\n    if (add(1, 2)) {\n        return 0;\n    }\n    return 1;\n}\n",
    );
    write(
        &w,
        "kt/Svc.kt",
        "data class User(val id: String)\n\nobject Registry {\n    fun find(id: String): User? {\n        return null\n    }\n}\n\nsuspend fun main() {\n}\n",
    );
    write(
        &w,
        "swift/A.swift",
        "struct A {\n    mutating func go() {\n    }\n}\nextension A {\n    func more() -> Int {\n        return 1\n    }\n}\n",
    );
    write(
        &w,
        "dart/a.dart",
        "class W extends S {\n  @override\n  Widget build(BuildContext c) {\n    return X();\n  }\n  int get n => 1;\n}\n",
    );
    write(
        &w,
        "docs/guide.md",
        "# Guide\n\nIntro needle\n\n## Install ##\n\n```bash\n# not a heading\n```\n\n### Deep\n\n#### Deeper\n\n##### Too deep\n\n#NoSpace\n\n## Use\n\nText\n",
    );
    write(
        &w,
        "conf/app.yaml",
        "# comment\nserver:\n  port: 8080\n\"quoted key\": 1\n'single': 2\ndatabase:\n  dsn: x\n\n\n",
    );
    write(
        &w,
        "conf/pkg.json",
        "{\n  \"name\": \"demo\",\n  \"scripts\": {\n    \"test\": \"x\"\n  },\n  \"needle\": true\n}\n",
    );
    write(
        &w,
        "scripts/run.sh",
        "#!/bin/sh\n# needle\nfunction setup {\n  echo hi # {\n}\nteardown() {\n  :\n}\nhelper ()\n{\n  echo\n}\n",
    );
    write(&w, ".bashrc", "alias x=y\nmyfn() {\n  echo\n}\n");
    write(&w, "Makefile", "all:\n\tgo build {x}\n");
    write(&w, "crlf.txt", "\u{feff}first line\r\nneedle crlf\r\nthird\r\n");
    write(&w, "mixed.txt", "a\r\nb\nc\r\nd\n");
    write(&w, "unicode.txt", "Ärger und ärger\nſtraße STRASSE\n中文 needle 字符\nKelvin K sign\n");
    write(&w, "empty.txt", "");
    write(&w, "nonl.txt", "no newline needle");
    write(&w, "dup.txt", "same\nother\nsame\nsame\n");
    let mut big = String::new();
    for i in 1..=1500 {
        big += &format!("row {i} {} needle {}\n", "pad".repeat(i % 7), i * 3);
    }
    write(&w, "big/big.txt", &big);
    write(&w, "big/long.txt", format!("{} needle {}\n", "L".repeat(500), "R".repeat(500)));
    write(&w, "node_modules/dep/index.js", "needle in dep\n");
    write(&w, "dist/out.js", "function built() { needle }\n");
    write(&w, "secret/hidden.txt", "needle secret\n");
    write(&w, "logs/a.log", "needle log\n");
    write(&w, "logs/keep.log", "needle keep\n");
    write(&w, "bin/blob.bin", b"needle\x00\x01\x02");
    write(&w, "enc/utf16.txt", [0xff, 0xfe, b'n', 0, b'e', 0]);
    write(&w, "enc/bad.txt", b"bad \xff\xfe byte needle\n");
    write(&w, "ctrl.txt", b"\x01\x02\x03\x04\x05\x06\x07\x08\x0b\x0e needle");
    write(&w, "exec.sh", "#!/bin/sh\necho old\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(w.join("exec.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(w.join("dup.txt"), std::fs::Permissions::from_mode(0o600)).unwrap();
        let out = root.join("outside");
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join("o.txt"), "needle outside\n").unwrap();
        std::os::unix::fs::symlink(out.join("o.txt"), w.join("link.txt")).unwrap();
        std::os::unix::fs::symlink(&out, w.join("linkdir")).unwrap();
    }
    git(&w, &["init", "-q", "-b", "main"]);
    git(&w, &["add", "src", "docs", "crlf.txt"]);
    git(&w, &["commit", "-q", "-m", "first commit"]);
    git(&w, &["tag", "v1"]);
    write(&w, "src/main.go", std::fs::read_to_string(w.join("src/main.go")).unwrap() + "// changed\n");
}

/// Every file under the workspace: its bytes and mode (links: their target).
fn snapshot(root: &Path) -> BTreeMap<String, String> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
        let mut ents: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().collect();
        ents.sort_by_key(|e| e.file_name());
        for e in ents {
            let p = e.path();
            let rel = p.strip_prefix(base).unwrap().to_string_lossy().into_owned();
            if rel == ".git" {
                continue;
            }
            let md = std::fs::symlink_metadata(&p).unwrap();
            #[cfg(unix)]
            let mode = {
                use std::os::unix::fs::PermissionsExt;
                md.permissions().mode() & 0o777
            };
            #[cfg(not(unix))]
            let mode = 0;
            if md.file_type().is_symlink() {
                out.insert(rel, format!("link {}", std::fs::read_link(&p).unwrap().display()));
            } else if md.is_dir() {
                out.insert(rel.clone(), format!("dir {mode:o}"));
                walk(base, &p, out);
            } else {
                out.insert(rel, format!("{mode:o} {:?}", String::from_utf8_lossy(&std::fs::read(&p).unwrap())));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn mask_ms(s: &str) -> String {
    regex::Regex::new(r"(in|after) \d+ms\]").unwrap().replace_all(s, "$1 Nms]").into_owned()
}

fn rust_call(root: &Path, tool: &str, args: &str, verify: bool) -> Value {
    let traces = Arc::new(Mutex::new(Vec::<String>::new()));
    let t2 = traces.clone();
    let env = Env {
        work_dir: s(&root.join("ws")),
        project_dir: s(&root.join("proj")),
        allow_verify: verify,
        on_explicit_ignore: Some(Arc::new(move |rel: &str, tool: &str| {
            t2.lock().unwrap().push(format!("{tool}:{rel}"))
        })),
        ..Default::default()
    };
    let (text, err) = match agytools::call_tool(&env, tool, args.as_bytes()).expect("tool") {
        Ok(t) => (t, String::new()),
        Err(e) => (String::new(), e),
    };
    let traces = traces.lock().unwrap().clone();
    json!({"text": text, "err": err, "traces": if traces.is_empty() { Value::Null } else { json!(traces) }})
}

fn go_call(go: &mut GoAgy, root: &Path, tool: &str, args: &str, verify: bool) -> Value {
    go.ask(&json!({
        "fn": "call", "tool": tool, "in": args, "verify": verify,
        "work": s(&root.join("ws")), "proj": s(&root.join("proj")),
    }))
}

fn masked(mut v: Value) -> Value {
    for k in ["text", "err"] {
        if let Some(t) = v[k].as_str() {
            v[k] = json!(mask_ms(t));
        }
    }
    v
}

fn read_only_cases(tool: &str, cases: &[String], utf8_only: &[String]) {
    let dir = tempfile::tempdir().unwrap();
    let mut go = GoAgy::start(dir.path());
    fixture(dir.path());
    let n = cases.len();
    for (i, args) in cases.iter().chain(utf8_only).enumerate() {
        if i == n {
            // Go slims the bytes of a file that is not UTF-8, Rust its text
            // (each such byte one U+FFFD, as Go's JSON answer has it): their
            // byte counts differ, so the cases that slim go without it.
            std::fs::remove_file(dir.path().join("ws/enc/bad.txt")).unwrap();
        }
        let want = go_call(&mut go, dir.path(), tool, args, false);
        let got = rust_call(dir.path(), tool, args, false);
        assert_eq!(
            got,
            want,
            "{tool} {args}\n--- rust:\n{}\n--- go:\n{}",
            got["text"].as_str().unwrap_or(""),
            want["text"].as_str().unwrap_or("")
        );
    }
}

fn queries(qs: Value) -> String {
    json!({"queries": qs}).to_string()
}

#[test]
fn batch_search_matches_go() {
    let cases: Vec<String> = vec![
        queries(json!([{"pattern": "needle"}])),
        queries(json!([{"type": "text", "pattern": "needle", "case_sensitive": true, "context_lines": 0}])),
        queries(
            json!([{"type": "TEXT", "pattern": "NEEDLE", "caseSensitive": true, "contextLines": 3, "maxResults": 500}]),
        ),
        queries(
            json!([{"type": "text", "pattern": "ärger"}, {"type": "text", "pattern": "STRASSE"}, {"type": "text", "pattern": "k sign"}]),
        ),
        queries(json!([{"type": "text", "pattern": "needle", "output_mode": "count"}])),
        queries(json!([{"type": "text", "pattern": "needle", "output_mode": "files_with_matches", "max_results": 3}])),
        queries(json!([{"type": "text", "pattern": "needle", "max_results": 1}])),
        queries(json!([{"type": "text", "pattern": "needle", "path": "big"}])),
        queries(json!([{"type": "text", "pattern": "needle", "path": "big/long.txt"}])),
        queries(json!([{"type": "text", "pattern": "needle", "path": "secret"}])),
        queries(json!([{"type": "text", "pattern": "needle", "path": "logs/a.log"}])),
        queries(json!([{"type": "text", "pattern": "needle", "path": "node_modules"}])),
        queries(json!([{"type": "text", "pattern": "needle", "path": "dist/out.js"}])),
        queries(json!([{"type": "text", "pattern": "needle", "path": "nope/missing"}])),
        queries(json!([{"type": "text", "pattern": "needle", "path": "./src/../src"}])),
        queries(json!([{"type": "text", "pattern": "needle", "glob": "*.{go,rs}"}])),
        queries(json!([{"type": "text", "pattern": "needle", "glob": "docs/**"}])),
        queries(json!([{"type": "regex", "pattern": r"func\s+\(\w+ \*\w+\)"}])),
        queries(json!([{"type": "regex", "pattern": r"\bneedle\b", "case_sensitive": true, "output_mode": "count"}])),
        queries(json!([{"type": "regex", "pattern": r"^\s*#{2,3}\s", "glob": "*.md"}])),
        queries(json!([{"type": "regex", "pattern": r"[[:upper:]]{6}"}])),
        queries(json!([{"type": "regex", "pattern": r"\d{4}$", "path": "big", "context_lines": 2}])),
        queries(json!([{"type": "regex", "pattern": r"(?i)ärger|中文"}])),
        queries(json!([{"type": "glob", "pattern": "**/*.go"}])),
        queries(json!([{"type": "glob", "pattern": "*.txt"}])),
        queries(json!([{"type": "glob", "pattern": ""}])),
        queries(json!([{"type": "glob", "pattern": "**/*.{md,json,yaml}", "output_mode": "count"}])),
        queries(json!([{"type": "glob", "pattern": "[cj]*/*"}])),
        queries(json!([{"type": "glob", "pattern": "*.txt", "path": "big"}])),
        queries(json!([{"type": "glob", "pattern": "big.txt", "path": "big"}])),
        queries(json!([{"type": "glob", "pattern": "**", "path": "secret"}])),
        queries(json!([{"type": "glob", "pattern": "./src/*", "max_results": 1}])),
        queries(json!([{"type": "glob", "pattern": "{lib,py}/[a-z]*.?[sy]"}])),
        queries(json!([{"type": "fuzzy", "pattern": "main"}])),
        queries(json!([{"type": "fuzzy", "pattern": "core rs"}])),
        queries(json!([{"type": "fuzzy", "pattern": "GUIDE"}])),
        queries(json!([{"type": "fuzzy", "pattern": "src/main", "output_mode": "count"}])),
        queries(json!([{"type": "fuzzy", "pattern": "zzzqqq"}])),
        queries(json!([{"type": "fuzzy", "pattern": "t", "max_results": 2}])),
        queries(json!([{"type": "git", "pattern": "log --oneline -n 3"}])),
        queries(json!([{"type": "git", "pattern": "git status --short"}])),
        queries(json!([{"type": "git", "pattern": "show --stat HEAD", "path": "src"}])),
        queries(json!([{"type": "git", "pattern": "ls-files", "path": "docs/guide.md"}])),
        queries(json!([{"type": "git", "pattern": "diff --stat"}])),
        queries(json!([{"type": "git", "pattern": "tag -l"}])),
        queries(json!([{"type": "git", "pattern": "log -n 1 nosuchref"}])),
        queries(json!([{"type": "git", "pattern": "branch --list 'm*'"}])),
        queries(
            json!([{"type": "git", "pattern": "rev-parse --abbrev-ref HEAD"}, {"type": "text", "pattern": "needle"}]),
        ),
        // Errors.
        queries(json!([])),
        queries(json!((0..21).map(|i| json!({"pattern": format!("p{i}")})).collect::<Vec<_>>())),
        queries(json!([{"type": "semantic", "pattern": "x"}])),
        queries(json!([{"type": "text", "pattern": "  "}])),
        queries(json!([{"type": "text", "pattern": "x", "output_mode": "lines"}])),
        queries(json!([{"type": "text", "pattern": "x", "path": "../outside"}])),
        queries(json!([{"type": "text", "pattern": "x", "path": "/etc"}])),
        queries(json!([{"type": "text", "pattern": "x", "path": "linkdir"}])),
        queries(json!([{"type": "text", "pattern": "needle", "path": "link.txt"}])),
        queries(json!([{"type": "git", "pattern": "commit -m x"}])),
        queries(json!([{"type": "git", "pattern": "log --output=x"}])),
        queries(json!([{"type": "git", "pattern": "log \"unterminated"}])),
        queries(json!([{"type": "git", "pattern": "log ; id"}])),
        queries(json!([{"type": "git", "pattern": "-p log"}])),
        queries(json!([{"type": "git", "pattern": "git"}])),
        // Decoding.
        json!({"queries": json!([{"pattern": "needle", "path": "src"}]).to_string()}).to_string(),
        r#"{"Queries":"[{\"pattern\":\"needle\",\"path\":\"docs\"}]"}"#.into(),
        r#"{"queries":"[{\"pattern\":\"needle\"}"}"#.into(),
        r#"{"queries":[{"pattern":1}]}"#.into(),
        r#"{"queries":[{"pattern":"x","max_results":"5"}]}"#.into(),
        r#"{"queries":[{"pattern":"x","context_lines":1.5}]}"#.into(),
        r#"{"queries":[{"pattern":"x","case_sensitive":"yes"}]}"#.into(),
        r#"{"queries":[1]}"#.into(),
        r#"{"queries":{}}"#.into(),
        r#"{"queries":null}"#.into(),
        r#"[]"#.into(),
        r#"null"#.into(),
        r#"{"queries":[{"pattern":"x"}],}"#.into(),
        r#"{"queries":[{"pattern":"x\u00"}]}"#.into(),
        r#"{"queries":[{"pattern":"needle","pattern":"ärger","contextLines":2,"context_lines":0}]}"#.into(),
        "\u{feff}{}".into(),
        "{\"queries\":[{\"pattern\":\"a\u{7f}\"}]} x".into(),
    ];
    // Many queries at once: water-filled to the inline budget.
    let many: Vec<Value> = [
        "needle", "row", "pad", "def", "fn", "class", "return", "1", "2", "3", "e", "a", "s", "o", "i", "n", "t", "r",
        "l", "c",
    ]
    .iter()
    .map(|p| json!({"pattern": p, "context_lines": 2, "max_results": 200}))
    .collect();
    let slimmed = [
        queries(json!(many)),
        queries(
            json!([{"pattern": "e", "max_results": 200, "context_lines": 10}, {"pattern": "needle", "output_mode": "count"}]),
        ),
    ];
    read_only_cases("batch_search", &cases, &slimmed);
}

#[test]
fn quick_outline_matches_go() {
    let p = |paths: Value| json!({"paths": paths}).to_string();
    let files = [
        "src/main.go",
        "web/app.tsx",
        "py/tool.py",
        "lib/core.rs",
        "java/Main.java",
        "c/x.c",
        "kt/Svc.kt",
        "swift/A.swift",
        "dart/a.dart",
        "docs/guide.md",
        "conf/app.yaml",
        "conf/pkg.json",
        "scripts/run.sh",
        ".bashrc",
        "Makefile",
        "crlf.txt",
        "unicode.txt",
        "empty.txt",
        "nonl.txt",
        "bin/blob.bin",
        "enc/utf16.txt",
        "enc/bad.txt",
        "ctrl.txt",
        "secret/hidden.txt",
        "logs/a.log",
        "big/big.txt",
        "link.txt",
        "missing.go",
    ];
    let mut cases: Vec<String> = files.iter().map(|f| p(json!([f]))).collect();
    cases.extend([
        p(json!(files[..14])),
        p(json!(files)),
        p(json!(["."])),
        p(json!(["src", "docs", "conf"])),
        p(json!(["secret"])),
        p(json!(["node_modules"])),
        p(json!(["linkdir"])),
        p(json!(["src/main.go", "./src/main.go"])),
        p(json!([])),
        p(json!([""])),
        p(json!(["../x"])),
        p(json!((0..41).map(|i| format!("f{i}")).collect::<Vec<_>>())),
        p(json!((0..40).map(|_| "src").collect::<Vec<_>>())),
        r#"{"paths":"src/main.go"}"#.into(),
        r#"{"outlines":"[\"py/tool.py\",\"lib/core.rs\"]"}"#.into(),
        r#"{"files":["docs/guide.md"]}"#.into(),
        r#"{"paths":null,"files":"c/x.c"}"#.into(),
        r#"{"paths":"[1]"}"#.into(),
        r#"{"paths":"[\"x\""}"#.into(),
        r#"{"paths":[1,"a",true]}"#.into(),
        r#"{"paths":{"a":1}}"#.into(),
        r#"{}"#.into(),
        r#"[]"#.into(),
        r#"{"paths":["a"]"#.into(),
    ]);
    read_only_cases("quick_outline", &cases, &[]);
}

#[test]
fn apply_edits_matches_go() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut go = GoAgy::start(root);
    let e = |edits: Value| json!({"edits": edits}).to_string();
    let h = |t: &str, r: &str| json!({"target": t, "replacement": r});
    let cases: Vec<(String, bool)> = vec![
        (e(json!([{"path": "src/main.go", "hunks": [h("func main() {", "func main() { // edited")]}])), false),
        (e(json!([{"path": "crlf.txt", "hunks": [h("needle crlf\nthird", "one\ntwo\nthree")]}])), false),
        (e(json!([{"path": "mixed.txt", "hunks": [h("b\nc", "B\nC\nX"), h("d\n", "D\r\n")]}])), false),
        (e(json!([{"path": "dup.txt", "hunks": [{"target": "same", "replacement": "SAME", "replace_all": true}]}])), false),
        (e(json!([{"path": "dup.txt", "hunks": [h("same", "x")]}])), false),
        (e(json!([{"path": "dup.txt", "hunks": [{"target": "same", "replacement": "x", "start_line": 3, "end_line": 3}]}])), false),
        (e(json!([{"path": "dup.txt", "hunks": [{"target": "same", "replacement": "x", "start_line": 2}]}])), false),
        (e(json!([{"path": "dup.txt", "hunks": [{"target": "other", "replacement": "x", "start_line": 4, "end_line": 4}]}])), false),
        (e(json!([{"path": "big/big.txt", "hunks": [{"target": "row 700 ", "replacement": "ROW ", "start_line": 640, "end_line": 645}]}])), false),
        (e(json!([{"path": "big/big.txt", "hunks": [{"target": "row 700 ", "replacement": "ROW ", "start_line": 10, "end_line": 20}]}])), false),
        (e(json!([{"path": "big/big.txt", "hunks": [{"target": "row 700 padpad needle 2100\nrow 701 WRONG", "replacement": "x", "start_line": 690}]}])), false),
        (e(json!([{"path": "big/big.txt", "hunks": [{"target": "no such text at all", "replacement": "x", "end_line": 900}]}])), false),
        (e(json!([{"path": "big/big.txt", "hunks": [{"target": "row 7", "replacement": "x", "start_line": 5000}]}])), false),
        (e(json!([{"path": "py/tool.py", "hunks": [h("class Tool(Base):\n    '''Doc!'''", "x")]}])), false),
        (e(json!([{"path": "py/tool.py", "hunks": [h("def top_level(x: int = 2) -> str:\n    # needle in comment\n    return str(y)", "x")]}])), false),
        (e(json!([{"path": "lib/core.rs", "hunks": [h("Engine", "x")]}])), false),
        (e(json!([{"path": "lib/core.rs", "hunks": [h("pub trait Run {", "pub trait Run2 {"), h("pub trait Run {\n    fn run", "x")]}])), false),
        (e(json!([{"path": "new/dir/a.txt", "create": "hello\n"}, {"path": "new/b.txt", "create": ""}])), false),
        (e(json!([{"path": "nonl.txt", "create": "replaced\n"}])), false),
        (e(json!([{"path": "nonl.txt", "create": "replaced\n", "overwrite": true}])), false),
        (e(json!([{"path": "crlf.txt", "create": "new\r\ncontent\r\n", "overwrite": true}])), false),
        (e(json!([{"path": "exec.sh", "create": "#!/bin/sh\necho new\n", "overwrite": true}])), false),
        (e(json!([{"path": "exec.sh", "hunks": [h("old", "new")]}, {"path": "exec.sh", "hunks": [h("#!/bin/sh", "#!/bin/bash")]}])), false),
        (e(json!([{"path": "exec.sh", "hunks": [h("old", "old")]}])), false),
        (e(json!([{"path": "src", "create": "x", "overwrite": true}])), false),
        (e(json!([{"path": "bin/blob.bin", "hunks": [h("needle", "x")]}])), false),
        (e(json!([{"path": "bin/blob.bin", "create": "x", "overwrite": true}])), false),
        (e(json!([{"path": "enc/utf16.txt", "hunks": [h("n", "x")]}])), false),
        (e(json!([{"path": "enc/bad.txt", "hunks": [h("bad", "x")]}])), false),
        (e(json!([{"path": "enc/bad.txt", "create": "x", "overwrite": true}])), false),
        (e(json!([{"path": "link.txt", "hunks": [h("needle", "x")]}])), false),
        (e(json!([{"path": "linkdir/o.txt", "hunks": [h("needle", "x")]}])), false),
        (e(json!([{"path": "linkdir/new.txt", "create": "x"}])), false),
        (e(json!([{"path": ".git/config", "create": "x", "overwrite": true}])), false),
        (e(json!([{"path": "a/.GIT/x", "create": "x"}])), false),
        (e(json!([{"path": "../escape.txt", "create": "x"}])), false),
        (e(json!([{"path": "missing.txt", "hunks": [h("a", "b")]}])), false),
        (e(json!([{"path": "  "}, {"path": "src/main.go"}, {"path": "src/main.go", "create": "x", "hunks": [h("a", "b")]}])), false),
        (e(json!([{"path": "nonl.txt", "hunks": [h("", "x"), {"target": "no", "replacement": "x", "start_line": -1}, {"target": "no", "replacement": "x", "start_line": 3, "end_line": 2}, h("a\u{0}", "x")]}])), false),
        (e(json!([{"path": "new.txt", "create": "a\u{0}b"}])), false),
        (e(json!([{"path": "nonl.txt", "create": "x"}, {"path": "nonl.txt", "hunks": [h("no", "x")]}])), false),
        (e(json!([])), false),
        (e(json!((0..51).map(|i| json!({"path": format!("f{i}.txt"), "create": "x"})).collect::<Vec<_>>())), false),
        (e(json!([{"path": "unicode.txt", "hunks": [h("中文", "汉字"), h("ſtraße", "strasse")]}])), false),
        (e(json!([{"path": "src/main.go", "hunks": [h("func main() {", "func main() {")]}, {"path": "new.txt", "create": "n"}])), false),
        (json!({"edits": [{"path": "dup.txt", "hunks": [h("other", "x")]}], "dry_run": true}).to_string(), false),
        (json!({"edits": [{"path": "dup.txt", "hunks": [h("other", "x")]}], "dryRun": true, "verify": "echo hi"}).to_string(), true),
        (json!({"edits": [{"path": "dup.txt", "hunks": [h("other", "x")]}], "verify": "echo hi"}).to_string(), false),
        (json!({"edits": [{"path": "dup.txt", "hunks": [h("other", "x")]}], "verify": "echo out; echo err >&2; printf '%s' \"$CI\""}).to_string(), true),
        (json!({"edits": [{"path": "dup.txt", "hunks": [h("other", "x")]}], "verify": "cat dup.txt; exit 3", "verify_timeout_sec": 9999}).to_string(), true),
        (json!({"edits": [{"path": "dup.txt", "hunks": [h("other", "x")]}], "verify": "true", "verifyTimeoutSec": -5}).to_string(), true),
        (json!({"edits": [{"path": "dup.txt", "hunks": [h("other", "x")]}], "verify": "   "}).to_string(), false),
        (json!({"edits": [{"path": "dup.txt", "hunks": [h("other", "x")]}], "verify": "seq 1 3000"}).to_string(), true),
        // The forms edits come in.
        (json!({"edits": json!([{"path": "dup.txt", "hunks": [h("other", "x")]}]).to_string()}).to_string(), false),
        (json!({"edits": " [] "}).to_string(), false),
        (json!({"edits": ""}).to_string(), false),
        (json!({"edits": "[{"}).to_string(), false),
        (json!({"edits": "{}"}).to_string(), false),
        (r#"{"edits":null}"#.into(), false),
        (r#"{}"#.into(), false),
        (r#"{"edits":{}}"#.into(), false),
        (r#"{"edits":7}"#.into(), false),
        (r#"{"edits":[7]}"#.into(), false),
        (r#"{"edits":[{"path":3}]}"#.into(), false),
        (r#"{"edits":[{"PATH":"dup.txt","Hunks":[{"old_string":"other","new_string":"x"}]}]}"#.into(), false),
        (r#"{"edits":[{"path":"dup.txt","hunks":[{"oldText":"other","newText":"y","replaceAll":"no"}]}]}"#.into(), false),
        (r#"{"edits":[{"path":"dup.txt","hunks":[{"target":"other","replacement":"y","start_line":1.5}]}]}"#.into(), false),
        (r#"{"edits":[{"path":"dup.txt","hunks":{"target":"x"}}]}"#.into(), false),
        (r#"{"edits":[{"path":"dup.txt","hunks":[null,{"target":"other","replacement":"z"}]}]}"#.into(), false),
        (r#"{"edits":[{"path":"n.txt","create":5}]}"#.into(), false),
        (r#"{"edits":[{"path":"n.txt","create":null,"overwrite":"x"}]}"#.into(), false),
        (r#"{"edits":[{"path":"dup.txt","hunks":[{"target":"other","replacement":"q"}]}],"dry_run":"x"}"#.into(), false),
        (r#"{"edits":[],"verify":1}"#.into(), false),
        (r#"{"edits":[],"verify_timeout_sec":"1"}"#.into(), false),
        (r#"[1]"#.into(), false),
        (r#"{"edits":[1}"#.into(), false),
    ];
    for (args, verify) in &cases {
        fixture(root);
        let want = masked(go_call(&mut go, root, "apply_edits", args, *verify));
        let want_files = snapshot(&root.join("ws"));
        fixture(root);
        let got = masked(rust_call(root, "apply_edits", args, *verify));
        let got_files = snapshot(&root.join("ws"));
        assert_eq!(
            got,
            want,
            "apply_edits {args}\n--- rust:\n{}\n{}\n--- go:\n{}\n{}",
            got["text"].as_str().unwrap_or(""),
            got["err"].as_str().unwrap_or(""),
            want["text"].as_str().unwrap_or(""),
            want["err"].as_str().unwrap_or("")
        );
        assert_eq!(got_files, want_files, "files after apply_edits {args}");
    }
}
