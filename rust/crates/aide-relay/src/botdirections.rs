//! `botdirections.go`: the owner's bot-to-bot directional permission policy
//! (工单 #257), and the post office's message states for the owner's Bot
//! Comms ledger. The Go relay's SQLite store keeps the policy (as a
//! `relayv1.BotDirections`) in meta, as this one does.

use std::sync::Arc;

use aide_identity::pb::BotDirectionPolicy;
use aide_proto::aide::relay::v1::*;
use buffa::MessageField;
use connectrpc::{ConnectError, ErrorCode};

use crate::rpc::{Call, errf, unknown};
use crate::server::Server;
use crate::store_messages::StoredCard;

/// `GetBotDirections`: the owner's bot directions, none if none was kept.
pub(crate) async fn get_bot_directions(
    s: &Arc<Server>,
    c: &Call,
    _req: GetBotDirectionsRequest,
) -> Result<GetBotDirectionsResponse, ConnectError> {
    if c.peer().device_cert.is_none() {
        return Err(errf(ErrorCode::PermissionDenied, "only one of the owner's devices reads bot directions"));
    }
    let Some(d) = s.store.bot_directions().map_err(unknown)? else {
        return Ok(GetBotDirectionsResponse::default());
    };
    Ok(GetBotDirectionsResponse {
        bot_directions: MessageField::some(BotDirections {
            policy: MessageField::some(d.card),
            device_cert: d.device_cert.map(MessageField::some).unwrap_or_default(),
            ..Default::default()
        }),
        ..Default::default()
    })
}

/// `PublishBotDirections`: keeps the owner's signed policy unless a newer one
/// is kept.
pub(crate) async fn publish_bot_directions(
    s: &Arc<Server>,
    c: &Call,
    req: PublishBotDirectionsRequest,
) -> Result<PublishBotDirectionsResponse, ConnectError> {
    let p = c.peer();
    let Some(dc) = &p.device_cert else {
        return Err(errf(ErrorCode::PermissionDenied, "only one of the owner's devices signs bot directions"));
    };
    let signed = req.bot_directions.as_option().and_then(|b| b.policy.as_option()).cloned().unwrap_or_default();
    let pol =
        p.t.trust.verify_bot_directions(&signed, dc).map_err(|e| errf(ErrorCode::InvalidArgument, e.to_string()))?;
    let _g = s.boundary_mu.lock().unwrap();
    if let Some(cur) = s.store.bot_directions().map_err(unknown)?
        // Verified when it was kept: its time stands even once its device no
        // longer verifies, or an older one would replace it (工单 #297).
        && let Ok(have) = aide_identity::unverified::<BotDirectionPolicy>(&cur.card)
        && crate::messages::ts_nanos(have.issued_at.as_option()) > crate::messages::ts_nanos(pol.issued_at.as_option())
    {
        return Err(errf(ErrorCode::FailedPrecondition, "a newer bot directions policy is kept"));
    }
    s.store.put_bot_directions(&StoredCard { card: signed, device_cert: Some(dc.clone()) }).map_err(unknown)?;
    Ok(PublishBotDirectionsResponse::default())
}

/// `MessageStatus` (the owner's): the post office's states of message ids,
/// so the owner's Bot Comms ledger shows delivered, read, replied or offline.
/// At most 200 ids are answered; a state's time is left out when it has none.
pub(crate) async fn message_status(
    s: &Arc<Server>,
    c: &Call,
    req: MessageStatusRequest,
) -> Result<MessageStatusResponse, ConnectError> {
    if c.peer().device_cert.is_none() {
        return Err(errf(ErrorCode::PermissionDenied, "only one of the owner's devices reads message status"));
    }
    let ids = &req.message_ids[..req.message_ids.len().min(200)];
    if ids.is_empty() {
        return Ok(MessageStatusResponse::default());
    }
    let mut res = crate::messages::message_states(s, ids)?;
    for st in &mut res.states {
        if st.at.as_option().is_some_and(|t| t.seconds == 0 && t.nanos == 0) {
            st.at = MessageField::none();
        }
    }
    Ok(res)
}

// botdirections_297_test.go TestOlderBotDirectionsNotKept is checked through
// both relays in tests/messages.rs (a kept policy whose device no longer
// verifies).
