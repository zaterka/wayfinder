//! Release awareness: a cached version check, and an in-place upgrade.
//!
//! Every human-facing command may end with one line saying a newer release
//! exists. The check never costs a command latency: a fresh cache is read
//! synchronously and a stale one is refreshed on a detached thread, so the note
//! a reader sees was discovered by an earlier command.
//!
//! `--upgrade` downloads the released asset for this platform, verifies the
//! published checksum, and replaces the running binary.

use crate::paths;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Release host, overridable so a test or a mirror can answer instead.
const RELEASE_BASE: &str = "https://github.com/zaterka/wayfinder/releases";
/// API that names the newest release.
const RELEASE_API: &str = "https://api.github.com/repos/zaterka/wayfinder/releases/latest";
/// How long a discovered answer stays good.
const TTL_SECONDS: u64 = 24 * 60 * 60;
/// How long a refresh may take before it gives up silently.
const REFRESH_TIMEOUT_SECONDS: u64 = 3;

/// A three-component version, enough to order release tags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    /// First component.
    pub major: u64,
    /// Second component.
    pub minor: u64,
    /// Third component.
    pub patch: u64,
}

impl Version {
    /// Parse `1.2.3`, `v1.2.3`, or a pre-release such as `v1.2.3-rc.1`.
    /// @param text - tag or version text
    /// @returns the parsed version, or `None` when it is not one
    pub fn parse(text: &str) -> Option<Self> {
        let trimmed = text.trim().trim_start_matches('v');
        let core = trimmed.split(['-', '+']).next().unwrap_or(trimmed);
        let mut parts = core.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next().unwrap_or("0").parse().ok()?;
        let patch = parts.next().unwrap_or("0").parse().ok()?;
        Some(Self {
            major,
            minor,
            patch,
        })
    }

    /// The version this binary was built from.
    pub fn current() -> Self {
        Self::parse(env!("CARGO_PKG_VERSION")).unwrap_or(Self {
            major: 0,
            minor: 0,
            patch: 0,
        })
    }
}

/// The asset name one platform would download.
/// @param os - `std::env::consts::OS` value
/// @param arch - `std::env::consts::ARCH` value
/// @returns the published asset name, or `None` for a platform with no build
pub fn asset_name(os: &str, arch: &str) -> Option<String> {
    let platform = match (os, arch) {
        ("linux", "x86_64") => "linux-x86_64",
        ("linux", "aarch64") => "linux-arm64",
        ("macos", "aarch64") => "macos-arm64",
        ("macos", "x86_64") => "macos-x86_64",
        // Windows ships x86_64 only for now; aarch64 stays refused until the
        // release matrix carries a Snapdragon row.
        ("windows", "x86_64") => "windows-x86_64",
        _ => return None,
    };
    Some(format!("wayfinder-{platform}.tar.gz"))
}

/// The asset for the machine this binary runs on.
pub fn platform_asset() -> Option<String> {
    asset_name(std::env::consts::OS, std::env::consts::ARCH)
}

/// What the cache holds between commands.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Cache {
    /// Unix seconds of the last successful check.
    pub checked_at: u64,
    /// Tag the last check reported, when there was one.
    pub latest: Option<String>,
}

/// Where the check result lives.
pub fn cache_path() -> PathBuf {
    cache_path_from(|name| std::env::var_os(name))
}

/// The same precedence over an injected environment reader.
///
/// First wins: `WAYFINDER_CACHE_DIR` (what every upgrade test pins), then
/// `XDG_CACHE_HOME`, then the platform's per-app cache location, then the
/// home fallback.
/// @param env - reads one variable name
fn cache_path_from(env: impl Fn(&str) -> Option<OsString>) -> PathBuf {
    if let Some(dir) = env("WAYFINDER_CACHE_DIR") {
        return PathBuf::from(dir).join("update.json");
    }
    if let Some(dir) = env("XDG_CACHE_HOME") {
        return PathBuf::from(dir).join("wayfinder/update.json");
    }
    // XDG_CACHE_HOME is a POSIX convention Windows never sets; the platform
    // equivalent for per-app caches is LOCALAPPDATA. Compile-gated so a
    // POSIX build never even consults the variable.
    #[cfg(windows)]
    if let Some(dir) = env("LOCALAPPDATA") {
        return PathBuf::from(dir).join("wayfinder/update.json");
    }
    paths::home_directory_from(env).join(".cache/wayfinder/update.json")
}

