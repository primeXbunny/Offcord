use std::collections::HashMap;

use anyhow::{bail, Context, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::identity::{LocalIdentity, PeerIdentity};
use crate::protocol::{Packet, RoomMemberInfo};
use crate::security::{
    aead_decrypt, aead_encrypt, derive_pairwise_key, generate_room_key, hash_password_argon2,
    sign_room_message, verify_password_argon2, verify_room_message,
};
use crate::storage::StoredRoom;

/// Storage/replication boundary trait designed so a future distributed CRDT/gossip
/// room engine can drop in without rewriting the messaging or UI layers.
pub trait RoomStateBackend {
    fn get_room(&self, room_id: Uuid) -> Option<&RoomState>;
    fn list_rooms(&self) -> Vec<&RoomState>;
}

#[derive(Debug, Clone)]
pub struct RoomState {
    pub room_id: Uuid,
    pub name: String,
    pub description: String,
    pub host_id: Uuid,
    pub is_private: bool,
    pub password_hash: Option<String>,
    pub key_epoch: u32,
    pub room_key: [u8; 32],
    pub members: Vec<RoomMemberInfo>,
    pub created_at: DateTime<Utc>,
    pub host_offline: bool,
}

impl RoomState {
    pub fn is_host(&self, peer_id: Uuid) -> bool {
        self.host_id == peer_id
    }

    pub fn is_moderator(&self, peer_id: Uuid) -> bool {
        self.members
            .iter()
            .any(|m| m.peer_id == peer_id && (m.role == "host" || m.role == "moderator"))
    }

    pub fn to_stored(&self) -> StoredRoom {
        StoredRoom {
            room_id: self.room_id,
            name: self.name.clone(),
            description: self.description.clone(),
            host_id: self.host_id,
            is_private: self.is_private,
            password_hash: self.password_hash.clone(),
            key_epoch: self.key_epoch,
            room_key: Some(self.room_key),
            created_at: self.created_at,
        }
    }
}

/// Manages host-based group rooms (Offcord 0.1.0 architecture).
/// Limitation: A room relies on its creator's host computer to distribute keys and relay
/// messages. If the host disconnects, the room is marked offline cleanly.
#[derive(Default)]
pub struct RoomManager {
    rooms: HashMap<Uuid, RoomState>,
}

impl RoomStateBackend for RoomManager {
    fn get_room(&self, room_id: Uuid) -> Option<&RoomState> {
        self.rooms.get(&room_id)
    }

    fn list_rooms(&self) -> Vec<&RoomState> {
        let mut v: Vec<&RoomState> = self.rooms.values().collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }
}

impl RoomManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert_existing(&mut self, state: RoomState) {
        self.rooms.insert(state.room_id, state);
    }

    pub fn get_mut(&mut self, room_id: Uuid) -> Option<&mut RoomState> {
        self.rooms.get_mut(&room_id)
    }

    pub fn find_by_name(&self, name: &str) -> Option<&RoomState> {
        let needle = name.trim_start_matches('#').to_lowercase();
        self.rooms
            .values()
            .find(|r| r.name.to_lowercase() == needle)
    }

    pub fn remove_room(&mut self, room_id: Uuid) -> Option<RoomState> {
        self.rooms.remove(&room_id)
    }

    pub fn create_hosted_room(
        &mut self,
        host: &LocalIdentity,
        name: String,
        description: String,
        is_private: bool,
        password: Option<&str>,
    ) -> Result<RoomState> {
        let password_hash = match password {
            Some(pw) if !pw.is_empty() => Some(hash_password_argon2(pw)?),
            _ => None,
        };
        let key = generate_room_key();
        let state = RoomState {
            room_id: Uuid::new_v4(),
            name,
            description,
            host_id: host.installation_id,
            is_private,
            password_hash,
            key_epoch: 1,
            room_key: *key,
            members: vec![RoomMemberInfo {
                peer_id: host.installation_id,
                username: host.username.clone(),
                role: "host".to_string(),
                fingerprint: host.short_fingerprint(),
            }],
            created_at: Utc::now(),
            host_offline: false,
        };
        self.rooms.insert(state.room_id, state.clone());
        Ok(state)
    }

    /// Host validates a join request and returns encrypted room key + member list.
    pub fn accept_join_request(
        &mut self,
        host: &LocalIdentity,
        joiner: &PeerIdentity,
        room_id: Uuid,
        password: Option<&str>,
    ) -> Result<Packet> {
        let room = self
            .rooms
            .get_mut(&room_id)
            .context("room not found on this host")?;
        if room.host_id != host.installation_id {
            bail!("this node is not the host for that room");
        }
        if let Some(ref hash) = room.password_hash {
            let provided = password.unwrap_or("");
            if !verify_password_argon2(provided, hash) {
                return Ok(Packet::RoomJoinResponse {
                    room_id,
                    accepted: false,
                    reason: Some("incorrect room password".to_string()),
                    room_name: None,
                    description: None,
                    host_id: None,
                    members: Vec::new(),
                    encrypted_room_key_b64: None,
                    room_key_nonce: None,
                });
            }
        }

        if !room.members.iter().any(|m| m.peer_id == joiner.installation_id) {
            room.members.push(RoomMemberInfo {
                peer_id: joiner.installation_id,
                username: joiner.username.clone(),
                role: "member".to_string(),
                fingerprint: joiner.short_fingerprint(),
            });
        }

        let (enc_key_b64, key_nonce) = encrypt_room_key_for_peer(host, joiner, room_id, &room.room_key)?;

        Ok(Packet::RoomJoinResponse {
            room_id,
            accepted: true,
            reason: None,
            room_name: Some(room.name.clone()),
            description: Some(room.description.clone()),
            host_id: Some(room.host_id),
            members: room.members.clone(),
            encrypted_room_key_b64: Some(enc_key_b64),
            room_key_nonce: Some(key_nonce),
        })
    }

    /// Host removes a member and rotates the room symmetric key so removed peers cannot read new messages.
    pub fn remove_member_and_rotate(&mut self, room_id: Uuid, peer_id: Uuid) -> Result<(u32, [u8; 32], Vec<RoomMemberInfo>)> {
        let room = self.rooms.get_mut(&room_id).context("room not found")?;
        room.members.retain(|m| m.peer_id != peer_id);
        room.key_epoch = room.key_epoch.saturating_add(1);
        let new_key = generate_room_key();
        room.room_key = *new_key;
        Ok((room.key_epoch, room.room_key, room.members.clone()))
    }

    pub fn mark_host_offline(&mut self, host_id: Uuid) -> Vec<Uuid> {
        let mut affected = Vec::new();
        for room in self.rooms.values_mut() {
            if room.host_id == host_id {
                room.host_offline = true;
                affected.push(room.room_id);
            }
        }
        affected
    }

    pub fn mark_host_online(&mut self, host_id: Uuid) {
        for room in self.rooms.values_mut() {
            if room.host_id == host_id {
                room.host_offline = false;
            }
        }
    }
}

