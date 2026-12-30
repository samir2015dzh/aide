use std::sync::{Arc, Mutex};

use super::*;
use crate::agytools::MAX_INLINE_BYTES;
use crate::agytools::testutil::{s, write};

fn paths(p: &[&str]) -> QuickOutlineInput {
    QuickOutlineInput { paths: p.iter().map(|s| s.to_string()).collect() }
}

/// TestQuickOutlineMultiLanguageAndIgnore.
#[test]
fn multi_language_and_ignore() {
    let work = tempfile::tempdir().unwrap();
    let w = work.path();
    write(w, ".antigravityignore", "ignored.py\n");
    write(
        w,
        "svc.go",
        "package svc\ntype Server struct {\n\tport int\n}\nfunc (s *Server) Start() error {\n\treturn nil\n}\n",
    );
    write(
        w,
        "app.ts",
        "export interface Config {\n  host: string;\n}\nexport class Client {\n  async connect(): Promise<void> {\n    return;\n  }\n}\n",
    );
    write(
        w,
        "worker.py",
        "\"\"\"\ndef fake_inside_docstring():\n    pass\n\"\"\"\nclass Worker:\n    def run(self, task: str) -> bool:\n        return True\n\ndef helper() -> int:\n    return 1\n",
    );
    write(
        w,
        "lib.rs",
        "pub struct Engine<'a> {\n    name: &'a str,\n}\npub async fn execute<'a>(input: &'a str) -> usize {\n    input.len()\n}\n",
    );
    write(
        w,
        "Service.kt",
        "class OrderService {\n    suspend fun submitOrder(id: String): Boolean {\n        return true\n    }\n}\n",
    );
    write(
        w,
        "README.md",
        "# Project Title\nIntro\n```sh\n# comment inside code fence\n```\n## Architecture\nDetails\n",
    );
    write(w, "config.yaml", "server:\n  port: 8080\ndatabase:\n  dsn: sqlite\n");
    write(w, "package.json", "{\n  \"name\": \"demo\",\n  \"scripts\": {\n    \"test\": \"go test\"\n  }\n}\n");
    write(w, "build.sh", "#!/bin/sh\ndeploy_app() {\n  echo deploying\n}\n");
    write(w, "ignored.py", "def secret_fn():\n    return 42\n");

    let explicit = Arc::new(Mutex::new(Vec::<String>::new()));
    let e2 = explicit.clone();
    let env = Env {
        work_dir: s(w),
        on_explicit_ignore: Some(Arc::new(move |rel: &str, tool: &str| {
            e2.lock().unwrap().push(format!("{tool}:{rel}"))
        })),
        ..Default::default()
    };
    let out = quick_outline(
        &env,
        paths(&[
            "svc.go",
            "app.ts",
            "worker.py",
            "lib.rs",
            "Service.kt",
            "README.md",
            "config.yaml",
            "package.json",
            "build.sh",
        ]),
    )
    .unwrap();
    assert!(out.len() <= MAX_INLINE_BYTES);
    assert!(!out.contains("fake_inside_docstring") && !out.contains("comment inside code fence"), "{out}");
    for want in [
        "struct Server",
        "method (s *Server) Start() error",
        "interface export interface Config",
        "class export class Client",
        "class Worker",
        "method run(self, task: str) -> bool",
        "function helper() -> int",
        "struct Engine<'a>",
        "fn execute<'a>(input: &'a str) -> usize",
        "class OrderService",
        "method submitOrder(id: String): Boolean",
        "h1 Project Title",
        "h2 Architecture",
        "key server",
        "key scripts",
        "function deploy_app()",
    ] {
        assert!(out.contains(want), "missing {want:?} in:\n{out}");
    }
    // The exact lines of two of them.
    assert!(
        out.contains("## Outline: svc.go (7 lines)\n  [2-4] struct Server\n  [5-7] method (s *Server) Start() error"),
        "{out}"
    );
    assert!(out.contains("## Outline: worker.py (10 lines)\n  [5-7] class Worker\n    [6-7] method run(self, task: str) -> bool\n  [9-10] function helper() -> int"), "{out}");

    let exp = quick_outline(&env, paths(&["ignored.py"])).unwrap();
    assert!(exp.contains("[.antigravityignore explicit access: ignored.py]") && exp.contains("secret_fn"), "{exp}");
    assert_eq!(*explicit.lock().unwrap(), ["quick_outline:ignored.py"]);
}

