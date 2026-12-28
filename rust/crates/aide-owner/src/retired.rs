//! `retired.go`: the team workflow canvas (#260) and the Chancellor
//! tickets (#261) were retired by #270. Their RPCs stay in local.proto,
//! marked deprecated, because the contract only grows (buf breaking
//! against main); an app that still calls one is told plainly that it no
//! longer exists. LocalService (O1.7) answers each with [`retired_rpc`].

/// The retired RPCs of LocalService.
pub const RETIRED_RPCS: [&str; 18] = [
    "ListWorkflows",
    "GetWorkflow",
    "SaveWorkflow",
    "DeleteWorkflow",
    "StartWorkflowRun",
    "StopWorkflowRun",
    "ListWorkflowRuns",
    "SetWorkflowWatch",
    "CheckWorkflowPermissions",
    "AssistWorkflowEdit",
    "GetChancellor",
    "SaveChancellorConfig",
    "StartChancellorGoal",
    "ListChancellorTickets",
    "CreateChancellorTicket",
    "ApproveChancellorTicket",
    "UpdateChancellorTicket",
    "InjectChancellorContext",
];

/// `retiredRPC`: what the retired RPC name answers.
pub fn retired_rpc(name: &str) -> crate::Error {
    crate::Error::new(connectrpc::ErrorCode::Unimplemented, format!("{name} was retired by #270"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TestRetiredRPCsAnswerUnimplemented: the RPCs kept in the contract
    /// for the pages #270 retired answer Unimplemented, without touching
    /// the owner.
    #[test]
    fn retired_rpcs_answer_unimplemented() {
        for name in RETIRED_RPCS {
            let e = retired_rpc(name);
            assert_eq!(e.code, connectrpc::ErrorCode::Unimplemented, "{name}");
            assert_eq!(crate::text(&e), format!("{name} was retired by #270"));
        }
    }
}
