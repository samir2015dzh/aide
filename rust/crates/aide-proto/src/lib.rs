//! Aide's protobuf messages and Connect services, generated at build time
//! from `aide.binpb` (built from `proto/` by `make generate`). Unknown
//! fields are kept: what a newer peer sent survives being decoded and
//! encoded again.

#![allow(clippy::all, clippy::pedantic, missing_docs)]

connectrpc::include_generated!("_aide.rs");