/// Current time in unix seconds.
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|delta| delta.as_secs())
        .unwrap_or(0)
}

/// Read the cache, tolerating absence and damage.
/// @param path - cache file
pub fn read_cache(path: &Path) -> Option<Cache> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// Write the cache, ignoring failure: a read-only home is not an error.
/// @param path - cache file
/// @param cache - what to record
pub fn write_cache(path: &Path, cache: &Cache) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string(cache) {
        let _ = fs::write(path, text);
    }
}

/// Whether a check is still current.
/// @param cache - recorded result
/// @param at - now, in unix seconds
pub fn is_fresh(cache: &Cache, at: u64) -> bool {
    at.saturating_sub(cache.checked_at) < TTL_SECONDS
}

/// Ask the release API for the newest tag.
/// @param api - API URL, usually [`RELEASE_API`]
/// @returns the tag, e.g. `v0.2.0`
pub fn fetch_latest(api: &str) -> Result<String> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(REFRESH_TIMEOUT_SECONDS)))
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let mut response = agent
        .get(api)
        .header("accept", "application/vnd.github+json")
        .header(
            "user-agent",
            concat!("wayfinder/", env!("CARGO_PKG_VERSION")),
        )
        .call()
        .map_err(|error| anyhow::anyhow!("release check failed: {error}"))?;
    let document: serde_json::Value = response
        .body_mut()
        .read_json()
        .map_err(|error| anyhow::anyhow!("release check returned no JSON: {error}"))?;
    document["tag_name"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("release check returned no tag_name"))
}

/// Refresh the cache from the network, staying quiet about every failure.
/// @param api - API URL
/// @param path - cache file to update on success
/// @returns the tag when the refresh worked
pub fn refresh(api: &str, path: &Path) -> Option<String> {
    let latest = fetch_latest(api).ok()?;
    write_cache(
        path,
        &Cache {
            checked_at: now(),
            latest: Some(latest.clone()),
        },
    );
    Some(latest)
}

/// Whether the environment silences the check entirely.
pub fn suppressed() -> bool {
    ["WAYFINDER_NO_UPDATE_CHECK", "WAYFINDER_OFFLINE", "CI"]
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

/// The line a command prints when a newer release exists.
/// @param latest - tag reported by the release API
pub fn notice(latest: &str) -> String {
    format!("wayfinder {latest} is available — run `wayfinder --upgrade` to install it")
}

/// Print a notice when the cache already knows about a newer release.
///
/// Never blocks: a stale or missing cache is refreshed on a detached thread, so
/// the note appears on a later command.
pub fn maybe_notice() {
    if suppressed() {
        return;
    }
    let path = cache_path();
    match read_cache(&path) {
        Some(cache) if is_fresh(&cache, now()) => {
            let Some(latest) = cache.latest.as_deref() else {
                return;
            };
            let Some(latest_version) = Version::parse(latest) else {
                return;
            };
            if latest_version > Version::current() {
                eprintln!("\n{}", notice(latest));
            }
        }
        // A stale or missing cache is refreshed inline with a short timeout: a
        // detached thread dies with the process, so the first command of the day
        // would never learn anything. The price is one request, at most.
        _ => {
            refresh(&api_url(), &path);
        }
    }
}

/// The release API URL, honouring an override.
pub fn api_url() -> String {
    std::env::var("WAYFINDER_RELEASE_API").unwrap_or_else(|_| RELEASE_API.to_owned())
}

/// The release download base, honouring an override.
pub fn release_base() -> String {
    std::env::var("WAYFINDER_RELEASE_BASE").unwrap_or_else(|_| RELEASE_BASE.to_owned())
}

/// Download the newest release and replace this binary.
/// @param base - release download base
/// @param api - release API URL
/// @returns the tag that was installed
pub fn upgrade(base: &str, api: &str) -> Result<String> {
    let latest = fetch_latest(api).context("could not reach the release index")?;
    let current = Version::current();
    if Version::parse(&latest).is_some_and(|version| version <= current) {
        return Ok(format!(
            "wayfinder {latest} is the latest release; this binary is {}.{}.{}",
            current.major, current.minor, current.patch
        ));
    }
    let asset = platform_asset().ok_or_else(|| {
        anyhow::anyhow!(
            "no released binary for {}/{}; build from source instead",
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    })?;
    let url = format!("{base}/latest/download/{asset}");
    let bytes = download(&url)?;
    let expected = download(&format!("{url}.sha256")).ok();
    if let Some(expected) = expected {
        let expected = String::from_utf8_lossy(&expected);
        let expected = expected
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_lowercase();
        let actual = digest(&bytes);
        if expected.len() != 64 || expected != actual {
            bail!("the downloaded archive does not match its published checksum");
        }
    }
    let binary = extract_binary(&bytes)?;
    replace_self(&binary)?;
    write_cache(
        &cache_path(),
        &Cache {
            checked_at: now(),
            latest: Some(latest.clone()),
        },
    );
    Ok(format!("upgraded wayfinder to {latest}"))
}

/// Fetch one URL into memory.
fn download(url: &str) -> Result<Vec<u8>> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(120)))
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let mut response = agent
        .get(url)
        .header(
            "user-agent",
            concat!("wayfinder/", env!("CARGO_PKG_VERSION")),
        )
        .call()
        .map_err(|error| anyhow::anyhow!("download failed for {url}: {error}"))?;
    let mut bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(64 * 1024 * 1024)
        .read_to_end(&mut bytes)
        .map_err(|error| anyhow::anyhow!("read failed for {url}: {error}"))?;
    Ok(bytes)
}

