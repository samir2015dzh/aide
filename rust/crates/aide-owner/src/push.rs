//! `push.go`: this device's push registration.

use std::sync::Arc;

use aide_identity::Signer;
use aide_identity::pb::PushRegistration;
use aide_proto::aide::local::v1::RegisterPushRequest;
use aide_proto::aide::relay::v1::RegisterPushRequest as RelayRegisterPush;
use buffa::MessageField;
use connectrpc::ErrorCode;

use crate::login::now_ts;
use crate::owner::Owner;
use crate::relay::err_left;
use crate::{Error, Result, plain};

impl Owner {
    /// `RegisterPush` signs this device's push registration (its APNs
    /// token, notice key and what it wants to hear about) with its device
    /// key and gives it to the relay, which hands it to the owner's
    /// machines. An empty token stops the notifications.
    pub async fn register_push(self: &Arc<Self>, req: &RegisterPushRequest) -> Result<()> {
        self.require_init()?;
        if !req.token.is_empty() && req.notice_public_key.len() != 32 {
            return Err(Error::new(ErrorCode::InvalidArgument, "a notice key is 32 bytes (X25519)"));
        }
        let (device, owner_id) = {
            let s = self.state.lock().unwrap();
            (s.device.clone(), s.owner_id.clone())
        };
        let Some(device) = device else {
            return Err(err_left());
        };
        let signed = aide_identity::sign(&push_registration(&owner_id, &device, req), &*device).map_err(plain)?;
        let (c, _) = self.control().await?;
        c.register_push(RelayRegisterPush { registration: MessageField::some(signed), ..Default::default() }).await?;
        Ok(())
    }
}

/// The registration RegisterPush signs.
pub(crate) fn push_registration(
    owner_id: &str,
    device: &aide_identity::SoftwareKey,
    req: &RegisterPushRequest,
) -> PushRegistration {
    PushRegistration {
        owner_id: owner_id.to_string(),
        device_public_key: aide_identity::marshal_public_key(&device.public()),
        token: req.token.clone(),
        environment: req.environment.clone(),
        notice_public_key: req.notice_public_key.clone(),
        kinds: req.kinds.clone(),
        issued_at: MessageField::some(now_ts()),
        service: req.service.clone(),
        ..Default::default()
    }
}
