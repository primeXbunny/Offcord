use anyhow::{Context, Result};
use ed25519_dalek::{SigningKey, VerifyingKey};
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;
use x25519_dalek::{PublicKey as X25519PublicKey, StaticSecret as X25519Secret};
use zeroize::Zeroize;

/// Public identity shared with peers over the wire during discovery and handshake.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PeerIdentity {
    pub installation_id: Uuid,
    pub username: String,
    pub device_name: String,
    pub status: String,
    pub description: String,
    /// 32-byte Ed25519 verifying key.
    pub ed25519_public: [u8; 32],
    /// 32-byte X25519 static public key for E2EE key agreement.
    pub x25519_public: [u8; 32],
}

impl PeerIdentity {
    /// Deterministic SHA-256 fingerprint of the peer's Ed25519 public key.
    pub fn fingerprint(&self) -> String {
        fingerprint_from_ed25519(&self.ed25519_public)
    }

    /// Short human-readable fingerprint for sidebar/header badges.
    pub fn short_fingerprint(&self) -> String {
        let fp = self.fingerprint();
        fp.chars().take(19).collect()
    }

    pub fn verifying_key(&self) -> Result<VerifyingKey> {
        VerifyingKey::from_bytes(&self.ed25519_public).context("invalid Ed25519 public key bytes")
    }

    pub fn x25519_key(&self) -> X25519PublicKey {
        X25519PublicKey::from(self.x25519_public)
    }
}

/// Persistent local identity containing private cryptographic material.
/// Private keys are zeroized on drop when serialized/held in helper buffers.
#[derive(Clone)]
pub struct LocalIdentity {
    pub installation_id: Uuid,
    pub username: String,
    pub device_name: String,
    pub status: String,
    pub description: String,
    pub signing_key: SigningKey,
    pub x25519_secret_bytes: [u8; 32],
}

impl Drop for LocalIdentity {
    fn drop(&mut self) {
        self.x25519_secret_bytes.zeroize();
    }
}

impl LocalIdentity {
    /// Generate a brand new cryptographic device identity using OS CSPRNG.
    pub fn generate(username: String, device_name: String) -> Self {
        let mut ed_bytes = [0u8; 32];
        rand::RngCore::fill_bytes(&mut OsRng, &mut ed_bytes);
        let signing_key = SigningKey::from_bytes(&ed_bytes);
        ed_bytes.zeroize();

        let mut x_bytes = [0u8; 32];
        rand::RngCore::fill_bytes(&mut OsRng, &mut x_bytes);

        Self {
            installation_id: Uuid::new_v4(),
            username,
            device_name,
            status: "Online".to_string(),
            description: String::new(),
            signing_key,
            x25519_secret_bytes: x_bytes,
        }
    }

    pub fn from_secret_bytes(
        installation_id: Uuid,
        username: String,
        device_name: String,
        status: String,
        description: String,
        ed25519_secret: [u8; 32],
        x25519_secret: [u8; 32],
    ) -> Self {
        Self {
            installation_id,
            username,
            device_name,
            status,
            description,
            signing_key: SigningKey::from_bytes(&ed25519_secret),
            x25519_secret_bytes: x25519_secret,
        }
    }

    pub fn ed25519_secret_bytes(&self) -> [u8; 32] {
        self.signing_key.to_bytes()
    }

    pub fn ed25519_public_bytes(&self) -> [u8; 32] {
        self.signing_key.verifying_key().to_bytes()
    }

    pub fn x25519_secret(&self) -> X25519Secret {
        X25519Secret::from(self.x25519_secret_bytes)
    }

    pub fn x25519_public_bytes(&self) -> [u8; 32] {
        X25519PublicKey::from(&self.x25519_secret()).to_bytes()
    }

    pub fn fingerprint(&self) -> String {
        fingerprint_from_ed25519(&self.ed25519_public_bytes())
    }

    pub fn short_fingerprint(&self) -> String {
        let fp = self.fingerprint();
        fp.chars().take(19).collect()
    }

    pub fn to_public(&self) -> PeerIdentity {
        PeerIdentity {
            installation_id: self.installation_id,
            username: self.username.clone(),
            device_name: self.device_name.clone(),
            status: self.status.clone(),
            description: self.description.clone(),
            ed25519_public: self.ed25519_public_bytes(),
            x25519_public: self.x25519_public_bytes(),
        }
    }
}

/// Format SHA-256(ed25519_pub) as grouped uppercase hex blocks (e.g. `A1B2-C3D4-...`).
pub fn fingerprint_from_ed25519(pubkey: &[u8; 32]) -> String {
    let digest = Sha256::digest(pubkey);
    let hex_str = hex::encode_upper(digest);
    hex_str
        .as_bytes()
        .chunks(4)
        .map(|c| std::str::from_utf8(c).unwrap_or(""))
        .collect::<Vec<_>>()
        .join("-")
}

/// Trust state of a peer as recorded locally.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerTrust {
    Pending,
    Approved,
    Verified,
    Blocked,
}

impl PeerTrust {
    pub fn as_str(&self) -> &'static str {
        match self {
            PeerTrust::Pending => "pending",
            PeerTrust::Approved => "approved",
            PeerTrust::Verified => "verified",
            PeerTrust::Blocked => "blocked",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "approved" => PeerTrust::Approved,
            "verified" => PeerTrust::Verified,
            "blocked" => PeerTrust::Blocked,
            _ => PeerTrust::Pending,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_generation_and_fingerprint() {
        let id1 = LocalIdentity::generate("Alice".into(), "laptop".into());
        let id2 = LocalIdentity::generate("Bob".into(), "desktop".into());
        assert_ne!(id1.installation_id, id2.installation_id);
        assert_ne!(id1.fingerprint(), id2.fingerprint());
        assert_eq!(id1.fingerprint(), id1.to_public().fingerprint());
        assert!(id1.to_public().verifying_key().is_ok());
    }

    #[test]
    fn changing_username_preserves_identity() {
        let mut id = LocalIdentity::generate("OldName".into(), "host".into());
        let orig_uuid = id.installation_id;
        let orig_fp = id.fingerprint();
        id.username = "NewName".into();
        assert_eq!(id.installation_id, orig_uuid);
        assert_eq!(id.fingerprint(), orig_fp);
    }
}