pub fn encrypt_room_key_for_peer(
    sender: &LocalIdentity,
    recipient: &PeerIdentity,
    room_id: Uuid,
    room_key: &[u8; 32],
) -> Result<(String, [u8; 12])> {
    let pairwise = derive_pairwise_key(
        &sender.x25519_secret(),
        &sender.x25519_public_bytes(),
        &recipient.x25519_public,
    )?;
    let b64 = B64.encode(room_key);
    aead_encrypt(&pairwise, b64.as_bytes(), room_id.as_bytes())
}

pub fn decrypt_room_key_from_peer(
    recipient: &LocalIdentity,
    sender: &PeerIdentity,
    room_id: Uuid,
    encrypted_room_key_b64: &str,
    nonce: &[u8; 12],
) -> Result<[u8; 32]> {
    let pairwise = derive_pairwise_key(
        &recipient.x25519_secret(),
        &recipient.x25519_public_bytes(),
        &sender.x25519_public,
    )?;
    let raw = aead_decrypt(&pairwise, encrypted_room_key_b64, nonce, room_id.as_bytes())?;
    let b64 = String::from_utf8(raw).context("invalid room key encoding")?;
    let bytes = B64.decode(b64).context("invalid room key base64")?;
    if bytes.len() != 32 {
        bail!("unexpected room key length");
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&bytes);
    Ok(key)
}

