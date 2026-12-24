use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{bail, Context, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use chrono::{DateTime, Duration, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::identity::{LocalIdentity, PeerIdentity, PeerTrust};
use crate::security::{aead_decrypt, aead_encrypt, derive_local_key_argon2, generate_random_bytes};

const STORAGE_AAD: &[u8] = b"offcord-v1-storage-at-rest";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredMessage {
    pub msg_id: Uuid,
    pub conversation_id: Uuid,
    pub is_room: bool,
    pub sender_id: Uuid,
    pub sender_name: String,
    pub recipient_id: Option<Uuid>,
    pub content: String,
    pub timestamp: DateTime<Utc>,
    pub reply_to: Option<Uuid>,
    pub edited: bool,
    pub deleted: bool,
    pub reactions: Vec<ReactionEntry>,
    pub delivery_status: String, // "queued", "sent", "delivered", "read", "failed", "received"
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReactionEntry {
    pub emoji: String,
    pub peer_id: Uuid,
    pub username: String,
}

#[derive(Debug, Clone)]
pub struct StoredPeer {
    pub identity: PeerIdentity,
    pub trust: PeerTrust,
    pub last_addr: Option<String>,
    pub last_seen: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct StoredRoom {
    pub room_id: Uuid,
    pub name: String,
    pub description: String,
    pub host_id: Uuid,
    pub is_private: bool,
    pub password_hash: Option<String>,
    pub key_epoch: u32,
    pub room_key: Option<[u8; 32]>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct StoredTransfer {
    pub transfer_id: Uuid,
    pub peer_id: Uuid,
    pub direction: String, // "send" or "receive"
    pub file_name: String,
    pub file_path: String,
    pub file_size: u64,
    pub bytes_transferred: u64,
    pub sha256: String,
    pub state: String,
    /// Argon2id PHC hash when the sender password-protected the file for viewing.
    pub password_hash: Option<String>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone)]
pub struct Storage {
    conn: Arc<Mutex<Connection>>,
    /// 32-byte local encryption-at-rest key (used for messages & room keys).
    storage_key: Option<Arc<Zeroizing<[u8; 32]>>>,
}

impl Storage {
    pub fn open(db_path: &Path, encrypt_at_rest: bool, passphrase: Option<&str>) -> Result<Self> {
        if let Some(parent) = db_path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create data dir {}", parent.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
            }
        }

        let conn = Connection::open(db_path)
            .with_context(|| format!("failed to open SQLite db {}", db_path.display()))?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if db_path.exists() {
                let _ = fs::set_permissions(db_path, fs::Permissions::from_mode(0o600));
            }
        }

        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;",
        )
        .context("failed to configure SQLite pragmas")?;

        run_migrations(&conn)?;

        let storage_key = if encrypt_at_rest {
            Some(Arc::new(load_or_create_storage_key(&conn, passphrase)?))
        } else {
            None
        };

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            storage_key,
        })
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        run_migrations(&conn)?;
        let storage_key = Arc::new(load_or_create_storage_key(&conn, None)?);
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            storage_key: Some(storage_key),
        })
    }

    fn encrypt_text(&self, plaintext: &str) -> Result<(String, Option<Vec<u8>>, bool)> {
        if let Some(ref key) = self.storage_key {
            let (ct, nonce) = aead_encrypt(key, plaintext.as_bytes(), STORAGE_AAD)?;
            Ok((ct, Some(nonce.to_vec()), true))
        } else {
            Ok((plaintext.to_string(), None, false))
        }
    }

    fn decrypt_text(&self, stored: &str, nonce_opt: Option<Vec<u8>>, encrypted: bool) -> String {
        if !encrypted {
            return stored.to_string();
        }
        let (Some(ref key), Some(nonce_vec)) = (&self.storage_key, nonce_opt) else {
            return "[encrypted message — key unavailable]".to_string();
        };
        if nonce_vec.len() != 12 {
            return "[encrypted message — invalid nonce]".to_string();
        }
        let mut nonce = [0u8; 12];
        nonce.copy_from_slice(&nonce_vec);
        match aead_decrypt(key, stored, &nonce, STORAGE_AAD) {
            Ok(bytes) => {
                String::from_utf8(bytes).unwrap_or_else(|_| "[corrupted UTF-8 payload]".to_string())
            }
            Err(_) => "[decryption failed — wrong key or corrupted record]".to_string(),
        }
    }

    // --- Identity persistence ---

    pub fn load_or_create_identity(
        &self,
        username: &str,
        device_name: &str,
    ) -> Result<LocalIdentity> {
        if let Some(mut id) = self.load_identity()? {
            // Preserve cryptographic identity even if the user changed display name.
            if id.username != username || id.device_name != device_name {
                id.username = username.to_string();
                id.device_name = device_name.to_string();
                self.update_local_profile(&id)?;
            }
            return Ok(id);
        }
        let id = LocalIdentity::generate(username.to_string(), device_name.to_string());
        self.save_identity(&id)?;
        Ok(id)
    }

    pub fn load_identity(&self) -> Result<Option<LocalIdentity>> {
        let conn = self.conn.lock().unwrap();
        let row: Option<(
            String,
            String,
            String,
            String,
            String,
            Vec<u8>,
            Vec<u8>,
            Option<Vec<u8>>,
            i64,
        )> = conn
            .query_row(
                "SELECT installation_id, username, device_name, status, description,
                        ed25519_secret, x25519_secret, nonce, encrypted
                 FROM identity_keys WHERE id = 1",
                [],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                        r.get(8)?,
                    ))
                },
            )
            .optional()?;
        drop(conn);

        let Some((
            id_str,
            username,
            device_name,
            status,
            description,
            ed_blob,
            x_blob,
            nonce_opt,
            enc,
        )) = row
        else {
            return Ok(None);
        };
        let installation_id = Uuid::parse_str(&id_str).context("invalid stored installation_id")?;

        let (ed_bytes, x_bytes) = if enc != 0 {
            let key = self
                .storage_key
                .as_ref()
                .context("identity encrypted but storage key missing")?;
            let nonce_vec = nonce_opt.context("missing nonce for encrypted identity")?;
            if nonce_vec.len() != 12 {
                bail!("invalid nonce length for encrypted identity");
            }
            let mut nonce = [0u8; 12];
            nonce.copy_from_slice(&nonce_vec);
            let combined_b64 = String::from_utf8(ed_blob).context("invalid identity blob")?;
            let combined = aead_decrypt(key, &combined_b64, &nonce, b"offcord-v1-identity-keys")?;
            if combined.len() != 64 {
                bail!("corrupted identity key material length");
            }
            let mut ed = [0u8; 32];
            let mut x = [0u8; 32];
            ed.copy_from_slice(&combined[..32]);
            x.copy_from_slice(&combined[32..]);
            (ed, x)
        } else {
            if ed_blob.len() != 32 || x_blob.len() != 32 {
                bail!("corrupted plaintext identity key material");
            }
            let mut ed = [0u8; 32];
            let mut x = [0u8; 32];
            ed.copy_from_slice(&ed_blob);
            x.copy_from_slice(&x_blob);
            (ed, x)
        };

        Ok(Some(LocalIdentity::from_secret_bytes(
            installation_id,
            username,
            device_name,
            status,
            description,
            ed_bytes,
            x_bytes,
        )))
    }

    pub fn save_identity(&self, id: &LocalIdentity) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let (ed_blob, x_blob, nonce_opt, encrypted): (Vec<u8>, Vec<u8>, Option<Vec<u8>>, i64) =
            if let Some(ref key) = self.storage_key {
                let mut combined = Zeroizing::new(Vec::with_capacity(64));
                combined.extend_from_slice(&id.ed25519_secret_bytes());
                combined.extend_from_slice(&id.x25519_secret_bytes);
                let (ct_b64, nonce) = aead_encrypt(key, &combined, b"offcord-v1-identity-keys")?;
                (ct_b64.into_bytes(), Vec::new(), Some(nonce.to_vec()), 1)
            } else {
                (
                    id.ed25519_secret_bytes().to_vec(),
                    id.x25519_secret_bytes.to_vec(),
                    None,
                    0,
                )
            };

        let conn = self.conn.lock().unwrap();
        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO identity_keys
                (id, installation_id, username, device_name, status, description,
                 ed25519_secret, x25519_secret, nonce, encrypted, created_at, updated_at)
             VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)",
            params![
                id.installation_id.to_string(),
                id.username,
                id.device_name,
                id.status,
                id.description,
                ed_blob,
                x_blob,
                nonce_opt,
                encrypted,
                now,
            ],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO users (user_id, username, status, description, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                id.installation_id.to_string(),
                id.username,
                id.status,
                id.description,
                now,
            ],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO devices (device_id, user_id, device_name, fingerprint, last_seen)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                id.installation_id.to_string(),
                id.installation_id.to_string(),
                id.device_name,
                id.fingerprint(),
                now,
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Test-only hook to inject SQLite failures (e.g. triggers) for rollback tests.
    #[cfg(test)]
    pub fn exec_for_tests(&self, sql: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute_batch(sql)?;
        Ok(())
    }

    pub fn update_local_profile(&self, id: &LocalIdentity) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE identity_keys SET username = ?1, device_name = ?2, status = ?3, description = ?4, updated_at = ?5 WHERE id = 1",
            params![id.username, id.device_name, id.status, id.description, now],
        )?;
        conn.execute(
            "INSERT OR REPLACE INTO users (user_id, username, status, description, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                id.installation_id.to_string(),
                id.username,
                id.status,
                id.description,
                now,
            ],
        )?;
        Ok(())
    }

    // --- Peers & Trust ---

    pub fn upsert_peer(
        &self,
        peer: &PeerIdentity,
        trust: PeerTrust,
        last_addr: Option<&str>,
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let fp = peer.fingerprint();
        let conn = self.conn.lock().unwrap();
        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO peers (peer_id, username, device_name, status, description,
                                ed25519_public, x25519_public, fingerprint, trust_state,
                                last_addr, last_seen)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(peer_id) DO UPDATE SET
                username = excluded.username,
                device_name = excluded.device_name,
                status = excluded.status,
                description = excluded.description,
                last_addr = COALESCE(excluded.last_addr, peers.last_addr),
                last_seen = excluded.last_seen",
            params![
                peer.installation_id.to_string(),
                peer.username,
                peer.device_name,
                peer.status,
                peer.description,
                peer.ed25519_public.to_vec(),
                peer.x25519_public.to_vec(),
                fp,
                trust.as_str(),
                last_addr,
                now,
            ],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO users (user_id, username, status, description, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                peer.installation_id.to_string(),
                peer.username,
                peer.status,
                peer.description,
                now,
            ],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO devices (device_id, user_id, device_name, fingerprint, last_seen)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                peer.installation_id.to_string(),
                peer.installation_id.to_string(),
                peer.device_name,
                fp,
                now,
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn set_peer_trust(&self, peer_id: Uuid, trust: PeerTrust) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE peers SET trust_state = ?1 WHERE peer_id = ?2",
            params![trust.as_str(), peer_id.to_string()],
        )?;
        if trust == PeerTrust::Blocked {
            conn.execute(
                "INSERT OR REPLACE INTO blocked_peers (peer_id, reason, blocked_at)
                 VALUES (?1, 'blocked by user', ?2)",
                params![peer_id.to_string(), Utc::now().to_rfc3339()],
            )?;
        } else {
            conn.execute(
                "DELETE FROM blocked_peers WHERE peer_id = ?1",
                params![peer_id.to_string()],
            )?;
        }
        Ok(())
    }

    pub fn get_peer(&self, peer_id: Uuid) -> Result<Option<StoredPeer>> {
        let conn = self.conn.lock().unwrap();
        let row: Option<(
            String,
            String,
            String,
            String,
            String,
            Vec<u8>,
            Vec<u8>,
            String,
            Option<String>,
            String,
        )> = conn
            .query_row(
                "SELECT peer_id, username, device_name, status, description,
                        ed25519_public, x25519_public, trust_state, last_addr, last_seen
                 FROM peers WHERE peer_id = ?1",
                params![peer_id.to_string()],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                        r.get(8)?,
                        r.get(9)?,
                    ))
                },
            )
            .optional()?;
        row.map(parse_peer_row).transpose()
    }

    pub fn list_peers(&self) -> Result<Vec<StoredPeer>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT peer_id, username, device_name, status, description,
                    ed25519_public, x25519_public, trust_state, last_addr, last_seen
             FROM peers ORDER BY last_seen DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
                r.get(9)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(parse_peer_row(row?)?);
        }
        Ok(out)
    }

    pub fn is_blocked(&self, peer_id: Uuid) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let exists: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM blocked_peers WHERE peer_id = ?1",
                params![peer_id.to_string()],
                |r| r.get(0),
            )
            .optional()?;
        Ok(exists.is_some())
    }

    pub fn block_peer(&self, peer_id: Uuid, reason: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO blocked_peers (peer_id, reason, blocked_at) VALUES (?1, ?2, ?3)",
            params![peer_id.to_string(), reason, Utc::now().to_rfc3339()],
        )?;
        tx.execute(
            "UPDATE peers SET trust_state = 'blocked' WHERE peer_id = ?1",
            params![peer_id.to_string()],
        )?;
        tx.commit()?;
        Ok(())
    }

    // --- Messages ---

    pub fn save_message(&self, msg: &StoredMessage) -> Result<()> {
        let (stored_content, nonce_opt, enc) = self.encrypt_text(&msg.content)?;
        let reactions_json = serde_json::to_string(&msg.reactions)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO messages
                (msg_id, conversation_id, is_room, sender_id, sender_name, recipient_id,
                 content, nonce, encrypted, timestamp, reply_to, edited, deleted,
                 reactions_json, delivery_status)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                msg.msg_id.to_string(),
                msg.conversation_id.to_string(),
                msg.is_room as i64,
                msg.sender_id.to_string(),
                msg.sender_name,
                msg.recipient_id.map(|u| u.to_string()),
                stored_content,
                nonce_opt,
                enc as i64,
                msg.timestamp.to_rfc3339(),
                msg.reply_to.map(|u| u.to_string()),
                msg.edited as i64,
                msg.deleted as i64,
                reactions_json,
                msg.delivery_status,
            ],
        )?;
        Ok(())
    }

    pub fn get_conversation_messages(
        &self,
        conversation_id: Uuid,
        limit: usize,
    ) -> Result<Vec<StoredMessage>> {
        let raw_rows: Vec<RawMsgRow> = {
            let conn = self.conn.lock().unwrap();
            let mut stmt = conn.prepare(
                "SELECT msg_id, conversation_id, is_room, sender_id, sender_name, recipient_id,
                        content, nonce, encrypted, timestamp, reply_to, edited, deleted,
                        reactions_json, delivery_status
                 FROM messages
                 WHERE conversation_id = ?1
                 ORDER BY timestamp DESC
                 LIMIT ?2",
            )?;
            let mapped = stmt.query_map(
                params![conversation_id.to_string(), limit as i64],
                read_msg_row,
            )?;
            let mut v = Vec::new();
            for r in mapped {
                v.push(r?);
            }
            v
        };
        let mut msgs: Vec<StoredMessage> = raw_rows
            .into_iter()
            .filter_map(|r| self.decode_msg_row(r).ok())
            .collect();
        msgs.reverse();
        Ok(msgs)
    }

    pub fn get_queued_direct_messages(&self, recipient_id: Uuid) -> Result<Vec<StoredMessage>> {
        let raw_rows: Vec<RawMsgRow> = {
            let conn = self.conn.lock().unwrap();
            let mut stmt = conn.prepare(
                "SELECT msg_id, conversation_id, is_room, sender_id, sender_name, recipient_id,
                        content, nonce, encrypted, timestamp, reply_to, edited, deleted,
                        reactions_json, delivery_status
                 FROM messages
                 WHERE is_room = 0 AND recipient_id = ?1 AND delivery_status = 'queued' AND deleted = 0
                 ORDER BY timestamp ASC",
            )?;
            let mapped = stmt.query_map(params![recipient_id.to_string()], read_msg_row)?;
            let mut v = Vec::new();
            for r in mapped {
                v.push(r?);
            }
            v
        };
        Ok(raw_rows
            .into_iter()
            .filter_map(|r| self.decode_msg_row(r).ok())
            .collect())
    }

    pub fn update_message_status(
        &self,
        msg_id: Uuid,
        status: &str,
        peer_id: Option<Uuid>,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE messages SET delivery_status = ?1 WHERE msg_id = ?2",
            params![status, msg_id.to_string()],
        )?;
        if let Some(pid) = peer_id {
            conn.execute(
                "INSERT OR REPLACE INTO message_receipts (msg_id, peer_id, status, updated_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![
                    msg_id.to_string(),
                    pid.to_string(),
                    status,
                    Utc::now().to_rfc3339()
                ],
            )?;
        }
        Ok(())
    }

    pub fn edit_message(&self, msg_id: Uuid, new_content: &str) -> Result<bool> {
        let (stored_content, nonce_opt, enc) = self.encrypt_text(new_content)?;
        let conn = self.conn.lock().unwrap();
        let changed = conn.execute(
            "UPDATE messages SET content = ?1, nonce = ?2, encrypted = ?3, edited = 1
             WHERE msg_id = ?4 AND deleted = 0",
            params![stored_content, nonce_opt, enc as i64, msg_id.to_string()],
        )?;
        Ok(changed > 0)
    }

    /// Permanently removes all locally stored messages for one conversation.
    /// Returns the number of deleted rows.
    pub fn clear_conversation(&self, conversation_id: Uuid) -> Result<usize> {
        let conn = self.conn.lock().unwrap();
        let changed = conn.execute(
            "DELETE FROM messages WHERE conversation_id = ?1",
            params![conversation_id.to_string()],
        )?;
        Ok(changed)
    }

    pub fn delete_message(&self, msg_id: Uuid) -> Result<bool> {
        let (stored_content, nonce_opt, enc) = self.encrypt_text("[message deleted]")?;
        let conn = self.conn.lock().unwrap();
        let changed = conn.execute(
            "UPDATE messages SET content = ?1, nonce = ?2, encrypted = ?3, deleted = 1
             WHERE msg_id = ?4",
            params![stored_content, nonce_opt, enc as i64, msg_id.to_string()],
        )?;
        Ok(changed > 0)
    }

    pub fn toggle_reaction(
        &self,
        msg_id: Uuid,
        emoji: &str,
        peer_id: Uuid,
        username: &str,
        remove: bool,
    ) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let current: Option<String> = conn
            .query_row(
                "SELECT reactions_json FROM messages WHERE msg_id = ?1",
                params![msg_id.to_string()],
                |r| r.get(0),
            )
            .optional()?;
        let Some(json) = current else {
            return Ok(false);
        };
        let mut reactions: Vec<ReactionEntry> = serde_json::from_str(&json).unwrap_or_default();
        if remove {
            reactions.retain(|r| !(r.emoji == emoji && r.peer_id == peer_id));
        } else if !reactions
            .iter()
            .any(|r| r.emoji == emoji && r.peer_id == peer_id)
        {
            reactions.push(ReactionEntry {
                emoji: emoji.to_string(),
                peer_id,
                username: username.to_string(),
            });
        }
        let updated = serde_json::to_string(&reactions)?;
        conn.execute(
            "UPDATE messages SET reactions_json = ?1 WHERE msg_id = ?2",
            params![updated, msg_id.to_string()],
        )?;
        Ok(true)
    }

    pub fn search_messages(&self, query: &str, limit: usize) -> Result<Vec<StoredMessage>> {
        let needle = query.to_lowercase();
        let raw_rows: Vec<RawMsgRow> = {
            let conn = self.conn.lock().unwrap();
            let mut stmt = conn.prepare(
                "SELECT msg_id, conversation_id, is_room, sender_id, sender_name, recipient_id,
                        content, nonce, encrypted, timestamp, reply_to, edited, deleted,
                        reactions_json, delivery_status
                 FROM messages
                 WHERE deleted = 0
                 ORDER BY timestamp DESC
                 LIMIT 2000",
            )?;
            let mapped = stmt.query_map([], read_msg_row)?;
            let mut v = Vec::new();
            for r in mapped {
                v.push(r?);
            }
            v
        };
        let mut matches = Vec::new();
        for row in raw_rows {
            if let Ok(msg) = self.decode_msg_row(row) {
                if msg.content.to_lowercase().contains(&needle)
                    || msg.sender_name.to_lowercase().contains(&needle)
                {
                    matches.push(msg);
                    if matches.len() >= limit {
                        break;
                    }
                }
            }
        }
        matches.reverse();
        Ok(matches)
    }

    pub fn apply_retention(&self, retention_days: u32) -> Result<usize> {
        if retention_days == 0 {
            return Ok(0);
        }
        let cutoff = (Utc::now() - Duration::days(retention_days as i64)).to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let deleted = conn.execute(
            "DELETE FROM messages WHERE timestamp < ?1 AND delivery_status != 'queued'",
            params![cutoff],
        )?;
        Ok(deleted)
    }

    // --- Rooms ---

    pub fn save_room(&self, room: &StoredRoom) -> Result<()> {
        let (key_blob, nonce_opt, enc) = if let Some(rk) = room.room_key {
            let b64 = B64.encode(rk);
            let (ct, n, e) = self.encrypt_text(&b64)?;
            (Some(ct), n, e as i64)
        } else {
            (None, None, 0)
        };
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO rooms
                (room_id, name, description, host_id, is_private, password_hash,
                 key_epoch, room_key_ct, room_key_nonce, room_key_encrypted, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                room.room_id.to_string(),
                room.name,
                room.description,
                room.host_id.to_string(),
                room.is_private as i64,
                room.password_hash,
                room.key_epoch as i64,
                key_blob,
                nonce_opt,
                enc,
                room.created_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn list_rooms(&self) -> Result<Vec<StoredRoom>> {
        type RoomRow = (
            String,
            String,
            String,
            String,
            i64,
            Option<String>,
            i64,
            Option<String>,
            Option<Vec<u8>>,
            i64,
            String,
        );
        let rows: Vec<RoomRow> = {
            let conn = self.conn.lock().unwrap();
            let mut stmt = conn.prepare(
                "SELECT room_id, name, description, host_id, is_private, password_hash,
                        key_epoch, room_key_ct, room_key_nonce, room_key_encrypted, created_at
                 FROM rooms ORDER BY name ASC",
            )?;
            let mapped = stmt.query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                    r.get(10)?,
                ))
            })?;
            let mut v = Vec::new();
            for r in mapped {
                v.push(r?);
            }
            v
        };
        let mut out = Vec::new();
        for (id_s, name, desc, host_s, is_priv, pw_hash, epoch, rk_ct, rk_n, rk_enc, created_s) in
            rows
        {
            let room_key = rk_ct.and_then(|ct| {
                let dec = self.decrypt_text(&ct, rk_n, rk_enc != 0);
                let bytes = B64.decode(dec.trim()).ok()?;
                if bytes.len() == 32 {
                    let mut arr = [0u8; 32];
                    arr.copy_from_slice(&bytes);
                    Some(arr)
                } else {
                    None
                }
            });
            out.push(StoredRoom {
                room_id: Uuid::parse_str(&id_s)?,
                name,
                description: desc,
                host_id: Uuid::parse_str(&host_s)?,
                is_private: is_priv != 0,
                password_hash: pw_hash,
                key_epoch: epoch as u32,
                room_key,
                created_at: DateTime::parse_from_rfc3339(&created_s)
                    .map(|d| d.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now()),
            });
        }
        Ok(out)
    }

    pub fn upsert_room_member(&self, room_id: Uuid, peer_id: Uuid, role: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO room_members (room_id, peer_id, role, joined_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                room_id.to_string(),
                peer_id.to_string(),
                role,
                Utc::now().to_rfc3339()
            ],
        )?;
        Ok(())
    }

    pub fn remove_room_member(&self, room_id: Uuid, peer_id: Uuid) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM room_members WHERE room_id = ?1 AND peer_id = ?2",
            params![room_id.to_string(), peer_id.to_string()],
        )?;
        Ok(())
    }

    pub fn delete_room(&self, room_id: Uuid) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM rooms WHERE room_id = ?1",
            params![room_id.to_string()],
        )?;
        Ok(())
    }

    // --- File transfers ---

    pub fn save_transfer(&self, t: &StoredTransfer) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO file_transfers
                (transfer_id, peer_id, direction, file_name, file_path, file_size,
                 bytes_transferred, sha256, state, password_hash, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                t.transfer_id.to_string(),
                t.peer_id.to_string(),
                t.direction,
                t.file_name,
                t.file_path,
                t.file_size as i64,
                t.bytes_transferred as i64,
                t.sha256,
                t.state,
                t.password_hash,
                t.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn list_transfers(&self, limit: usize) -> Result<Vec<StoredTransfer>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT transfer_id, peer_id, direction, file_name, file_path, file_size,
                    bytes_transferred, sha256, state, password_hash, updated_at
             FROM file_transfers ORDER BY updated_at DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, i64>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, String>(8)?,
                r.get::<_, Option<String>>(9)?,
                r.get::<_, String>(10)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (tid, pid, dir, name, path, size, done, sha, state, pw_hash, ts) = row?;
            out.push(StoredTransfer {
                transfer_id: Uuid::parse_str(&tid)?,
                peer_id: Uuid::parse_str(&pid)?,
                direction: dir,
                file_name: name,
                file_path: path,
                file_size: size.max(0) as u64,
                bytes_transferred: done.max(0) as u64,
                sha256: sha,
                state,
                password_hash: pw_hash,
                updated_at: DateTime::parse_from_rfc3339(&ts)
                    .map(|d| d.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now()),
            });
        }
        Ok(out)
    }

    // --- Settings & backup ---

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO settings (key, value, updated_at) VALUES (?1, ?2, ?3)",
            params![key, value, Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        let val = conn
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?;
        Ok(val)
    }

    pub fn backup_to(&self, dest: &Path) -> Result<()> {
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        let escaped = dest.to_string_lossy().replace('\'', "''");
        let conn = self.conn.lock().unwrap();
        conn.execute_batch(&format!("VACUUM INTO '{escaped}';"))
            .context("failed to create SQLite backup")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(dest, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    fn decode_msg_row(&self, row: RawMsgRow) -> Result<StoredMessage> {
        let (
            msg_id_s,
            conv_s,
            is_room,
            sender_s,
            sender_name,
            recip_opt,
            content,
            nonce_opt,
            encrypted,
            ts_s,
            reply_opt,
            edited,
            deleted,
            reactions_json,
            status,
        ) = row;
        let decrypted = self.decrypt_text(&content, nonce_opt, encrypted != 0);
        let reactions = serde_json::from_str(&reactions_json).unwrap_or_default();
        Ok(StoredMessage {
            msg_id: Uuid::parse_str(&msg_id_s)?,
            conversation_id: Uuid::parse_str(&conv_s)?,
            is_room: is_room != 0,
            sender_id: Uuid::parse_str(&sender_s)?,
            sender_name,
            recipient_id: recip_opt.and_then(|s| Uuid::parse_str(&s).ok()),
            content: decrypted,
            timestamp: DateTime::parse_from_rfc3339(&ts_s)
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or_else(|_| Utc::now()),
            reply_to: reply_opt.and_then(|s| Uuid::parse_str(&s).ok()),
            edited: edited != 0,
            deleted: deleted != 0,
            reactions,
            delivery_status: status,
        })
    }
}

type RawMsgRow = (
    String,
    String,
    i64,
    String,
    String,
    Option<String>,
    String,
    Option<Vec<u8>>,
    i64,
    String,
    Option<String>,
    i64,
    i64,
    String,
    String,
);

fn read_msg_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RawMsgRow> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
        r.get(7)?,
        r.get(8)?,
        r.get(9)?,
        r.get(10)?,
        r.get(11)?,
        r.get(12)?,
        r.get(13)?,
        r.get(14)?,
    ))
}

