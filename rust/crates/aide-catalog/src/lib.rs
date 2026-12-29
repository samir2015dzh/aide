//! The catalogs Aide reads from the open web: the official Agent Client
//! Protocol Registry's agents, installed as custom agents (Go's
//! internal/acpregistry), and the open model catalog of context windows,
//! limits, capabilities and reference prices (Go's internal/modelcatalog).
//! Both work offline from snapshots built in, and keep what they fetched in
//! the machine's data folder.

pub mod acpregistry;
mod gojson;
pub mod modelcatalog;
mod net;
#[cfg(test)]
mod testserver;
