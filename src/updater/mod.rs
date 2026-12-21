use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::process::Command;
use tokio::time::timeout;
use tracing::{debug, info, warn};

const GIT_TIMEOUT: Duration = Duration::from_secs(12);
const BUILD_TIMEOUT: Duration = Duration::from_secs(180);

#[derive(Debug, Clone)]
pub enum UpdateOutcome {
    UpToDate {
        commit: String,
    },
    Updated {
        old_commit: String,
        new_commit: String,
        commits: usize,
        rebuilt_path: Option<PathBuf>,
    },
    Skipped {
        reason: String,
    },
    Failed {
        error: String,
    },
}

/// Detect the Offcord git repository directory from the running executable path
/// (supports running `./target/release/offcord` directly or via a symlink into it),
/// falling back to the current working directory if it is an Offcord git checkout.
pub fn detect_repo_dir() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        let canonical = std::fs::canonicalize(&exe).unwrap_or(exe);
        if let Some(repo) = find_repo_from_exe_path(&canonical) {
            return Some(repo);
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        if is_offcord_git_repo(&cwd) {
            return Some(cwd);
        }
    }
    None
}

/// Walk up from `<repo>/target/(release|debug)/offcord` to find `<repo>`.
pub fn find_repo_from_exe_path(exe_path: &Path) -> Option<PathBuf> {
    let profile_dir = exe_path.parent()?;
    let profile = profile_dir.file_name()?.to_str()?;
    if profile != "release" && profile != "debug" {
        return None;
    }
    let target_dir = profile_dir.parent()?;
    if target_dir.file_name()?.to_str()? != "target" {
        return None;
    }
    let repo_dir = target_dir.parent()?;
    if is_offcord_git_repo(repo_dir) {
        Some(repo_dir.to_path_buf())
    } else {
        None
    }
}

pub fn is_offcord_git_repo(dir: &Path) -> bool {
    if !dir.join(".git").exists() {
        return false;
    }
    let cargo_toml = dir.join("Cargo.toml");
    let Ok(contents) = std::fs::read_to_string(&cargo_toml) else {
        return false;
    };
    contents.contains("name = \"offcord\"")
}

pub fn parse_short_sha(sha: &str) -> String {
    sha.trim().chars().take(7).collect()
}

/// Check GitHub (`origin`) for new commits, fast-forward pull if clean, and rebuild
/// the release binary without touching stdout/stderr (safe inside the TUI).
pub async fn check_and_update(explicit_repo: Option<PathBuf>) -> UpdateOutcome {
    let Some(repo_dir) = explicit_repo.or_else(detect_repo_dir) else {
        return UpdateOutcome::Skipped {
            reason: "not running from an Offcord git checkout".to_string(),
        };
    };

    // Refuse to overwrite uncommitted tracked changes (untracked files like archives are ignored).
    let status = match run_git(&repo_dir, &["status", "--porcelain", "--untracked-files=no"]).await
    {
        Ok(s) => s,
        Err(e) => {
            return UpdateOutcome::Skipped {
                reason: format!("git unavailable: {e}"),
            };
        }
    };
    if !status.trim().is_empty() {
        return UpdateOutcome::Skipped {
            reason: "local uncommitted changes present (commit or stash first)".to_string(),
        };
    }

    // Ensure `origin` remote exists.
    if run_git(&repo_dir, &["remote", "get-url", "origin"])
        .await
        .is_err()
    {
        return UpdateOutcome::Skipped {
            reason: "no 'origin' git remote configured".to_string(),
        };
    }

    let branch = match run_git(&repo_dir, &["rev-parse", "--abbrev-ref", "HEAD"]).await {
        Ok(b) => b.trim().to_string(),
        Err(e) => return UpdateOutcome::Failed { error: e },
    };
    if branch.is_empty() || branch == "HEAD" {
        return UpdateOutcome::Skipped {
            reason: "detached HEAD — checkout a branch to auto-update".to_string(),
        };
    }

    let old_full = match run_git(&repo_dir, &["rev-parse", "HEAD"]).await {
        Ok(s) => s.trim().to_string(),
        Err(e) => return UpdateOutcome::Failed { error: e },
    };
    let old_short = parse_short_sha(&old_full);

    // Non-blocking fetch from GitHub; fails quickly when offline.
    if let Err(e) = run_git(&repo_dir, &["fetch", "--quiet", "origin", &branch]).await {
        debug!(error = %e, "auto-update fetch skipped (likely offline)");
        return UpdateOutcome::Skipped {
            reason: format!("could not reach GitHub ({e})"),
        };
    }

    let remote_ref = format!("origin/{branch}");
    let remote_full = match run_git(&repo_dir, &["rev-parse", &remote_ref]).await {
        Ok(s) => s.trim().to_string(),
        Err(e) => return UpdateOutcome::Failed { error: e },
    };
    let new_short = parse_short_sha(&remote_full);

    if old_full == remote_full {
        return UpdateOutcome::UpToDate { commit: old_short };
    }

    // Only pull when `HEAD` can fast-forward cleanly to `origin/<branch>`.
    if run_git(
        &repo_dir,
        &["merge-base", "--is-ancestor", "HEAD", &remote_ref],
    )
    .await
    .is_err()
    {
        return UpdateOutcome::Skipped {
            reason: "local branch has diverged from origin".to_string(),
        };
    }

    let count_str = run_git(
        &repo_dir,
        &["rev-list", "--count", &format!("HEAD..{remote_ref}")],
    )
    .await
    .unwrap_or_else(|_| "1".to_string());
    let commits = count_str.trim().parse::<usize>().unwrap_or(1);

    info!(branch = %branch, old = %old_short, new = %new_short, commits, "pulling Offcord update from GitHub");
    if let Err(e) = run_git(&repo_dir, &["pull", "--ff-only", "origin", &branch]).await {
        return UpdateOutcome::Failed {
            error: format!("git pull failed: {e}"),
        };
    }

    info!("rebuilding Offcord release binary");
    if let Err(e) = run_cargo_build_release(&repo_dir).await {
        warn!(error = %e, "auto-update rebuild failed");
        return UpdateOutcome::Failed {
            error: format!("pulled {old_short} → {new_short}, but rebuild failed: {e}"),
        };
    }

    let built_bin = repo_dir.join("target").join("release").join("offcord");
    let rebuilt_path = if built_bin.exists() {
        maybe_replace_installed_exe(&built_bin);
        Some(built_bin)
    } else {
        None
    };

    UpdateOutcome::Updated {
        old_commit: old_short,
        new_commit: new_short,
        commits,
        rebuilt_path,
    }
}

