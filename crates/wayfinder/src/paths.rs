//! Where user-scoped state lives: the home directory every command derives
//! its user-level paths from.
//!
//! Windows does not set `HOME`, so a home lookup that reads only `HOME`
//! silently resolves to `.` and `install --global` writes the user config
//! into whatever directory the command happened to run in. One chain serves
//! both worlds; first match wins.

use std::ffi::OsString;
use std::path::PathBuf;

/// The user's home directory, or `.` when no known variable resolves.
///
/// First wins: `HOME` (the POSIX convention and the override the tests pin),
/// then `USERPROFILE`, then the `HOMEDRIVE`+`HOMEPATH` pair Windows still
/// exposes for legacy software.
pub fn home_directory() -> PathBuf {
    home_directory_from(|name| std::env::var_os(name))
}

/// The same chain over an injected environment reader, so a test can walk
/// every tier without mutating the process environment (unsafe under
/// edition 2024, and racy across parallel tests besides).
/// @param env - reads one variable name
pub fn home_directory_from(env: impl Fn(&str) -> Option<OsString>) -> PathBuf {
    for name in ["HOME", "USERPROFILE"] {
        if let Some(path) = env(name).filter(|value| !value.as_os_str().is_empty()) {
            return PathBuf::from(path);
        }
    }
    // Windows splits the home across two variables ("C:" and "\Users\name").
    // They join byte-wise rather than through `Path::join`: a drive-letter
    // base like `C:` is drive-relative, and join drops the separator that
    // would make the result absolute. The variable names are platform-neutral,
    // so this tier stays testable on every host.
    if let (Some(drive), Some(dir)) = (
        env("HOMEDRIVE").filter(|value| !value.as_os_str().is_empty()),
        env("HOMEPATH").filter(|value| !value.as_os_str().is_empty()),
    ) {
        let mut bytes = Vec::from(drive.as_encoded_bytes());
        if !matches!(dir.as_encoded_bytes().first(), Some(b'\\' | b'/')) {
            bytes.push(b'\\');
        }
        bytes.extend_from_slice(dir.as_encoded_bytes());
        // SAFETY: both inputs come from `var_os`, so each is a valid encoded
        // OsStr (WTF-8 on Windows, UTF-8 elsewhere), and a character boundary
        // ends the first — the concatenation of two valid encodings is valid.
        return PathBuf::from(unsafe { OsString::from_encoded_bytes_unchecked(bytes) });
    }
    PathBuf::from(".")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// A reader over a fixed map, standing in for the process environment.
    fn env_with(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let map: HashMap<&str, OsString> = pairs
            .iter()
            .map(|(name, value)| (*name, OsString::from(*value)))
            .collect();
        move |name| map.get(name).cloned()
    }

    #[test]
    fn home_wins_over_the_windows_variables() {
        assert_eq!(
            home_directory_from(env_with(&[
                ("HOME", "/home/dev"),
                ("USERPROFILE", r"C:\Users\dev"),
                ("HOMEDRIVE", "C:"),
                ("HOMEPATH", r"\Users\dev"),
            ])),
            PathBuf::from("/home/dev")
        );
    }

    #[test]
    fn userprofile_answers_when_home_is_absent_or_empty() {
        assert_eq!(
            home_directory_from(env_with(&[("USERPROFILE", r"C:\Users\dev")])),
            PathBuf::from(r"C:\Users\dev")
        );
        // An empty HOME is the old "unset" signal, not a home of its own.
        assert_eq!(
            home_directory_from(env_with(&[("HOME", ""), ("USERPROFILE", "/fallback")])),
            PathBuf::from("/fallback")
        );
    }

    #[test]
    fn the_drive_and_path_pair_joins_into_one_home() {
        assert_eq!(
            home_directory_from(env_with(&[
                ("HOMEDRIVE", "C:"),
                ("HOMEPATH", r"\Users\dev")
            ])),
            PathBuf::from(r"C:\Users\dev")
        );
        // A HOMEPATH missing its leading separator still lands under the drive.
        assert_eq!(
            home_directory_from(env_with(&[("HOMEDRIVE", "C:"), ("HOMEPATH", r"Users\dev")])),
            PathBuf::from(r"C:\Users\dev")
        );
    }

    #[test]
    fn nothing_resolves_to_the_current_directory() {
        assert_eq!(home_directory_from(env_with(&[])), PathBuf::from("."));
        // A half-set pair is not a home.
        assert_eq!(
            home_directory_from(env_with(&[("HOMEDRIVE", "C:")])),
            PathBuf::from(".")
        );
    }
}