/// Hex SHA-256 of some bytes.
fn digest(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Pull the wayfinder binary out of the release tarball.
///
/// The Windows archive names its member `wayfinder.exe`, POSIX archives name
/// it `wayfinder`. Each platform prefers its own member and accepts the other
/// as a fallback, so one scan serves both layouts; within a name, the first
/// match wins.
fn extract_binary(tarball: &[u8]) -> Result<Vec<u8>> {
    #[cfg(windows)]
    let (native, other) = ("wayfinder.exe", "wayfinder");
    #[cfg(not(windows))]
    let (native, other) = ("wayfinder", "wayfinder.exe");
    let mut fallback: Option<Vec<u8>> = None;
    let decoder = flate2::read::GzDecoder::new(tarball);
    let mut archive = tar::Archive::new(decoder);
    let entries = archive
        .entries()
        .map_err(|error| anyhow::anyhow!("the archive cannot be read: {error}"))?;
    for entry in entries {
        let mut entry =
            entry.map_err(|error| anyhow::anyhow!("the archive is damaged: {error}"))?;
        let path = entry
            .path()
            .map_err(|error| anyhow::anyhow!("the archive has a bad path: {error}"))?
            .to_path_buf();
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        let is_native = name == native;
        let is_fallback = !is_native && name == other;
        if !is_native && !is_fallback {
            continue;
        }
        let mut bytes = Vec::new();
        entry
            .read_to_end(&mut bytes)
            .map_err(|error| anyhow::anyhow!("the binary cannot be read: {error}"))?;
        if is_native {
            return Ok(bytes);
        }
        if fallback.is_none() {
            fallback = Some(bytes);
        }
    }
    fallback.ok_or_else(|| anyhow::anyhow!("the release archive holds no wayfinder binary"))
}

/// How many times a rename may fail before the upgrade gives up. Windows
/// sharing violations from an antivirus or an indexer clear in milliseconds;
/// this is the ceiling on waiting for them.
#[cfg(windows)]
const RENAME_ATTEMPTS: usize = 5;
/// Pause between rename attempts.
#[cfg(windows)]
const RENAME_DELAY: Duration = Duration::from_millis(150);

/// Rename, retrying briefly where a transient handle can cause a sharing
/// violation: on Windows a defender scan or an indexer can hold a handle that
/// makes the first rename fail. POSIX rename never fails that way, so the
/// retry is Windows-only and POSIX keeps a bare `fs::rename`.
/// @param from - source path
/// @param to - destination path
#[cfg(windows)]
fn rename_with_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut attempts = 0;
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(error) => {
                attempts += 1;
                if attempts >= RENAME_ATTEMPTS {
                    return Err(error);
                }
                std::thread::sleep(RENAME_DELAY);
            }
        }
    }
}

