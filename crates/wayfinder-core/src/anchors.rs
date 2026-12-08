//! Anchor verification: does the file a page cites still say what the page
//! claims it said?

use crate::error::Result;
use crate::page::{Anchor, Page, hex16};
use sha2::{Digest, Sha256};
use std::path::{Component, Path};

/// Verdict for one anchor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnchorState {
    /// The file's bytes still hash to the recorded digest.
    Fresh,
    /// The file exists and differs from the recorded digest.
    Changed,
    /// The file is gone.
    Missing,
    /// The anchor names no digest, so nothing can be verified.
    Unverified,
}

impl AnchorState {
    /// Lowercase spelling used by the CLI and the graph.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fresh => "fresh",
            Self::Changed => "changed",
            Self::Missing => "missing",
            Self::Unverified => "unverified",
        }
    }
}

/// One anchor and the verdict it earned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnchorVerdict {
    /// The declared anchor.
    pub anchor: Anchor,
    /// What the filesystem says about it.
    pub state: AnchorState,
    /// Extra context, e.g. the digest that is there now.
    pub detail: Option<String>,
}

/// Check of one page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckReport {
    /// Page id.
    pub id: String,
    /// Page title.
    pub title: String,
    /// Page revision the check ran against.
    pub rev: String,
    /// One verdict per declared anchor, in declaration order.
    pub verdicts: Vec<AnchorVerdict>,
    /// Whether every anchor is `fresh`.
    pub all_fresh: bool,
}

impl CheckReport {
    /// Number of anchors that changed or went missing.
    pub fn drifted(&self) -> usize {
        self.verdicts
            .iter()
            .filter(|v| matches!(v.state, AnchorState::Changed | AnchorState::Missing))
            .count()
    }
}

/// Parse one `--anchor` argument into an anchor with a filled-in digest when
/// the file is present.
/// @param root - directory relative anchors resolve against
/// @param spec - `path`, `path:line`, or `path@<16 hex>`
/// @returns the anchor, with `sha` set from the file when it exists
pub fn anchor_spec(root: &Path, spec: &str) -> Anchor {
    let mut anchor = Anchor::parse(spec);
    anchor.path = rebase_to_root(root, &anchor.path);
    if anchor.sha.is_none() {
        // Record the digest over line-ending-folded bytes: a pool saved on a
        // CRLF checkout must verify on an LF clone's first comparison, and a
        // file with no CRLF hashes identically either way, so every existing
        // POSIX pool stays valid.
        anchor.sha = normalized_file_digest(root, &anchor.path);
    }
    anchor
}

/// Rebase an absolute anchor path against the pool root: inside the root it
/// becomes root-relative with POSIX separators, so one pool serves every
/// machine; outside the root it is kept as it stands and verification
/// reports it. Relative paths pass through unchanged.
///
/// So does a path whose root-relative form still contains `..`: the strip is
/// lexical, so `/proj/../etc/passwd` would store `../etc/passwd` and resolve
/// to some other machine's file. Keeping the absolute path costs nothing — it
/// still digests and still verifies — and it says what the caller named.
/// @param root - directory relative anchors resolve against
/// @param path - the anchor path, already separator-normalized
pub(crate) fn rebase_to_root(root: &Path, path: &str) -> String {
    let candidate = Path::new(path);
    if !candidate.is_absolute() {
        return path.to_owned();
    }
    if let Some(stripped) = inside_root(candidate, root) {
        return stripped;
    }
    // The root was canonicalized but the caller's path may not be (a symlink
    // or a case difference), so compare the resolved forms before giving up.
    let Ok(canonical) = candidate.canonicalize() else {
        return path.to_owned();
    };
    if let Some(stripped) = inside_root(&canonical, root) {
        return stripped;
    }
    if let Ok(root_canonical) = root.canonicalize()
        && let Some(stripped) = inside_root(&canonical, &root_canonical)
    {
        return stripped;
    }
    path.to_owned()
}

