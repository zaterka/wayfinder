//! The page: frontmatter an agent declares, and the body a later session reads.
//!
//! The frontmatter is a closed subset of YAML — scalars, inline or block string
//! lists, and a block list of anchor maps — parsed here rather than with a
//! general YAML crate so an unknown key is reported instead of silently kept.

use crate::error::{Error, Result};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::borrow::Cow;

/// What a page is for. `pointer` ranks below the others: it names a place, not
/// a conclusion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// A verified statement about the workspace.
    Fact,
    /// A choice, with the alternatives that lost.
    Decision,
    /// A trap that cost a session once.
    Gotcha,
    /// A name and where to look, without the answer.
    Pointer,
}

impl Kind {
    /// Wire and file spelling of this kind.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fact => "fact",
            Self::Decision => "decision",
            Self::Gotcha => "gotcha",
            Self::Pointer => "pointer",
        }
    }

    /// Parse a frontmatter `kind` value.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "fact" => Some(Self::Fact),
            "decision" => Some(Self::Decision),
            "gotcha" => Some(Self::Gotcha),
            "pointer" => Some(Self::Pointer),
            _ => None,
        }
    }

    /// Whether this kind carries an answer rather than a pointer to one.
    pub fn is_substantive(self) -> bool {
        self != Self::Pointer
    }
}

/// One cited file, with the hash the file had when the page was written.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Anchor {
    /// Repository-relative path the page cites.
    pub path: String,
    /// One-based line the citation starts at, when the author named one.
    pub line: Option<u32>,
    /// Hex digest of the file at save time; absent for a hand-written anchor.
    pub sha: Option<String>,
}

impl Anchor {
    /// Parse `path`, `path:line`, or `path:line@sha` into one anchor. An
    /// empty or all-whitespace spec yields an empty path, which the
    /// frontmatter reader drops: a hand-written empty item names no file,
    /// while a non-empty spec that normalizes to nothing still resolves to
    /// `.` rather than vanish.
    pub fn parse(spec: &str) -> Self {
        let spec = spec.trim();
        if spec.is_empty() {
            return Self::default();
        }
        let (rest, sha) = match spec.rsplit_once('@') {
            Some((rest, digest))
                if digest.len() == 16 && digest.chars().all(|c| c.is_ascii_hexdigit()) =>
            {
                (rest, Some(digest.to_ascii_lowercase()))
            }
            _ => (spec, None),
        };
        match rest.rsplit_once(':') {
            Some((path, line)) if !line.is_empty() && line.chars().all(|c| c.is_ascii_digit()) => {
                Self {
                    path: normalize_anchor_path(path),
                    line: line.parse().ok(),
                    sha,
                }
            }
            _ => Self {
                path: normalize_anchor_path(rest),
                line: None,
                sha,
            },
        }
    }

    /// How citations render: `path` or `path:line`.
    pub fn spec(&self) -> String {
        match self.line {
            Some(line) => format!("{}:{line}", self.path),
            None => self.path.clone(),
        }
    }
}

/// Strip a verbatim `\\?\` prefix from a Windows path: `\\?\C:\x` becomes
/// `C:\x` and `\\?\UNC\srv\share` becomes `\\srv\share`.
///
/// The prefix comes off only when a drive letter, or a `UNC\` share, survives
/// it. `canonicalize` also returns `\\?\Volume{GUID}\...` and
/// `\\?\GLOBALROOT\Device\...`; neither has a drive letter to fall back to, so
/// dropping the prefix would leave a relative path and a pool root that names
/// nothing. Everything else — those two forms included, plus a genuine
/// `\\server\share` UNC root — passes through untouched. The check is plain
/// string manipulation, so it behaves the same, and is tested the same, on
/// every platform.
/// @param text - path text to strip
pub(crate) fn strip_verbatim_prefix(text: &str) -> String {
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        if let Some(share) = rest.strip_prefix("UNC\\").filter(|share| !share.is_empty()) {
            return format!(r"\\{share}");
        }
        if starts_with_drive(rest) {
            return rest.to_owned();
        }
    }
    text.to_owned()
}