/// If the currently running binary is a separate copy (e.g. `~/.cargo/bin/offcord`
/// or `/usr/local/bin/offcord`) rather than `<repo>/target/release/offcord` or a
/// symlink to it, atomically replace it when writable.
fn maybe_replace_installed_exe(built_bin: &Path) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Ok(exe_canon) = std::fs::canonicalize(&exe) else {
        return;
    };
    let Ok(built_canon) = std::fs::canonicalize(built_bin) else {
        return;
    };
    if exe_canon == built_canon {
        return;
    }
    let Some(parent) = exe.parent() else {
        return;
    };
    let tmp = parent.join(".offcord.update.tmp");
    if std::fs::copy(built_bin, &tmp).is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755));
        }
        if std::fs::rename(&tmp, &exe).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    } else {
        let _ = std::fs::remove_file(&tmp);
    }
}

async fn run_git(repo_dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(repo_dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .kill_on_drop(true);

    let output = timeout(GIT_TIMEOUT, cmd.output())
        .await
        .map_err(|_| "timeout".to_string())?
        .map_err(|e| e.to_string())?;

    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let msg = if !stderr.is_empty() { stderr } else { stdout };
        Err(if msg.is_empty() {
            format!("exit {}", output.status)
        } else {
            msg
        })
    }
}

async fn run_cargo_build_release(repo_dir: &Path) -> Result<(), String> {
    let manifest = repo_dir.join("Cargo.toml");
    let mut cmd = Command::new("cargo");
    cmd.arg("build")
        .arg("--release")
        .arg("--manifest-path")
        .arg(manifest)
        .env("CARGO_TERM_COLOR", "never")
        .kill_on_drop(true);

    let output = timeout(BUILD_TIMEOUT, cmd.output())
        .await
        .map_err(|_| "cargo build timed out".to_string())?
        .map_err(|e| e.to_string())?;

    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let tail = stderr
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("build error");
        Err(tail.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn short_sha_truncates_cleanly() {
        assert_eq!(parse_short_sha("0dff48ef4704f11f\n"), "0dff48e");
        assert_eq!(parse_short_sha("abc"), "abc");
    }

    #[test]
    fn detects_repo_from_release_exe_path() {
        let dir = tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), "[package]\nname = \"offcord\"\n").unwrap();
        let exe = dir.path().join("target").join("release").join("offcord");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        assert_eq!(find_repo_from_exe_path(&exe), Some(dir.path().to_path_buf()));
    }

    #[test]
    fn rejects_non_offcord_or_non_target_dir() {
        let dir = tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), "[package]\nname = \"other\"\n").unwrap();
        assert!(!is_offcord_git_repo(dir.path()));
        let bin = Path::new("/usr/local/bin/offcord");
        assert_eq!(find_repo_from_exe_path(bin), None);
    }
}
