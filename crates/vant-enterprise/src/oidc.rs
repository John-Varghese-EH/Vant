use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::{DateTime, Duration, Utc};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{decode, decode_header, DecodingKey, Validation};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::sync::Arc;
use thiserror::Error;
use tokio::sync::{broadcast, RwLock};
use vant_core::TokenScope;

const MAX_ADMISSION_CERT_TTL_SECS: i64 = 3600;
const DEFAULT_ADMISSION_CERT_TTL_SECS: i64 = 900;

#[derive(Debug, Error)]
pub enum OidcError {
    #[error("OIDC HTTP discovery/JWKS error: {0}")]
    Http(String),
    #[error("JWT validation failed: {0}")]
    Jwt(String),
    #[error("No matching JWK found for kid '{0}'")]
    MissingJwk(String),
    #[error("AdmissionCert invalid or expired: {0}")]
    CertInvalid(String),
    #[error("CRL signature or sequence invalid: {0}")]
    CrlInvalid(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OidcDiscovery {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    #[serde(default)]
    pub device_authorization_endpoint: Option<String>,
    pub jwks_uri: String,
}

impl OidcDiscovery {
    pub async fn fetch(issuer_url: &str) -> Result<Self, OidcError> {
        let base = issuer_url.trim_end_matches('/');
        let url = format!("{}/.well-known/openid-configuration", base);
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .unwrap_or_default();
        let res = client
            .get(&url)
            .send()
            .await
            .map_err(|e| OidcError::Http(e.to_string()))?;
        if !res.status().is_success() {
            return Err(OidcError::Http(format!(
                "HTTP {} from {}",
                res.status(),
                url
            )));
        }
        res.json::<Self>()
            .await
            .map_err(|e| OidcError::Http(e.to_string()))
    }
}

pub struct PkceChallenge {
    pub code_verifier: String,
    pub code_challenge: String,
}

impl PkceChallenge {
    pub fn generate() -> Self {
        let mut bytes = [0u8; 32];
        OsRng.fill_bytes(&mut bytes);
        let code_verifier = URL_SAFE_NO_PAD.encode(bytes);
        let digest = Sha256::digest(code_verifier.as_bytes());
        let code_challenge = URL_SAFE_NO_PAD.encode(digest);
        Self {
            code_verifier,
            code_challenge,
        }
    }

    pub fn build_authorize_url(
        &self,
        auth_endpoint: &str,
        client_id: &str,
        redirect_uri: &str,
        state: &str,
    ) -> Result<String, OidcError> {
        let mut url = url::Url::parse(auth_endpoint).map_err(|e| OidcError::Http(e.to_string()))?;
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", client_id)
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("scope", "openid email profile groups")
            .append_pair("code_challenge", &self.code_challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", state);
        Ok(url.to_string())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceCodeResponse {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub interval: Option<u64>,
}

pub async fn request_device_code(
    device_endpoint: &str,
    client_id: &str,
) -> Result<DeviceCodeResponse, OidcError> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap_or_default();
    let res = client
        .post(device_endpoint)
        .form(&[
            ("client_id", client_id),
            ("scope", "openid email profile groups"),
        ])
        .send()
        .await
        .map_err(|e| OidcError::Http(e.to_string()))?;
    if !res.status().is_success() {
        return Err(OidcError::Http(format!(
            "device code HTTP {}",
            res.status()
        )));
    }
    res.json::<DeviceCodeResponse>()
        .await
        .map_err(|e| OidcError::Http(e.to_string()))
}

struct CachedJwks {
    jwks: JwkSet,
    fetched_at: DateTime<Utc>,
}

pub struct JwksCache {
    jwks_uri: String,
    ttl: Duration,
    inner: RwLock<Option<CachedJwks>>,
    client: reqwest::Client,
}

impl JwksCache {
    pub fn new(jwks_uri: impl Into<String>, ttl: Duration) -> Self {
        Self {
            jwks_uri: jwks_uri.into(),
            ttl,
            inner: RwLock::new(None),
            client: reqwest::Client::builder()
                .no_proxy()
                .timeout(std::time::Duration::from_secs(10))
                .build()
                .unwrap_or_default(),
        }
    }

    pub async fn get_jwks(&self) -> Result<JwkSet, OidcError> {
        {
            let guard = self.inner.read().await;
            if let Some(ref cached) = *guard {
                if Utc::now() - cached.fetched_at < self.ttl {
                    return Ok(cached.jwks.clone());
                }
            }
        }

        let res = self
            .client
            .get(&self.jwks_uri)
            .send()
            .await
            .map_err(|e| OidcError::Http(e.to_string()))?;
        if !res.status().is_success() {
            return Err(OidcError::Http(format!("JWKS HTTP {}", res.status())));
        }
        let jwks = res
            .json::<JwkSet>()
            .await
            .map_err(|e| OidcError::Http(e.to_string()))?;

        *self.inner.write().await = Some(CachedJwks {
            jwks: jwks.clone(),
            fetched_at: Utc::now(),
        });
        Ok(jwks)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OidcClaims {
    pub sub: String,
    pub iss: String,
    pub aud: serde_json::Value,
    pub exp: usize,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub groups: Vec<String>,
}

pub struct OidcValidator {
    issuer: String,
    audience: String,
    jwks_cache: JwksCache,
}

impl OidcValidator {
    pub fn new(
        issuer: impl Into<String>,
        audience: impl Into<String>,
        jwks_uri: impl Into<String>,
    ) -> Self {
        Self {
            issuer: issuer.into(),
            audience: audience.into(),
            jwks_cache: JwksCache::new(jwks_uri, Duration::minutes(10)),
        }
    }

    pub async fn validate_id_token(&self, token: &str) -> Result<OidcClaims, OidcError> {
        let header = decode_header(token).map_err(|e| OidcError::Jwt(e.to_string()))?;
        let jwks = self.jwks_cache.get_jwks().await?;

        let jwk = match header.kid.as_deref() {
            Some(kid) => jwks
                .find(kid)
                .ok_or_else(|| OidcError::MissingJwk(kid.to_string()))?,
            None => jwks
                .keys
                .first()
                .ok_or_else(|| OidcError::MissingJwk("default".to_string()))?,
        };

        let decoding_key = DecodingKey::from_jwk(jwk).map_err(|e| OidcError::Jwt(e.to_string()))?;
        let mut validation = Validation::new(header.alg);
        validation.set_issuer(&[&self.issuer]);
        validation.set_audience(&[&self.audience]);

        let token_data = decode::<OidcClaims>(token, &decoding_key, &validation)
            .map_err(|e| OidcError::Jwt(e.to_string()))?;
        Ok(token_data.claims)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupPolicyRule {
    pub group: String,
    pub allowed_models: Vec<String>,
    pub max_concurrent: u32,
    pub rpm_limit: u32,
    pub scopes: Vec<TokenScope>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdmissionCertClaims {
    pub cert_id: String,
    pub sub: String,
    pub email: Option<String>,
    pub groups: Vec<String>,
    pub client_endpoint_id: String,
    pub allowed_models: Vec<String>,
    pub max_concurrent: u32,
    pub rpm_limit: u32,
    pub scopes: Vec<TokenScope>,
    pub issued_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct AdmissionCert {
    pub claims: AdmissionCertClaims,
    pub encoded: String,
}

impl AdmissionCert {
    pub fn issue_from_oidc(
        signing_key: &SigningKey,
        oidc: &OidcClaims,
        client_endpoint_id: impl Into<String>,
        rules: &[GroupPolicyRule],
        requested_ttl_secs: Option<i64>,
    ) -> Self {
        let mut allowed_models: Vec<String> = Vec::new();
        let mut scopes: Vec<TokenScope> = Vec::new();
        let mut max_concurrent = 1u32;
        let mut rpm_limit = 20u32;

        for rule in rules {
            if oidc.groups.iter().any(|g| g == &rule.group) {
                for m in &rule.allowed_models {
                    if !allowed_models.contains(m) {
                        allowed_models.push(m.clone());
                    }
                }
                for s in &rule.scopes {
                    if !scopes.contains(s) {
                        scopes.push(*s);
                    }
                }
                max_concurrent = max_concurrent.max(rule.max_concurrent);
                rpm_limit = rpm_limit.max(rule.rpm_limit);
            }
        }
        if scopes.is_empty() {
            scopes.push(TokenScope::Inference);
        }

        let ttl_secs = requested_ttl_secs
            .unwrap_or(DEFAULT_ADMISSION_CERT_TTL_SECS)
            .clamp(60, MAX_ADMISSION_CERT_TTL_SECS);
        let now = Utc::now();
        let claims = AdmissionCertClaims {
            cert_id: uuid::Uuid::new_v4().to_string(),
            sub: oidc.sub.clone(),
            email: oidc.email.clone(),
            groups: oidc.groups.clone(),
            client_endpoint_id: client_endpoint_id.into(),
            allowed_models,
            max_concurrent,
            rpm_limit,
            scopes,
            issued_at: now,
            expires_at: now + Duration::seconds(ttl_secs),
        };

        let payload = serde_json::to_vec(&claims).expect("AdmissionCertClaims infallible");
        let payload_b64 = URL_SAFE_NO_PAD.encode(&payload);
        let sig: Signature = signing_key.sign(payload_b64.as_bytes());
        let sig_b64 = URL_SAFE_NO_PAD.encode(sig.to_bytes());
        let encoded = format!("vant_cert1.{}.{}", payload_b64, sig_b64);
        Self { claims, encoded }
    }

    pub fn verify(
        cert_str: &str,
        verifying_key: &VerifyingKey,
        revoked_ids: Option<&HashSet<String>>,
    ) -> Result<Self, OidcError> {
        let mut parts = cert_str.split('.');
        let ver = parts
            .next()
            .ok_or_else(|| OidcError::CertInvalid("missing prefix".into()))?;
        let payload_b64 = parts
            .next()
            .ok_or_else(|| OidcError::CertInvalid("missing payload".into()))?;
        let sig_b64 = parts
            .next()
            .ok_or_else(|| OidcError::CertInvalid("missing sig".into()))?;
        if ver != "vant_cert1" || parts.next().is_some() {
            return Err(OidcError::CertInvalid("invalid format".into()));
        }

        let sig_bytes = URL_SAFE_NO_PAD
            .decode(sig_b64)
            .map_err(|e| OidcError::CertInvalid(e.to_string()))?;
        let sig =
            Signature::from_slice(&sig_bytes).map_err(|e| OidcError::CertInvalid(e.to_string()))?;
        verifying_key
            .verify(payload_b64.as_bytes(), &sig)
            .map_err(|e| OidcError::CertInvalid(e.to_string()))?;

        let payload_bytes = URL_SAFE_NO_PAD
            .decode(payload_b64)
            .map_err(|e| OidcError::CertInvalid(e.to_string()))?;
        let claims: AdmissionCertClaims = serde_json::from_slice(&payload_bytes)
            .map_err(|e| OidcError::CertInvalid(e.to_string()))?;

        if Utc::now() > claims.expires_at {
            return Err(OidcError::CertInvalid("certificate expired".into()));
        }

        if let Some(rev) = revoked_ids {
            if rev.contains(&claims.cert_id)
                || rev.contains(&claims.sub)
                || claims.groups.iter().any(|g| rev.contains(g))
            {
                return Err(OidcError::CertInvalid("revoked by mesh CRL".into()));
            }
        }

        Ok(Self {
            claims,
            encoded: cert_str.to_string(),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RevocationEntry {
    pub target_id: String,
    pub reason: String,
    pub revoked_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignedCrl {
    pub seq: u64,
    pub issued_at: DateTime<Utc>,
    pub entries: Vec<RevocationEntry>,
    pub signature_hex: String,
}

impl SignedCrl {
    pub fn sign(signing_key: &SigningKey, seq: u64, entries: Vec<RevocationEntry>) -> Self {
        let issued_at = Utc::now();
        let body = serde_json::to_vec(&(&seq, &issued_at, &entries)).expect("CRL serialization");
        let sig: Signature = signing_key.sign(&body);
        Self {
            seq,
            issued_at,
            entries,
            signature_hex: hex::encode(sig.to_bytes()),
        }
    }

    pub fn verify(&self, verifying_key: &VerifyingKey) -> Result<(), OidcError> {
        let sig_bytes =
            hex::decode(&self.signature_hex).map_err(|e| OidcError::CrlInvalid(e.to_string()))?;
        let sig =
            Signature::from_slice(&sig_bytes).map_err(|e| OidcError::CrlInvalid(e.to_string()))?;
        let body = serde_json::to_vec(&(&self.seq, &self.issued_at, &self.entries))
            .map_err(|e| OidcError::CrlInvalid(e.to_string()))?;
        verifying_key
            .verify(&body, &sig)
            .map_err(|e| OidcError::CrlInvalid(e.to_string()))
    }
}

/// Broadcasts signed CRL updates across connected host daemons for sub-60s revocation.
pub struct MeshRevocationHub {
    tx: broadcast::Sender<SignedCrl>,
    revoked_targets: Arc<RwLock<HashSet<String>>>,
    seq: RwLock<u64>,
}

impl MeshRevocationHub {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(64);
        Self {
            tx,
            revoked_targets: Arc::new(RwLock::new(HashSet::new())),
            seq: RwLock::new(0),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<SignedCrl> {
        self.tx.subscribe()
    }

    pub async fn publish_revocation(
        &self,
        signing_key: &SigningKey,
        target_id: impl Into<String>,
        reason: impl Into<String>,
    ) -> SignedCrl {
        let target = target_id.into();
        self.revoked_targets.write().await.insert(target.clone());
        let mut seq_guard = self.seq.write().await;
        *seq_guard += 1;
        let crl = SignedCrl::sign(
            signing_key,
            *seq_guard,
            vec![RevocationEntry {
                target_id: target,
                reason: reason.into(),
                revoked_at: Utc::now(),
            }],
        );
        let _ = self.tx.send(crl.clone());
        crl
    }

    pub async fn is_revoked(&self, target_id: &str) -> bool {
        self.revoked_targets.read().await.contains(target_id)
    }

    pub async fn snapshot_revoked(&self) -> HashSet<String> {
        self.revoked_targets.read().await.clone()
    }
}

impl Default for MeshRevocationHub {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::get, Json, Router};
    use ed25519_dalek::pkcs8::EncodePrivateKey;
    use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
    use tokio::net::TcpListener;
    use vant_core::NodeIdentity;

    #[tokio::test]
    async fn oidc_jwt_jwks_group_mapping_cert_and_crl_revocation() {
        // Generate an Ed25519 keypair for the mock OIDC IdP
        let idp_id = NodeIdentity::generate().unwrap();
        let pkcs8_der = idp_id.signing_key.to_pkcs8_der().unwrap();
        let pub_b64 = URL_SAFE_NO_PAD.encode(idp_id.signing_key.verifying_key().to_bytes());

        let jwks_json = serde_json::json!({
            "keys": [{
                "kty": "OKP",
                "crv": "Ed25519",
                "alg": "EdDSA",
                "use": "sig",
                "kid": "idp-key-1",
                "x": pub_b64
            }]
        });

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let issuer = format!("http://{}", addr);
        let jwks_uri = format!("{}/jwks.json", issuer);

        let disc_issuer = issuer.clone();
        let disc_jwks = jwks_uri.clone();
        let app = Router::new()
            .route(
                "/.well-known/openid-configuration",
                get(move || {
                    let iss = disc_issuer.clone();
                    let jw = disc_jwks.clone();
                    async move {
                        Json(serde_json::json!({
                            "issuer": iss,
                            "authorization_endpoint": format!("{}/auth", iss),
                            "token_endpoint": format!("{}/token", iss),
                            "jwks_uri": jw
                        }))
                    }
                }),
            )
            .route(
                "/jwks.json",
                get(move || async move { Json(jwks_json.clone()) }),
            );

        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        tokio::task::yield_now().await;

        let disc = OidcDiscovery::fetch(&issuer).await.unwrap();
        assert_eq!(disc.issuer, issuer);

        let claims = OidcClaims {
            sub: "user-alice".to_string(),
            iss: issuer.clone(),
            aud: serde_json::json!("vant-cli"),
            exp: (Utc::now() + Duration::minutes(10)).timestamp() as usize,
            email: Some("alice@corp.internal".to_string()),
            groups: vec!["ml-engineers".to_string()],
        };

        let mut header = Header::new(Algorithm::EdDSA);
        header.kid = Some("idp-key-1".to_string());
        let enc_key = EncodingKey::from_ed_der(pkcs8_der.as_bytes());
        let jwt = encode(&header, &claims, &enc_key).unwrap();

        let validator = OidcValidator::new(&issuer, "vant-cli", &disc.jwks_uri);
        let verified_oidc = validator.validate_id_token(&jwt).await.unwrap();
        assert_eq!(verified_oidc.sub, "user-alice");

        let host_ca = NodeIdentity::generate().unwrap();
        let rules = vec![GroupPolicyRule {
            group: "ml-engineers".to_string(),
            allowed_models: vec!["qwen2.5-coder:32b".to_string()],
            max_concurrent: 8,
            rpm_limit: 120,
            scopes: vec![TokenScope::Inference, TokenScope::ModelsRead],
        }];

        let cert = AdmissionCert::issue_from_oidc(
            &host_ca.signing_key,
            &verified_oidc,
            "client-ep-1",
            &rules,
            Some(900),
        );
        assert_eq!(cert.claims.max_concurrent, 8);
        assert_eq!(cert.claims.rpm_limit, 120);

        let hub = MeshRevocationHub::new();
        let mut rx = hub.subscribe();
        let empty = hub.snapshot_revoked().await;
        assert!(AdmissionCert::verify(
            &cert.encoded,
            &host_ca.signing_key.verifying_key(),
            Some(&empty)
        )
        .is_ok());

        // Publish CRL revocation for user-alice and confirm immediate propagation
        let crl = hub
            .publish_revocation(&host_ca.signing_key, "user-alice", "offboarded")
            .await;
        crl.verify(&host_ca.signing_key.verifying_key()).unwrap();
        let received = rx.recv().await.unwrap();
        assert_eq!(received.seq, 1);

        let rev_set = hub.snapshot_revoked().await;
        assert!(AdmissionCert::verify(
            &cert.encoded,
            &host_ca.signing_key.verifying_key(),
            Some(&rev_set)
        )
        .is_err());
    }
}