/// Whether the text opens with a drive prefix — a letter, its colon, then a
/// separator — which is what makes a verbatim prefix safe to drop in front of
/// it. `C:` on its own is drive-relative, not a root, so it is left alone.
/// @param text - the path text after the `\\?\` prefix
fn starts_with_drive(text: &str) -> bool {
    let mut chars = text.chars();
    matches!(
        (chars.next(), chars.next(), chars.next()),
        (Some(letter), Some(':'), Some('\\' | '/')) if letter.is_ascii_alphabetic()
    )
}

/// Normalize one anchor path without changing what it names: strip a
/// verbatim `\\?\` prefix, convert `\` to the `/` separators anchors store,
/// collapse duplicated separators (keeping a leading `//` UNC pair), and drop
/// a leading `./`. Never returns an empty path — an input that normalizes to
/// nothing, including an empty one, resolves to `.`; `Anchor::parse` keeps
/// empty specs empty before calling this.
/// @param path - the path text to normalize
pub(crate) fn normalize_anchor_path(path: &str) -> String {
    let path = strip_verbatim_prefix(path);
    let path = path.replace('\\', "/");
    let (lead, rest) = match path.strip_prefix("//") {
        Some(rest) => ("//", rest),
        None => ("", path.as_str()),
    };
    let mut collapsed = String::with_capacity(path.len());
    let mut last_was_slash = false;
    for ch in rest.chars() {
        if ch == '/' {
            if !last_was_slash {
                collapsed.push(ch);
            }
        } else {
            collapsed.push(ch);
        }
        last_was_slash = ch == '/';
    }
    let mut out = format!("{lead}{collapsed}");
    while let Some(stripped) = out.strip_prefix("./") {
        out = stripped.to_owned();
    }
    if out.is_empty() {
        return ".".to_owned();
    }
    out
}

/// The declared half of a page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Frontmatter {
    /// Human title; the page id comes from the file name.
    pub title: String,
    /// Free-form labels, deduplicated in declaration order.
    pub tags: Vec<String>,
    /// What the page is for.
    pub kind: Option<Kind>,
    /// Subjects the page is about, normalized to `namespace:key`.
    pub subjects: Vec<String>,
    /// Packages or components this page depends on.
    pub depends: Vec<String>,
    /// Page id this page replaces.
    pub supersedes: Option<String>,
    /// RFC 3339 creation stamp.
    pub created: Option<String>,
    /// RFC 3339 last-write stamp.
    pub updated: Option<String>,
    /// Where the page came from (`session:<id>`, `run:<id>`).
    pub source: Option<String>,
    /// Provenance list a harness pool records as `sources:`; kept apart from
    /// `source` so a page read from such a pool renders back the same way.
    pub sources: Vec<String>,
    /// Cited files.
    pub anchors: Vec<Anchor>,
}

/// One page: its id, its declared half, and its body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    /// Stable id, taken from the file name without `.md`.
    pub id: String,
    /// Declared fields.
    pub front: Frontmatter,
    /// Markdown body.
    pub body: String,
}

impl Page {
    /// Revision of this page's bytes: a stale writer compares against it.
    pub fn rev(&self) -> String {
        rev_of(&self.front, &self.body)
    }

    /// Render the page to the bytes that are written to disk.
    pub fn render(&self) -> String {
        render(&self.front, &self.body)
    }

    /// Parse one page file's contents.
    pub fn parse(id: &str, text: &str) -> Result<Self> {
        let (front, body) = parse_frontmatter(text)?;
        Ok(Self {
            id: id.to_owned(),
            front,
            body,
        })
    }
}

