//! The PATH on Windows, read from the registry. Alone in its program: it
//! changes this process's environment.
#![cfg(windows)]

use std::time::Duration;

use aide_proc::shellenv;

/// A tool installed after aided started is on the PATH it gives half a
/// minute later, without a restart: the registry's PATH is read again.
#[test]
fn path_read_again() {
    let first = shellenv::path();
    let added = std::env::temp_dir().join(format!("aide-path-{}", std::process::id()));
    let added = added.to_str().unwrap();
    // SAFETY: this program's only test, so its only thread that reads it.
    unsafe { std::env::set_var("PATH", format!("{added};{}", std::env::var("PATH").unwrap_or_default())) };
    assert_eq!(shellenv::path(), first, "read again at once");
    shellenv::age(Duration::from_secs(30));
    let again = shellenv::path();
    assert!(again.to_lowercase().contains(&added.to_lowercase()), "{added} is not on the PATH read again: {again}");
}