/// The path relative to `root` when it lies inside it, rendered with `/`
/// separators — the shape anchors store. A stripped path that still carries a
/// `..` component does not lie inside it: what it names depends on how the
/// operating system resolves the climb, so it is not a form the pool can pin
/// to one file across machines.
/// @param path - the candidate path
/// @param root - the directory it would be relative to
fn inside_root(path: &Path, root: &Path) -> Option<String> {
    let stripped = path.strip_prefix(root).ok()?;
    let text = stripped.to_string_lossy().replace('\\', "/");
    let climbs_out = Path::new(&text)
        .components()
        .any(|component| matches!(component, Component::ParentDir));
    (!text.is_empty() && !climbs_out).then_some(text)
}

/// Digest of one file's raw bytes, relative to `root`, when it can be read:
/// verification's first comparison, kept raw so a pool whose digest predates
/// the fold still matches byte for byte.
/// @param root - directory the path resolves against
/// @param path - repository-relative path
/// @returns sixteen hex characters, or `None` when the file cannot be read
pub fn file_digest(root: &Path, path: &str) -> Option<String> {
    let bytes = std::fs::read(root.join(path)).ok()?;
    Some(digest_of(&bytes))
}

/// Digest of some bytes, as anchors record it.
/// @param bytes - file content
/// @returns sixteen hex characters
pub fn digest_of(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex16(&hasher.finalize())
}

/// Digest of one file's bytes with Windows line endings folded away: the
/// digest a save records, and the verification fallback for pools recorded
/// before saves folded.
/// @param root - directory the path resolves against
/// @param path - repository-relative path
/// @returns sixteen hex characters, or `None` when the file cannot be read
fn normalized_file_digest(root: &Path, path: &str) -> Option<String> {
    let bytes = std::fs::read(root.join(path)).ok()?;
    Some(digest_of(&fold_line_endings(&bytes)))
}

/// Fold CRLF to LF, the normalization git's `autocrlf` applies on the way in.
///
/// A lone CR is content, not a line ending: dropping it would give `"a\rb"`
/// and `"ab"` the same digest, and an edit that only removes a stray CR would
/// read `fresh`. So a file carrying a lone CR is hashed byte-exactly.
/// @param bytes - the file content
fn fold_line_endings(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut rest = bytes;
    while let Some(position) = rest.iter().position(|byte| *byte == b'\r') {
        out.extend_from_slice(&rest[..position]);
        match rest.get(position + 1) {
            Some(b'\n') => {
                out.push(b'\n');
                rest = &rest[position + 2..];
            }
            // Nothing to pair with: keep the CR and carry on from the next byte.
            _ => {
                out.push(b'\r');
                rest = &rest[position + 1..];
            }
        }
    }
    out.extend_from_slice(rest);
    out
}