/// Parse frontmatter and body out of one file's text.
pub fn parse_frontmatter(text: &str) -> Result<(Frontmatter, String)> {
    let mut lines = text.lines();
    let Some(first) = lines.next() else {
        return Ok((Frontmatter::default(), String::new()));
    };
    if first.trim() != "---" {
        // A page without frontmatter is a plain note: keep the body, declare nothing.
        return Ok((
            Frontmatter::default(),
            text.trim_start_matches('\n').to_owned(),
        ));
    }
    let mut front = Frontmatter::default();
    let mut body = String::new();
    let mut closed = false;
    let mut block_key: Option<String> = None;
    let mut anchor: Option<Anchor> = None;
    for line in lines.by_ref() {
        if !closed && line.trim() == "---" {
            closed = true;
            continue;
        }
        if closed {
            body.push_str(line);
            body.push('\n');
            continue;
        }
        if line.trim().is_empty() {
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("  - ")
            .or_else(|| line.strip_prefix("- "))
        {
            match block_key.as_deref() {
                // An anchor item is a path, so it is unquoted the way a path
                // is: see `strip_path_quotes`.
                Some("anchors") => {
                    if let Some(done) = anchor.take() {
                        front.anchors.push(done);
                    }
                    anchor = Some(Anchor::parse(&strip_path_quotes(rest.trim())));
                }
                Some("tags") => push_unique(&mut front.tags, &strip_quotes(rest.trim())),
                Some("subject") => {
                    push_unique(&mut front.subjects, &normalize_subject(rest.trim()))
                }
                Some("depends") => push_unique(&mut front.depends, &strip_quotes(rest.trim())),
                Some("sources") => push_unique(&mut front.sources, &strip_quotes(rest.trim())),
                _ => {
                    return Err(Error::Frontmatter(format!(
                        "block list item under no key: {line:?}"
                    )));
                }
            }
            continue;
        }
        // Fields of one anchor are indented under its `- path` item; a new
        // top-level key closes it.
        let indented = line.starts_with(' ') || line.starts_with('\t');
        if indented
            && let Some(current) = anchor.as_mut()
            && let Some((key, value)) = line.trim().split_once(':')
        {
            let key = key.trim();
            if key == "path" {
                // A path field names a file: only the two escapes a writer can
                // put in a path are undone here, so a hand-written Windows path
                // keeps its backslashes. See `strip_path_quotes`.
                current.path = strip_path_quotes(value.trim()).into_owned();
                continue;
            }
            let value = strip_quotes(value.trim());
            match key {
                "line" => current.line = value.parse().ok(),
                "sha" => current.sha = Some(value.to_ascii_lowercase()),
                _ => {}
            }
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            return Err(Error::Frontmatter(format!(
                "expected `key: value`, found {line:?}"
            )));
        };
        if let Some(done) = anchor.take() {
            front.anchors.push(done);
        }
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim();
        match key.as_str() {
            "title" => front.title = strip_quotes(value).into_owned(),
            "tags" => {
                block_key = Some("tags".to_owned());
                extend_inline(&mut front.tags, value, |entry| {
                    strip_quotes(entry).into_owned()
                });
            }
            "kind" => {
                block_key = None;
                let raw = strip_quotes(value);
                front.kind = Kind::parse(&raw);
                if front.kind.is_none() && !raw.is_empty() {
                    return Err(Error::Frontmatter(format!(
                        "unknown kind {raw:?}; use fact, decision, gotcha, or pointer"
                    )));
                }
            }
            "subject" | "subjects" => {
                block_key = Some("subject".to_owned());
                extend_inline(&mut front.subjects, value, normalize_subject);
            }
            "depends" => {
                block_key = Some("depends".to_owned());
                extend_inline(&mut front.depends, value, |entry| {
                    strip_quotes(entry).into_owned()
                });
            }
            "supersedes" => {
                block_key = None;
                let raw = strip_quotes(value);
                front.supersedes = (!raw.is_empty()).then(|| raw.into_owned());
            }
            "created" => front.created = non_empty(&strip_quotes(value)),
            "updated" => front.updated = non_empty(&strip_quotes(value)),
            "source" => front.source = non_empty(&strip_quotes(value)),
            // A harness pool records provenance as `sources:`, a list of
            // `session:<id>` entries; accepting it makes such a pool readable.
            "sources" => {
                block_key = Some("sources".to_owned());
                extend_inline(&mut front.sources, value, |entry| {
                    strip_quotes(entry).into_owned()
                });
            }
            "anchors" => {
                block_key = Some("anchors".to_owned());
                for spec in inline_list(value) {
                    front
                        .anchors
                        .push(Anchor::parse(&strip_path_quotes(spec.trim())));
                }
            }
            // A revision is derived, never stored: ignore a stale field rather
            // than reject a page the pool can still read.
            "rev" => block_key = None,
            other => {
                return Err(Error::Frontmatter(format!(
                    "unknown frontmatter key {other:?}; wayfinder accepts title, tags, kind, subject, depends, supersedes, created, updated, source, anchors"
                )));
            }
        }
    }
    if let Some(done) = anchor.take() {
        front.anchors.push(done);
    }
    if !closed {
        return Err(Error::Frontmatter(
            "opening `---` without a closing one".to_owned(),
        ));
    }
    front.anchors.retain(|a| !a.path.is_empty());
    Ok((front, body.trim_start_matches('\n').to_owned()))
}

/// Render frontmatter and body into the bytes a page file holds.
pub fn render(front: &Frontmatter, body: &str) -> String {
    let mut out = String::with_capacity(body.len() + 256);
    out.push_str("---\n");
    out.push_str(&format!("title: {}\n", quote(&front.title)));
    if !front.tags.is_empty() {
        out.push_str(&format!("tags: [{}]\n", front.tags.join(", ")));
    }
    if let Some(kind) = front.kind {
        out.push_str(&format!("kind: {}\n", kind.as_str()));
    }
    if !front.subjects.is_empty() {
        out.push_str(&format!("subject: [{}]\n", front.subjects.join(", ")));
    }
    if !front.depends.is_empty() {
        out.push_str(&format!("depends: [{}]\n", front.depends.join(", ")));
    }
    if let Some(supersedes) = &front.supersedes {
        out.push_str(&format!("supersedes: {supersedes}\n"));
    }
    if let Some(created) = &front.created {
        out.push_str(&format!("created: {created}\n"));
    }
    if let Some(updated) = &front.updated {
        out.push_str(&format!("updated: {updated}\n"));
    }
    if let Some(source) = &front.source {
        out.push_str(&format!("source: {source}\n"));
    }
    if !front.sources.is_empty() {
        out.push_str("sources:\n");
        for source in &front.sources {
            out.push_str(&format!("  - {source}\n"));
        }
    }
    if !front.anchors.is_empty() {
        out.push_str("anchors:\n");
        for anchor in &front.anchors {
            match anchor.line {
                Some(line) => out.push_str(&format!("  - {}:{line}\n", anchor.path)),
                None => out.push_str(&format!("  - {}\n", anchor.path)),
            }
            if let Some(sha) = &anchor.sha {
                out.push_str(&format!("    sha: {sha}\n"));
            }
        }
    }
    out.push_str("---\n\n");
    out.push_str(body.trim_end());
    out.push('\n');
    out
}

/// Content revision: sixteen hex characters over the canonical page bytes.
pub fn rev_of(front: &Frontmatter, body: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(render(front, body).as_bytes());
    hex16(&digest.finalize())
}

/// First sixteen hex characters of one digest.
pub fn hex16(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(16);
    for byte in bytes.iter().take(8) {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// One section of a body: the heading line and everything under it until the
/// next heading of the same or a higher level.
pub fn section_of<'a>(body: &'a str, heading: &str) -> Option<&'a str> {
    let wanted = heading.trim().to_ascii_lowercase();
    let mut start = None;
    let mut end = body.len();
    for (offset, line) in line_offsets(body) {
        let trimmed = line.trim_start();
        if !trimmed.starts_with('#') {
            continue;
        }
        let level = trimmed.chars().take_while(|c| *c == '#').count();
        if level == 0 || level > 6 || !trimmed[level..].starts_with(' ') {
            continue;
        }
        match start {
            None => {
                if trimmed.to_ascii_lowercase().contains(&wanted) {
                    start = Some(offset);
                }
            }
            Some(_) if level <= 2 => {
                end = offset;
                break;
            }
            Some(_) => {}
        }
    }
    let start = start?;
    Some(body[start..end].trim())
}

/// Byte offsets of every line start, with the line text.
fn line_offsets(body: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut offset = 0;
    for line in body.split_inclusive('\n') {
        out.push((offset, line));
        offset += line.len();
    }
    out
}

/// Stable page id from a title: lowercase, ascii, dashes, bounded.
pub fn slugify(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    let mut last_dash = true;
    for ch in title.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
        if out.len() >= 64 {
            break;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "page".to_owned()
    } else {
        out
    }
}

/// Normalize a subject to `namespace:key`.
///
/// The namespace is lowercased and a doubled separator is collapsed, but a
/// `path:` subject keeps its separators: it names a directory, not a dotted key.
///
/// A quoted subject is unquoted the path-shaped way, whichever namespace it
/// carries: a subject key is a name, never prose, and the backslashes a
/// hand-written file can put in one — `path:C:\src\api` — belong to a Windows
/// path rather than to an escape sequence.
pub fn normalize_subject(raw: &str) -> String {
    let stripped = strip_path_quotes(raw);
    let trimmed = stripped.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let Some((namespace, key)) = trimmed.split_once(':') else {
        let bare = trimmed.trim_matches('/');
        return if bare.is_empty() {
            String::new()
        } else {
            format!("subject:{bare}")
        };
    };
    let namespace = namespace.trim().to_ascii_lowercase();
    let key = key.trim().trim_matches(':');
    let key = if namespace == "path" {
        // A `path:` subject names a directory: keep its separators, but the
        // same ones anchors store.
        if key.is_empty() {
            String::new()
        } else {
            normalize_anchor_path(key).trim_end_matches('/').to_owned()
        }
    } else {
        key.trim_matches('/').replace('/', ":")
    };
    if namespace.is_empty() || key.is_empty() {
        String::new()
    } else {
        format!("{namespace}:{key}")
    }
}

/// Merge tags, keeping declaration order and one `run:` tag per batch.
///
/// A new run tag replaces the one already there: the page belongs to the run
/// that wrote it last, not to every run that ever touched it.
pub fn merge_tags(existing: &[String], incoming: &[String]) -> Vec<String> {
    let incoming_run = incoming
        .iter()
        .map(|tag| tag.trim())
        .find(|tag| tag.starts_with("run:"));
    let mut out: Vec<String> = Vec::with_capacity(existing.len() + incoming.len());
    for tag in existing.iter().chain(incoming) {
        let tag = tag.trim();
        if tag.is_empty() {
            continue;
        }
        if tag.starts_with("run:")
            && (incoming_run != Some(tag) || out.iter().any(|kept| kept == tag))
        {
            continue;
        }
        if !out.iter().any(|kept| kept == tag) {
            out.push(tag.to_owned());
        }
    }
    out
}

/// Strip one layer of matching quotes from a prose value — a title, a tag, a
/// source — undoing every escape `quote` writes, so the value reads back as
/// the bytes that were written.
fn strip_quotes(value: &str) -> Cow<'_, str> {
    strip_quoted(value, unescape)
}

