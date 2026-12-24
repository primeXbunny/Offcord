use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{bail, Context, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use chrono::Utc;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::storage::StoredTransfer;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferDirection {
    Send,
    Receive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferState {
    Offered,
    WaitingApproval,
    Active,
    Paused,
    Completed,
    Cancelled,
    Rejected,
    Failed,
}

impl TransferState {
    pub fn as_str(&self) -> &'static str {
        match self {
            TransferState::Offered => "offered",
            TransferState::WaitingApproval => "pending",
            TransferState::Active => "active",
            TransferState::Paused => "paused",
            TransferState::Completed => "completed",
            TransferState::Cancelled => "cancelled",
            TransferState::Rejected => "rejected",
            TransferState::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ActiveTransfer {
    pub transfer_id: Uuid,
    pub peer_id: Uuid,
    pub peer_name: String,
    pub direction: TransferDirection,
    pub file_name: String,
    pub final_path: PathBuf,
    pub part_path: Option<PathBuf>,
    pub file_size: u64,
    pub chunk_size: usize,
    pub bytes_transferred: u64,
    pub sha256: String,
    pub state: TransferState,
    pub started_at: Instant,
    pub speed_bps: f64,
    pub zero_chunk_sent: bool,
    /// Argon2id PHC hash when the file is password-protected for viewing.
    pub password_hash: Option<String>,
}

impl ActiveTransfer {
    pub fn progress_ratio(&self) -> f64 {
        if self.file_size == 0 {
            return 1.0;
        }
        (self.bytes_transferred as f64 / self.file_size as f64).clamp(0.0, 1.0)
    }

    pub fn eta_secs(&self) -> Option<u64> {
        if self.speed_bps < 1.0 || self.bytes_transferred >= self.file_size {
            return None;
        }
        let rem = (self.file_size - self.bytes_transferred) as f64;
        Some((rem / self.speed_bps).ceil() as u64)
    }

    pub fn to_stored(&self) -> StoredTransfer {
        StoredTransfer {
            transfer_id: self.transfer_id,
            peer_id: self.peer_id,
            direction: match self.direction {
                TransferDirection::Send => "send".to_string(),
                TransferDirection::Receive => "receive".to_string(),
            },
            file_name: self.file_name.clone(),
            file_path: self.final_path.to_string_lossy().to_string(),
            file_size: self.file_size,
            bytes_transferred: self.bytes_transferred,
            sha256: self.sha256.clone(),
            state: self.state.as_str().to_string(),
            password_hash: self.password_hash.clone(),
            updated_at: Utc::now(),
        }
    }
}

/// Manages streaming chunked file transfers (Offcord Drop) without loading full files into RAM.
pub struct TransferManager {
    pub download_dir: PathBuf,
    pub max_file_size: u64,
    pub chunk_size: usize,
    transfers: HashMap<Uuid, ActiveTransfer>,
}

impl TransferManager {
    pub fn new(download_dir: PathBuf, max_file_size: u64, chunk_size: usize) -> Self {
        Self {
            download_dir,
            max_file_size,
            chunk_size,
            transfers: HashMap::new(),
        }
    }

    pub fn list(&self) -> Vec<&ActiveTransfer> {
        let mut out: Vec<&ActiveTransfer> = self.transfers.values().collect();
        out.sort_by_key(|t| t.transfer_id);
        out
    }

    pub fn get(&self, id: Uuid) -> Option<&ActiveTransfer> {
        self.transfers.get(&id)
    }

    pub fn get_mut(&mut self, id: Uuid) -> Option<&mut ActiveTransfer> {
        self.transfers.get_mut(&id)
    }

    pub fn prepare_outgoing(
        &mut self,
        peer_id: Uuid,
        peer_name: String,
        source_path: &Path,
    ) -> Result<ActiveTransfer> {
        self.prepare_outgoing_with_sha(peer_id, peer_name, source_path, None, None)
    }

    /// Prepare an outgoing offer. Pass a precomputed SHA-256 when offering the same
    /// file to multiple peers so the file is only hashed once.
    pub fn prepare_outgoing_with_sha(
        &mut self,
        peer_id: Uuid,
        peer_name: String,
        source_path: &Path,
        digest: Option<String>,
        password_hash: Option<String>,
    ) -> Result<ActiveTransfer> {
        let meta = fs::metadata(source_path)
            .with_context(|| format!("cannot read file {}", source_path.display()))?;
        if !meta.is_file() {
            bail!("{} is not a regular file", source_path.display());
        }
        let file_size = meta.len();
        if file_size > self.max_file_size {
            bail!(
                "file size ({file_size} bytes) exceeds configured limit ({} bytes)",
                self.max_file_size
            );
        }
        let raw_name = source_path
            .file_name()
            .and_then(|s| s.to_str())
            .context("invalid filename")?;
        let safe_name = sanitize_filename(raw_name)?;
        let sha256 = match digest {
            Some(d) => d,
            None => compute_file_sha256(source_path)?,
        };

        let transfer = ActiveTransfer {
            transfer_id: Uuid::new_v4(),
            peer_id,
            peer_name,
            direction: TransferDirection::Send,
            file_name: safe_name,
            final_path: source_path.to_path_buf(),
            part_path: None,
            file_size,
            chunk_size: self.chunk_size,
            bytes_transferred: 0,
            sha256,
            state: TransferState::Offered,
            started_at: Instant::now(),
            speed_bps: 0.0,
            zero_chunk_sent: false,
            password_hash,
        };
        self.transfers
            .insert(transfer.transfer_id, transfer.clone());
        Ok(transfer)
    }

    pub fn register_incoming_offer(
        &mut self,
        transfer_id: Uuid,
        peer_id: Uuid,
        peer_name: String,
        raw_file_name: &str,
        file_size: u64,
        sha256: String,
        chunk_size: usize,
        password_hash: Option<String>,
    ) -> Result<ActiveTransfer> {
        if file_size > self.max_file_size {
            bail!(
                "incoming file exceeds maximum allowed size ({} > {})",
                file_size,
                self.max_file_size
            );
        }
        let safe_name = sanitize_filename(raw_file_name)?;
        let sha256 = sha256.trim().to_lowercase();
        if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("invalid SHA-256 digest in file offer");
        }
        if let Some(existing) = self.transfers.get(&transfer_id) {
            let same = existing.peer_id == peer_id
                && existing.direction == TransferDirection::Receive
                && existing.sha256 == sha256
                && existing.file_size == file_size;
            if same {
                return Ok(existing.clone());
            }
            bail!("conflicting transfer id");
        }
        fs::create_dir_all(&self.download_dir)?;
        let final_path = safe_unique_destination(&self.download_dir, &safe_name)?;
        // Stable, safe temp name not derived from the remote filename.
        let sha_prefix = &sha256[..16];
        let part_path = self.download_dir.join(format!(
            ".offcord-{}-{}-{sha_prefix}.part",
            peer_id.simple(),
            transfer_id.simple()
        ));

        // Check existing partial file for honest resume support.
        let existing_len = part_path
            .metadata()
            .map(|m| m.len().min(file_size))
            .unwrap_or(0);

        let transfer = ActiveTransfer {
            transfer_id,
            peer_id,
            peer_name,
            direction: TransferDirection::Receive,
            file_name: safe_name,
            final_path,
            part_path: Some(part_path),
            file_size,
            chunk_size: chunk_size.clamp(1024, 128 * 1024),
            bytes_transferred: existing_len,
            sha256,
            state: TransferState::WaitingApproval,
            started_at: Instant::now(),
            speed_bps: 0.0,
            zero_chunk_sent: false,
            password_hash,
        };
        self.transfers.insert(transfer_id, transfer.clone());
        Ok(transfer)
    }

    /// Read a single chunk from an outgoing file without buffering the entire file in memory.
    pub fn read_next_chunk(
        &mut self,
        transfer_id: Uuid,
        offset: u64,
    ) -> Result<Option<(u64, String)>> {
        let t = self
            .transfers
            .get_mut(&transfer_id)
            .context("unknown outgoing transfer")?;
        if t.state != TransferState::Active {
            return Ok(None);
        }
        // Empty files still need one (empty) chunk so the receiver can finalize/verify.
        if t.file_size == 0 {
            if offset == 0 && !t.zero_chunk_sent {
                t.zero_chunk_sent = true;
                return Ok(Some((0, String::new())));
            }
            return Ok(None);
        }
        if offset >= t.file_size {
            return Ok(None);
        }
        let mut f = File::open(&t.final_path)?;
        f.seek(SeekFrom::Start(offset))?;
        let mut buf = vec![0u8; t.chunk_size];
        let n = f.read(&mut buf)?;
        if n == 0 {
            return Ok(None);
        }
        buf.truncate(n);
        t.bytes_transferred = offset + n as u64;
        let elapsed = t.started_at.elapsed().as_secs_f64().max(0.05);
        t.speed_bps = t.bytes_transferred as f64 / elapsed;
        Ok(Some((offset, B64.encode(&buf))))
    }

    /// Write a received chunk to the temporary `.offcord.part` file.
    /// Returns `Some(verified_sha256)` when the final byte is written and verified.
    pub fn write_received_chunk(
        &mut self,
        transfer_id: Uuid,
        offset: u64,
        data_b64: &str,
    ) -> Result<(u64, Option<String>)> {
        let t = self
            .transfers
            .get_mut(&transfer_id)
            .context("unknown incoming transfer")?;
        if t.state != TransferState::Active {
            bail!("transfer is not active");
        }
        let expected_offset = t.bytes_transferred;
        if offset != expected_offset {
            bail!("unexpected chunk offset {offset} (expected {expected_offset})");
        }
        let bytes = B64.decode(data_b64).context("invalid base64 file chunk")?;
        if offset + bytes.len() as u64 > t.file_size {
            bail!("received chunk exceeds declared file size");
        }
        let part = t
            .part_path
            .as_ref()
            .context("missing partial destination path")?
            .clone();
        let mut f = OpenOptions::new()
            .create(true)
            .write(true)
            .read(true)
            .truncate(offset == 0)
            .open(&part)?;
        f.seek(SeekFrom::Start(offset))?;
        f.write_all(&bytes)?;
        f.flush()?;

        // Prevent accidental execution bits on received files on Unix.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&part, fs::Permissions::from_mode(0o644));
        }

        // Close the handle before finalizing: Windows refuses to rename an open file.
        drop(f);

        let new_offset = offset + bytes.len() as u64;
        t.bytes_transferred = new_offset;
        let elapsed = t.started_at.elapsed().as_secs_f64().max(0.05);
        t.speed_bps = t.bytes_transferred as f64 / elapsed;

        if t.bytes_transferred >= t.file_size {
            let actual = Self::finalize_transfer(t, &part, &self.download_dir)?;
            Ok((new_offset, Some(actual)))
        } else {
            Ok((new_offset, None))
        }
    }

    /// If an incoming transfer already has all bytes on disk (e.g. a fully resumed
    /// partial file), verify and move it into place. Returns `Ok(None)` if incomplete.
    pub fn finalize_if_complete(&mut self, transfer_id: Uuid) -> Result<Option<String>> {
        let t = self
            .transfers
            .get_mut(&transfer_id)
            .context("unknown incoming transfer")?;
        if t.direction != TransferDirection::Receive || t.state != TransferState::Active {
            return Ok(None);
        }
        if t.bytes_transferred < t.file_size {
            return Ok(None);
        }
        let part = t
            .part_path
            .as_ref()
            .context("missing partial destination path")?
            .clone();
        let sha = Self::finalize_transfer(t, &part, &self.download_dir)?;
        Ok(Some(sha))
    }

    fn finalize_transfer(
        t: &mut ActiveTransfer,
        part: &Path,
        download_dir: &Path,
    ) -> Result<String> {
        let actual = compute_file_sha256(part)?;
        if actual != t.sha256 {
            t.state = TransferState::Failed;
            let _ = fs::remove_file(part);
            bail!(
                "SHA-256 verification failed! expected {}, got {}",
                t.sha256,
                actual
            );
        }
        // Atomic move into unique non-overwriting destination.
        let dest = if t.final_path.exists() {
            safe_unique_destination(download_dir, &t.file_name)?
        } else {
            t.final_path.clone()
        };
        fs::rename(part, &dest)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&dest, fs::Permissions::from_mode(0o644));
        }
        t.final_path = dest;
        t.state = TransferState::Completed;
        Ok(actual)
    }

    pub fn cancel(&mut self, transfer_id: Uuid) -> Option<ActiveTransfer> {
        if let Some(t) = self.transfers.get_mut(&transfer_id) {
            t.state = TransferState::Cancelled;
            if let Some(ref part) = t.part_path {
                let _ = fs::remove_file(part);
            }
            return Some(t.clone());
        }
        None
    }
}