#[test]
fn directories_errors_and_limits() {
    let work = tempfile::tempdir().unwrap();
    // The errors name the real path: on Windows no short name (RUNNER~1).
    let w = &aide_base::paths::real(work.path()).unwrap();
    write(w, "pkg/b.go", "package b\nfunc B() {}\n");
    write(w, "pkg/a.go", "package a\nfunc A() {\n}\n");
    write(w, "pkg/node_modules/x.js", "function x() {}\n");
    write(w, "bin.dat", b"\x00\x01\x02");
    write(w, "empty.txt", "");
    let env = Env { work_dir: s(w), ..Default::default() };
    let out = quick_outline(&env, paths(&["pkg", "bin.dat", "nope.go", "empty.txt"])).unwrap();
    let missing = aide_base::gofile::errno_text(&std::fs::metadata(w.join("nope.go")).unwrap_err());
    assert_eq!(
        out,
        "## Outline: pkg/a.go (3 lines)\n  [2-3] func A()\n\n\
         ## Outline: pkg/b.go (2 lines)\n  [2-2] func B() {}\n\n\
         ## Outline: bin.dat\nERROR: binary or non-UTF-8 file\n\n\
         ## Outline: nope.go\nERROR: lstat "
            .to_string()
            + &s(&w.join("nope.go"))
            + ": "
            + &missing
            + "\n\n## Outline: empty.txt (1 lines)\n(no top-level symbols detected)"
    );
    assert_eq!(quick_outline(&env, paths(&[])).unwrap_err(), "quick_outline: 'paths' must contain at least 1 path");
    assert_eq!(quick_outline(&env, paths(&[" "])).unwrap_err(), "quick_outline: paths[0] must be a non-empty string");
    assert_eq!(
        quick_outline(&env, paths(&["../x"])).unwrap_err(),
        "quick_outline: path \"../x\" escapes workspace root"
    );
    let many: Vec<String> = (0..41).map(|i| format!("f{i}")).collect();
    assert_eq!(
        quick_outline(&env, QuickOutlineInput { paths: many }).unwrap_err(),
        "quick_outline: 'paths' supports at most 40 paths per call (got 41)"
    );
}

#[test]
fn input_decoding() {
    let p = |j: &[u8]| QuickOutlineInput::from_json(j).map(|i| i.paths);
    assert_eq!(p(br#"{"paths":["a","b"]}"#).unwrap(), ["a", "b"]);
    assert_eq!(p(br#"{"files":" a.go "}"#).unwrap(), ["a.go"]);
    assert_eq!(p(br#"{"outlines":"[\"x\"]"}"#).unwrap(), ["x"]);
    assert_eq!(p(br#"{"paths":null,"files":["f"]}"#).unwrap(), ["f"]);
    assert_eq!(p(br#"{"paths":[1]}"#).unwrap_err(), "json: cannot unmarshal number into .0 of type string");
    assert_eq!(p(b"{}").unwrap(), Vec::<String>::new());
}

#[test]
fn extractors() {
    let outline = |rel: &str, src: &str| {
        let lines: Vec<&str> = src.split('\n').collect();
        extract_outline_symbols(rel, &lines)
            .into_iter()
            .map(|s| format!("{}[{}-{}] {} {}", s.depth, s.start_line, s.end_line, s.kind, s.signature))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        outline("a.ts", "const f = async (x) => {\n  return `}`;\n};\nfunction g() {}"),
        ["0[1-3] function f", "0[4-4] function function g() {}"]
    );
    assert_eq!(outline("a.c", "int main(int argc) {\n  if (x) {\n  }\n}\n"), ["0[1-4] function int main(int argc)"]);
    assert_eq!(
        outline("x.rs", "impl Foo<'a> {\n    fn bar(&self) -> char { '}' }\n}"),
        ["0[1-3] impl Foo<'a>", "1[2-2] fn bar(&self) -> char { '}' }"]
    );
    assert_eq!(outline("notes.md", "# A\n## B\ntext\n# C\n"), ["0[1-3] h1 A", "1[2-3] h2 B", "0[4-5] h1 C"]);
}