pub fn seal_room_message(
    local: &LocalIdentity,
    room: &RoomState,
    msg_id: Uuid,
    plaintext: &str,
    timestamp: DateTime<Utc>,
    reply_to: Option<Uuid>,
) -> Result<Packet> {
    let aad = room_aad(room.room_id, msg_id, room.key_epoch);
    let (ciphertext_b64, nonce) = aead_encrypt(&room.room_key, plaintext.as_bytes(), &aad)?;
    let signature = sign_room_message(
        &local.signing_key,
        room.room_id,
        msg_id,
        local.installation_id,
        room.key_epoch,
        timestamp,
        &nonce,
        &ciphertext_b64,
    );
    Ok(Packet::RoomMessage {
        room_id: room.room_id,
        msg_id,
        sender_id: local.installation_id,
        sender_name: local.username.clone(),
        key_epoch: room.key_epoch,
        timestamp,
        reply_to,
        ciphertext_b64,
        nonce,
        signature,
    })
}

#[allow(clippy::too_many_arguments)]
pub fn open_room_message(
    room: &RoomState,
    sender_opt: Option<&PeerIdentity>,
    msg_id: Uuid,
    sender_id: Uuid,
    key_epoch: u32,
    timestamp: DateTime<Utc>,
    ciphertext_b64: &str,
    nonce: &[u8; 12],
    signature: &[u8],
) -> Result<String> {
    if let Some(sender) = sender_opt {
        let vk = sender.verifying_key()?;
        verify_room_message(
            &vk,
            room.room_id,
            msg_id,
            sender_id,
            key_epoch,
            timestamp,
            nonce,
            ciphertext_b64,
            signature,
        )?;
    }
    let aad = room_aad(room.room_id, msg_id, key_epoch);
    let pt = aead_decrypt(&room.room_key, ciphertext_b64, nonce, &aad)?;
    String::from_utf8(pt).context("invalid UTF-8 in room message")
}

fn room_aad(room_id: Uuid, msg_id: Uuid, epoch: u32) -> Vec<u8> {
    let mut aad = Vec::with_capacity(36);
    aad.extend_from_slice(room_id.as_bytes());
    aad.extend_from_slice(msg_id.as_bytes());
    aad.extend_from_slice(&epoch.to_be_bytes());
    aad
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_lifecycle_password_and_key_rotation() {
        let host = LocalIdentity::generate("Host".into(), "h".into());
        let bob = LocalIdentity::generate("Bob".into(), "b".into());
        let mut mgr = RoomManager::new();

        let room = mgr
            .create_hosted_room(&host, "linux".into(), "Linux chat".into(), true, Some("pw123"))
            .unwrap();

        // Wrong password rejected.
        let bad = mgr
            .accept_join_request(&host, &bob.to_public(), room.room_id, Some("nope"))
            .unwrap();
        assert!(matches!(bad, Packet::RoomJoinResponse { accepted: false, .. }));

        // Correct password accepted with encrypted room key.
        let good = mgr
            .accept_join_request(&host, &bob.to_public(), room.room_id, Some("pw123"))
            .unwrap();
        let Packet::RoomJoinResponse {
            accepted: true,
            encrypted_room_key_b64: Some(ct),
            room_key_nonce: Some(n),
            ..
        } = good
        else {
            panic!("expected accepted join");
        };
        let bob_room_key = decrypt_room_key_from_peer(&bob, &host.to_public(), room.room_id, &ct, &n).unwrap();
        assert_eq!(bob_room_key, room.room_key);

        // Rotate key on member removal.
        let old_key = room.room_key;
        let (epoch, new_key, members) = mgr
            .remove_member_and_rotate(room.room_id, bob.installation_id)
            .unwrap();
        assert_eq!(epoch, 2);
        assert_ne!(new_key, old_key);
        assert_eq!(members.len(), 1);
    }
}