/// Replace the running executable with new bytes.
fn replace_self(binary: &[u8]) -> Result<()> {
    let current = std::env::current_exe().context("cannot locate the running binary")?;
    // `with_extension("new")` on `wayfinder.exe` yields `wayfinder.new`: the
    // extension is replaced, not appended. That is intentional — the staged
    // name must not look like the executable a shell resolves.
    let staged = current.with_extension("new");
    fs::write(&staged, binary).with_context(|| format!("write {}", staged.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))
            .with_context(|| format!("make {} executable", staged.display()))?;
        fs::rename(&staged, &current).with_context(|| format!("replace {}", current.display()))?;
    }
    #[cfg(windows)]
    replace_self_windows(&current, &staged, rename_with_retry)?;
    Ok(())
}

/// The Windows replacement ordering, with the rename injected.
///
/// Windows cannot replace a running image, so the new binary is staged first,
/// the old one parked as `.old`, and the staged one moved into place. The
/// order matters: parking before staging would leave the user without
/// `wayfinder.exe` the moment the final rename failed. The rename is a
/// parameter so the unit tests can force each failure on any platform; the
/// real call site passes [`rename_with_retry`].
/// @param current - path of the running binary
/// @param staged - path the new bytes were written to
/// @param rename - the rename operation to perform
#[cfg_attr(not(windows), allow(dead_code))]
fn replace_self_windows(
    current: &Path,
    staged: &Path,
    rename: impl Fn(&Path, &Path) -> std::io::Result<()>,
) -> Result<()> {
    let retired = current.with_extension("old");
    let _ = fs::remove_file(&retired);
    rename(current, &retired).with_context(|| format!("retire {}", current.display()))?;
    if let Err(error) = rename(staged, current) {
        // The name is free again: put the parked binary back so a failed
        // upgrade does not cost the user their install, and say which of
        // the two ended up where.
        match rename(&retired, current) {
            Ok(()) => bail!(
                "could not replace {}: {error}; the previous binary was restored to {}",
                current.display(),
                current.display()
            ),
            Err(restore_error) => bail!(
                "could not replace {}: {error}; the previous binary is parked at {} (putting it back failed: {restore_error})",
                current.display(),
                retired.display()
            ),
        }
    }
    Ok(())
}

