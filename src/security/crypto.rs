use anyhow::{bail, Context, Result};
use argon2::{
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use chacha20poly1305::{
    aead::{Aead, KeyInit, Payload},
    ChaCha20Poly1305, Nonce,
};
use chrono::{DateTime, Utc};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use hkdf::Hkdf;
use rand::{rngs::OsRng, RngCore};
use sha2::Sha256;
use uuid::Uuid;
use x25519_dalek::{PublicKey as X25519PublicKey, StaticSecret as X25519Secret};
use zeroize::Zeroizing;

const PAIRWISE_INFO: &[u8] = b"offcord-v1-pairwise-e2ee-key";
const SESSION_INFO: &[u8] = b"offcord-v2-session-key";
const SESSION_FRAME_DOMAIN: &[u8] = b"offcord-v2-session-frame";
const HANDSHAKE_DOMAIN: &[u8] = b"offcord-v2-handshake-auth";
const DM_SIG_DOMAIN: &[u8] = b"offcord-v1-dm-signature";
const EDIT_SIG_DOMAIN: &[u8] = b"offcord-v1-edit-signature";
const DELETE_SIG_DOMAIN: &[u8] = b"offcord-v1-delete-signature";
const ROOM_SIG_DOMAIN: &[u8] = b"offcord-v1-room-msg-signature";

pub fn generate_random_bytes<const N: usize>() -> [u8; N] {
    let mut buf = [0u8; N];
    OsRng.fill_bytes(&mut buf);
    buf
}

pub fn generate_room_key() -> Zeroizing<[u8; 32]> {
    Zeroizing::new(generate_random_bytes::<32>())
}

/// Derive a symmetric 32-byte pairwise E2EE key using X25519 Diffie-Hellman + HKDF-SHA256.
/// Both peers derive the exact same key regardless of who initiates.
pub fn derive_pairwise_key(
    my_x25519_secret: &X25519Secret,
    my_x25519_pub: &[u8; 32],
    peer_x25519_pub: &[u8; 32],
) -> Result<Zeroizing<[u8; 32]>> {
    let peer_pk = X25519PublicKey::from(*peer_x25519_pub);
    let shared = my_x25519_secret.diffie_hellman(&peer_pk);

    // Reject all-zero low-order shared secrets.
    if shared.as_bytes().iter().all(|&b| b == 0) {
        bail!("invalid X25519 shared secret (low-order public key)");
    }

    // Bind both public keys in canonical sorted order as HKDF salt.
    let mut salt = [0u8; 64];
    if my_x25519_pub <= peer_x25519_pub {
        salt[..32].copy_from_slice(my_x25519_pub);
        salt[32..].copy_from_slice(peer_x25519_pub);
    } else {
        salt[..32].copy_from_slice(peer_x25519_pub);
        salt[32..].copy_from_slice(my_x25519_pub);
    }

    let hk = Hkdf::<Sha256>::new(Some(&salt), shared.as_bytes());
    let mut okm = Zeroizing::new([0u8; 32]);
    hk.expand(PAIRWISE_INFO, okm.as_mut())
        .map_err(|_| anyhow::anyhow!("HKDF expand failed"))?;
    Ok(okm)
}

/// Authenticated encryption using ChaCha20-Poly1305 with a fresh 96-bit random nonce.
pub fn aead_encrypt(key: &[u8; 32], plaintext: &[u8], aad: &[u8]) -> Result<(String, [u8; 12])> {
    let cipher = ChaCha20Poly1305::new(key.into());
    let nonce_bytes = generate_random_bytes::<12>();
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(
            nonce,
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| anyhow::anyhow!("AEAD encryption failed"))?;
    Ok((B64.encode(ciphertext), nonce_bytes))
}

/// Authenticated decryption using ChaCha20-Poly1305.
pub fn aead_decrypt(
    key: &[u8; 32],
    ciphertext_b64: &str,
    nonce_bytes: &[u8; 12],
    aad: &[u8],
) -> Result<Vec<u8>> {
    let ciphertext = B64
        .decode(ciphertext_b64)
        .context("invalid base64 ciphertext")?;
    let cipher = ChaCha20Poly1305::new(key.into());
    let nonce = Nonce::from_slice(nonce_bytes);
    cipher
        .decrypt(
            nonce,
            Payload {
                msg: &ciphertext,
                aad,
            },
        )
        .map_err(|_| anyhow::anyhow!("AEAD authentication/decryption failed"))
}

/// Derive a 32-byte key from a user passphrase and 16-byte salt using Argon2id.
pub fn derive_local_key_argon2(passphrase: &str, salt: &[u8; 16]) -> Result<Zeroizing<[u8; 32]>> {
    let mut out = Zeroizing::new([0u8; 32]);
    Argon2::default()
        .hash_password_into(passphrase.as_bytes(), salt, out.as_mut())
        .map_err(|e| anyhow::anyhow!("Argon2id key derivation failed: {e}"))?;
    Ok(out)
}

/// Hash a room password with Argon2id for storage/verification on the room host.
pub fn hash_password_argon2(password: &str) -> Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    let hash = Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| anyhow::anyhow!("Argon2id password hash failed: {e}"))?;
    Ok(hash.to_string())
}

