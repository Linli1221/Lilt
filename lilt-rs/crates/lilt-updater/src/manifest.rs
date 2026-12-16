use chrono::{DateTime, Utc};
use lilt_core::{LiltError, Result};
use semver::Version;
use serde::{Deserialize, Deserializer, Serialize};

/// Historical release note entry inside `update-<target>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseNoteEntry {
    pub version: String,
    pub notes: String,
}

fn deserialize_changelog<'de, D>(deserializer: D) -> std::result::Result<Vec<ReleaseNoteEntry>, D::Error>
where
    D: Deserializer<'de>,
{
    let val = Option::<serde_json::Value>::deserialize(deserializer)?;
    let Some(v) = val else {
        return Ok(Vec::new());
    };
    Ok(serde_json::from_value::<Vec<ReleaseNoteEntry>>(v).unwrap_or_default())
}

/// MyGo-compatible `update-<target>.json` manifest.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateManifest {
    pub version: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default, deserialize_with = "deserialize_changelog")]
    pub changelog: Vec<ReleaseNoteEntry>,
    #[serde(default)]
    pub date: String,
    pub url: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub signature: String,
    #[serde(default)]
    pub signature2: String,
}

impl UpdateManifest {
    /// Returns combined release notes from `current_version` up to `self.version`.
    pub fn notes_since(&self, current_version: &str) -> String {
        if self.changelog.is_empty() {
            return self.notes.clone();
        }
        let target_is_pre = strip_v(&self.version).contains('-');
        let mut history: Vec<&ReleaseNoteEntry> = self
            .changelog
            .iter()
            .filter(|entry| {
                !entry.notes.trim().is_empty()
                    && (target_is_pre || !strip_v(&entry.version).contains('-'))
                    && compare_versions(&entry.version, &self.version).is_some_and(|o| o.is_lt())
                    && compare_versions(&entry.version, current_version).is_some_and(|o| o.is_gt())
            })
            .collect();
        if history.is_empty() {
            return self.notes.clone();
        }
        history.sort_by(|a, b| {
            compare_versions(&b.version, &a.version).unwrap_or(std::cmp::Ordering::Equal)
        });
        let mut out = String::new();
        let mut push_section = |ver: &str, body: &str| {
            if !out.is_empty() {
                out.push_str("\n\n");
            }
            out.push_str("## ");
            out.push_str(strip_v(ver));
            out.push_str("\n\n");
            out.push_str(body.trim());
        };
        if !self.notes.trim().is_empty() {
            push_section(&self.version, &self.notes);
        }
        for item in history.into_iter().take(20) {
            push_section(&item.version, &item.notes);
        }
        out
    }

    /// Parses `date` (RFC 3339) if present.
    pub fn parsed_date(&self) -> Option<DateTime<Utc>> {
        if self.date.is_empty() {
            return None;
        }
        DateTime::parse_from_rfc3339(&self.date)
            .ok()
            .map(|dt| dt.with_timezone(&Utc))
    }
}

/// Subset of GitHub Releases REST API response (`/repos/{owner}/{repo}/releases/latest`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GitHubRelease {
    #[serde(default)]
    pub tag_name: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub assets: Vec<GitHubAsset>,
}

/// Asset entry inside a GitHub Release response.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GitHubAsset {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
}

/// Strips an optional leading `v` or `V` prefix.
pub fn strip_v(version: &str) -> &str {
    version
        .trim()
        .strip_prefix('v')
        .or_else(|| version.trim().strip_prefix('V'))
        .unwrap_or_else(|| version.trim())
}

/// Parses a version string into `semver::Version` (tolerating leading `v`).
pub fn parse_semver(version: &str) -> Result<Version> {
    let cleaned = strip_v(version);
    Version::parse(cleaned)
        .map_err(|e| LiltError::Update(format!("invalid semver '{version}': {e}")))
}

/// Compares two version strings using SemVer ordering.
pub fn compare_versions(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    let va = parse_semver(a).ok()?;
    let vb = parse_semver(b).ok()?;
    Some(va.cmp(&vb))
}

/// Returns true when `candidate` is strictly newer than `current`.
pub fn is_newer_version(candidate: &str, current: &str) -> Result<bool> {
    let cand = parse_semver(candidate)?;
    let curr = parse_semver(current)?;
    Ok(cand > curr)
}

/// Converts Markdown update notes into clean plain text matching `plainUpdateNotes` in `internal/app/ui_updates.go`.
pub fn plain_update_notes(markdown: &str) -> String {
    let normalized = markdown.replace("\r\n", "\n");
    let mut lines = Vec::new();
    for raw_line in normalized.split('\n') {
        let mut line = raw_line.trim().to_string();
        let trimmed_hashes = line.trim_start_matches('#');
        if trimmed_hashes.len() < line.len() && trimmed_hashes.starts_with(' ') {
            line = trimmed_hashes.trim().to_string();
        }
        if let Some(rest) = line
            .strip_prefix("- ")
            .or_else(|| line.strip_prefix("* "))
            .or_else(|| line.strip_prefix("+ "))
        {
            line = format!("• {}", rest.trim());
        }
        line = strip_markdown_links(&line);
        line = line.replace("**", "").replace("__", "").replace('`', "");
        lines.push(line);
    }
    let joined = lines.join("\n").trim().to_string();
    if joined.is_empty() {
        "包含体验优化与问题修复".to_string()
    } else {
        joined
    }
}

fn strip_markdown_links(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(open_bracket) = rest.find('[') {
        out.push_str(&rest[..open_bracket]);
        let after_bracket = &rest[open_bracket + 1..];
        if let Some(close_bracket) = after_bracket.find("](") {
            let label = &after_bracket[..close_bracket];
            let after_paren = &after_bracket[close_bracket + 2..];
            if let Some(close_paren) = after_paren.find(')') {
                out.push_str(label);
                rest = &after_paren[close_paren + 1..];
                continue;
            }
        }
        out.push('[');
        rest = after_bracket;
    }
    out.push_str(rest);
    out
}

/// Extracts the section for `version` from `CHANGELOG.md` after filtering GitHub-only blocks
/// (`### 下载指南` sections and `>` blockquotes), matching `.github/workflows/release.yml`.
pub fn filter_changelog_for_manifest(changelog: &str) -> String {
    let mut out = String::with_capacity(changelog.len());
    let mut skip = false;
    let normalized = changelog.replace("\r\n", "\n");
    for raw_line in normalized.split('\n') {
        let line = raw_line.trim_end_matches('\r');
        if line.starts_with("## ") {
            skip = false;
            out.push_str(line);
            out.push('\n');
            continue;
        }
        if line.trim_end() == "### 下载指南" {
            skip = true;
            continue;
        }
        if skip {
            continue;
        }
        if line.trim_start().starts_with('>') {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Extracts the body of `## <version>` from a changelog document.
pub fn extract_version_notes(changelog: &str, version: &str) -> Option<String> {
    let target = strip_v(version);
    let mut inside = false;
    let mut lines = Vec::new();
    let normalized = changelog.replace("\r\n", "\n");
    for raw_line in normalized.split('\n') {
        if let Some(heading) = raw_line.strip_prefix("## ") {
            if inside {
                break;
            }
            let heading_ver = heading
                .split_whitespace()
                .next()
                .map(|s| s.trim_start_matches('[').split(']').next().unwrap_or(s))
                .map(strip_v)
                .unwrap_or("");
            inside = heading_ver == target;
            continue;
        }
        if inside {
            lines.push(raw_line);
        }
    }
    let body = lines.join("\n").trim().to_string();
    if body.is_empty() {
        None
    } else {
        Some(body)
    }
}