/// Streaming SHA-256 digest without loading the file into memory.
pub fn compute_file_sha256(path: &Path) -> Result<String> {
    let mut f = File::open(path).with_context(|| format!("failed to open {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Windows reserved device names (case-insensitive, also reserved with an extension).
const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Strict filename sanitization preventing path traversal, hidden spoofed dirs, control chars,
/// and names that cannot be created on Windows (invalid chars, reserved devices, trailing dots).
pub fn sanitize_filename(raw: &str) -> Result<String> {
    if raw.contains('\0') {
        bail!("filename contains NUL byte");
    }
    // Extract only the final component across both Unix and Windows separators.
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("").trim();
    if base.is_empty() || base == "." || base == ".." {
        bail!("invalid filename (path traversal rejected)");
    }
    let cleaned: String = base
        .chars()
        .filter(|c| !c.is_control() && *c != '/' && *c != '\\')
        // Replace characters Windows forbids in file names so received drops work on every OS.
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .take(180)
        .collect();
    // Windows silently strips trailing dots/spaces; do it explicitly and consistently.
    let cleaned = cleaned.trim_end_matches(['.', ' ']).to_string();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        bail!("sanitized filename is empty");
    }
    // Prefix leading dot so attackers cannot silently drop `.bashrc` or similar dotfiles.
    let cleaned = if cleaned.starts_with('.') {
        format!("_{cleaned}")
    } else {
        cleaned
    };
    // Avoid Windows reserved device names (CON, NUL, COM1, ... even with an extension).
    let stem = cleaned.split('.').next().unwrap_or("").to_lowercase();
    let safe = if WINDOWS_RESERVED_NAMES.contains(&stem.as_str()) {
        format!("_{cleaned}")
    } else {
        cleaned
    };
    Ok(safe)
}

/// Return a guaranteed non-existing destination path inside `dir`.
pub fn safe_unique_destination(dir: &Path, safe_name: &str) -> Result<PathBuf> {
    let candidate = dir.join(safe_name);
    if !candidate.exists() {
        return Ok(candidate);
    }
    let p = Path::new(safe_name);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    let ext = p.extension().and_then(|s| s.to_str());
    for i in 1..10_000u32 {
        let name = match ext {
            Some(e) if !e.is_empty() => format!("{stem} ({i}).{e}"),
            _ => format!("{stem} ({i})"),
        };
        let next = dir.join(name);
        if !next.exists() {
            return Ok(next);
        }
    }
    bail!("could not allocate unique filename in {}", dir.display())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn sanitize_blocks_path_traversal_and_dotfiles() {
        assert_eq!(sanitize_filename("../../etc/passwd").unwrap(), "passwd");
        assert_eq!(sanitize_filename("..\\..\\evil.sh").unwrap(), "evil.sh");
        assert_eq!(sanitize_filename(".bashrc").unwrap(), "_.bashrc");
        assert!(sanitize_filename("..").is_err());
        assert!(sanitize_filename("bad\0name").is_err());
    }

    #[test]
    fn sanitize_makes_names_windows_safe() {
        // Characters Windows forbids are replaced instead of failing the drop on write.
        assert_eq!(
            sanitize_filename("report:2024?.pdf").unwrap(),
            "report_2024_.pdf"
        );
        assert_eq!(
            sanitize_filename("a<b>c|d\"e*f.txt").unwrap(),
            "a_b_c_d_e_f.txt"
        );
        // Trailing dots/spaces are illegal on Windows.
        assert_eq!(sanitize_filename("notes.txt.  ").unwrap(), "notes.txt");
        // Reserved device names are escaped, even with an extension or different case.
        assert_eq!(sanitize_filename("CON").unwrap(), "_CON");
        assert_eq!(sanitize_filename("nul.txt").unwrap(), "_nul.txt");
        assert_eq!(sanitize_filename("Com1.log").unwrap(), "_Com1.log");
        // A normal name is untouched.
        assert_eq!(
            sanitize_filename("holiday photo.jpg").unwrap(),
            "holiday photo.jpg"
        );
    }

    #[test]
    fn chunked_transfer_with_sha256_and_no_overwrite() {
        let src_dir = tempdir().unwrap();
        let dst_dir = tempdir().unwrap();
        let src_file = src_dir.path().join("report.bin");
        let payload: Vec<u8> = (0..150_000).map(|i| (i % 251) as u8).collect();
        fs::write(&src_file, &payload).unwrap();

        // Pre-create an existing file with same name to verify no-overwrite rename.
        fs::write(dst_dir.path().join("report.bin"), b"existing").unwrap();

        let mut sender =
            TransferManager::new(src_dir.path().to_path_buf(), 10 * 1024 * 1024, 32 * 1024);
        let mut receiver =
            TransferManager::new(dst_dir.path().to_path_buf(), 10 * 1024 * 1024, 32 * 1024);

        let peer_id = Uuid::new_v4();
        let offer = sender
            .prepare_outgoing(peer_id, "Bob".into(), &src_file)
            .unwrap();
        sender.get_mut(offer.transfer_id).unwrap().state = TransferState::Active;

        receiver
            .register_incoming_offer(
                offer.transfer_id,
                peer_id,
                "Alice".into(),
                &offer.file_name,
                offer.file_size,
                offer.sha256.clone(),
                offer.chunk_size,
                None,
            )
            .unwrap();
        receiver.get_mut(offer.transfer_id).unwrap().state = TransferState::Active;

        let mut offset = 0u64;
        let mut completed_sha = None;
        while let Some((off, chunk_b64)) =
            sender.read_next_chunk(offer.transfer_id, offset).unwrap()
        {
            let (next_off, done) = receiver
                .write_received_chunk(offer.transfer_id, off, &chunk_b64)
                .unwrap();
            offset = next_off;
            if done.is_some() {
                completed_sha = done;
            }
        }

        assert_eq!(completed_sha.as_deref(), Some(offer.sha256.as_str()));
        // Original existing file must remain intact.
        assert_eq!(
            fs::read(dst_dir.path().join("report.bin")).unwrap(),
            b"existing"
        );
        // New file saved safely as report (1).bin with identical bytes.
        let recv_path = receiver.get(offer.transfer_id).unwrap().final_path.clone();
        assert_eq!(fs::read(recv_path).unwrap(), payload);
    }

    #[test]
    fn empty_file_upload_completes_with_verified_sha() {
        let src_dir = tempdir().unwrap();
        let dst_dir = tempdir().unwrap();
        let src_file = src_dir.path().join("empty.txt");
        fs::write(&src_file, b"").unwrap();

        let mut sender = TransferManager::new(src_dir.path().to_path_buf(), 1024, 32 * 1024);
        let mut receiver = TransferManager::new(dst_dir.path().to_path_buf(), 1024, 32 * 1024);
        let peer_id = Uuid::new_v4();
        let offer = sender
            .prepare_outgoing(peer_id, "Bob".into(), &src_file)
            .unwrap();
        sender.get_mut(offer.transfer_id).unwrap().state = TransferState::Active;
        receiver
            .register_incoming_offer(
                offer.transfer_id,
                peer_id,
                "Alice".into(),
                &offer.file_name,
                offer.file_size,
                offer.sha256.clone(),
                offer.chunk_size,
                None,
            )
            .unwrap();
        receiver.get_mut(offer.transfer_id).unwrap().state = TransferState::Active;

        let (off, chunk_b64) = sender
            .read_next_chunk(offer.transfer_id, 0)
            .unwrap()
            .expect("empty file should emit one empty chunk");
        assert_eq!(off, 0);
        assert!(chunk_b64.is_empty());
        assert!(sender
            .read_next_chunk(offer.transfer_id, 0)
            .unwrap()
            .is_none());

        let (next, sha) = receiver
            .write_received_chunk(offer.transfer_id, off, &chunk_b64)
            .unwrap();
        assert_eq!(next, 0);
        assert_eq!(sha.as_deref(), Some(offer.sha256.as_str()));
        assert_eq!(
            fs::read(receiver.get(offer.transfer_id).unwrap().final_path.clone()).unwrap(),
            b""
        );
    }

    #[test]
    fn unexpected_chunk_offset_is_rejected() {
        let dst_dir = tempdir().unwrap();
        let mut receiver = TransferManager::new(dst_dir.path().to_path_buf(), 1024, 16);
        let tid = Uuid::new_v4();
        let payload = b"0123456789abcdef0123456789abcdef";
        receiver
            .register_incoming_offer(
                tid,
                Uuid::new_v4(),
                "Alice".into(),
                "gap.bin",
                payload.len() as u64,
                compute_file_sha256(&write_temp_file(dst_dir.path(), payload)).unwrap(),
                16,
                None,
            )
            .unwrap();
        receiver.get_mut(tid).unwrap().state = TransferState::Active;
        // Skip the first chunk — receiver must reject the gap instead of creating a sparse file.
        let err = receiver
            .write_received_chunk(tid, 16, &B64.encode(&payload[16..]))
            .unwrap_err();
        assert!(err.to_string().contains("unexpected chunk offset"));
    }

    fn write_temp_file(dir: &Path, bytes: &[u8]) -> PathBuf {
        let path = dir.join("expected.bin");
        fs::write(&path, bytes).unwrap();
        path
    }
}
