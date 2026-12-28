//! `personas.go`: contacts (docs/personas.md), names the owner hands work
//! to, kept on the owner's server so that every device has the same.
//! Talking to one goes on in the session it talks in, or starts one with
//! its presets.
//!
//! Here: how a relay's answer to a contacts call is said. The calls
//! themselves, which go to the relay and to sessions, come with them
//! (O1.2, O1.4).

use connectrpc::ErrorCode;

/// `ContactsUnavailable` starts the message of the error a contacts call
/// answers when the owner's server has no contacts to keep: a relay older
/// than contacts (it answers 404, which the client reads as
/// unimplemented) or one without their store. The apps match it to say so
/// in words, never the raw "404 Not Found".
pub const CONTACTS_UNAVAILABLE: &str = "contacts_unavailable";

/// `contactsErr`: a relay's answer to a contacts call, with "the server has
/// none" said the same way whichever relay said it.
pub fn contacts_err(err: crate::Error) -> crate::Error {
    if err.code != ErrorCode::Unimplemented {
        return err;
    }
    crate::Error::new(
        ErrorCode::Unimplemented,
        format!("{CONTACTS_UNAVAILABLE}: the server does not keep contacts yet; update it ({})", go_error(&err)),
    )
}

/// connect-go's `Error.Error()`: "code: message".
pub(crate) fn go_error(e: &crate::Error) -> String {
    match e.message.as_deref() {
        Some(m) if !m.is_empty() => format!("{}: {m}", e.code.as_str()),
        _ => e.code.as_str().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TestContactsErr (工单 #42): a relay older than contacts answers 404,
    /// which the client reads as unimplemented "404 Not Found"; one without
    /// their store says it keeps none. Both reach the apps as
    /// contacts_unavailable, which they say in words; any other error
    /// passes as it was.
    #[test]
    fn contacts_err_says_unavailable() {
        for e in [
            crate::Error::new(ErrorCode::Unimplemented, "404 Not Found"),
            crate::Error::new(ErrorCode::Unimplemented, "this relay keeps no contacts"),
        ] {
            let msg = e.message.clone().unwrap();
            let got = contacts_err(e);
            assert_eq!(got.code, ErrorCode::Unimplemented);
            let m = crate::text(&got);
            assert!(m.starts_with(CONTACTS_UNAVAILABLE), "{m}");
            assert_eq!(
                m,
                format!(
                    "contacts_unavailable: the server does not keep contacts yet; update it (unimplemented: {msg})"
                )
            );
        }
        let other = contacts_err(crate::Error::new(ErrorCode::Unavailable, "offline"));
        assert_eq!((other.code, crate::text(&other)), (ErrorCode::Unavailable, "offline".to_string()));
    }
}