/// Strip one layer of matching quotes from a path-shaped value: an anchor
/// list item, an inline anchor, an indented `path` field, a `path:` subject.
///
/// This exists because a backslash is content in a path and an escape in
/// prose. A hand-written `- "C:\new\x.rs"` names a file whose name really
/// starts with `n`, and the prose unescape would hand it a newline instead. So
/// here only the two escapes a writer can put in a path — `\\` and `\"` — are
/// undone, and every other backslash is kept.
fn strip_path_quotes(value: &str) -> Cow<'_, str> {
    strip_quoted(value, unescape_path)
}

/// Strip one layer of matching quotes, letting `unescape` read what is inside.
/// @param value - the raw frontmatter value
/// @param unescape - how the text between the quotes is to be read
fn strip_quoted<'a>(value: &'a str, unescape: fn(&str) -> Cow<'_, str>) -> Cow<'a, str> {
    let value = value.trim();
    for quote in ['"', '\''] {
        if value.len() >= 2 && value.starts_with(quote) && value.ends_with(quote) {
            let inner = &value[1..value.len() - 1];
            // A single-quoted scalar is literal in the subset this reads, so no
            // escape is undone there whichever reader asked.
            return if quote == '"' {
                unescape(inner)
            } else {
                Cow::Borrowed(inner)
            };
        }
    }
    Cow::Borrowed(value)
}

