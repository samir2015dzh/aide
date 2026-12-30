//! Writes what would otherwise be lists to keep by hand: the blocking
//! client of the local API (a method for each rpc of local.proto) and the
//! table of the tests (each `pub fn Test…` in src/cases).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

fn main() {
    let here = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let proto = here.join("../../../proto/aide/local/v1/local.proto");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", proto.display());
    println!("cargo:rerun-if-changed=src/cases");
    std::fs::write(out.join("local.rs"), local(&std::fs::read_to_string(&proto).expect("local.proto"))).unwrap();
    std::fs::write(out.join("tests.rs"), tests(&here.join("src/cases"))).unwrap();
}

/// A method for each `rpc Name(Request) returns ([stream] Response)`.
fn local(proto: &str) -> String {
    let mut s = String::from("impl Local {\n");
    let text: String = proto.lines().map(|l| l.split("//").next().unwrap_or("")).collect::<Vec<_>>().join(" ");
    for rpc in text.split(" rpc ").skip(1) {
        let (name, rest) = rpc.split_once('(').expect("an rpc's request");
        let (req, rest) = rest.split_once(')').expect("an rpc's request");
        let (_, rest) = rest.split_once('(').expect("an rpc's response");
        let (res, _) = rest.split_once(')').expect("an rpc's response");
        let (name, req, res) = (snake(name.trim()), rust_type(req.trim()), res.trim());
        match res.strip_prefix("stream ") {
            None => writeln!(
                s,
                "    pub fn {name}(&self, req: {req}) -> Result<{}, ConnectError> {{\n        block(self.client.{name}(req)).map(|r| r.into_owned())\n    }}",
                rust_type(res)
            ),
            Some(res) => writeln!(
                s,
                "    pub fn {name}(&self, req: {req}) -> Result<Stream<{}>, ConnectError> {{\n        let mut stream = block(self.client.{name}(req))?;\n        Ok(Stream::of(async move |tx: Sender<Item<{}>>| loop {{\n            match stream.message().await {{\n                Ok(Some(m)) => if tx.send(Ok(m.to_owned_message())).is_err() {{ return }},\n                Ok(None) => return,\n                Err(e) => {{ let _ = tx.send(Err(e)); return }}\n            }}\n        }}))\n    }}",
                rust_type(res.trim()),
                rust_type(res.trim())
            ),
        }
        .unwrap();
    }
    s + "}\n"
}

fn rust_type(name: &str) -> String {
    let name = name.trim_start_matches('.');
    if name.contains('.') {
        format!("::aide_proto::{}", name.replace('.', "::"))
    } else {
        format!("::aide_proto::aide::local::v1::{name}")
    }
}

/// GetMCPAddress is get_mcp_address, as connectrpc-build names it.
fn snake(name: &str) -> String {
    let c: Vec<char> = name.chars().collect();
    let mut s = String::new();
    for i in 0..c.len() {
        let starts = c[i].is_uppercase()
            && i > 0
            && (!c[i - 1].is_uppercase() || c.get(i + 1).is_some_and(|n| n.is_lowercase()));
        if starts {
            s.push('_');
        }
        s.extend(c[i].to_lowercase());
    }
    s
}

/// The table of the tests, with the `#[cfg]` of the test or of its file's
/// `mod` line; it fails the build on a file cases/mod.rs doesn't name.
fn tests(dir: &Path) -> String {
    let mods = std::fs::read_to_string(dir.join("mod.rs")).expect("cases/mod.rs");
    let mut files: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter_map(|n| n.strip_suffix(".rs").map(str::to_string))
        .filter(|n| n != "mod")
        .collect();
    files.sort();
    let mut s = String::from("pub const TESTS: &[Test] = &[\n");
    for f in files {
        let decl = format!("pub mod {f};");
        let lines: Vec<&str> = mods.lines().map(str::trim).collect();
        let at = lines.iter().position(|l| *l == decl);
        let at = at.unwrap_or_else(|| panic!("src/cases/mod.rs does not name {f}"));
        let file_cfg = lines[..at].last().filter(|l| l.starts_with("#[cfg(")).copied().unwrap_or("");
        let text = std::fs::read_to_string(dir.join(format!("{f}.rs"))).unwrap();
        let mut cfg = "";
        for l in text.lines() {
            if let Some(name) = l.strip_prefix("pub fn Test") {
                let name: String = name.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                writeln!(
                    s,
                    "    {file_cfg}\n    {cfg}\n    Test {{ name: \"Test{name}\", run: cases::{f}::Test{name} }},"
                )
                .unwrap();
            }
            cfg = if l.starts_with("#[cfg(") { l } else { "" };
        }
    }
    s + "];\n"
}
