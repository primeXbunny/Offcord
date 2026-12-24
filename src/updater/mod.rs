use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::process::Command;
use tokio::time::timeout;
use tracing::{debug, info, warn};

use crate::config::APP_VERSION;

const GIT_TIMEOUT: Duration = Duration::from_secs(12);
const HTTP_TIMEOUT: Duration = Duration::from_secs(8);
const BUILD_TIMEOUT: Duration = Duration::from_secs(180);
const PYPI_JSON_URL: &str = "https://pypi.org/pypi/offcord/json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallKind {
    GitCheckout(PathBuf),
    Pipx,
    PipVenv(PathBuf),
    PipSystem,
}

#[derive(Debug, Clone)]
pub enum UpdateOutcome {
    UpToDate {
        detail: String,
    },
    Updated {
        from_label: String,
        to_label: String,
        method: String,
        detail: String,
        rebuilt_path: Option<PathBuf>,
    },
    Available {
        current_version: String,
        latest_version: String,
        hint: String,
    },
    Skipped {
        reason: String,
    },
    Failed {
        error: String,
    },
}

/// Detect the Offcord git repository directory from the running executable path
/// (supports running `./target/release/offcord` directly or via a symlink into it).
/// Deliberately does NOT fall back to `cwd` so running a `pipx`/`pip` binary from inside
/// a cloned Offcord directory never hijacks the install method or causes restart loops.
pub fn detect_repo_dir() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        let canonical = std::fs::canonicalize(&exe).unwrap_or(exe);
        if let Some(repo) = find_repo_from_exe_path(&canonical) {
            return Some(repo);
        }
    }
    None
}

/// Determine how the currently running Offcord binary was installed.
pub fn detect_install_kind(explicit_repo: Option<PathBuf>) -> InstallKind {
    if let Some(repo) = explicit_repo {
        return InstallKind::GitCheckout(repo);
    }
    if let Ok(exe) = std::env::current_exe() {
        let canonical = std::fs::canonicalize(&exe).unwrap_or(exe);
        if let Some(repo) = find_repo_from_exe_path(&canonical) {
            return InstallKind::GitCheckout(repo);
        }
        return classify_exe_path(&canonical);
    }
    InstallKind::PipSystem
}

/// Returns true if an installed executable actually reports a version newer than `current`.
pub fn cli_version_is_newer(version_output: &str, current: &str) -> bool {
    let Some(token) = version_output.split_whitespace().last() else {
        return false;
    };
    matches!(compare_semver(current, token), Some(Ordering::Less))
}

/// Returns true if a restart timestamp (unix seconds) is within the anti-loop cooldown window.
pub fn is_recent_restart_ts(ts_str: &str, now_secs: u64, cooldown_secs: u64) -> bool {
    let Ok(ts) = ts_str.trim().parse::<u64>() else {
        return false;
    };
    now_secs.saturating_sub(ts) < cooldown_secs
}

async fn verify_upgraded_binary(bin: &str, current: &str) -> bool {
    match run_command(bin, &["--version"], Duration::from_secs(5)).await {
        Ok(out) => cli_version_is_newer(&out, current),
        Err(_) => false,
    }
}

/// Classify a non-git executable path as pipx, virtualenv, or system pip.
pub fn classify_exe_path(exe_path: &Path) -> InstallKind {
    let normalized = exe_path.to_string_lossy().replace('\\', "/").to_lowercase();
    if normalized.contains("/pipx/venvs/offcord/") {
        return InstallKind::Pipx;
    }
    if let Some(bin_dir) = exe_path.parent() {
        if let Some(venv_root) = bin_dir.parent() {
            if venv_root.join("pyvenv.cfg").exists() {
                for name in ["python3", "python"] {
                    let candidate = bin_dir.join(name);
                    if candidate.exists() {
                        return InstallKind::PipVenv(candidate);
                    }
                }
            }
        }
    }
    InstallKind::PipSystem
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

/// Parse a `major.minor.patch` version string (stripping optional leading `v` or prerelease suffix).
pub fn parse_semver(version: &str) -> Option<(u64, u64, u64)> {
    let cleaned = version.trim().trim_start_matches(['v', 'V']);
    let core = cleaned.split(['-', '+']).next()?.trim();
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch))
}

pub fn compare_semver(current: &str, latest: &str) -> Option<Ordering> {
    Some(parse_semver(current)?.cmp(&parse_semver(latest)?))
}

