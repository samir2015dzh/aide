//! `owner.go`'s machines: listing, pairing, renaming and removing them.
//! Not ported yet (O1.3), but for what a rename makes of a name.

use crate::machinebits::clean_name;

/// `renameTo`: the name a rename gives: refused when nothing of s is left,
/// rather than turned into "machine" as a pairing's would be.
pub(crate) fn rename_to(s: &str) -> crate::Result<String> {
    let name = clean_name(s);
    if name.is_empty() {
        return Err(crate::Error::new(
            connectrpc::ErrorCode::InvalidArgument,
            format!(
                "{} has no letter or digit; a machine name uses lowercase letters, digits and -",
                aide_base::goquote::quote(s.trim())
            ),
        ));
    }
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::rename_to;

    /// TestRenameTo: a rename keeps what a machine name can be of the
    /// name, and refuses a name of which nothing is left, rather than call
    /// it "machine" (a pairing's fallback).
    #[test]
    fn rename_to_keeps_or_refuses() {
        for (input, want) in [
            ("My PC", "my-pc"),
            ("办公室Win", "win"),
            ("工作站 2", "2"),
            ("studio-mac", "studio-mac"),
            ("machine", "machine"),
        ] {
            assert_eq!(rename_to(input).unwrap(), want, "{input:?}");
        }
        for input in ["我的电脑", "ｗｏｒｋ", " - ", ""] {
            let e = rename_to(input).expect_err(input);
            assert_eq!(e.code, connectrpc::ErrorCode::InvalidArgument, "{input:?}");
            let m = crate::text(&e);
            assert!(m.contains("has no letter or digit"), "{m}");
        }
        assert_eq!(
            crate::text(&rename_to(" 我的电脑 ").unwrap_err()),
            "\"我的电脑\" has no letter or digit; a machine name uses lowercase letters, digits and -"
        );
    }
}
