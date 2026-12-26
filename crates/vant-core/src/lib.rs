pub mod identity;
pub mod noise;
pub mod pairing;
pub mod policy;
pub mod session;
pub mod tokens;

pub use identity::{IdentityError, NodeIdentity};
pub use noise::{
    compute_sas, handshake_as_initiator, handshake_as_responder, BoxSink, BoxStream, NoiseSession,
    TransportError, NOISE_PATTERN,
};
pub use pairing::{generate_pairing_code, generate_pairing_link, PairingCode, PairingLink, PairingState};
pub use policy::{AccessPolicy, PolicyError, TrustTier};
pub use session::{ActiveSessionGuard, SessionError, SessionManager};
pub use tokens::{
    AccessToken, AccessTokenClaims, RevocationStore, ScopedToken, TokenClaims, TokenError,
    TokenScope, VantInvite,
};
