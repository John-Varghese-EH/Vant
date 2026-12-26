use async_trait::async_trait;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AttestationError {
    #[error("AttestationFailed: {0}")]
    AttestationFailed(String),
    #[error("MIG device not found: {0}")]
    MigNotFound(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigDevice {
    pub gpu_index: u32,
    pub mig_uuid: String,
    pub profile_name: String,
}

/// Parses `nvidia-smi -L` output to extract NVIDIA MIG partitions.
pub fn parse_nvidia_smi_mig_output(stdout: &str) -> Vec<MigDevice> {
    let mut devices = Vec::new();
    let mut current_gpu = 0u32;

    for line in stdout.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("GPU ") {
            if let Some((idx_str, _)) = rest.split_once(':') {
                if let Ok(idx) = idx_str.trim().parse::<u32>() {
                    current_gpu = idx;
                }
            }
        } else if trimmed.contains("MIG ") && trimmed.contains("UUID:") {
            let profile_name = trimmed
                .split("Device")
                .next()
                .unwrap_or("MIG")
                .trim()
                .to_string();
            if let Some(uuid_part) = trimmed.split("UUID:").nth(1) {
                let mig_uuid = uuid_part.trim().trim_end_matches(')').trim().to_string();
                devices.push(MigDevice {
                    gpu_index: current_gpu,
                    mig_uuid,
                    profile_name,
                });
            }
        }
    }

    devices
}

pub fn discover_nvidia_mig_devices() -> Vec<MigDevice> {
    let Ok(output) = std::process::Command::new("nvidia-smi").arg("-L").output() else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    parse_nvidia_smi_mig_output(&String::from_utf8_lossy(&output.stdout))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeePlatform {
    NvidiaHopperBlackwellCc,
    IntelTdx,
    AmdSevSnp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttestationEvidence {
    pub platform: TeePlatform,
    pub nonce: [u8; 32],
    pub quote_bytes: Vec<u8>,
    pub device_summary: String,
    pub signature_hex: String,
}

#[async_trait]
pub trait TeeAttestor: Send + Sync {
    async fn generate_evidence(
        &self,
        nonce: &[u8; 32],
    ) -> Result<AttestationEvidence, AttestationError>;
    async fn verify_evidence(
        &self,
        evidence: &AttestationEvidence,
        expected_nonce: &[u8; 32],
    ) -> Result<(), AttestationError>;
}

/// Generates a 32-byte cryptographically random attestation nonce.
pub fn random_nonce() -> [u8; 32] {
    let mut nonce = [0u8; 32];
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut nonce);
    nonce
}

/// Tier 1 consumer host attestor that honestly fails TEE attestation checks.
pub struct ConsumerHostAttestor;

#[async_trait]
impl TeeAttestor for ConsumerHostAttestor {
    async fn generate_evidence(
        &self,
        _nonce: &[u8; 32],
    ) -> Result<AttestationEvidence, AttestationError> {
        Err(AttestationError::AttestationFailed(
            "Host is running Tier 1 consumer hardware without confidential computing TEE support"
                .to_string(),
        ))
    }

    async fn verify_evidence(
        &self,
        _evidence: &AttestationEvidence,
        _expected_nonce: &[u8; 32],
    ) -> Result<(), AttestationError> {
        Err(AttestationError::AttestationFailed(
            "Consumer host cannot verify hardware TEE quotes".to_string(),
        ))
    }
}

/// Verifies nonce-bound hardware TEE quotes signed by a configured Ed25519 root key.
pub struct Ed25519TeeVerifier {
    pub platform: TeePlatform,
    pub root_verifying_key: VerifyingKey,
    pub signing_key: Option<SigningKey>,
}

impl Ed25519TeeVerifier {
    pub fn verifier_only(platform: TeePlatform, root_verifying_key: VerifyingKey) -> Self {
        Self {
            platform,
            root_verifying_key,
            signing_key: None,
        }
    }

    pub fn with_signer(platform: TeePlatform, signing_key: SigningKey) -> Self {
        let root_verifying_key = signing_key.verifying_key();
        Self {
            platform,
            root_verifying_key,
            signing_key: Some(signing_key),
        }
    }
}

#[async_trait]
impl TeeAttestor for Ed25519TeeVerifier {
    async fn generate_evidence(
        &self,
        nonce: &[u8; 32],
    ) -> Result<AttestationEvidence, AttestationError> {
        let signer = self.signing_key.as_ref().ok_or_else(|| {
            AttestationError::AttestationFailed("No hardware TEE signer configured".to_string())
        })?;
        let mut msg = Vec::with_capacity(64);
        msg.extend_from_slice(nonce);
        let quote_bytes = b"vant-tee-quote-v1".to_vec();
        msg.extend_from_slice(&quote_bytes);
        let sig: Signature = signer.sign(&msg);
        Ok(AttestationEvidence {
            platform: self.platform,
            nonce: *nonce,
            quote_bytes,
            device_summary: "H100 Confidential Computing / TDX".to_string(),
            signature_hex: hex::encode(sig.to_bytes()),
        })
    }

    async fn verify_evidence(
        &self,
        evidence: &AttestationEvidence,
        expected_nonce: &[u8; 32],
    ) -> Result<(), AttestationError> {
        if &evidence.nonce != expected_nonce {
            return Err(AttestationError::AttestationFailed(
                "TEE quote nonce mismatch (possible replay)".to_string(),
            ));
        }
        if evidence.platform != self.platform {
            return Err(AttestationError::AttestationFailed(format!(
                "Unexpected TEE platform {:?}, expected {:?}",
                evidence.platform, self.platform
            )));
        }

        let sig_bytes = hex::decode(&evidence.signature_hex)
            .map_err(|e| AttestationError::AttestationFailed(e.to_string()))?;
        let sig = Signature::from_slice(&sig_bytes)
            .map_err(|e| AttestationError::AttestationFailed(e.to_string()))?;

        let mut msg = Vec::with_capacity(evidence.nonce.len() + evidence.quote_bytes.len());
        msg.extend_from_slice(&evidence.nonce);
        msg.extend_from_slice(&evidence.quote_bytes);

        self.root_verifying_key.verify(&msg, &sig).map_err(|e| {
            AttestationError::AttestationFailed(format!("TEE signature invalid: {}", e))
        })
    }
}

/// Gate executed on `vant connect --require-tee-attestation` before any prompt bytes leave the client.
pub async fn verify_host_tee_before_prompt(
    host_attestor: &dyn TeeAttestor,
    client_verifier: &dyn TeeAttestor,
    nonce: &[u8; 32],
) -> Result<AttestationEvidence, AttestationError> {
    let evidence = host_attestor.generate_evidence(nonce).await?;
    client_verifier.verify_evidence(&evidence, nonce).await?;
    Ok(evidence)
}

#[cfg(test)]
mod tests {
    use super::*;
    use vant_core::NodeIdentity;

    #[test]
    fn parses_nvidia_mig_partitions() {
        let sample = "\
GPU 0: NVIDIA H100 PCIe (UUID: GPU-1111)
  MIG 3g.40gb     Device  0: (UUID: MIG-aaaa-bbbb)
  MIG 3g.40gb     Device  1: (UUID: MIG-cccc-dddd)
";
        let migs = parse_nvidia_smi_mig_output(sample);
        assert_eq!(migs.len(), 2);
        assert_eq!(migs[0].gpu_index, 0);
        assert_eq!(migs[0].mig_uuid, "MIG-aaaa-bbbb");
    }

    #[tokio::test]
    async fn tee_gate_rejects_consumer_host_and_accepts_valid_nonce_quote() {
        let root_id = NodeIdentity::generate().unwrap();
        let verifier = Ed25519TeeVerifier::verifier_only(
            TeePlatform::NvidiaHopperBlackwellCc,
            root_id.signing_key.verifying_key(),
        );
        let nonce = [7u8; 32];

        // 1. Consumer Tier 1 host must fail before any prompt is sent
        let consumer = ConsumerHostAttestor;
        let denied = verify_host_tee_before_prompt(&consumer, &verifier, &nonce).await;
        assert!(matches!(
            denied,
            Err(AttestationError::AttestationFailed(_))
        ));

        // 2. Valid nonce-bound TEE quote must succeed
        let tee_host = Ed25519TeeVerifier::with_signer(
            TeePlatform::NvidiaHopperBlackwellCc,
            root_id.signing_key,
        );
        let ok = verify_host_tee_before_prompt(&tee_host, &verifier, &nonce).await;
        assert!(ok.is_ok());

        // 3. Stale/replayed nonce must fail
        let wrong_nonce = [9u8; 32];
        let evidence = tee_host.generate_evidence(&nonce).await.unwrap();
        let replay = verifier.verify_evidence(&evidence, &wrong_nonce).await;
        assert!(matches!(
            replay,
            Err(AttestationError::AttestationFailed(_))
        ));
    }
}