#[allow(clippy::type_complexity)]
fn parse_peer_row(
    row: (
        String,
        String,
        String,
        String,
        String,
        Vec<u8>,
        Vec<u8>,
        String,
        Option<String>,
        String,
    ),
) -> Result<StoredPeer> {
    let (
        id_s,
        username,
        device_name,
        status,
        description,
        ed_v,
        x_v,
        trust_s,
        last_addr,
        last_seen_s,
    ) = row;
    if ed_v.len() != 32 || x_v.len() != 32 {
        bail!("corrupted peer public key length in database");
    }
    let mut ed25519_public = [0u8; 32];
    let mut x25519_public = [0u8; 32];
    ed25519_public.copy_from_slice(&ed_v);
    x25519_public.copy_from_slice(&x_v);
    Ok(StoredPeer {
        identity: PeerIdentity {
            installation_id: Uuid::parse_str(&id_s)?,
            username,
            device_name,
            status,
            description,
            ed25519_public,
            x25519_public,
        },
        trust: PeerTrust::parse(&trust_s),
        last_addr,
        last_seen: DateTime::parse_from_rfc3339(&last_seen_s)
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now()),
    })
}

fn load_or_create_storage_key(
    conn: &Connection,
    passphrase: Option<&str>,
) -> Result<Zeroizing<[u8; 32]>> {
    let existing: Option<String> = conn
        .query_row(
            "SELECT value FROM settings WHERE key = 'storage_key_envelope'",
            [],
            |r| r.get(0),
        )
        .optional()?;

    if let Some(envelope_json) = existing {
        let env: StorageKeyEnvelope =
            serde_json::from_str(&envelope_json).context("corrupted storage key envelope")?;
        if env.mode == "argon2id" {
            let pass = passphrase.context(
                "local database is locked with a passphrase; pass --passphrase or OFFCORD_PASSPHRASE",
            )?;
            let salt_bytes = B64.decode(&env.salt_b64).context("invalid kdf salt")?;
            if salt_bytes.len() != 16 {
                bail!("invalid Argon2id salt length");
            }
            let mut salt = [0u8; 16];
            salt.copy_from_slice(&salt_bytes);
            let wrap_key = derive_local_key_argon2(pass, &salt)?;
            let nonce_bytes = B64.decode(&env.nonce_b64).context("invalid wrap nonce")?;
            if nonce_bytes.len() != 12 {
                bail!("invalid wrap nonce length");
            }
            let mut nonce = [0u8; 12];
            nonce.copy_from_slice(&nonce_bytes);
            let raw = aead_decrypt(
                &wrap_key,
                &env.wrapped_key_b64,
                &nonce,
                b"offcord-v1-keywrap",
            )
            .context("wrong local storage passphrase")?;
            if raw.len() != 32 {
                bail!("corrupted unwrapped storage key");
            }
            let mut key = Zeroizing::new([0u8; 32]);
            key.copy_from_slice(&raw);
            return Ok(key);
        } else if env.mode == "dpapi" {
            #[cfg(windows)]
            {
                let raw = dpapi_unwrap(&env.wrapped_key_b64)?;
                if raw.len() != 32 {
                    bail!("corrupted DPAPI-wrapped storage key");
                }
                let mut key = Zeroizing::new([0u8; 32]);
                key.copy_from_slice(&raw);
                return Ok(key);
            }
            #[cfg(not(windows))]
            {
                bail!("DPAPI-wrapped storage key is only supported on Windows");
            }
        } else {
            let raw = B64
                .decode(&env.wrapped_key_b64)
                .context("invalid device key")?;
            if raw.len() != 32 {
                bail!("corrupted device storage key");
            }
            let mut key = Zeroizing::new([0u8; 32]);
            key.copy_from_slice(&raw);
            return Ok(key);
        }
    }

    // First-time initialization.
    let master = Zeroizing::new(generate_random_bytes::<32>());
    let env = if let Some(pass) = passphrase {
        let salt = generate_random_bytes::<16>();
        let wrap_key = derive_local_key_argon2(pass, &salt)?;
        let (ct, nonce) = aead_encrypt(&wrap_key, master.as_slice(), b"offcord-v1-keywrap")?;
        StorageKeyEnvelope {
            mode: "argon2id".to_string(),
            salt_b64: B64.encode(salt),
            nonce_b64: B64.encode(nonce),
            wrapped_key_b64: ct,
        }
    } else {
        // Wrap the device key with the OS user credential where available; on Unix
        // the DB file itself is 0600 and the key is permission-protected as before.
        default_device_key_envelope(master.as_slice())?
    };

    let json = serde_json::to_string(&env)?;
    conn.execute(
        "INSERT INTO settings (key, value, updated_at) VALUES ('storage_key_envelope', ?1, ?2)",
        params![json, Utc::now().to_rfc3339()],
    )?;
    Ok(master)
}

