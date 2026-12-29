//! The machine's open model catalog (machine.go, 工单 #114): context
//! windows, limits, capabilities and reference prices of models, from a
//! snapshot built in and synced in the background (aide-catalog); its state
//! as the machine's status shows it.

use aide_proto::aide::machine::v1::ModelCatalogSync;
use buffa::MessageField;

use crate::Machine;
use crate::checks::timestamp;

impl Machine {
    /// `modelCatalogStatus`: the catalog's cache and sync state.
    pub(crate) fn model_catalog_status(&self) -> ModelCatalogSync {
        let s = self.catalog.status();
        let at = |t: Option<jiff::Timestamp>| t.map(|t| MessageField::some(timestamp(t.into()))).unwrap_or_default();
        ModelCatalogSync {
            source: s.source,
            model_count: s.model_count as u32,
            synced_at: at(s.synced_at),
            last_attempt_at: at(s.last_attempt_at),
            last_error: s.last_error,
            ..Default::default()
        }
    }
}

#[cfg(test)]
#[path = "modelcatalog_tests.rs"]
mod tests;