/// Undo the escapes `quote` writes: `\\`, `\"`, `\n`, `\t`, and `\r`.
fn unescape(inner: &str) -> Cow<'_, str> {
    unescape_quoted(inner, true)
}

/// Undo only the escapes a path can carry: `\\` and `\"`. Every other escape
/// keeps its backslash, so `C:\new` reads back as four characters and not as a
/// path holding a newline.
fn unescape_path(inner: &str) -> Cow<'_, str> {
    unescape_quoted(inner, false)
}

/// Undo the escapes inside a quoted value.
/// @param inner - the text between the quotes
/// @param prose - whether `\n`, `\t`, and `\r` are escapes; in a path they are
///   content, so only `\\` and `\"` are undone
fn unescape_quoted(inner: &str, prose: bool) -> Cow<'_, str> {
    if !inner.contains('\\') {
        return Cow::Borrowed(inner);
    }
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            // An unrecognized escape keeps its backslash, so a hand-written
            // file survives the round trip unchanged.
            Some(next @ ('n' | 't' | 'r')) if prose => {
                out.push(match next {
                    'n' => '\n',
                    't' => '\t',
                    _ => '\r',
                });
            }
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    Cow::Owned(out)
}

/// Quote a scalar when the file needs it, escaping what would not survive
/// the round trip: backslash, double quote, newline, tab, and carriage
/// return. The shape stays the `"..."` form `strip_quotes` reads back.
fn quote(value: &str) -> String {
    // A title is one line of frontmatter, so an embedded newline, tab, or CR
    // has to be escaped even when the rest of the value looks harmless: left
    // bare it would end the `title:` line and the page would not parse back.
    // Leading and trailing whitespace goes the same way, because the reader
    // trims every value and would otherwise hand back a shorter title.
    let needs = value.is_empty()
        || value != value.trim()
        || value.contains(['\n', '\r', '\t'])
        || value.starts_with(['[', '{', '"', '\'', '#', '-', '*', '&', '!', '|', '>', '@'])
        || value.contains(": ")
        || value.ends_with(':')
        || value.contains(" #");
    if needs {
        let mut out = String::with_capacity(value.len() + 2);
        out.push('"');
        for ch in value.chars() {
            match ch {
                '\\' => out.push_str("\\\\"),
                '"' => out.push_str("\\\""),
                '\n' => out.push_str("\\n"),
                '\t' => out.push_str("\\t"),
                '\r' => out.push_str("\\r"),
                other => out.push(other),
            }
        }
        out.push('"');
        out
    } else {
        value.to_owned()
    }
}

