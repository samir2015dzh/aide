use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use super::*;
use crate::agytools::testutil::s;

fn hunk(target: &str, replacement: &str) -> EditHunk {
    EditHunk { target: target.into(), replacement: replacement.into(), ..Default::default() }
}

fn files(v: Vec<FileEdit>) -> ApplyEditsInput {
    ApplyEditsInput { edits: Edits::Files(v), ..Default::default() }
}

fn fe(path: &str, hunks: Vec<EditHunk>) -> FileEdit {
    FileEdit { path: path.into(), hunks, ..Default::default() }
}

#[cfg(unix)]
fn mode_of(p: &std::path::Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

/// TestApplyEditsAtomicValidationDriftBOMRollbackAndVerify.
#[test]
fn atomic_validation_drift_bom_rollback_and_verify() {
    let work = tempfile::tempdir().unwrap();
    let spill = tempfile::tempdir().unwrap();
    let w = work.path();
    let file_a = w.join("script.sh");
    let orig_a = "\u{feff}#!/bin/sh\r\necho \"old\"\r\nexit 0\r\n";
    aide_base::gofile::write_file(&file_a, orig_a.as_bytes(), 0o755).unwrap();
    let mut b_lines = vec!["package sample".to_string()];
    b_lines.extend((1..=40).map(|i| format!("// spacer comment {i:02}")));
    b_lines.extend(["func ComputeTotalScore(items []int) int {", "\treturn len(items)", "}"].map(String::from));
    std::fs::write(w.join("score.go"), b_lines.join("\n") + "\n").unwrap();
    let env = Env { work_dir: s(w), spill_dir: s(&spill.path().join("spills")), ..Default::default() };
    let read_a = || std::fs::read_to_string(&file_a).unwrap();

    // 1. A miss in file #2 leaves file #1 alone, and shows a numbered region.
    let err = apply_edits(
        &env,
        files(vec![
            fe("script.sh", vec![hunk("echo \"old\"", "echo \"mutated\"")]),
            fe(
                "score.go",
                vec![hunk(
                    "func ComputeTotalScore(items []int) int {\n\treturn 99999\n}",
                    "func ComputeTotalScore() {}",
                )],
            ),
        ]),
    )
    .unwrap_err();
    assert!(err.contains("ComputeTotalScore") && err.contains("42:"), "{err}");
    assert_eq!(read_a(), orig_a);

    // 2. .git, UTF-16, symlinks, overlaps, and verify without permission.
    std::fs::create_dir_all(w.join(".git")).unwrap();
    let create =
        |p: &str, c: &str| FileEdit { path: p.into(), create: Some(c.into()), overwrite: true, ..Default::default() };
    assert!(apply_edits(&env, files(vec![create(".git/config", "bad")])).is_err());
    std::fs::write(w.join("utf16.txt"), [0xff, 0xfe, b'h', 0, b'i', 0]).unwrap();
    let e = apply_edits(&env, files(vec![fe("utf16.txt", vec![hunk("hi", "bye")])])).unwrap_err();
    assert!(e.contains("UTF-16 LE encoded file is not supported"), "{e}");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&file_a, w.join("sym.sh")).unwrap();
        let e = apply_edits(&env, files(vec![fe("sym.sh", vec![hunk("old", "new")])])).unwrap_err();
        assert!(e.contains("symlink"), "{e}");
    }
    let e = apply_edits(
        &env,
        files(vec![fe(
            "score.go",
            vec![
                hunk("func ComputeTotalScore(items []int) int {\n\treturn len(items)", "A"),
                hunk("\treturn len(items)\n}", "B"),
            ],
        )]),
    )
    .unwrap_err();
    assert!(e.contains("overlap"), "{e}");
    let e = apply_edits(
        &env,
        ApplyEditsInput { verify: "echo ok".into(), ..files(vec![fe("script.sh", vec![hunk("old", "new")])]) },
    )
    .unwrap_err();
    assert!(e.contains("permission"), "{e}");
    assert_eq!(read_a(), orig_a);

    // 3. An OS error on the second write rolls the first back.
    let new_content = "package sample\nconst Version = 1\n";
    COMMIT_FAULT.with(|h| {
        *h.borrow_mut() =
            Some(Box::new(|_: &str, idx: usize| (idx == 1).then(|| "simulated disk full on second file".to_string())))
    });
    let e = apply_edits(
        &env,
        files(vec![
            fe("script.sh", vec![hunk("echo \"old\"", "echo \"rolled_back\"")]),
            FileEdit { path: "sub/created.go".into(), create: Some(new_content.into()), ..Default::default() },
        ]),
    )
    .unwrap_err();
    COMMIT_FAULT.with(|h| *h.borrow_mut() = None);
    assert_eq!(e, "apply_edits commit failed (changes rolled back): simulated disk full on second file");
    assert_eq!(read_a(), orig_a);
    assert!(!w.join("sub/created.go").exists());

    // 4. Edits as a JSON string: drift recovery, BOM, CRLF and mode kept, verify run.
    let env_verify = Env { allow_verify: true, ..env.clone() };
    let json = serde_json::json!([
        {"path": "script.sh", "hunks": [{"target": "echo \"old\"", "replacement": "echo \"updated\"\n# second line"}]},
        {"path": "score.go", "hunks": [{
            "target": "func ComputeTotalScore(items []int) int {\n\treturn len(items)\n}",
            "replacement": "func ComputeTotalScore(items []int) int {\n\treturn len(items) * 2\n}",
            "start_line": 10, "end_line": 12,
        }]},
        {"path": "created/info.txt", "create": new_content},
    ]);
    let out = apply_edits(
        &env_verify,
        ApplyEditsInput {
            edits: Edits::Text(json.to_string()),
            verify: "echo VERIFY_SUCCESS_MARKER".into(),
            verify_timeout_sec: 10,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(out.contains("drift-recovered: L10-12->L42-44") && out.contains("VERIFY_SUCCESS_MARKER"), "{out}");
    assert!(
        out.starts_with("Applied edits (3 file(s) written):\n- script.sh: applied 1 hunk(s) (+1 lines)\n"),
        "{out}"
    );
    assert_eq!(read_a(), "\u{feff}#!/bin/sh\r\necho \"updated\"\r\n# second line\r\nexit 0\r\n");
    #[cfg(unix)]
    assert_eq!(mode_of(&file_a), 0o755);
    assert_eq!(std::fs::read_to_string(w.join("created/info.txt")).unwrap(), new_content);
}

/// TestAuditApplyEditsDynamicModeAndSanitizedEnv.
#[test]
fn dynamic_mode_and_sanitized_env() {
    let ws = tempfile::tempdir().unwrap();
    std::fs::write(ws.path().join("a.txt"), "hello\n").unwrap();
    // 0 read-only, 1 workspace-write, 2 danger-full-access.
    let mode = Arc::new(AtomicU8::new(0));
    let (m1, m2) = (mode.clone(), mode.clone());
    let env = Env {
        work_dir: s(ws.path()),
        allow_verify: true, // stale: allow_verify_fn wins
        allow_write_fn: Some(Arc::new(move || m1.load(Ordering::SeqCst) != 0)),
        allow_verify_fn: Some(Arc::new(move || m2.load(Ordering::SeqCst) == 2)),
        ..Default::default()
    };
    let input = || files(vec![fe("a.txt", vec![hunk("hello", "world")])]);
    assert_eq!(
        apply_edits(&env, input()).unwrap_err(),
        "apply_edits: modifying files is not allowed in read-only mode (0 files modified)"
    );
    mode.store(1, Ordering::SeqCst);
    assert_eq!(
        apply_edits(&env, ApplyEditsInput { verify: "echo hi".into(), ..input() }).unwrap_err(),
        "apply_edits: 'verify' requires full-access/shell permission (0 files modified)"
    );
    mode.store(2, Ordering::SeqCst);
    let verify = if cfg!(windows) { "echo v=%CI%%PAGER%" } else { "printf 'v=%s' \"$CI$PAGER\"" };
    let out = apply_edits(&env, ApplyEditsInput { verify: verify.into(), ..input() }).unwrap();
    assert!(out.contains("Verify [PASS") && out.ends_with("\nv=1cat"), "{out}");

    // What the child gets: this process's environment less the tool tokens.
    let vars = [
        ("PATH", "/bin"),
        ("aide_tools_token", "x"),
        ("AIDE_TOOLS_SOCKET", "y"),
        ("Hermesh_Tools_Token", "z"),
        ("HERMESH_TOOLS_SOCKET", "w"),
    ]
    .map(|(k, v)| (k.to_string(), v.to_string()));
    assert_eq!(crate::agytools::search::sanitize_env(vars.into_iter()), [("PATH".to_string(), "/bin".to_string())]);
}

/// TestIL10VerifyOutputBounded.
#[cfg(unix)]
#[test]
fn verify_output_bounded() {
    let ws = tempfile::tempdir().unwrap();
    let (header, out, failed) = run_verify_command(
        &s(ws.path()),
        r"echo BEGIN; head -c 50000000 /dev/zero | tr '\0' x; echo; echo END",
        Duration::from_secs(60),
    );
    assert!(!failed, "{header} {}", slice_head(&out, 200));
    assert!(
        out.len() <= 4 << 20 && out.starts_with("BEGIN") && out.ends_with("END") && out.contains("omitted"),
        "{}",
        out.len()
    );
}

#[cfg(unix)]
#[test]
fn verify_fail_and_timeout() {
    let ws = tempfile::tempdir().unwrap();
    let (h, out, failed) = run_verify_command(&s(ws.path()), "echo nope >&2; exit 7", Duration::from_secs(10));
    assert!(failed && h.starts_with("Verify [FAIL (exit 7) in ") && h.ends_with("ms] `echo nope >&2; exit 7`:"), "{h}");
    assert_eq!(out, "nope");
    let (h, out, failed) = run_verify_command(&s(ws.path()), "sleep 20", Duration::from_millis(300));
    assert!(failed && h.starts_with("Verify [TIMEOUT after "), "{h}");
    assert_eq!(out, "(no output)");
}

#[test]
fn validation_messages() {
    let ws = tempfile::tempdir().unwrap();
    let w = ws.path();
    std::fs::write(w.join("a.txt"), "one\ntwo\none\n").unwrap();
    std::fs::write(w.join("bin.dat"), b"\x00\x01").unwrap();
    let env = Env { work_dir: s(w), ..Default::default() };
    let e = apply_edits(
        &env,
        files(vec![
            fe(
                "a.txt",
                vec![hunk("one", "1"), hunk("", "x"), EditHunk { start_line: 3, end_line: 1, ..hunk("two", "2") }],
            ),
            fe("missing.txt", vec![hunk("a", "b")]),
            fe("bin.dat", vec![hunk("a", "b")]),
            FileEdit { path: "a.txt".into(), create: Some("x".into()), ..Default::default() },
            FileEdit { path: " ".into(), ..Default::default() },
            fe("../escape.txt", vec![hunk("a", "b")]),
        ]),
    )
    .unwrap_err();
    assert_eq!(
        e,
        "Validation failed (0 files modified):\n\
         - a.txt: duplicate entries cannot mix 'create' with other edits\n\
         - edits[4]: 'path' must be a non-empty string\n\
         - ../escape.txt: path \"../escape.txt\" escapes workspace root"
    );
    let e = apply_edits(
        &env,
        files(vec![
            fe(
                "a.txt",
                vec![hunk("one", "1"), hunk("", "x"), EditHunk { start_line: 3, end_line: 1, ..hunk("two", "2") }],
            ),
            fe("missing.txt", vec![hunk("a", "b")]),
            fe("bin.dat", vec![hunk("a", "b")]),
        ]),
    )
    .unwrap_err();
    assert_eq!(
        e,
        "Validation failed (0 files modified):\n\
         - a.txt hunk #1: target matched 2 times (L1, L3); narrow start_line/end_line, add context, or set replace_all: true\n\
         - a.txt hunk #2: 'target' must be non-empty\n\
         - a.txt hunk #3: start_line (3) > end_line (1)\n\
         - missing.txt: file does not exist (use 'create' to create a new file)\n\
         - bin.dat: binary file cannot be edited as text"
    );
    let out = apply_edits(
        &env,
        ApplyEditsInput {
            dry_run: true,
            ..files(vec![fe("a.txt", vec![EditHunk { replace_all: true, ..hunk("one", "1") }])])
        },
    )
    .unwrap();
    assert_eq!(out, "Dry run passed (1 file(s) validated, 0 written):\n- a.txt: applied 2 hunk(s) (0 line delta)");
    assert_eq!(std::fs::read_to_string(w.join("a.txt")).unwrap(), "one\ntwo\none\n");
    let out = apply_edits(&env, files(vec![fe("a.txt", vec![hunk("two", "two")])])).unwrap();
    assert_eq!(out, "Applied edits (0 file(s) written, 1 unchanged):\n- a.txt: unchanged (1 hunk(s))");
    let e = apply_edits(&env, files(vec![fe("a.txt", vec![hunk("zzz", "y")])])).unwrap_err();
    assert_eq!(
        e,
        "Validation failed (0 files modified):\n- a.txt hunk #1: target text not found.\n  File preview (lines 1-3):\n    1: one\n    2: two\n    3: one"
    );
}

#[test]
fn input_decoding() {
    let in_ = ApplyEditsInput::from_json(
        br#"{"edits":[{"PATH":"a","hunks":[{"old_string":"x","newText":"y","startLine":2,"replaceAll":true}],"create":null}],"dryRun":true,"verify_timeout_sec":3}"#,
    )
    .unwrap();
    assert!(in_.dry_run && in_.verify_timeout_sec == 3);
    assert_eq!(
        parse_file_edits(in_.edits).unwrap(),
        [FileEdit {
            path: "a".into(),
            hunks: vec![EditHunk {
                target: "x".into(),
                replacement: "y".into(),
                start_line: 2,
                replace_all: true,
                ..Default::default()
            }],
            ..Default::default()
        }]
    );
    let parse = |j: &[u8]| parse_file_edits(ApplyEditsInput::from_json(j).unwrap().edits);
    assert_eq!(parse(b"{}").unwrap_err(), "'edits' is required");
    assert_eq!(parse(br#"{"edits":null}"#).unwrap_err(), "'edits' is empty");
    assert_eq!(
        parse(br#"{"edits":"[1]"}"#).unwrap_err(),
        "invalid 'edits' JSON array inside string: json: cannot unmarshal number into .0 of type agytools.FileEdit"
    );
    assert_eq!(
        parse(br#"{"edits":[{"path":1}]}"#).unwrap_err(),
        "invalid 'edits' JSON array: json: cannot unmarshal number into Go struct field .0.path of type string"
    );
    assert_eq!(
        parse(br#"{"edits":{}}"#).unwrap_err(),
        "invalid 'edits' JSON array: json: cannot unmarshal object into Go value of type []agytools.FileEdit"
    );
    assert_eq!(parse_file_edits(Edits::Text(" ".into())).unwrap_err(), "'edits' string is empty");
}

#[test]
fn snippet_and_eol_helpers() {
    assert_eq!(count_text_lines(""), 0);
    assert_eq!(count_text_lines("\n"), 1);
    assert_eq!(count_text_lines("a\nb"), 2);
    assert_eq!(detect_dominant_eol("a\r\nb\r\nc\n"), "\r\n");
    let norm = "a\nb\n";
    let starts = compute_line_starts(norm);
    assert_eq!(starts, [0, 2, 4]);
    assert_eq!(offset_to_line(&starts, 0), 1);
    assert_eq!(offset_to_line(&starts, 2), 2);
    assert_eq!(find_substring_offsets("aaaa", "aa", 0, 4), [0, 2]);
    assert_eq!(build_closest_20_line_snippet("", "x", 0, 0), " (file is empty)");
}