#[derive(Serialize, Deserialize)]
struct StorageKeyEnvelope {
    mode: String, // "argon2id", "dpapi" (Windows), or "device_key" (Unix)
    salt_b64: String,
    nonce_b64: String,
    wrapped_key_b64: String,
}

#[cfg(windows)]
fn default_device_key_envelope(master: &[u8]) -> Result<StorageKeyEnvelope> {
    Ok(StorageKeyEnvelope {
        mode: "dpapi".to_string(),
        salt_b64: String::new(),
        nonce_b64: String::new(),
        wrapped_key_b64: dpapi_wrap(master)?,
    })
}

#[cfg(not(windows))]
fn default_device_key_envelope(master: &[u8]) -> Result<StorageKeyEnvelope> {
    Ok(StorageKeyEnvelope {
        mode: "device_key".to_string(),
        salt_b64: String::new(),
        nonce_b64: String::new(),
        wrapped_key_b64: B64.encode(master),
    })
}

/// DPAPI (CryptProtectData / CryptUnprotectData) wraps the default local storage
/// key under the current Windows user account, so another local user copying the
/// SQLite file cannot decrypt stored messages.
#[cfg(windows)]
mod win_dpapi {
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};

    use anyhow::{bail, Context, Result};
    use zeroize::Zeroizing;

    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptProtectData(
            p_data_in: *const DataBlob,
            sz_data_descr: *const u16,
            p_optional_entropy: *const DataBlob,
            p_reserved: *mut c_void,
            p_prompt_struct: *mut c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
        fn CryptUnprotectData(
            p_data_in: *const DataBlob,
            p_sz_data_descr: *mut *mut u16,
            p_optional_entropy: *const DataBlob,
            p_reserved: *mut c_void,
            p_prompt_struct: *mut c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    pub fn wrap(data: &[u8]) -> Result<String> {
        let input = DataBlob {
            cb_data: data.len() as u32,
            pb_data: data.as_ptr() as *mut u8,
        };
        let mut output = DataBlob {
            cb_data: 0,
            pb_data: null_mut(),
        };
        let ok = unsafe {
            CryptProtectData(
                &input,
                null(),
                null(),
                null_mut(),
                null_mut(),
                0,
                &mut output,
            )
        };
        if ok == 0 {
            bail!("Windows DPAPI CryptProtectData failed");
        }
        let bytes = Zeroizing::new(unsafe {
            std::slice::from_raw_parts(output.pb_data, output.cb_data as usize).to_vec()
        });
        unsafe {
            LocalFree(output.pb_data as *mut c_void);
        }
        Ok(super::B64.encode(bytes.as_slice()))
    }

    pub fn unwrap_b64(encoded: &str) -> Result<Zeroizing<Vec<u8>>> {
        let bytes = Zeroizing::new(super::B64.decode(encoded).context("invalid DPAPI blob")?);
        let input = DataBlob {
            cb_data: bytes.len() as u32,
            pb_data: bytes.as_ptr() as *mut u8,
        };
        let mut output = DataBlob {
            cb_data: 0,
            pb_data: null_mut(),
        };
        let ok = unsafe {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null_mut(),
                null_mut(),
                0,
                &mut output,
            )
        };
        if ok == 0 {
            bail!("Windows DPAPI CryptUnprotectData failed");
        }
        let plain = Zeroizing::new(unsafe {
            std::slice::from_raw_parts(output.pb_data, output.cb_data as usize).to_vec()
        });
        unsafe {
            LocalFree(output.pb_data as *mut c_void);
        }
        Ok(plain)
    }
}