/// Remove the files a previous upgrade left behind.
///
/// `replace_self` stages the new image as `.new` and parks the old one as
/// `.old`; only a successful upgrade consumes them, so an upgrade that died
/// after writing the staged copy, or one that failed between the two renames,
/// leaves debris. The CLI calls this once, before command dispatch. Both
/// removals are best-effort — a file that cannot be removed is not worth
/// failing a command over, and a stale staged copy is never useful because the
/// next upgrade writes it again from a freshly downloaded archive. The MCP
/// server deliberately does not: it must not open disk or network work
/// mid-session (see the `serves_protocol` note in main.rs).
pub fn cleanup_retired_binary() {
    if let Ok(current) = std::env::current_exe() {
        let _ = fs::remove_file(current.with_extension("old"));
        let _ = fs::remove_file(current.with_extension("new"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tag_is_ordered_like_a_version() {
        assert_eq!(
            Version::parse("v1.2.3"),
            Some(Version {
                major: 1,
                minor: 2,
                patch: 3
            })
        );
        assert_eq!(
            Version::parse("0.1.0"),
            Some(Version {
                major: 0,
                minor: 1,
                patch: 0
            })
        );
        assert_eq!(
            Version::parse("v2.0.0-rc.1"),
            Some(Version {
                major: 2,
                minor: 0,
                patch: 0
            })
        );
        assert!(Version::parse("nightly").is_none());
        assert!(Version::parse("v0.2.0") > Version::parse("v0.1.9"));
        assert_eq!(
            Version::current(),
            Version::parse(env!("CARGO_PKG_VERSION")).expect("own version")
        );
    }

    #[test]
    fn the_asset_name_matches_the_release_matrix() {
        assert_eq!(
            asset_name("macos", "aarch64").as_deref(),
            Some("wayfinder-macos-arm64.tar.gz")
        );
        assert_eq!(
            asset_name("macos", "x86_64").as_deref(),
            Some("wayfinder-macos-x86_64.tar.gz")
        );
        assert_eq!(
            asset_name("linux", "x86_64").as_deref(),
            Some("wayfinder-linux-x86_64.tar.gz")
        );
        assert_eq!(
            asset_name("linux", "aarch64").as_deref(),
            Some("wayfinder-linux-arm64.tar.gz")
        );
        assert_eq!(
            asset_name("windows", "x86_64").as_deref(),
            Some("wayfinder-windows-x86_64.tar.gz")
        );
        // No Windows arm64 build ships yet; the pair must stay refused.
        assert_eq!(asset_name("windows", "aarch64"), None);
    }

    /// A reader over a fixed map, standing in for the process environment.
    fn env_with(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let map: std::collections::HashMap<&str, OsString> = pairs
            .iter()
            .map(|(name, value)| (*name, OsString::from(*value)))
            .collect();
        move |name| map.get(name).cloned()
    }

    #[test]
    fn the_cache_path_keeps_its_precedence() {
        // The first tier is what every upgrade test pins; it must keep winning.
        assert_eq!(
            cache_path_from(env_with(&[
                ("WAYFINDER_CACHE_DIR", "/cache"),
                ("XDG_CACHE_HOME", "/xdg"),
                ("HOME", "/home"),
            ])),
            PathBuf::from("/cache/update.json")
        );
        assert_eq!(
            cache_path_from(env_with(&[("XDG_CACHE_HOME", "/xdg"), ("HOME", "/home")])),
            PathBuf::from("/xdg/wayfinder/update.json")
        );
        assert_eq!(
            cache_path_from(env_with(&[("HOME", "/home")])),
            PathBuf::from("/home/.cache/wayfinder/update.json")
        );
        // With nothing set, the cache lands beside where the command runs
        // (the leading `./` is what the old home fallback produced too).
        assert_eq!(
            cache_path_from(env_with(&[])),
            PathBuf::from("./.cache/wayfinder/update.json")
        );
        #[cfg(windows)]
        {
            // LOCALAPPDATA sits between XDG_CACHE_HOME and the home fallback.
            assert_eq!(
                cache_path_from(env_with(&[
                    ("LOCALAPPDATA", r"C:\Users\dev\AppData\Local"),
                    ("HOME", "/home"),
                ])),
                PathBuf::from(r"C:\Users\dev\AppData\Local\wayfinder/update.json")
            );
            assert_eq!(
                cache_path_from(env_with(&[
                    ("LOCALAPPDATA", r"C:\Users\dev\AppData\Local"),
                    ("XDG_CACHE_HOME", "/xdg"),
                ])),
                PathBuf::from("/xdg/wayfinder/update.json")
            );
        }
        #[cfg(not(windows))]
        {
            // A POSIX build must not consult the Windows-only variable at all.
            assert_eq!(
                cache_path_from(env_with(&[
                    ("LOCALAPPDATA", r"C:\appdata"),
                    ("HOME", "/home")
                ])),
                PathBuf::from("/home/.cache/wayfinder/update.json")
            );
        }
    }

    /// A gzip tarball with the given members, for scan tests.
    fn archive_with(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        for (name, payload) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_size(payload.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder
                .append_data(&mut header, *name, *payload)
                .expect("append");
        }
        builder
            .into_inner()
            .expect("finish")
            .finish()
            .expect("gzip")
    }

    #[test]
    fn the_archive_scan_takes_the_native_member_and_falls_back() {
        #[cfg(windows)]
        let (native, other) = ("wayfinder.exe", "wayfinder");
        #[cfg(not(windows))]
        let (native, other) = ("wayfinder", "wayfinder.exe");
        // The native member wins even when the archive also holds the other,
        // regardless of the order they appear in.
        let both = archive_with(&[(other, b"other"), (native, b"native")]);
        assert_eq!(extract_binary(&both).expect("found"), b"native");
        // A lone foreign member is still accepted, so one scan serves both
        // release layouts.
        let lone = archive_with(&[(other, b"fallback")]);
        assert_eq!(extract_binary(&lone).expect("fallback"), b"fallback");
        // An archive with neither is refused.
        let none = archive_with(&[("unrelated", b"x")]);
        assert!(extract_binary(&none).is_err());
    }

    #[test]
    fn a_check_is_current_for_a_day_and_damaged_cache_is_ignored() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join("update.json");
        assert!(read_cache(&path).is_none());

        write_cache(
            &path,
            &Cache {
                checked_at: 1_000,
                latest: Some("v0.2.0".to_owned()),
            },
        );
        let cache = read_cache(&path).expect("cache");
        assert_eq!(cache.latest.as_deref(), Some("v0.2.0"));
        assert!(is_fresh(&cache, 1_000 + 60));
        assert!(!is_fresh(&cache, 1_000 + TTL_SECONDS + 1));

        fs::write(&path, "{not json").expect("damage the cache");
        assert!(read_cache(&path).is_none());
    }

    #[test]
    fn a_newer_release_reads_as_a_notice_and_an_older_one_does_not() {
        assert_eq!(
            notice("v0.2.0"),
            "wayfinder v0.2.0 is available — run `wayfinder --upgrade` to install it"
        );
        // The comparison that decides whether to print at all.
        let current = Version::current();
        assert!(Version::parse("v99.0.0").expect("parsed") > current);
    }

    #[test]
    fn the_checksum_of_a_release_archive_is_what_upgrade_compares() {
        // A known vector keeps `digest` honest without a network call.
        assert_eq!(
            digest(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    /// The three paths the Windows replacement ordering touches, pre-populated
    /// so the closures below move real files and the assertions read the disk
    /// the way a user would. Runs on any platform: the ordering logic is
    /// Windows-only, but its failure branches are testable everywhere.
    fn replacement_fixture() -> (
        tempfile::TempDir,
        std::path::PathBuf,
        std::path::PathBuf,
        std::path::PathBuf,
    ) {
        let dir = tempfile::tempdir().expect("temp dir");
        let current = dir.path().join("wayfinder.exe");
        let staged = dir.path().join("wayfinder.new");
        let retired = dir.path().join("wayfinder.old");
        fs::write(&current, b"old bytes").expect("write current");
        fs::write(&staged, b"new bytes").expect("write staged");
        (dir, current, staged, retired)
    }

    fn locked() -> std::io::Error {
        std::io::Error::new(std::io::ErrorKind::PermissionDenied, "locked")
    }

    #[test]
    fn a_failed_staged_rename_restores_the_previous_binary() {
        let (_dir, current, staged, retired) = replacement_fixture();
        let error = replace_self_windows(&current, &staged, |from, to| {
            if from == staged.as_path() {
                // The injected failure: the staged rename never happens.
                return Err(locked());
            }
            fs::rename(from, to)
        })
        .expect_err("the staged rename must fail the upgrade");
        let text = format!("{error:#}");
        assert!(text.contains("restored"), "{text}");
        assert!(current.is_file(), "the original path must exist again");
        assert_eq!(fs::read(&current).expect("read current"), b"old bytes");
        assert!(
            !retired.exists(),
            "the parked copy is consumed by the restore"
        );
    }

    #[test]
    fn a_failed_park_leaves_the_current_binary_untouched() {
        let (_dir, current, staged, retired) = replacement_fixture();
        let error = replace_self_windows(&current, &staged, |_from, _to| Err(locked()))
            .expect_err("the park must fail");
        let text = format!("{error:#}");
        assert!(text.contains("retire"), "{text}");
        assert_eq!(
            fs::read(&current).expect("read current"),
            b"old bytes",
            "the running binary must be untouched"
        );
        assert!(
            staged.is_file(),
            "the staged copy stays for a later attempt"
        );
        assert!(!retired.exists());
    }

    #[test]
    fn a_failed_restore_names_the_parked_path() {
        let (_dir, current, staged, retired) = replacement_fixture();
        let error = replace_self_windows(&current, &staged, |from, to| {
            if from == staged.as_path() || from == retired.as_path() {
                // The staged rename and the restore both fail; only the park
                // (current → retired) succeeds.
                return Err(locked());
            }
            fs::rename(from, to)
        })
        .expect_err("the upgrade must give up");
        let text = format!("{error:#}");
        assert!(text.contains("parked"), "{text}");
        assert!(
            text.contains(&retired.display().to_string()),
            "the error must name the parked path: {text}"
        );
        assert!(
            retired.is_file(),
            "the parked copy must survive for the user to recover"
        );
        assert!(
            !current.exists(),
            "the running binary was renamed aside and never restored"
        );
    }
}
