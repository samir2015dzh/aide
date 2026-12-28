//! Stand-in for what M2.4 (acp I) ports: `acp.NormalizeModels`, which lists
//! models an earlier Aide kept by line ("name (group)") as Aide lists them
//! now (工单 #117). Until M2.4 they are kept as they were.

use crate::pending_m12::Model;

/// `acp.NormalizeModels`.
pub(crate) fn normalize_models(models: Vec<Model>, _own_model: &str) -> Vec<Model> {
    models
}
