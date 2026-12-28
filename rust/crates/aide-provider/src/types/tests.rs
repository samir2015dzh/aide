use super::*;

fn v(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

#[test]
fn clean_title_as_go() {
    for (input, want) in [
        ("修复Safari登录按钮无响应并补充vitest测试\n", "修复Safari登录按钮无响应并补充vitest测试".to_string()),
        ("\n\n  \"Fix login on Safari.\"  \nmore", "Fix login on Safari".into()),
        ("“修复 Safari 登录”。", "修复 Safari 登录".into()),
        ("`Add retries`", "Add retries".into()),
        ("  \n \t", "".into()),
        ("Fix the title: it's cut off", "Fix the title: it's cut off".into()),
        (&"修".repeat(50), "修".repeat(40) + "…"),
        ("# 任务：修复登录页\n细节……", "任务：修复登录页".into()),
        ("## **修复** `calc.js` 里的 *add*", "修复 calc.js 里的 add".into()),
        ("> - [x] 看一下 [文档](https://example.com/doc) 的 ~~旧~~ 写法", "看一下 文档 的 旧 写法".into()),
        ("1. Refactor `user_service.go` and __init__.py", "Refactor user_service.go and __init__.py".into()),
        ("```go\nfmt.Println(1)\n```", "fmt.Println(1)".into()),
        ("---\n\n* * *\nFix 2*3 and a*b*c", "Fix 2*3 and a*b*c".into()),
        ("![截图](a.png) 按图改", "截图 按图改".into()),
        ("#123 issue: crash on start", "#123 issue: crash on start".into()),
    ] {
        assert_eq!(clean_title(input), want, "clean_title({input:?})");
    }
}

/// An answer sent as one string reads back as it was given (工单 #179): the
/// chosen labels in order, then the typed text, even where a label contains
/// ", " or begins another label. The first cases are paseo's
/// (question-card-answer.test.ts, Apache License 2.0).
#[test]
fn split_answer_as_go() {
    let paseo = v(&["Delete both", "Delete both, fix code", "Email the user"]);
    let prefixes = v(&["A", "A, B", "A, B, C", "B"]);
    for (answer, labels, selected, text) in [
        ("Email the user, Delete both", &paseo, v(&["Email the user", "Delete both"]), ""),
        ("Delete both, fix code, Email the user", &paseo, v(&["Delete both, fix code", "Email the user"]), ""),
        ("Delete both, Also check the logs", &paseo, v(&["Delete both"]), "Also check the logs"),
        ("Only typed text", &paseo, v(&[]), "Only typed text"),
        // Labels that begin one another: the longest that fits is taken.
        ("A, B, C", &prefixes, v(&["A, B, C"]), ""),
        ("B, A", &prefixes, v(&["B", "A"]), ""),
        ("A, B, C, A", &prefixes, v(&["A, B, C", "A"]), ""),
        // Chosen and typed, the typed text with ", " of its own.
        ("Email the user, see a, b and c", &paseo, v(&["Email the user"]), "see a, b and c"),
        // A label is taken once; the same words again are typed text.
        ("B, B", &prefixes, v(&["B"]), "B"),
        ("", &paseo, v(&[]), ""),
    ] {
        let (sel, t) = split_answer(answer, labels);
        assert!(sel == selected && t == text, "{answer:?}: got {sel:?} + {t:?}, want {selected:?} + {text:?}");
    }
    // value writes what split_answer reads.
    for a in [
        Answer {
            selected: v(&["Delete both, fix code", "Email the user"]),
            text: "and tell me".into(),
            ..Default::default()
        },
        Answer { selected: v(&["Delete both"]), ..Default::default() },
        Answer { text: "just this".into(), ..Default::default() },
    ] {
        let (sel, t) = split_answer(&a.value(), &paseo);
        assert!(sel == a.selected && t == a.text, "{a:?} read back as {sel:?} + {t:?}");
    }
}

#[test]
fn tool_kind_names() {
    for k in [
        ToolKind::Unset,
        ToolKind::Read,
        ToolKind::Search,
        ToolKind::Edit,
        ToolKind::Shell,
        ToolKind::Network,
        ToolKind::Mcp,
        ToolKind::Other,
    ] {
        assert_eq!(ToolKind::parse(k.as_str()), k);
    }
    assert_eq!(ToolKind::Mcp.as_str(), "mcp");
}

#[tokio::test]
async fn done_signal() {
    let s = DoneSignal::new();
    let d = s.done();
    assert!(!d.is_done());
    let w = tokio::spawn(d.clone().wait());
    s.close();
    s.close();
    w.await.unwrap();
    assert!(d.is_done() && s.is_done());
    drop(s);
    d.wait().await; // a dropped signal is done too
}
