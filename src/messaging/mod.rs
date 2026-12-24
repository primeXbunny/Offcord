use anyhow::{bail, Result};
use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::identity::{LocalIdentity, PeerIdentity};
use crate::protocol::{Packet, ANONYMOUS_DISPLAY_NAME};
use crate::security::{
    aead_decrypt, aead_encrypt, derive_pairwise_key, sign_direct_message, sign_message_delete,
    sign_message_edit, verify_direct_message, verify_message_delete, verify_message_edit,
};
use crate::storage::StoredMessage;

/// Encrypt and sign a 1:1 direct message using X25519 + HKDF-SHA256 + ChaCha20-Poly1305 + Ed25519.
pub fn seal_direct_message(
    local: &LocalIdentity,
    peer: &PeerIdentity,
    msg_id: Uuid,
    plaintext: &str,
    timestamp: DateTime<Utc>,
    reply_to: Option<Uuid>,
    anonymous: bool,
) -> Result<Packet> {
    let key = derive_pairwise_key(
        &local.x25519_secret(),
        &local.x25519_public_bytes(),
        &peer.x25519_public,
    )?;
    let aad = dm_aad(
        msg_id,
        local.installation_id,
        peer.installation_id,
        anonymous,
    );
    let (ciphertext_b64, nonce) = aead_encrypt(&key, plaintext.as_bytes(), &aad)?;
    let signature = sign_direct_message(
        &local.signing_key,
        msg_id,
        local.installation_id,
        peer.installation_id,
        timestamp,
        &nonce,
        &ciphertext_b64,
    );
    Ok(Packet::DirectMessage {
        msg_id,
        timestamp,
        reply_to,
        ciphertext_b64,
        nonce,
        signature,
        anonymous,
    })
}

/// Verify signature and decrypt an incoming 1:1 direct message.
#[allow(clippy::too_many_arguments)]
pub fn open_direct_message(
    local: &LocalIdentity,
    sender: &PeerIdentity,
    msg_id: Uuid,
    timestamp: DateTime<Utc>,
    reply_to: Option<Uuid>,
    ciphertext_b64: &str,
    nonce: &[u8; 12],
    signature: &[u8],
    anonymous: bool,
) -> Result<StoredMessage> {
    let vk = sender.verifying_key()?;
    verify_direct_message(
        &vk,
        msg_id,
        sender.installation_id,
        local.installation_id,
        timestamp,
        nonce,
        ciphertext_b64,
        signature,
    )?;
    let key = derive_pairwise_key(
        &local.x25519_secret(),
        &local.x25519_public_bytes(),
        &sender.x25519_public,
    )?;
    let aad = dm_aad(
        msg_id,
        sender.installation_id,
        local.installation_id,
        anonymous,
    );
    let plaintext = aead_decrypt(&key, ciphertext_b64, nonce, &aad)?;
    let content = String::from_utf8(plaintext).map_err(|_| anyhow::anyhow!("invalid UTF-8"))?;
    let sender_name = if anonymous {
        ANONYMOUS_DISPLAY_NAME.to_string()
    } else {
        sender.username.clone()
    };

    Ok(StoredMessage {
        msg_id,
        conversation_id: sender.installation_id,
        is_room: false,
        sender_id: sender.installation_id,
        sender_name,
        recipient_id: Some(local.installation_id),
        content,
        timestamp,
        reply_to,
        edited: false,
        deleted: false,
        reactions: Vec::new(),
        delivery_status: "received".to_string(),
    })
}

/// Encrypt and sign a direct message edit.
pub fn seal_direct_edit(
    local: &LocalIdentity,
    peer: &PeerIdentity,
    msg_id: Uuid,
    new_plaintext: &str,
    timestamp: DateTime<Utc>,
) -> Result<Packet> {
    let key = derive_pairwise_key(
        &local.x25519_secret(),
        &local.x25519_public_bytes(),
        &peer.x25519_public,
    )?;
    let aad = edit_aad(msg_id, None);
    let (ciphertext_b64, nonce) = aead_encrypt(&key, new_plaintext.as_bytes(), &aad)?;
    let signature = sign_message_edit(
        &local.signing_key,
        msg_id,
        None,
        timestamp,
        &nonce,
        &ciphertext_b64,
    );
    Ok(Packet::MessageEdit {
        msg_id,
        room_id: None,
        timestamp,
        ciphertext_b64,
        nonce,
        signature,
    })
}

/// Verify and decrypt an incoming direct message edit.
pub fn open_direct_edit(
    local: &LocalIdentity,
    sender: &PeerIdentity,
    msg_id: Uuid,
    timestamp: DateTime<Utc>,
    ciphertext_b64: &str,
    nonce: &[u8; 12],
    signature: &[u8],
) -> Result<String> {
    let vk = sender.verifying_key()?;
    verify_message_edit(
        &vk,
        msg_id,
        None,
        timestamp,
        nonce,
        ciphertext_b64,
        signature,
    )?;
    let key = derive_pairwise_key(
        &local.x25519_secret(),
        &local.x25519_public_bytes(),
        &sender.x25519_public,
    )?;
    let aad = edit_aad(msg_id, None);
    let pt = aead_decrypt(&key, ciphertext_b64, nonce, &aad)?;
    let text = String::from_utf8(pt).map_err(|_| anyhow::anyhow!("invalid UTF-8"))?;
    if text.trim().is_empty() {
        bail!("edited message cannot be empty");
    }
    Ok(text)
}

