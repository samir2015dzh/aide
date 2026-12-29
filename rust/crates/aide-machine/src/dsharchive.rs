//! `dsharchive.go`: a DSH session archived (or unarchived) in Aide is
//! archived the same in DSH Desktop's sidebar (工单 #313), through the
//! plugin's archive: the owner's change is noted in the store
//! (dsh-archive/<ref>, "1" archived, "0" not) and carried out once the
//! plugin answers, the note dropped then.

use std::time::{Duration, Instant};

use crate::Machine;
use crate::dshattach::{DSH_ATTACH_RETRY, DshAttacher, later_than};
use crate::dshbridge::{Bridge, BridgeErr};

pub(crate) const DSH_ARCHIVE_PREFIX: &str = "dsh-archive/";

/// `dshArchiveKey`.
pub(crate) fn dsh_archive_key(r#ref: &str) -> String {
    format!("{DSH_ARCHIVE_PREFIX}{}", r#ref)
}

/// `dshArchiveValue`.
pub(crate) fn dsh_archive_value(archived: bool) -> &'static [u8] {
    if archived { b"1" } else { b"0" }
}

impl Machine {
    /// `archiveDSHSessions`: carries the archive notes out in DSH Desktop's
    /// sidebar, those the plugin can now.
    pub(crate) async fn archive_dsh_sessions(&self, b: &mut Bridge, a: &mut DshAttacher) {
        let notes = match self.st.with_prefix(DSH_ARCHIVE_PREFIX) {
            Ok(n) => n,
            Err(e) => {
                self.warn("DSH sessions to archive in DSH Desktop's sidebar not read", &[("err", crate::text(&e))]);
                return;
            }
        };
        if notes.is_empty() {
            return;
        }
        if !b.hello.has("archive") {
            if !a.archive_too_old {
                a.archive_too_old = true;
                self.info(
                    "the Aide plugin in DSH Desktop is too old to archive sessions there: they wait for the new one",
                    &[("waiting", notes.len().to_string())],
                );
            }
            return;
        }
        let now = Instant::now();
        for (key, v) in notes {
            let r = key.strip_prefix(DSH_ARCHIVE_PREFIX).unwrap_or(&key).to_string();
            let archived = v == b"1";
            if later_than(&a.archive_later, &r, now) {
                continue;
            }
            let res = b.archive(Duration::from_secs(15), &r, archived).await;
            match res {
                Err(BridgeErr::Refused { code, message }) if code == "unavailable" => {
                    let _ = message;
                    return; // this DSH keeps no workspaces: the notes wait
                }
                Err(BridgeErr::Refused { code, message }) if code != "not-found" && code != "bad-request" => {
                    if !a.archive_later.contains_key(&r) && code != "busy" {
                        self.warn(
                            "DSH session not archived in DSH Desktop's sidebar",
                            &[
                                ("session", r.clone()),
                                ("archived", archived.to_string()),
                                ("code", code),
                                ("err", message),
                            ],
                        );
                    }
                    a.archive_later.insert(r, now + DSH_ATTACH_RETRY);
                }
                Err(BridgeErr::Refused { code, message }) => {
                    self.info(
                        "DSH session not archived in DSH Desktop's sidebar",
                        &[("session", r.clone()), ("archived", archived.to_string()), ("code", code), ("err", message)],
                    );
                    let _ = self.st.delete_if(&key, &v); // unless the owner changed it again meanwhile
                    a.archive_later.remove(&r);
                }
                Ok(()) => {
                    let _ = self.st.delete_if(&key, &v);
                    a.archive_later.remove(&r);
                }
                Err(_) => return, // the plugin stopped answering: the next connection goes on
            }
        }
    }
}