/// Extract `info.version` from PyPI's JSON API response.
pub fn parse_pypi_latest_version(json_body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(json_body).ok()?;
    value
        .get("info")?
        .get("version")?
        .as_str()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Check for updates using GitHub (for git checkouts) or PyPI (for pipx/pip installs),
/// and automatically upgrade when a newer version is available.
pub async fn check_and_update(explicit_repo: Option<PathBuf>) -> UpdateOutcome {
    match detect_install_kind(explicit_repo) {
        InstallKind::GitCheckout(repo_dir) => check_and_update_git(&repo_dir).await,
        kind => check_and_update_pypi(&kind).await,
    }
}

async fn check_and_update_pypi(kind: &InstallKind) -> UpdateOutcome {
    let body = match fetch_pypi_json().await {
        Ok(b) => b,
        Err(e) => {
            debug!(error = %e, "PyPI update check skipped (likely offline)");
            return UpdateOutcome::Skipped {
                reason: format!("could not reach PyPI ({e})"),
            };
        }
    };

    let Some(latest) = parse_pypi_latest_version(&body) else {
        return UpdateOutcome::Failed {
            error: "unexpected response from PyPI".to_string(),
        };
    };

    let current = APP_VERSION;
    let is_newer = match compare_semver(current, &latest) {
        Some(Ordering::Less) => true,
        Some(_) => false,
        None => latest != current,
    };

    if !is_newer {
        return UpdateOutcome::UpToDate {
            detail: format!("v{current} (latest on PyPI)"),
        };
    }

    info!(current = %current, latest = %latest, install = ?kind, "newer Offcord version available on PyPI");

    match kind {
        InstallKind::Pipx => {
            match run_command("pipx", &["upgrade", "offcord"], BUILD_TIMEOUT).await {
                Ok(out) => {
                    let lower = out.to_lowercase();
                    let unchanged = lower.contains("already at latest version")
                        || lower.contains("no packages upgraded");
                    let bin_path = std::env::current_exe()
                        .ok()
                        .map(|p| {
                            let s = p.to_string_lossy();
                            s.strip_suffix(" (deleted)")
                                .map(str::to_string)
                                .unwrap_or_else(|| s.into_owned())
                        })
                        .unwrap_or_else(|| "offcord".to_string());
                    if unchanged || !verify_upgraded_binary(&bin_path, current).await {
                        warn!(output = %out.trim(), bin = %bin_path, "pipx reported success but active binary version did not advance");
                        return UpdateOutcome::Available {
                            current_version: current.to_string(),
                            latest_version: latest,
                            hint: format!(
                                "Binary on disk is still v{current}. Close Offcord and run: pipx upgrade offcord"
                            ),
                        };
                    }
                    UpdateOutcome::Updated {
                        from_label: format!("v{current}"),
                        to_label: format!("v{latest}"),
                        method: "pipx upgrade offcord".to_string(),
                        detail: format!("Upgraded Offcord v{current} → v{latest} via pipx."),
                        rebuilt_path: None,
                    }
                }
                Err(e) => {
                    warn!(error = %e, "pipx auto-upgrade failed");
                    UpdateOutcome::Available {
                        current_version: current.to_string(),
                        latest_version: latest,
                        hint: "Run: pipx upgrade offcord".to_string(),
                    }
                }
            }
        }
        InstallKind::PipVenv(python_exe) => {
            let py = python_exe.to_string_lossy().to_string();
            match run_command(
                &py,
                &["-m", "pip", "install", "--upgrade", "--quiet", "offcord"],
                BUILD_TIMEOUT,
            )
            .await
            {
                Ok(_) => {
                    let bin_path = python_exe
                        .parent()
                        .map(|d| d.join("offcord").to_string_lossy().to_string())
                        .unwrap_or_else(|| "offcord".to_string());
                    if !verify_upgraded_binary(&bin_path, current).await {
                        return UpdateOutcome::Available {
                            current_version: current.to_string(),
                            latest_version: latest,
                            hint: format!("Run: {py} -m pip install --upgrade offcord"),
                        };
                    }
                    UpdateOutcome::Updated {
                        from_label: format!("v{current}"),
                        to_label: format!("v{latest}"),
                        method: "pip install --upgrade offcord".to_string(),
                        detail: format!("Upgraded Offcord v{current} → v{latest} in virtualenv."),
                        rebuilt_path: None,
                    }
                }
                Err(e) => {
                    warn!(error = %e, "venv pip auto-upgrade failed");
                    UpdateOutcome::Available {
                        current_version: current.to_string(),
                        latest_version: latest,
                        hint: format!("Run: {} -m pip install --upgrade offcord", py),
                    }
                }
            }
        }
        InstallKind::PipSystem => {
            match run_command(
                "pip",
                &["install", "--user", "--upgrade", "--quiet", "offcord"],
                BUILD_TIMEOUT,
            )
            .await
            {
                Ok(_) => {
                    if !verify_upgraded_binary("offcord", current).await {
                        return UpdateOutcome::Available {
                            current_version: current.to_string(),
                            latest_version: latest,
                            hint: "Run: pipx upgrade offcord  (or pip install --user --upgrade offcord)"
                                .to_string(),
                        };
                    }
                    UpdateOutcome::Updated {
                        from_label: format!("v{current}"),
                        to_label: format!("v{latest}"),
                        method: "pip install --user --upgrade offcord".to_string(),
                        detail: format!("Upgraded Offcord v{current} → v{latest} via pip."),
                        rebuilt_path: None,
                    }
                }
                Err(e) => {
                    let hint = if e.contains("externally-managed-environment") {
                        "Run: pip install --user --break-system-packages --upgrade offcord  (or use pipx upgrade offcord)"
                    } else {
                        "Run: pipx upgrade offcord  (or pip install --user --upgrade offcord)"
                    };
                    warn!(error = %e, "pip auto-upgrade skipped");
                    UpdateOutcome::Available {
                        current_version: current.to_string(),
                        latest_version: latest,
                        hint: hint.to_string(),
                    }
                }
            }
        }
        InstallKind::GitCheckout(_) => unreachable!(),
    }
}

async fn fetch_pypi_json() -> Result<String, String> {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let url = format!("{PYPI_JSON_URL}?t={ts}");
    if let Ok(out) = run_command(
        "curl",
        &[
            "-fsSL",
            "--max-time",
            "6",
            "-H",
            "Cache-Control: no-cache",
            &url,
        ],
        HTTP_TIMEOUT,
    )
    .await
    {
        return Ok(out);
    }

    let script = format!(
        "import urllib.request; r=urllib.request.Request('{url}', headers={{'Cache-Control':'no-cache'}}); print(urllib.request.urlopen(r, timeout=6).read().decode())"
    );
    run_command("python3", &["-c", &script], HTTP_TIMEOUT).await
}

/// Check GitHub (`origin`) for new commits, fast-forward pull if clean, and rebuild
/// the release binary without touching stdout/stderr (safe inside the TUI).
async fn check_and_update_git(repo_dir: &Path) -> UpdateOutcome {
    // Refuse to overwrite uncommitted tracked changes (untracked files like archives are ignored).
    let status = match run_git(repo_dir, &["status", "--porcelain", "--untracked-files=no"]).await {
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
    if run_git(repo_dir, &["remote", "get-url", "origin"])
        .await
        .is_err()
    {
        return UpdateOutcome::Skipped {
            reason: "no 'origin' git remote configured".to_string(),
        };
    }

    let branch = match run_git(repo_dir, &["rev-parse", "--abbrev-ref", "HEAD"]).await {
        Ok(b) => b.trim().to_string(),
        Err(e) => return UpdateOutcome::Failed { error: e },
    };
    if branch.is_empty() || branch == "HEAD" {
        return UpdateOutcome::Skipped {
            reason: "detached HEAD — checkout a branch to auto-update".to_string(),
        };
    }

    let old_full = match run_git(repo_dir, &["rev-parse", "HEAD"]).await {
        Ok(s) => s.trim().to_string(),
        Err(e) => return UpdateOutcome::Failed { error: e },
    };
    let old_short = parse_short_sha(&old_full);

    // Non-blocking fetch from GitHub; fails quickly when offline.
    if let Err(e) = run_git(repo_dir, &["fetch", "--quiet", "origin", &branch]).await {
        debug!(error = %e, "auto-update fetch skipped (likely offline)");
        return UpdateOutcome::Skipped {
            reason: format!("could not reach GitHub ({e})"),
        };
    }

    let remote_ref = format!("origin/{branch}");
    let remote_full = match run_git(repo_dir, &["rev-parse", &remote_ref]).await {
        Ok(s) => s.trim().to_string(),
        Err(e) => return UpdateOutcome::Failed { error: e },
    };
    let new_short = parse_short_sha(&remote_full);

    if old_full == remote_full {
        return UpdateOutcome::UpToDate {
            detail: format!("v{APP_VERSION} ({old_short})"),
        };
    }

    // Only pull when `HEAD` can fast-forward cleanly to `origin/<branch>`.
    if run_git(
        repo_dir,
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
        repo_dir,
        &["rev-list", "--count", &format!("HEAD..{remote_ref}")],
    )
    .await
    .unwrap_or_else(|_| "1".to_string());
    let commits = count_str.trim().parse::<usize>().unwrap_or(1);

    info!(branch = %branch, old = %old_short, new = %new_short, commits, "pulling Offcord update from GitHub");
    if let Err(e) = run_git(repo_dir, &["pull", "--ff-only", "origin", &branch]).await {
        return UpdateOutcome::Failed {
            error: format!("git pull failed: {e}"),
        };
    }

    info!("rebuilding Offcord release binary");
    if let Err(e) = run_cargo_build_release(repo_dir).await {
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
        from_label: old_short,
        to_label: new_short,
        method: "git pull + cargo build --release".to_string(),
        detail: format!("Pulled {commits} commit(s) and rebuilt release binary."),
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
    // Never overwrite a pipx or virtualenv binary with a local git build.
    if matches!(
        classify_exe_path(&exe_canon),
        InstallKind::Pipx | InstallKind::PipVenv(_)
    ) {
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

async fn run_command(program: &str, args: &[&str], limit: Duration) -> Result<String, String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .env("PIP_DISABLE_PIP_VERSION_CHECK", "1")
        .env("NO_COLOR", "1")
        .env("LC_ALL", "C")
        .kill_on_drop(true);

    let output = timeout(limit, cmd.output())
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
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"offcord\"\n",
        )
        .unwrap();
        let exe = dir.path().join("target").join("release").join("offcord");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        assert_eq!(
            find_repo_from_exe_path(&exe),
            Some(dir.path().to_path_buf())
        );
    }

    #[test]
    fn rejects_non_offcord_or_non_target_dir() {
        let dir = tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"other\"\n",
        )
        .unwrap();
        assert!(!is_offcord_git_repo(dir.path()));
        let bin = Path::new("/usr/local/bin/offcord");
        assert_eq!(find_repo_from_exe_path(bin), None);
    }

    #[test]
    fn semver_comparison_handles_multi_digit_versions() {
        assert_eq!(compare_semver("0.1.9", "0.1.10"), Some(Ordering::Less));
        assert_eq!(compare_semver("v0.2.0", "0.1.9"), Some(Ordering::Greater));
        assert_eq!(compare_semver("0.1.1", "0.1.1"), Some(Ordering::Equal));
        assert_eq!(compare_semver("0.1.1", "0.1.2-rc1"), Some(Ordering::Less));
    }

    #[test]
    fn extracts_pypi_version_from_json() {
        let sample = r#"{"info":{"name":"offcord","version":"0.2.3"}}"#;
        assert_eq!(parse_pypi_latest_version(sample), Some("0.2.3".to_string()));
        assert_eq!(parse_pypi_latest_version("{}"), None);
    }

    #[test]
    fn classifies_pipx_and_venv_install_kinds() {
        let pipx_path = Path::new("/home/bunny/.local/share/pipx/venvs/offcord/bin/offcord");
        assert_eq!(classify_exe_path(pipx_path), InstallKind::Pipx);

        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("pyvenv.cfg"), "home = /usr/bin\n").unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let py = bin.join("python3");
        std::fs::write(&py, "").unwrap();
        let exe = bin.join("offcord");
        assert_eq!(classify_exe_path(&exe), InstallKind::PipVenv(py));
    }

    #[test]
    fn cli_version_and_restart_cooldown_guards() {
        assert!(cli_version_is_newer("offcord 0.1.9\n", "0.1.8"));
        assert!(!cli_version_is_newer("offcord 0.1.8\n", "0.1.8"));
        assert!(!cli_version_is_newer("offcord 0.1.7\n", "0.1.8"));
        assert!(is_recent_restart_ts("1000", 1050, 180));
        assert!(!is_recent_restart_ts("1000", 1200, 180));
        assert!(!is_recent_restart_ts("bad", 1200, 180));
    }
}