pub fn seal_delete(local: &LocalIdentity, msg_id: Uuid, room_id: Option<Uuid>) -> Packet {
    let timestamp = Utc::now();
    let author_id = local.installation_id;
    let signature = sign_message_delete(&local.signing_key, msg_id, author_id, room_id, timestamp);
    Packet::MessageDelete {
        msg_id,
        author_id,
        room_id,
        timestamp,
        signature,
    }
}

pub fn verify_delete(
    sender: &PeerIdentity,
    msg_id: Uuid,
    author_id: Uuid,
    room_id: Option<Uuid>,
    timestamp: DateTime<Utc>,
    signature: &[u8],
) -> Result<()> {
    if sender.installation_id != author_id {
        bail!("delete author does not match authenticated sender");
    }
    let vk = sender.verifying_key()?;
    verify_message_delete(&vk, msg_id, author_id, room_id, timestamp, signature)
}

fn dm_aad(msg_id: Uuid, sender_id: Uuid, recipient_id: Uuid, anonymous: bool) -> Vec<u8> {
    let mut aad = Vec::with_capacity(49);
    aad.extend_from_slice(msg_id.as_bytes());
    aad.extend_from_slice(sender_id.as_bytes());
    aad.extend_from_slice(recipient_id.as_bytes());
    aad.push(u8::from(anonymous));
    aad
}

fn edit_aad(msg_id: Uuid, room_id: Option<Uuid>) -> Vec<u8> {
    let mut aad = Vec::with_capacity(40);
    aad.extend_from_slice(b"edit:");
    aad.extend_from_slice(msg_id.as_bytes());
    if let Some(r) = room_id {
        aad.extend_from_slice(r.as_bytes());
    }
    aad
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_and_open_dm_e2ee() {
        let alice = LocalIdentity::generate("Alice".into(), "host-a".into());
        let bob = LocalIdentity::generate("Bob".into(), "host-b".into());
        let msg_id = Uuid::new_v4();
        let now = Utc::now();

        let pkt = seal_direct_message(
            &alice,
            &bob.to_public(),
            msg_id,
            "Hello Bob, offline LAN works!",
            now,
            None,
            false,
        )
        .unwrap();

        let Packet::DirectMessage {
            ciphertext_b64,
            nonce,
            signature,
            anonymous,
            ..
        } = pkt
        else {
            panic!("expected DirectMessage");
        };
        assert!(!anonymous);

        let opened = open_direct_message(
            &bob,
            &alice.to_public(),
            msg_id,
            now,
            None,
            &ciphertext_b64,
            &nonce,
            &signature,
            anonymous,
        )
        .unwrap();
        assert_eq!(opened.content, "Hello Bob, offline LAN works!");
        assert_eq!(opened.sender_name, "Alice");

        // Eve cannot decrypt the payload.
        let eve = LocalIdentity::generate("Eve".into(), "host-e".into());
        assert!(open_direct_message(
            &eve,
            &alice.to_public(),
            msg_id,
            now,
            None,
            &ciphertext_b64,
            &nonce,
            &signature,
            anonymous,
        )
        .is_err());
    }

    #[test]
    fn anonymous_dm_hides_sender_and_binds_flag() {
        let alice = LocalIdentity::generate("Alice".into(), "host-a".into());
        let bob = LocalIdentity::generate("Bob".into(), "host-b".into());
        let msg_id = Uuid::new_v4();
        let now = Utc::now();

        let pkt = seal_direct_message(
            &alice,
            &bob.to_public(),
            msg_id,
            "secret text",
            now,
            None,
            true,
        )
        .unwrap();
        let Packet::DirectMessage {
            ciphertext_b64,
            nonce,
            signature,
            anonymous,
            ..
        } = pkt
        else {
            panic!("expected DirectMessage");
        };
        assert!(anonymous);

        let opened = open_direct_message(
            &bob,
            &alice.to_public(),
            msg_id,
            now,
            None,
            &ciphertext_b64,
            &nonce,
            &signature,
            anonymous,
        )
        .unwrap();
        assert_eq!(opened.content, "secret text");
        assert_eq!(opened.sender_name, ANONYMOUS_DISPLAY_NAME);

        // A relay stripping the anonymous flag must fail AEAD verification.
        assert!(open_direct_message(
            &bob,
            &alice.to_public(),
            msg_id,
            now,
            None,
            &ciphertext_b64,
            &nonce,
            &signature,
            false,
        )
        .is_err());
    }
}