/// Verify a room password against a stored Argon2id PHC hash string.
pub fn verify_password_argon2(password: &str, phc_hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(phc_hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// Derive a per-connection session key with forward secrecy by mixing static-static,
/// ephemeral-ephemeral, and both cross X25519 Diffie-Hellman secrets into HKDF-SHA256.
/// Compromise of long-term static keys later cannot decrypt recorded sessions because
/// ephemeral secrets are erased immediately after the handshake.
#[allow(clippy::too_many_arguments)]
pub fn derive_session_key(
    my_static_secret: &X25519Secret,
    my_static_pub: &[u8; 32],
    my_eph_secret: &X25519Secret,
    my_eph_pub: &[u8; 32],
    peer_static_pub: &[u8; 32],
    peer_eph_pub: &[u8; 32],
    is_initiator: bool,
    initiator_id: Uuid,
    responder_id: Uuid,
    tls_cert_hash: &[u8; 32],
) -> Result<Zeroizing<[u8; 32]>> {
    fn dh(secret: &X25519Secret, peer_pub: &[u8; 32]) -> Result<[u8; 32]> {
        let shared = secret.diffie_hellman(&X25519PublicKey::from(*peer_pub));
        if shared.as_bytes().iter().all(|&b| b == 0) {
            bail!("invalid X25519 shared secret (low-order public key)");
        }
        Ok(*shared.as_bytes())
    }

    let ss_ss = dh(my_static_secret, peer_static_pub)?;
    let ss_ee = dh(my_eph_secret, peer_eph_pub)?;
    // Canonical order: se = DH(initiator_static, responder_eph), es = DH(initiator_eph, responder_static).
    let (ss_se, ss_es) = if is_initiator {
        (
            dh(my_static_secret, peer_eph_pub)?,
            dh(my_eph_secret, peer_static_pub)?,
        )
    } else {
        (
            dh(my_eph_secret, peer_static_pub)?,
            dh(my_static_secret, peer_eph_pub)?,
        )
    };

    let (init_eph, resp_eph, init_static, resp_static) = if is_initiator {
        (*my_eph_pub, *peer_eph_pub, *my_static_pub, *peer_static_pub)
    } else {
        (*peer_eph_pub, *my_eph_pub, *peer_static_pub, *my_static_pub)
    };

    let mut salt = Vec::with_capacity(32 * 5);
    salt.extend_from_slice(tls_cert_hash);
    salt.extend_from_slice(&init_eph);
    salt.extend_from_slice(&resp_eph);
    salt.extend_from_slice(&init_static);
    salt.extend_from_slice(&resp_static);

    let ikm = Zeroizing::new({
        let mut buf = Vec::with_capacity(32 * 4);
        buf.extend_from_slice(&ss_ss);
        buf.extend_from_slice(&ss_ee);
        buf.extend_from_slice(&ss_se);
        buf.extend_from_slice(&ss_es);
        buf
    });

    let mut info = Vec::with_capacity(SESSION_INFO.len() + 32);
    info.extend_from_slice(SESSION_INFO);
    info.extend_from_slice(initiator_id.as_bytes());
    info.extend_from_slice(responder_id.as_bytes());

    let hk = Hkdf::<Sha256>::new(Some(&salt), ikm.as_slice());
    let mut okm = Zeroizing::new([0u8; 32]);
    hk.expand(&info, okm.as_mut())
        .map_err(|_| anyhow::anyhow!("HKDF expand failed"))?;
    Ok(okm)
}

/// AEAD-encrypt one post-handshake session frame. `seq` is included in AAD to
/// prevent replay and reordering of encrypted packets on the connection.
pub fn seal_session_frame(
    key: &[u8; 32],
    seq: u64,
    plaintext: &[u8],
) -> Result<(String, [u8; 12])> {
    let mut aad = Vec::with_capacity(SESSION_FRAME_DOMAIN.len() + 8);
    aad.extend_from_slice(SESSION_FRAME_DOMAIN);
    aad.extend_from_slice(&seq.to_be_bytes());
    aead_encrypt(key, plaintext, &aad)
}

pub fn open_session_frame(
    key: &[u8; 32],
    seq: u64,
    ciphertext_b64: &str,
    nonce: &[u8; 12],
) -> Result<Vec<u8>> {
    let mut aad = Vec::with_capacity(SESSION_FRAME_DOMAIN.len() + 8);
    aad.extend_from_slice(SESSION_FRAME_DOMAIN);
    aad.extend_from_slice(&seq.to_be_bytes());
    aead_decrypt(key, ciphertext_b64, nonce, &aad)
}

pub fn sign_handshake_transcript(
    signing_key: &SigningKey,
    peer_nonce: &[u8; 32],
    my_nonce: &[u8; 32],
    my_ephemeral_x25519: &[u8; 32],
    my_static_x25519: &[u8; 32],
    tls_cert_hash: &[u8; 32],
) -> Vec<u8> {
    let mut msg = Vec::with_capacity(HANDSHAKE_DOMAIN.len() + 160);
    msg.extend_from_slice(HANDSHAKE_DOMAIN);
    msg.extend_from_slice(peer_nonce);
    msg.extend_from_slice(my_nonce);
    msg.extend_from_slice(my_ephemeral_x25519);
    msg.extend_from_slice(my_static_x25519);
    msg.extend_from_slice(tls_cert_hash);
    signing_key.sign(&msg).to_bytes().to_vec()
}

#[allow(clippy::too_many_arguments)]
pub fn verify_handshake_transcript(
    verifying_key: &VerifyingKey,
    my_nonce: &[u8; 32],
    peer_nonce: &[u8; 32],
    peer_ephemeral_x25519: &[u8; 32],
    peer_static_x25519: &[u8; 32],
    tls_cert_hash: &[u8; 32],
    signature_bytes: &[u8],
) -> Result<()> {
    let sig = Signature::from_slice(signature_bytes).context("invalid signature length")?;
    let mut msg = Vec::with_capacity(HANDSHAKE_DOMAIN.len() + 160);
    msg.extend_from_slice(HANDSHAKE_DOMAIN);
    msg.extend_from_slice(my_nonce);
    msg.extend_from_slice(peer_nonce);
    msg.extend_from_slice(peer_ephemeral_x25519);
    msg.extend_from_slice(peer_static_x25519);
    msg.extend_from_slice(tls_cert_hash);
    verifying_key
        .verify(&msg, &sig)
        .context("handshake Ed25519 signature verification failed")
}

pub fn sign_direct_message(
    signing_key: &SigningKey,
    msg_id: Uuid,
    sender_id: Uuid,
    recipient_id: Uuid,
    timestamp: DateTime<Utc>,
    nonce: &[u8; 12],
    ciphertext_b64: &str,
) -> Vec<u8> {
    let msg = dm_sig_bytes(
        msg_id,
        sender_id,
        recipient_id,
        timestamp,
        nonce,
        ciphertext_b64,
    );
    signing_key.sign(&msg).to_bytes().to_vec()
}

pub fn verify_direct_message(
    verifying_key: &VerifyingKey,
    msg_id: Uuid,
    sender_id: Uuid,
    recipient_id: Uuid,
    timestamp: DateTime<Utc>,
    nonce: &[u8; 12],
    ciphertext_b64: &str,
    signature_bytes: &[u8],
) -> Result<()> {
    let sig = Signature::from_slice(signature_bytes).context("invalid DM signature length")?;
    let msg = dm_sig_bytes(
        msg_id,
        sender_id,
        recipient_id,
        timestamp,
        nonce,
        ciphertext_b64,
    );
    verifying_key
        .verify(&msg, &sig)
        .context("direct message signature verification failed")
}

pub fn sign_room_message(
    signing_key: &SigningKey,
    room_id: Uuid,
    msg_id: Uuid,
    sender_id: Uuid,
    key_epoch: u32,
    timestamp: DateTime<Utc>,
    nonce: &[u8; 12],
    ciphertext_b64: &str,
) -> Vec<u8> {
    let msg = room_sig_bytes(
        room_id,
        msg_id,
        sender_id,
        key_epoch,
        timestamp,
        nonce,
        ciphertext_b64,
    );
    signing_key.sign(&msg).to_bytes().to_vec()
}

#[allow(clippy::too_many_arguments)]
pub fn verify_room_message(
    verifying_key: &VerifyingKey,
    room_id: Uuid,
    msg_id: Uuid,
    sender_id: Uuid,
    key_epoch: u32,
    timestamp: DateTime<Utc>,
    nonce: &[u8; 12],
    ciphertext_b64: &str,
    signature_bytes: &[u8],
) -> Result<()> {
    let sig = Signature::from_slice(signature_bytes).context("invalid room signature length")?;
    let msg = room_sig_bytes(
        room_id,
        msg_id,
        sender_id,
        key_epoch,
        timestamp,
        nonce,
        ciphertext_b64,
    );
    verifying_key
        .verify(&msg, &sig)
        .context("room message signature verification failed")
}

pub fn sign_message_edit(
    signing_key: &SigningKey,
    msg_id: Uuid,
    room_id: Option<Uuid>,
    timestamp: DateTime<Utc>,
    nonce: &[u8; 12],
    ciphertext_b64: &str,
) -> Vec<u8> {
    let mut msg = Vec::new();
    msg.extend_from_slice(EDIT_SIG_DOMAIN);
    msg.extend_from_slice(msg_id.as_bytes());
    if let Some(r) = room_id {
        msg.push(1);
        msg.extend_from_slice(r.as_bytes());
    } else {
        msg.push(0);
    }
    msg.extend_from_slice(&timestamp.timestamp_millis().to_be_bytes());
    msg.extend_from_slice(nonce);
    msg.extend_from_slice(ciphertext_b64.as_bytes());
    signing_key.sign(&msg).to_bytes().to_vec()
}

pub fn verify_message_edit(
    verifying_key: &VerifyingKey,
    msg_id: Uuid,
    room_id: Option<Uuid>,
    timestamp: DateTime<Utc>,
    nonce: &[u8; 12],
    ciphertext_b64: &str,
    signature_bytes: &[u8],
) -> Result<()> {
    let sig = Signature::from_slice(signature_bytes).context("invalid edit signature length")?;
    let mut msg = Vec::new();
    msg.extend_from_slice(EDIT_SIG_DOMAIN);
    msg.extend_from_slice(msg_id.as_bytes());
    if let Some(r) = room_id {
        msg.push(1);
        msg.extend_from_slice(r.as_bytes());
    } else {
        msg.push(0);
    }
    msg.extend_from_slice(&timestamp.timestamp_millis().to_be_bytes());
    msg.extend_from_slice(nonce);
    msg.extend_from_slice(ciphertext_b64.as_bytes());
    verifying_key
        .verify(&msg, &sig)
        .context("edit message signature verification failed")
}

pub fn sign_message_delete(
    signing_key: &SigningKey,
    msg_id: Uuid,
    author_id: Uuid,
    room_id: Option<Uuid>,
    timestamp: DateTime<Utc>,
) -> Vec<u8> {
    let mut msg = Vec::new();
    msg.extend_from_slice(DELETE_SIG_DOMAIN);
    msg.extend_from_slice(msg_id.as_bytes());
    msg.extend_from_slice(author_id.as_bytes());
    if let Some(r) = room_id {
        msg.push(1);
        msg.extend_from_slice(r.as_bytes());
    } else {
        msg.push(0);
    }
    msg.extend_from_slice(&timestamp.timestamp_millis().to_be_bytes());
    signing_key.sign(&msg).to_bytes().to_vec()
}

pub fn verify_message_delete(
    verifying_key: &VerifyingKey,
    msg_id: Uuid,
    author_id: Uuid,
    room_id: Option<Uuid>,
    timestamp: DateTime<Utc>,
    signature_bytes: &[u8],
) -> Result<()> {
    let sig = Signature::from_slice(signature_bytes).context("invalid delete signature length")?;
    let mut msg = Vec::new();
    msg.extend_from_slice(DELETE_SIG_DOMAIN);
    msg.extend_from_slice(msg_id.as_bytes());
    msg.extend_from_slice(author_id.as_bytes());
    if let Some(r) = room_id {
        msg.push(1);
        msg.extend_from_slice(r.as_bytes());
    } else {
        msg.push(0);
    }
    msg.extend_from_slice(&timestamp.timestamp_millis().to_be_bytes());
    verifying_key
        .verify(&msg, &sig)
        .context("delete message signature verification failed")
}

fn dm_sig_bytes(
    msg_id: Uuid,
    sender_id: Uuid,
    recipient_id: Uuid,
    timestamp: DateTime<Utc>,
    nonce: &[u8; 12],
    ciphertext_b64: &str,
) -> Vec<u8> {
    let mut buf = Vec::with_capacity(DM_SIG_DOMAIN.len() + 68 + ciphertext_b64.len());
    buf.extend_from_slice(DM_SIG_DOMAIN);
    buf.extend_from_slice(msg_id.as_bytes());
    buf.extend_from_slice(sender_id.as_bytes());
    buf.extend_from_slice(recipient_id.as_bytes());
    buf.extend_from_slice(&timestamp.timestamp_millis().to_be_bytes());
    buf.extend_from_slice(nonce);
    buf.extend_from_slice(ciphertext_b64.as_bytes());
    buf
}

fn room_sig_bytes(
    room_id: Uuid,
    msg_id: Uuid,
    sender_id: Uuid,
    key_epoch: u32,
    timestamp: DateTime<Utc>,
    nonce: &[u8; 12],
    ciphertext_b64: &str,
) -> Vec<u8> {
    let mut buf = Vec::with_capacity(ROOM_SIG_DOMAIN.len() + 72 + ciphertext_b64.len());
    buf.extend_from_slice(ROOM_SIG_DOMAIN);
    buf.extend_from_slice(room_id.as_bytes());
    buf.extend_from_slice(msg_id.as_bytes());
    buf.extend_from_slice(sender_id.as_bytes());
    buf.extend_from_slice(&key_epoch.to_be_bytes());
    buf.extend_from_slice(&timestamp.timestamp_millis().to_be_bytes());
    buf.extend_from_slice(nonce);
    buf.extend_from_slice(ciphertext_b64.as_bytes());
    buf
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::LocalIdentity;

    #[test]
    fn pairwise_e2ee_roundtrip_and_aad_binding() {
        let alice = LocalIdentity::generate("Alice".into(), "a-host".into());
        let bob = LocalIdentity::generate("Bob".into(), "b-host".into());

        let k_ab = derive_pairwise_key(
            &alice.x25519_secret(),
            &alice.x25519_public_bytes(),
            &bob.x25519_public_bytes(),
        )
        .unwrap();
        let k_ba = derive_pairwise_key(
            &bob.x25519_secret(),
            &bob.x25519_public_bytes(),
            &alice.x25519_public_bytes(),
        )
        .unwrap();
        assert_eq!(*k_ab, *k_ba);

        let aad = b"msg-id-123";
        let (ct, nonce) = aead_encrypt(&k_ab, b"Hello over isolated LAN!", aad).unwrap();
        let pt = aead_decrypt(&k_ba, &ct, &nonce, aad).unwrap();
        assert_eq!(pt, b"Hello over isolated LAN!");
        // Tampered AAD must fail authentication.
        assert!(aead_decrypt(&k_ba, &ct, &nonce, b"wrong-aad").is_err());
    }

    #[test]
    fn handshake_and_dm_signatures() {
        let alice = LocalIdentity::generate("Alice".into(), "a".into());
        let bob = LocalIdentity::generate("Bob".into(), "b".into());
        let n_a = generate_random_bytes::<32>();
        let n_b = generate_random_bytes::<32>();
        let eph = generate_random_bytes::<32>();
        let cert_hash = generate_random_bytes::<32>();

        let static_b = bob.x25519_public_bytes();
        let sig =
            sign_handshake_transcript(&bob.signing_key, &n_a, &n_b, &eph, &static_b, &cert_hash);
        assert!(verify_handshake_transcript(
            &bob.to_public().verifying_key().unwrap(),
            &n_a,
            &n_b,
            &eph,
            &static_b,
            &cert_hash,
            &sig
        )
        .is_ok());
        assert!(verify_handshake_transcript(
            &bob.to_public().verifying_key().unwrap(),
            &n_a,
            &n_b,
            &eph,
            &static_b,
            &generate_random_bytes::<32>(),
            &sig
        )
        .is_err());
        assert!(verify_handshake_transcript(
            &bob.to_public().verifying_key().unwrap(),
            &n_a,
            &n_b,
            &eph,
            &alice.x25519_public_bytes(),
            &cert_hash,
            &sig
        )
        .is_err());
        assert!(verify_handshake_transcript(
            &alice.to_public().verifying_key().unwrap(),
            &n_a,
            &n_b,
            &eph,
            &static_b,
            &cert_hash,
            &sig
        )
        .is_err());

        // Ephemeral session key agrees from both sides and provides forward secrecy.
        let a_eph = x25519_dalek::StaticSecret::random_from_rng(OsRng);
        let b_eph = x25519_dalek::StaticSecret::random_from_rng(OsRng);
        let a_eph_pub = x25519_dalek::PublicKey::from(&a_eph).to_bytes();
        let b_eph_pub = x25519_dalek::PublicKey::from(&b_eph).to_bytes();
        let k_a = derive_session_key(
            &alice.x25519_secret(),
            &alice.x25519_public_bytes(),
            &a_eph,
            &a_eph_pub,
            &bob.x25519_public_bytes(),
            &b_eph_pub,
            true,
            alice.installation_id,
            bob.installation_id,
            &cert_hash,
        )
        .unwrap();
        let k_b = derive_session_key(
            &bob.x25519_secret(),
            &bob.x25519_public_bytes(),
            &b_eph,
            &b_eph_pub,
            &alice.x25519_public_bytes(),
            &a_eph_pub,
            false,
            alice.installation_id,
            bob.installation_id,
            &cert_hash,
        )
        .unwrap();
        assert_eq!(*k_a, *k_b);
        let (ct, nonce) = seal_session_frame(&k_a, 7, b"session payload").unwrap();
        assert_eq!(
            open_session_frame(&k_b, 7, &ct, &nonce).unwrap(),
            b"session payload"
        );
        assert!(open_session_frame(&k_b, 8, &ct, &nonce).is_err());

        let msg_id = Uuid::new_v4();
        let now = Utc::now();
        let nonce = generate_random_bytes::<12>();
        let dm_sig = sign_direct_message(
            &alice.signing_key,
            msg_id,
            alice.installation_id,
            bob.installation_id,
            now,
            &nonce,
            "Y2lwaGVy",
        );
        assert!(verify_direct_message(
            &alice.to_public().verifying_key().unwrap(),
            msg_id,
            alice.installation_id,
            bob.installation_id,
            now,
            &nonce,
            "Y2lwaGVy",
            &dm_sig
        )
        .is_ok());
    }

    #[test]
    fn argon2_password_hash_and_key_derive() {
        let hash = hash_password_argon2("lan-secret-42").unwrap();
        assert!(verify_password_argon2("lan-secret-42", &hash));
        assert!(!verify_password_argon2("wrong", &hash));

        let salt = [7u8; 16];
        let k1 = derive_local_key_argon2("master-pass", &salt).unwrap();
        let k2 = derive_local_key_argon2("master-pass", &salt).unwrap();
        let k3 = derive_local_key_argon2("other-pass", &salt).unwrap();
        assert_eq!(*k1, *k2);
        assert_ne!(*k1, *k3);
    }
}
