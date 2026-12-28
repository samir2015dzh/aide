//! winapps_test.go, and what of winapps.go is not Windows' own record
//! (winapps_windows_test.go reads the registry: Windows only).

use super::*;

/// The program a DisplayIcon or UninstallString names, as installers
/// write them.
#[test]
fn command_path_as_installers_write_it() {
    for (input, want) in [
        (r#""C:\Program Files\App\app.exe",0"#, r"C:\Program Files\App\app.exe"),
        (r"C:\Program Files\App\app.exe,0", r"C:\Program Files\App\app.exe"),
        (r#""C:\Users\u\AppData\Local\App\Update.exe" --uninstall"#, r"C:\Users\u\AppData\Local\App\Update.exe"),
        (r"C:\Users\u\Programs\app\Uninstall App.exe /currentuser", r"C:\Users\u\Programs\app\Uninstall App.exe"),
        (r"C:\App\app.ico", r"C:\App\app.ico"),
        ("", ""),
    ] {
        assert_eq!(command_path(input), want, "commandPath({input:?})");
    }
}

#[test]
fn store_package_named_main_packages_only() {
    let p = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let main = p(&["Claude_1.0.0.0_x64__pzs8sxrjxfjjc"]);
    assert!(store_package_named(&main, &["claude"]));
    assert!(!store_package_named(&p(&["Claude_1.0.0.0_neutral_split.scale-100_pzs8sxrjxfjjc"]), &["Claude"]));
    assert!(!store_package_named(&main, &["Other"]));
}

/// Off Windows Windows knows of nothing.
#[cfg(not(windows))]
#[test]
fn none_off_windows() {
    assert_eq!(windows_program("codex", &[]), "");
    assert_eq!(windows_program("a/b", &[]), "");
    assert!(
        windows_app_dirs(&WindowsApp { names: vec!["X".into()], exes: vec!["x.exe".into()], ..Default::default() })
            .is_empty()
    );
    assert!(windows_store_packages().is_empty());
    assert!(running_executables("x.exe").is_empty());
}