/// Insert one non-empty value when it is new.
fn push_unique(list: &mut Vec<String>, value: &str) {
    let value = value.trim();
    if !value.is_empty() && !list.iter().any(|kept| kept == value) {
        list.push(value.to_owned());
    }
}

/// Interpret `value` as an inline list, appending each entry.
fn extend_inline(list: &mut Vec<String>, value: &str, clean: impl Fn(&str) -> String) {
    for entry in inline_list(value) {
        let entry = clean(entry.trim());
        if !entry.is_empty() && !list.contains(&entry) {
            list.push(entry);
        }
    }
}

/// Split `[a, b]` or `a, b` into its entries.
fn inline_list(value: &str) -> Vec<&str> {
    let value = value.trim();
    let value = value
        .strip_prefix('[')
        .and_then(|v| v.strip_suffix(']'))
        .unwrap_or(value);
    value
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .collect()
}

/// Treat an empty scalar as absent.
fn non_empty(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::{
        Anchor, Frontmatter, normalize_anchor_path, normalize_subject, parse_frontmatter, quote,
        render, strip_path_quotes, strip_quotes, strip_verbatim_prefix,
    };

    #[test]
    fn anchor_paths_convert_backslashes_and_drop_a_leading_dot_slash() {
        assert_eq!(normalize_anchor_path(r"src\limiter.rs"), "src/limiter.rs");
        assert_eq!(normalize_anchor_path("./src/x.rs"), "src/x.rs");
        assert_eq!(normalize_anchor_path("src//x.rs"), "src/x.rs");
    }

    #[test]
    fn anchor_paths_strip_verbatim_prefixes_but_keep_unc() {
        assert_eq!(
            normalize_anchor_path(r"\\?\C:\proj\src\x.rs"),
            "C:/proj/src/x.rs"
        );
        assert_eq!(
            normalize_anchor_path(r"\\?\UNC\srv\share\a.rs"),
            "//srv/share/a.rs"
        );
        assert_eq!(
            normalize_anchor_path(r"\\server\share\a.rs"),
            "//server/share/a.rs"
        );
        assert_eq!(
            normalize_anchor_path("C:/proj/src/x.rs"),
            "C:/proj/src/x.rs"
        );
        // A volume GUID keeps its prefix — there is no drive letter to restore
        // — so the path stays absolute-shaped and verification reports it,
        // rather than becoming a relative path that names another machine's
        // file. Its separators still normalize.
        assert_eq!(
            normalize_anchor_path(r"\\?\Volume{2c3c1b3a}\proj\x.rs"),
            "//?/Volume{2c3c1b3a}/proj/x.rs"
        );
    }

    #[test]
    fn only_a_drive_or_a_unc_verbatim_prefix_is_stripped() {
        assert_eq!(strip_verbatim_prefix(r"\\?\C:\proj"), r"C:\proj");
        assert_eq!(strip_verbatim_prefix(r"\\?\UNC\srv\share"), r"\\srv\share");
        // `canonicalize` hands back these two as well. Their remainder carries
        // no drive letter, so dropping the prefix would leave a relative path
        // and a pool root that names no volume.
        assert_eq!(
            strip_verbatim_prefix(r"\\?\Volume{2c3c1b3a}\proj"),
            r"\\?\Volume{2c3c1b3a}\proj"
        );
        assert_eq!(
            strip_verbatim_prefix(r"\\?\GLOBALROOT\Device\HarddiskVolume3\proj"),
            r"\\?\GLOBALROOT\Device\HarddiskVolume3\proj"
        );
        // A bare drive is relative to the current directory, not a root.
        assert_eq!(strip_verbatim_prefix(r"\\?\C:"), r"\\?\C:");
        // A genuine UNC root and a POSIX path are already in usable form.
        assert_eq!(strip_verbatim_prefix(r"\\srv\share"), r"\\srv\share");
        assert_eq!(strip_verbatim_prefix("/home/x/proj"), "/home/x/proj");
    }

    #[test]
    fn anchor_parse_normalizes_the_path_it_stores() {
        let anchor = Anchor::parse(r"src\limiter.rs:42");
        assert_eq!(anchor.path, "src/limiter.rs");
        assert_eq!(anchor.line, Some(42));
        assert_eq!(Anchor::parse("./src/x.rs").path, "src/x.rs");
        // A verbatim prefix is stripped before the path is kept.
        assert_eq!(
            Anchor::parse(r"\\?\C:\proj\src\x.rs").path,
            "C:/proj/src/x.rs"
        );
    }

    #[test]
    fn an_empty_or_whitespace_spec_parses_to_an_empty_path() {
        assert_eq!(Anchor::parse("").path, "");
        assert_eq!(Anchor::parse("   ").path, "");
        // A non-empty spec that normalizes to nothing still resolves.
        assert_eq!(Anchor::parse("./").path, ".");
    }

    #[test]
    fn a_hand_written_empty_anchor_item_is_dropped() {
        let text = "---\ntitle: T\nanchors:\n  - \n  - \"\"\n  - src/x.rs\n---\n\nbody\n";
        let (front, _) = parse_frontmatter(text).expect("frontmatter");
        assert_eq!(front.anchors.len(), 1);
        assert_eq!(front.anchors[0].path, "src/x.rs");
    }

    #[test]
    fn path_subjects_keep_their_separators_normalized() {
        assert_eq!(
            normalize_subject(r"path:src\limiter.rs"),
            "path:src/limiter.rs"
        );
        assert_eq!(normalize_subject("path:./src/x.rs"), "path:src/x.rs");
        // A non-path namespace still collapses separators into colons.
        assert_eq!(normalize_subject("package:widget"), "package:widget");
    }

    #[test]
    fn quoted_values_round_trip() {
        for value in [
            r"Rate limits: C:\api",
            r#"say "hello": now"#,
            "line one\nrate: two",
            "tab\there: now",
            r#"mixed \\ and \" quotes"#,
        ] {
            let rendered = quote(value);
            let back = strip_quotes(&rendered);
            assert_eq!(back, value, "round trip failed for {value:?}");
        }
    }

    #[test]
    fn a_title_with_a_backslash_does_not_double_on_a_second_save() {
        // The bug this fixes: `{:?}` wrote `C:\\api`, the reader never
        // unescaped, so every save doubled the backslashes.
        let once = quote(r"Rate limits: C:\api");
        let read_back = strip_quotes(&once).into_owned();
        let twice = quote(&read_back);
        assert_eq!(once, twice);
        assert_eq!(read_back, r"Rate limits: C:\api");
    }

    #[test]
    fn values_that_need_no_quoting_round_trip_unchanged() {
        assert_eq!(quote("Rate limits"), "Rate limits");
        assert_eq!(strip_quotes(&quote("Rate limits")), "Rate limits");
    }

    #[test]
    fn a_value_of_only_a_control_character_or_padded_with_space_is_quoted() {
        // The bug: `needs` missed `\n`, `\r`, `\t`, and leading or trailing
        // whitespace, so such a title rendered bare — a newline ended the
        // `title:` line and the reader trimmed the space away.
        for value in ["\n", "\r", "\t", "trailing ", " leading"] {
            let rendered = quote(value);
            assert!(
                rendered.starts_with('"'),
                "{value:?} rendered as {rendered:?}, which the frontmatter cannot hold"
            );
            assert_eq!(
                strip_quotes(&rendered),
                value,
                "round trip failed for {value:?}"
            );
        }
    }

    #[test]
    fn a_title_the_file_cannot_hold_bare_still_parses_back() {
        // The whole-file version of the same thing: render writes it, the
        // frontmatter reader reads it back, and the title is what went in.
        for title in ["\n", "two\nlines", "trailing ", " leading"] {
            let front = Frontmatter {
                title: title.to_owned(),
                ..Frontmatter::default()
            };
            let text = render(&front, "body");
            let (back, _) = parse_frontmatter(&text).expect("frontmatter");
            assert_eq!(back.title, title, "round trip failed for {title:?}");
        }
    }

    #[test]
    fn a_hand_written_windows_path_is_not_unescaped_like_prose() {
        // The bug: the full unescape ran over path-shaped fields too, so
        // `"C:\new\x.rs"` read back with a newline where the author wrote
        // a backslash and an `n`.
        let text = r#"---
title: "C:\new title"
anchors:
  - "C:\new\x.rs"
  - "src/keep.rs"
    path: "D:\old\y.rs"
---

body
"#;
        let (front, _) = parse_frontmatter(text).expect("frontmatter");
        assert_eq!(front.anchors[0].path, "C:/new/x.rs");
        assert_eq!(front.anchors[1].path, r"D:\old\y.rs");
        // A prose scalar still takes the full unescape: `\n` became a real
        // newline, so only `ew title` is left of the word. Re-quoting what was
        // read keeps one escape rather than doubling it.
        assert_eq!(front.title, ["C:", "\n", "ew title"].concat());
        assert_eq!(quote(&front.title).matches("\\n").count(), 1);
    }

    #[test]
    fn a_subject_that_names_a_path_keeps_its_backslashes() {
        assert_eq!(normalize_subject(r#""path:C:\new\api""#), "path:C:/new/api");
        assert_eq!(normalize_subject(r#"path:C:\new\api"#), "path:C:/new/api");
        // A non-path namespace is untouched by the difference.
        assert_eq!(normalize_subject("package:widget"), "package:widget");
    }

    #[test]
    fn the_two_readers_agree_on_what_a_writer_emits_and_differ_on_escapes() {
        // What the writer emits for a path is unquoted, so both readers hand
        // it back untouched: a page written today reads the same either way.
        for value in [r"C:\proj\src\x.rs", "src/limiter.rs"] {
            assert_eq!(strip_path_quotes(value), value);
            assert_eq!(strip_quotes(value), value);
        }
        // An escaped backslash means the same to both.
        assert_eq!(strip_path_quotes(r#""C:\\proj""#), r"C:\proj");
        assert_eq!(strip_quotes(r#""C:\\proj""#), r"C:\proj");
        // Only prose honours `\n`; in a path it is two characters.
        assert_eq!(strip_path_quotes(r#""C:\new""#), r"C:\new");
        assert_eq!(strip_quotes(r#""C:\new""#), ["C:", "\n", "ew"].concat());
    }
}