#[cfg(windows)]
fn dpapi_wrap(data: &[u8]) -> Result<String> {
    win_dpapi::wrap(data)
}

#[cfg(windows)]
fn dpapi_unwrap(encoded: &str) -> Result<Zeroizing<Vec<u8>>> {
    win_dpapi::unwrap_b64(encoded)
}

fn run_migrations(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version INTEGER PRIMARY KEY,
            applied_at TEXT NOT NULL
        );",
    )?;

    let current: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);

    if current < 1 {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS users (
                user_id TEXT PRIMARY KEY,
                username TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'Online',
                description TEXT NOT NULL DEFAULT '',
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS devices (
                device_id TEXT PRIMARY KEY,
                user_id TEXT NOT NULL,
                device_name TEXT NOT NULL,
                fingerprint TEXT NOT NULL,
                last_seen TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS identity_keys (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                installation_id TEXT NOT NULL,
                username TEXT NOT NULL,
                device_name TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'Online',
                description TEXT NOT NULL DEFAULT '',
                ed25519_secret BLOB NOT NULL,
                x25519_secret BLOB NOT NULL,
                nonce BLOB,
                encrypted INTEGER NOT NULL DEFAULT 1,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS peers (
                peer_id TEXT PRIMARY KEY,
                username TEXT NOT NULL,
                device_name TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'Offline',
                description TEXT NOT NULL DEFAULT '',
                ed25519_public BLOB NOT NULL,
                x25519_public BLOB NOT NULL,
                fingerprint TEXT NOT NULL,
                trust_state TEXT NOT NULL DEFAULT 'approved',
                last_addr TEXT,
                last_seen TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_peers_fingerprint
                ON peers(fingerprint);

            CREATE TABLE IF NOT EXISTS blocked_peers (
                peer_id TEXT PRIMARY KEY,
                reason TEXT NOT NULL DEFAULT '',
                blocked_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS rooms (
                room_id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                host_id TEXT NOT NULL,
                is_private INTEGER NOT NULL DEFAULT 0,
                password_hash TEXT,
                key_epoch INTEGER NOT NULL DEFAULT 1,
                room_key_ct TEXT,
                room_key_nonce BLOB,
                room_key_encrypted INTEGER NOT NULL DEFAULT 1,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS room_members (
                room_id TEXT NOT NULL,
                peer_id TEXT NOT NULL,
                role TEXT NOT NULL DEFAULT 'member',
                joined_at TEXT NOT NULL,
                PRIMARY KEY (room_id, peer_id),
                FOREIGN KEY (room_id) REFERENCES rooms(room_id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS messages (
                msg_id TEXT PRIMARY KEY,
                conversation_id TEXT NOT NULL,
                is_room INTEGER NOT NULL DEFAULT 0,
                sender_id TEXT NOT NULL,
                sender_name TEXT NOT NULL,
                recipient_id TEXT,
                content TEXT NOT NULL,
                nonce BLOB,
                encrypted INTEGER NOT NULL DEFAULT 1,
                timestamp TEXT NOT NULL,
                reply_to TEXT,
                edited INTEGER NOT NULL DEFAULT 0,
                deleted INTEGER NOT NULL DEFAULT 0,
                reactions_json TEXT NOT NULL DEFAULT '[]',
                delivery_status TEXT NOT NULL DEFAULT 'sent'
            );

            CREATE INDEX IF NOT EXISTS idx_messages_conv_ts
                ON messages(conversation_id, timestamp DESC);
            CREATE INDEX IF NOT EXISTS idx_messages_queued
                ON messages(recipient_id, delivery_status);

            CREATE TABLE IF NOT EXISTS message_receipts (
                msg_id TEXT NOT NULL,
                peer_id TEXT NOT NULL,
                status TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                PRIMARY KEY (msg_id, peer_id),
                FOREIGN KEY (msg_id) REFERENCES messages(msg_id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS file_transfers (
                transfer_id TEXT PRIMARY KEY,
                peer_id TEXT NOT NULL,
                direction TEXT NOT NULL,
                file_name TEXT NOT NULL,
                file_path TEXT NOT NULL,
                file_size INTEGER NOT NULL,
                bytes_transferred INTEGER NOT NULL DEFAULT 0,
                sha256 TEXT NOT NULL,
                state TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_transfers_updated
                ON file_transfers(updated_at DESC);

            CREATE TABLE IF NOT EXISTS settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );",
        )?;
        tx.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (1, ?1)",
            params![Utc::now().to_rfc3339()],
        )?;
        tx.commit()?;
    }

    if current < 2 {
        // Password-protected file drops: store the Argon2id hash of the view password.
        let tx = conn.unchecked_transaction()?;
        let has_column: bool = {
            let mut stmt = tx.prepare("PRAGMA table_info(file_transfers)")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
                .iter()
                .any(|name| name == "password_hash")
        };
        if !has_column {
            tx.execute_batch("ALTER TABLE file_transfers ADD COLUMN password_hash TEXT;")?;
        }
        tx.execute(
            "INSERT OR IGNORE INTO schema_migrations (version, applied_at) VALUES (2, ?1)",
            params![Utc::now().to_rfc3339()],
        )?;
        tx.commit()?;
    }

    if current < 3 {
        // Remove the UNIQUE constraint on peers.fingerprint: an attacker could squat a
        // known peer's fingerprint under a different UUID and cause legitimate peers'
        // upserts to fail. Identity pinning is enforced by peer_id + Ed25519 key instead.
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(
            "ALTER TABLE peers RENAME TO peers_v1;
             CREATE TABLE peers (
                 peer_id TEXT PRIMARY KEY,
                 username TEXT NOT NULL,
                 device_name TEXT NOT NULL,
                 status TEXT NOT NULL DEFAULT 'Offline',
                 description TEXT NOT NULL DEFAULT '',
                 ed25519_public BLOB NOT NULL,
                 x25519_public BLOB NOT NULL,
                 fingerprint TEXT NOT NULL,
                 trust_state TEXT NOT NULL DEFAULT 'approved',
                 last_addr TEXT,
                 last_seen TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_peers_fingerprint ON peers(fingerprint);
             INSERT OR IGNORE INTO peers
                 SELECT peer_id, username, device_name, status, description,
                        ed25519_public, x25519_public, fingerprint, trust_state,
                        last_addr, last_seen
                 FROM peers_v1;
             DROP TABLE peers_v1;",
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO schema_migrations (version, applied_at) VALUES (3, ?1)",
            params![Utc::now().to_rfc3339()],
        )?;
        tx.commit()?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn identity_persists_across_reopen_and_username_change() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("offcord.db");

        let (orig_id, orig_fp) = {
            let st = Storage::open(&db, true, Some("strong-pass")).unwrap();
            let id = st.load_or_create_identity("Farhan", "laptop").unwrap();
            (id.installation_id, id.fingerprint())
        };

        // Wrong passphrase must fail.
        assert!(Storage::open(&db, true, Some("wrong-pass")).is_err());

        // Correct passphrase preserves identity even with new username.
        let st2 = Storage::open(&db, true, Some("strong-pass")).unwrap();
        let id2 = st2.load_or_create_identity("Farhan2", "laptop").unwrap();
        assert_eq!(id2.installation_id, orig_id);
        assert_eq!(id2.fingerprint(), orig_fp);
        assert_eq!(id2.username, "Farhan2");
    }

    #[test]
    fn messages_encrypted_at_rest_and_searchable() {
        let st = Storage::open_in_memory().unwrap();
        let conv = Uuid::new_v4();
        let sender = Uuid::new_v4();
        let recip = Uuid::new_v4();
        let msg = StoredMessage {
            msg_id: Uuid::new_v4(),
            conversation_id: conv,
            is_room: false,
            sender_id: sender,
            sender_name: "Alice".into(),
            recipient_id: Some(recip),
            content: "Secret offline payload".into(),
            timestamp: Utc::now(),
            reply_to: None,
            edited: false,
            deleted: false,
            reactions: Vec::new(),
            delivery_status: "queued".into(),
        };
        st.save_message(&msg).unwrap();

        // Confirm raw DB row does NOT contain plaintext.
        {
            let conn = st.conn.lock().unwrap();
            let raw: String = conn
                .query_row(
                    "SELECT content FROM messages WHERE msg_id = ?1",
                    params![msg.msg_id.to_string()],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(!raw.contains("Secret offline payload"));
        }

        let loaded = st.get_conversation_messages(conv, 10).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].content, "Secret offline payload");

        let queued = st.get_queued_direct_messages(recip).unwrap();
        assert_eq!(queued.len(), 1);

        let hits = st.search_messages("offline", 10).unwrap();
        assert_eq!(hits.len(), 1);

        st.edit_message(msg.msg_id, "Updated text").unwrap();
        st.toggle_reaction(msg.msg_id, "🔥", recip, "Bob", false)
            .unwrap();
        let after = st.get_conversation_messages(conv, 10).unwrap();
        assert_eq!(after[0].content, "Updated text");
        assert!(after[0].edited);
        assert_eq!(after[0].reactions.len(), 1);

        st.delete_message(msg.msg_id).unwrap();
        let deleted = st.get_conversation_messages(conv, 10).unwrap();
        assert!(deleted[0].deleted);
    }
}
