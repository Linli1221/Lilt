use semver::Version;
use serde::Serialize;

const MAX_RELEASE_HISTORY: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReleaseNoteEntry {
    pub version: String,
    pub notes: String,
}

/// Filters `CHANGELOG.md` for in-app update manifests:
/// strips `### 下载指南` sections (until the next `## ` heading) and `>` blockquotes,
/// matching `.github/workflows/release.yml`.
pub fn filter_changelog_for_manifest(changelog: &str) -> String {
    let mut out = String::with_capacity(changelog.len());
    let mut skip_download_guide = false;
    let normalized = changelog.replace("\r\n", "\n");
    for raw_line in normalized.split('\n') {
        let line = raw_line.trim_end_matches('\r');
        if line.starts_with("## ") {
            skip_download_guide = false;
            out.push_str(line);
            out.push('\n');
            continue;
        }
        if line.trim_end() == "### 下载指南" {
            skip_download_guide = true;
            continue;
        }
        if skip_download_guide {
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

/// Extracts the Markdown body for `## <version>` (or `## [<version>]`) from a changelog.
pub fn extract_version_section(changelog: &str, version: &str) -> Option<String> {
    let target = strip_v(version);
    let mut inside = false;
    let mut lines = Vec::new();
    let normalized = changelog.replace("\r\n", "\n");
    for raw_line in normalized.split('\n') {
        if let Some(rest) = raw_line.strip_prefix("## ") {
            if inside {
                break;
            }
            let ver = heading_version(rest);
            inside = ver == target;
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

/// Extracts release notes for `version` and up to 20 earlier releases for `update-<target>.json`.
pub fn collect_release_notes(
    changelog: &str,
    version: &str,
) -> (Option<String>, Vec<ReleaseNoteEntry>) {
    let normalized = changelog.replace("\r\n", "\n");
    let target_ver = strip_v(version);
    let target_semver = Version::parse(target_ver).ok();
    let target_is_pre = target_ver.contains('-');

    let mut current_notes: Option<String> = None;
    let mut history: Vec<(Version, ReleaseNoteEntry)> = Vec::new();

    let mut current_heading: Option<String> = None;
    let mut buf: Vec<&str> = Vec::new();

    let flush = |heading: Option<String>,
                 lines: &[&str],
                 current_notes: &mut Option<String>,
                 history: &mut Vec<(Version, ReleaseNoteEntry)>| {
        let Some(ver) = heading else {
            return;
        };
        let body = lines.join("\n").trim().to_string();
        if body.is_empty() {
            return;
        }
        if ver == target_ver && current_notes.is_none() {
            *current_notes = Some(body);
        } else if let (Some(t_sv), Ok(e_sv)) = (&target_semver, Version::parse(&ver)) {
            if e_sv < *t_sv && (target_is_pre || e_sv.pre.is_empty()) {
                history.push((
                    e_sv,
                    ReleaseNoteEntry {
                        version: ver,
                        notes: body,
                    },
                ));
            }
        }
    };

    for line in normalized.split('\n') {
        if let Some(rest) = line.strip_prefix("## ") {
            flush(
                current_heading.take(),
                &buf,
                &mut current_notes,
                &mut history,
            );
            buf.clear();
            let ver = heading_version(rest);
            if !ver.is_empty() {
                current_heading = Some(ver.to_string());
            }
            continue;
        }
        if current_heading.is_some() {
            buf.push(line);
        }
    }
    flush(current_heading, &buf, &mut current_notes, &mut history);

    history.sort_by(|a, b| b.0.cmp(&a.0));
    history.dedup_by(|a, b| a.0 == b.0);
    let trimmed_history = history
        .into_iter()
        .take(MAX_RELEASE_HISTORY)
        .map(|(_, entry)| entry)
        .collect();

    (current_notes, trimmed_history)
}

fn heading_version(rest: &str) -> &str {
    let first = rest.split_whitespace().next().unwrap_or("");
    let cleaned = if let Some(after_open) = first.strip_prefix('[') {
        after_open.split(']').next().unwrap_or(after_open)
    } else {
        first
    };
    strip_v(cleaned)
}

pub fn strip_v(version: &str) -> &str {
    let v = version.trim();
    v.strip_prefix('v')
        .or_else(|| v.strip_prefix('V'))
        .unwrap_or(v)
}
