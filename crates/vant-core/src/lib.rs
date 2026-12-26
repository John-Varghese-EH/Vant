pub mod identity;
pub mod ipc;
pub mod noise;
pub mod pairing;
pub mod policy;
pub mod pool;
pub mod session;
pub mod telemetry;
pub mod tokens;
pub mod webhooks;

pub use identity::{IdentityError, NodeIdentity};
pub use ipc::{IpcRequest, IpcResponse};
pub use noise::{
    compute_sas, handshake_as_initiator, handshake_as_responder, BoxSink, BoxStream, NoiseSession,
    TransportError, NOISE_PATTERN,
};
pub use pairing::{
    generate_pairing_code, generate_pairing_link, PairingCode, PairingLink, PairingState,
};
pub use policy::{AccessPolicy, PolicyError, SystemPolicy, TrustTier};
pub use pool::{NodeTelemetry, PeerPool, PeerState, PoolError, PoolPeerConfig};
pub use session::{ActiveSessionGuard, SessionError, SessionManager};
pub use telemetry::{
    init_otel_tracing, spawn_prometheus_server, AuditEvent, AuditEventType, AuditLogger,
    MetricsRegistry,
};
pub use tokens::{
    AccessToken, AccessTokenClaims, RevocationStore, ScopedToken, TokenClaims, TokenError,
    TokenScope, VantInvite,
};
pub use webhooks::{
    sign_webhook_payload, verify_webhook_signature, WebhookConfig, WebhookDispatcher, WebhookEvent,
    WebhookEventType,
};
