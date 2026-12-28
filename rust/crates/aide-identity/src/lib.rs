//! Aide keys, signed envelopes, credential chain verification and the
//! sealing of messages and notices: the Rust port of `pkg/identity`
//! (工单 #320). Every byte it signs, hashes or seals, and every error text
//! a peer can be told, is the Go code's; `tests/golden` checks both ways.

mod botdirections;
mod category;
mod error;
mod gofile;
pub mod gopem;
mod goregexp;
pub mod gox509;
mod keys;
/// The product's names from before the rename (aide-base).
pub use aide_base::legacy;
mod messages;
mod names;
mod seal;
mod signed;
mod trust;

pub use botdirections::{is_bot_direction_allowed, normalize_bot_key};
pub use category::{
    CATEGORY_LOCAL, CATEGORY_PERSONAL, agent_category, is_aide_client, is_personal_agent, personal_agent,
};
pub use error::Error;
pub use goregexp::check_go_regexp;
pub use keys::{
    PublicKey, Signer, SoftwareKey, client_id, fingerprint, key_id, machine_id, marshal_public_key, owner_id,
    parse_public_key, random_code, short_fingerprint,
};
pub use messages::{ContactInfo, check_boundary_rules, same_card, sign_registration, tier_of};
pub use names::{MAX_NAME_LEN, normalize_name};
pub use seal::{inbox_public_key, new_inbox_key, open_message, open_notice, seal_message, seal_notice};
pub use signed::{message_type, self_signed, sign, signing_input, unverified, verify_raw, verify_with};
pub use trust::{
    CLOCK_SKEW, NO_EXPIRY_UNIX, Subject, SubjectKind, Trust, allows, chain_owner, sign_erase_ack, verify_erase_ack,
    verify_root_chain,
};

/// The generated identity messages.
pub use aide_proto::aide::identity::v1 as pb;
