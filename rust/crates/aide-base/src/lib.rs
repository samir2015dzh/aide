//! What every Aide component shares and Go keeps in `internal/`: the
//! product's names from before it was called Aide (`legacy`), the
//! environment variables under both names (`brandenv`), the network
//! interfaces a move is noticed on (`netif`), connection addresses
//! (`connaddr`), where Aide keeps its things (`paths`) and the locks on
//! them (`flock`); with the parts of Go's standard library whose answers
//! these depend on (`gourl`: net/url, `netip`: net/netip's ParseAddr,
//! `goquote`: strconv.Quote, `unicode`: Go's Unicode tables, `gofile`:
//! os's file operations with Go's errors, `unixtime`: time.Unix on every
//! system's clock); and what a process measures of
//! itself (`metrics`: pkg/metrics); and keeping its output its own
//! (`stdio`).
//! `tests/answers.rs` checks them against what Go answered.

pub mod brandenv;
pub mod connaddr;
pub mod flock;
pub mod gofile;
pub mod goquote;
pub mod gourl;
pub mod legacy;
pub mod metrics;
pub mod netif;
pub mod netip;
pub mod paths;
pub mod proxy;
pub mod stdio;
pub mod unicode;
pub mod unixtime;
pub mod winpath;
#[rustfmt::skip] // made by the Go tests, as they make it
mod unicode_tables;
