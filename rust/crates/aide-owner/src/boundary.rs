//! `boundary.go`: the owner's information boundary (docs/agent-messages.md
//! §15.5). Not ported yet (O1.5): here is only what `Owner` holds of it.

/// What `boundaryMu` guards: one publish at a time (O1.5 fills it in).
#[derive(Default)]
pub(crate) struct Boundary {}
