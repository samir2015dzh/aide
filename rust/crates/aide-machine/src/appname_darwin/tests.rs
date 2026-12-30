//! appname_darwin_test.go, run anywhere: the bundles are folders, and the
//! process is stood in for by its executable's path (macOS's own
//! kern.procargs2 is read only on a Mac).

use super::*;

fn utf16le(s: &str) -> Vec<u8> {
    let mut b = vec![0xff, 0xfe];
    for u in s.encode_utf16() {
        b.extend_from_slice(&u.to_le_bytes());
    }
    b
}

/// name.app with the given files under Contents; its executable's path.
fn fake_app(dir: &std::path::Path, name: &str, files: &[(&str, &[u8])]) -> String {
    let app = dir.join(format!("{name}.app"));
    let bin = app.join("Contents/MacOS/sleeper");
    std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
    std::fs::write(&bin, b"").unwrap();
    for (f, s) in files {
        let p = app.join("Contents").join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, s).unwrap();
    }
    bin.to_string_lossy().into_owned()
}

/// The languages of a preferences file as `preferLanguages` writes it.
fn langs(dir: &std::path::Path, langs: &str) -> Vec<String> {
    let p = dir.join(".GlobalPreferences.plist");
    std::fs::write(
        &p,
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict><key>AppleLanguages</key><array>{langs}</array></dict></plist>"
        ),
    )
    .unwrap();
    languages_in(&p.to_string_lossy())
}

/// `TestAppName`: a process is named as the person sees its app: the
/// bundle's display name in their language, whatever the executable is
/// called.
#[test]
fn app_name_as_the_person_sees_it() {
    let tmp = tempfile::tempdir().unwrap();
    let info = br#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>CFBundleName</key><string>QwenWorkCN</string></dict></plist>"#;
    let ja = utf16le("CFBundleName = \"千問オフィス\";\n");
    let exe = fake_app(
        tmp.path(),
        "QwenWorkCN",
        &[
            ("Info.plist", info),
            // Text, UTF-8 (as this app has it)…
            (
                "Resources/zh-Hans.lproj/InfoPlist.strings",
                "\"CFBundleDisplayName\" = \"千问办公\";\n\"CFBundleName\" = \"千问办公\";\n".as_bytes(),
            ),
            // …and UTF-16 (as others do).
            ("Resources/ja.lproj/InfoPlist.strings", &ja),
        ],
    );
    for (l, want) in [
        ("<string>zh-Hans-CN</string>", "千问办公"),
        ("<string>ja-JP</string><string>zh-Hans-CN</string>", "千問オフィス"),
        ("<string>de-DE</string>", "QwenWorkCN"),
    ] {
        assert_eq!(app_name_for(&exe, &langs(tmp.path(), l)), want, "{l}");
    }
    // Apple's apps: one table for every language.
    let zh = langs(tmp.path(), "<string>zh-Hans-CN</string>");
    let cal = fake_app(
        tmp.path(),
        "Calendar",
        &[(
            "Resources/InfoPlist.loctable",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>LocProvenance</key><dict><key>zh_CN</key><integer>1</integer></dict>
<key>en</key><dict><key>CFBundleName</key><string>Calendar</string></dict>
<key>zh_CN</key><dict><key>CFBundleDisplayName</key><string>日历</string></dict>
</dict></plist>"#
                .as_bytes(),
        )],
    );
    assert_eq!(app_name_for(&cal, &zh), "日历", "loctable");
    // Without an Info.plist: the bundle's name.
    assert_eq!(app_name_for(&fake_app(tmp.path(), "Bare Tool", &[]), &zh), "Bare Tool", "bare");
    // Not in an app: nothing to say.
    assert_eq!(app_name_for("/usr/local/bin/aided", &zh), "", "not an app");
}

/// TestLprojs.
#[test]
fn lprojs_best_first() {
    let got = lprojs(&["zh-Hans-CN".into(), "en".into()]);
    assert_eq!(got, ["zh-Hans-CN", "zh_Hans_CN", "zh-Hans", "zh_Hans", "zh-CN", "zh_CN", "zh", "en"]);
}

/// A binary property list (as macOS writes preferences): a dictionary of
/// an ASCII and a UTF-16 string and an array.
#[test]
fn binary_plist() {
    // Objects: 0 dict {1: 2, 3: 4}, 1 "CFBundleName", 2 "日历" (UTF-16),
    // 3 "AppleLanguages", 4 array [5], 5 "en".
    let mut b = b"bplist00".to_vec();
    let mut offsets = Vec::new();
    let mut obj = |b: &mut Vec<u8>, bytes: &[u8]| {
        offsets.push(b.len() as u8);
        b.extend_from_slice(bytes);
    };
    obj(&mut b, &[0xd2, 1, 3, 2, 4]);
    let mut s = vec![0x5c];
    s.extend_from_slice(b"CFBundleName");
    obj(&mut b, &s);
    let mut u = vec![0x62];
    for c in "日历".encode_utf16() {
        u.extend_from_slice(&c.to_be_bytes());
    }
    obj(&mut b, &u);
    let mut s = vec![0x5e];
    s.extend_from_slice(b"AppleLanguages");
    obj(&mut b, &s);
    obj(&mut b, &[0xa1, 5]);
    obj(&mut b, &[0x52, b'e', b'n']);
    let table = b.len() as u64;
    b.extend_from_slice(&offsets);
    b.extend_from_slice(&[0, 0, 0, 0, 0, 0, 1, 1]);
    b.extend_from_slice(&6u64.to_be_bytes());
    b.extend_from_slice(&0u64.to_be_bytes());
    b.extend_from_slice(&table.to_be_bytes());
    let v = plist::parse(&b).expect("a binary plist");
    assert_eq!(bundle_name(&v), "日历");
    assert_eq!(v.get("AppleLanguages"), Some(&plist::Value::Array(vec![plist::Value::String("en".into())])));
}

/// Text property lists: braces, comments, escapes; and what is not one.
#[test]
fn text_plist() {
    let v = plist::parse(b"/* c */ { CFBundleName = \"A\\\"b\\U00e9\"; // x\n list = (a, \"b c\"); data = <0fbd>; }")
        .unwrap();
    assert_eq!(v.get("CFBundleName").and_then(plist::Value::as_str), Some("A\"b\u{e9}"));
    assert_eq!(
        v.get("list"),
        Some(&plist::Value::Array(vec![plist::Value::String("a".into()), plist::Value::String("b c".into())]))
    );
    assert!(plist::parse(b"CFBundleName = \"x\"").is_none(), "no ;");
    assert_eq!(bundle_name(&plist::parse("CFBundleName = \"\u{200e}WhatsApp\";".as_bytes()).unwrap()), "WhatsApp");
    assert_eq!(app_bundle("/A/X.app/Contents/Frameworks/H.app/Contents/MacOS/h"), "/A/X.app");
}
