//! Signed per-store configuration profile (`store-profile.json`) using Ed25519.

use chrono::{DateTime, Utc};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::domain::inventory::StoreRole;
use crate::escpos::{DrawerKickConfig, EscPosEncoding, PaperWidth};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrinterProfileConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label_printer_name: Option<String>,
    pub printer_name_or_port: String,
    pub paper_width: PaperWidth,
    pub columns_override: Option<usize>,
    pub encoding: EscPosEncoding,
    pub drawer_kick: DrawerKickConfig,
    pub header_lines: Vec<String>,
    pub footer_lines: Vec<String>,
    pub include_unit_price: bool,
    pub full_description: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScannerMode {
    HidKeyboard,
    SerialCom,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScannerProfileConfig {
    pub mode: ScannerMode,
    pub serial_port: Option<String>,
    pub baud_rate: Option<u32>,
    pub suffix: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreProfile {
    pub profile_version: u32,
    pub store_id: Uuid,
    pub store_code: String,
    pub store_name: String,
    pub store_role: StoreRole,
    pub master_api_url: String,
    pub printer_config: PrinterProfileConfig,
    pub scanner_config: ScannerProfileConfig,
    pub issued_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedStoreProfile {
    pub payload: StoreProfile,
    pub signature_hex: String,
    pub public_key_hex: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ProfileError {
    #[error("failed to serialize store profile payload: {0}")]
    Serialization(String),
    #[error("invalid hex encoding in {field}")]
    InvalidHex { field: &'static str },
    #[error("invalid Ed25519 public key")]
    InvalidPublicKey,
    #[error("invalid Ed25519 signature")]
    InvalidSignature,
    #[error("store profile signature verification failed (profile may be tampered)")]
    VerificationFailed,
}

/// Generates a fresh Ed25519 signing keypair for provisioning store profiles.
pub fn generate_signing_keypair() -> SigningKey {
    SigningKey::generate(&mut OsRng)
}

impl SignedStoreProfile {
    /// Serializes and signs `payload` with `signing_key`.
    pub fn sign(payload: StoreProfile, signing_key: &SigningKey) -> Result<Self, ProfileError> {
        let canonical_bytes =
            serde_json::to_vec(&payload).map_err(|e| ProfileError::Serialization(e.to_string()))?;
        let signature = signing_key.sign(&canonical_bytes);
        let public_key_hex = encode_hex(&signing_key.verifying_key().to_bytes());
        let signature_hex = encode_hex(&signature.to_bytes());

        Ok(Self {
            payload,
            signature_hex,
            public_key_hex,
        })
    }

    /// Verifies the Ed25519 signature against the embedded `payload` and `public_key_hex`.
    pub fn verify(&self) -> Result<(), ProfileError> {
        let pk_bytes = decode_hex_fixed::<32>(&self.public_key_hex, "public_key_hex")?;
        let sig_bytes = decode_hex_fixed::<64>(&self.signature_hex, "signature_hex")?;

        let verifying_key =
            VerifyingKey::from_bytes(&pk_bytes).map_err(|_| ProfileError::InvalidPublicKey)?;
        let signature = Signature::from_bytes(&sig_bytes);

        let canonical_bytes = serde_json::to_vec(&self.payload)
            .map_err(|e| ProfileError::Serialization(e.to_string()))?;

        verifying_key
            .verify_strict(&canonical_bytes, &signature)
            .map_err(|_| {
                tracing::warn!(store_id = %self.payload.store_id, "Store profile signature rejected");
                ProfileError::VerificationFailed
            })
    }
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

fn decode_hex_fixed<const N: usize>(
    hex_str: &str,
    field: &'static str,
) -> Result<[u8; N], ProfileError> {
    let trimmed = hex_str.trim();
    if trimmed.len() != N * 2 {
        return Err(ProfileError::InvalidHex { field });
    }
    let mut out = [0u8; N];
    for (i, chunk) in trimmed.as_bytes().chunks_exact(2).enumerate() {
        let s = std::str::from_utf8(chunk).map_err(|_| ProfileError::InvalidHex { field })?;
        out[i] = u8::from_str_radix(s, 16).map_err(|_| ProfileError::InvalidHex { field })?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_profile() -> StoreProfile {
        StoreProfile {
            profile_version: 1,
            store_id: Uuid::new_v4(),
            store_code: "sat-1".to_string(),
            store_name: "Sucursal Centro".to_string(),
            store_role: StoreRole::Satellite,
            master_api_url: "https://100.64.0.1:8443".to_string(),
            printer_config: PrinterProfileConfig {
                label_printer_name: None,
                printer_name_or_port: "EPSON TM-T20III".to_string(),
                paper_width: PaperWidth::Mm80,
                columns_override: Some(42),
                encoding: EscPosEncoding::Cp850,
                drawer_kick: DrawerKickConfig::default(),
                header_lines: vec!["Sucursal Centro".to_string()],
                footer_lines: vec!["¡Gracias por su compra!".to_string()],
                include_unit_price: true,
                full_description: true,
            },
            scanner_config: ScannerProfileConfig {
                mode: ScannerMode::HidKeyboard,
                serial_port: None,
                baud_rate: None,
                suffix: "\r".to_string(),
            },
            issued_at: Utc::now(),
        }
    }

    #[test]
    fn sign_verify_and_reject_tamper() {
        let key = generate_signing_keypair();
        let profile = sample_profile();
        let mut signed = SignedStoreProfile::sign(profile, &key).unwrap();
        assert!(signed.verify().is_ok());

        // Tamper with store_role (e.g. privilege escalation Satellite -> Master)
        signed.payload.store_role = StoreRole::Master;
        assert_eq!(signed.verify(), Err(ProfileError::VerificationFailed));
    }
}