/// Verify every anchor of one page.
/// @param root - directory relative anchors resolve against
/// @param page - the page whose anchors are checked
/// @returns the report the CLI prints and the graph colors by
pub fn check_page(root: &Path, page: &Page) -> Result<CheckReport> {
    let mut verdicts = Vec::with_capacity(page.front.anchors.len());
    for anchor in &page.front.anchors {
        let Some(expected) = anchor.sha.as_deref() else {
            verdicts.push(AnchorVerdict {
                anchor: anchor.clone(),
                state: AnchorState::Unverified,
                detail: None,
            });
            continue;
        };
        let path = root.join(&anchor.path);
        if !path.exists() {
            verdicts.push(AnchorVerdict {
                anchor: anchor.clone(),
                state: AnchorState::Missing,
                detail: Some("the cited file is gone".to_owned()),
            });
            continue;
        }
        match file_digest(root, &anchor.path) {
            Some(current) if current == expected => verdicts.push(AnchorVerdict {
                anchor: anchor.clone(),
                state: AnchorState::Fresh,
                detail: None,
            }),
            Some(current) => {
                // A checkout with `core.autocrlf=true` reads CRLF where the
                // digest was recorded over LF bytes — saving records the
                // folded digest, and older pools recorded raw bytes. Retry
                // against the normalized bytes before calling that drift.
                match normalized_file_digest(root, &anchor.path) {
                    Some(normalized) if normalized == expected => verdicts.push(AnchorVerdict {
                        anchor: anchor.clone(),
                        state: AnchorState::Fresh,
                        detail: Some("matches modulo line endings".to_owned()),
                    }),
                    _ => verdicts.push(AnchorVerdict {
                        anchor: anchor.clone(),
                        state: AnchorState::Changed,
                        detail: Some(format!("now {current}")),
                    }),
                }
            }
            None => verdicts.push(AnchorVerdict {
                anchor: anchor.clone(),
                state: AnchorState::Missing,
                detail: Some("the cited file cannot be read".to_owned()),
            }),
        }
    }
    let all_fresh = verdicts.iter().all(|v| v.state == AnchorState::Fresh);
    Ok(CheckReport {
        id: page.id.clone(),
        title: page.front.title.clone(),
        rev: page.rev(),
        verdicts,
        all_fresh,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        AnchorState, anchor_spec, check_page, digest_of, fold_line_endings, rebase_to_root,
    };
    use crate::page::{Anchor, Frontmatter, Page};
    use std::path::Path;

    fn page_citing(path: &str, sha: String) -> Page {
        Page {
            id: "cited".to_owned(),
            front: Frontmatter {
                title: "Cited".to_owned(),
                anchors: vec![Anchor {
                    path: path.to_owned(),
                    line: None,
                    sha: Some(sha),
                }],
                ..Frontmatter::default()
            },
            body: String::new(),
        }
    }

    #[test]
    fn fold_line_endings_folds_crlf_and_leaves_a_lone_cr_alone() {
        assert_eq!(fold_line_endings(b"a\r\nb\r\n"), b"a\nb\n");
        // A lone CR is content: `"a\rb"` and `"ab"` must not share a digest.
        assert_eq!(fold_line_endings(b"a\rb"), b"a\rb");
        assert_eq!(fold_line_endings(b"a\r"), b"a\r");
        assert_eq!(fold_line_endings(b"plain\nbytes"), b"plain\nbytes");
    }

    #[test]
    fn rebase_makes_an_inside_path_relative_and_leaves_an_outside_one() {
        // A real root, so the path under it is absolute on every platform: on
        // Windows `/proj/src/x.rs` is rooted but prefix-less, `is_absolute` is
        // false there, and a literal would only test that.
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path().canonicalize().expect("root");
        assert_eq!(
            rebase_to_root(&root, &root.join("src/x.rs").to_string_lossy()),
            "src/x.rs"
        );
        // A relative anchor already names the file the way the pool stores it.
        assert_eq!(rebase_to_root(&root, "src/x.rs"), "src/x.rs");
        // Outside the root: kept as it stands for verification to report.
        let outside = directory
            .path()
            .parent()
            .expect("temp parent")
            .join("elsewhere/src/x.rs");
        let outside = outside.to_string_lossy().to_string();
        assert_eq!(rebase_to_root(&root, &outside), outside);
    }

    #[test]
    fn a_windows_shaped_anchor_rebases_on_windows_and_passes_through_elsewhere() {
        // `Path` on Windows compares case-insensitively and accepts either
        // separator, so a literal root is enough to drive the strip. On POSIX
        // the whole string is one relative component, so nothing is absolute
        // and the anchor has to come back exactly as it went in.
        let expected = if cfg!(windows) {
            "src/x.rs"
        } else {
            r"C:\proj\src\x.rs"
        };
        assert_eq!(
            rebase_to_root(Path::new(r"C:\proj"), r"C:\proj\src\x.rs"),
            expected
        );
    }

    #[test]
    fn an_absolute_anchor_that_climbs_out_of_the_root_is_kept_absolute() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path().canonicalize().expect("root");
        // Stripping this leaves `../etc/passwd`, which names some other
        // machine's file, so the absolute path is kept instead.
        let escaping = format!("{}/../etc/passwd", root.display());
        assert_eq!(rebase_to_root(&root, &escaping), escaping);
        // A `..` inside the root is kept absolute too: the strip is lexical, so
        // `sub/../x.rs` is `<root>/x.rs` only when `sub` is a real directory
        // and not a link out of the root, and the pool cannot tell.
        let interior = format!("{}/sub/../x.rs", root.display());
        assert_eq!(rebase_to_root(&root, &interior), interior);
        // The control: with no `..` in sight the same root still rebases.
        assert_eq!(
            rebase_to_root(&root, &root.join("sub/x.rs").to_string_lossy()),
            "sub/x.rs"
        );
    }

    #[test]
    fn an_absolute_anchor_inside_the_root_resolves_and_records_a_digest() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path().canonicalize().expect("root");
        std::fs::create_dir_all(root.join("src")).expect("src");
        std::fs::write(root.join("src/x.rs"), "fn x() {}\n").expect("file");
        let absolute = root.join("src/x.rs");
        let anchor = anchor_spec(&root, &absolute.to_string_lossy());
        assert_eq!(anchor.path, "src/x.rs");
        assert!(anchor.sha.is_some());
    }

    #[test]
    fn a_crlf_file_still_verifies_against_an_lf_digest() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        // The digest is recorded over the LF bytes.
        std::fs::write(root.join("x.rs"), "fn x() {}\nfn y() {}\n").expect("file");
        let lf = anchor_spec(root, "x.rs");
        let expected = lf.sha.clone().expect("lf digest");

        // The same content checked out with CRLF line endings.
        std::fs::write(root.join("x.rs"), "fn x() {}\r\nfn y() {}\r\n").expect("crlf");
        let page = Page {
            id: "cited".to_owned(),
            front: Frontmatter {
                title: "Cited".to_owned(),
                anchors: vec![Anchor {
                    path: "x.rs".to_owned(),
                    line: None,
                    sha: Some(expected),
                }],
                ..Frontmatter::default()
            },
            body: String::new(),
        };
        let report = check_page(root, &page).expect("check");
        assert_eq!(report.verdicts[0].state, AnchorState::Fresh);
        assert!(report.all_fresh);

        // A genuine edit is still drift, CRLF or not.
        std::fs::write(root.join("x.rs"), "fn x() {}\r\nfn z() {}\r\n").expect("edit");
        let report = check_page(root, &page).expect("check");
        assert_eq!(report.verdicts[0].state, AnchorState::Changed);
    }

    #[test]
    fn a_digest_recorded_from_a_crlf_file_verifies_against_an_lf_clone() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        // Saved on a checkout that wrote CRLF line endings.
        std::fs::write(root.join("x.rs"), "fn x() {}\r\nfn y() {}\r\n").expect("crlf");
        let expected = anchor_spec(root, "x.rs").sha.expect("crlf digest");

        // The same commit cloned onto a checkout that writes LF: the shared
        // pool only works if the saved digest folds line endings.
        std::fs::write(root.join("x.rs"), "fn x() {}\nfn y() {}\n").expect("lf");
        let page = page_citing("x.rs", expected);
        let report = check_page(root, &page).expect("check");
        assert_eq!(report.verdicts[0].state, AnchorState::Fresh);
        assert!(report.all_fresh);

        // A genuine edit is still drift on the LF side, too.
        std::fs::write(root.join("x.rs"), "fn x() {}\nfn z() {}\n").expect("edit");
        let report = check_page(root, &page).expect("check");
        assert_eq!(report.verdicts[0].state, AnchorState::Changed);
    }

    #[test]
    fn a_lone_cr_file_is_hashed_byte_exactly_and_still_verifies() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        // Old-Mac line ending: a lone CR with nothing to pair with.
        std::fs::write(root.join("x.txt"), "a\rb\r\n").expect("file");
        let saved = anchor_spec(root, "x.txt");
        // The recorded digest folds the CRLF and keeps the lone CR, so the file
        // is hashed byte-exactly as it stands.
        assert_eq!(saved.sha, Some(digest_of(b"a\rb\n")));

        let page = page_citing("x.txt", saved.sha.expect("digest"));
        let report = check_page(root, &page).expect("check");
        assert_eq!(report.verdicts[0].state, AnchorState::Fresh);

        // Removing the stray CR is an edit, not a line-ending difference: the
        // fold must not make these two share a verdict.
        std::fs::write(root.join("x.txt"), "ab\n").expect("lf");
        let report = check_page(root, &page).expect("check");
        assert_eq!(report.verdicts[0].state, AnchorState::Changed);

        // A genuine edit is still drift, and the CRLF in it still folds.
        std::fs::write(root.join("x.txt"), "a\rb\r\ncd\r\n").expect("edit");
        let report = check_page(root, &page).expect("check");
        assert_eq!(report.verdicts[0].state, AnchorState::Changed);
    }
}
