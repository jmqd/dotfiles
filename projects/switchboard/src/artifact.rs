//! First-class artifacts (plans, specs, reviews, CSVs, SVG/HTML mockups)
//! written by sessions or stored in Antigravity brain directories.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::time::UNIX_EPOCH;

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::engine::SessionView;
use crate::harness::HarnessKind;
use crate::object::hex;
use crate::transcript::clip;

const HEADING_PROBE_BYTES: usize = 1024;
const MAX_ARTIFACT_BYTES: usize = 128 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ArtifactKind {
    Plan,
    Doc,
    Data,
    Mockup,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactView {
    pub id: String,
    pub path: String,
    pub display_path: String,
    pub title: String,
    pub kind: ArtifactKind,
    pub sessions: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workstream_id: Option<String>,
    pub modified: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactDetailView {
    #[serde(flatten)]
    pub artifact: ArtifactView,
    pub content: String,
    pub truncated: bool,
}

pub fn artifact_id(path: &str) -> String {
    format!("art-{}", hex(&Sha256::digest(path.as_bytes())[..6]))
}

fn classify_artifact(path: &Path) -> Option<ArtifactKind> {
    let path_str = path.to_str()?;
    for noisy_dir in [
        "/.system_generated/",
        "/node_modules/",
        "/.git/",
        "/target/",
    ] {
        if path_str.contains(noisy_dir) {
            return None;
        }
    }
    let file_name = path.file_name()?.to_str()?;
    let lower_name = file_name.to_ascii_lowercase();
    if matches!(
        lower_name.as_str(),
        "readme.md"
            | "changelog.md"
            | "license.md"
            | "license.txt"
            | "agents.md"
            | "claude.md"
            | "contributing.md"
            | "index.html"
    ) {
        return None;
    }
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "md" | "org" | "txt" => {
            let lower_path = path_str.to_ascii_lowercase();
            let is_plan = lower_path.contains("/plans/")
                || lower_path.contains("/brain/")
                || [
                    "plan",
                    "blueprint",
                    "spec",
                    "design",
                    "review",
                    "walkthrough",
                    "task",
                ]
                .iter()
                .any(|kw| lower_name.contains(kw));
            Some(if is_plan {
                ArtifactKind::Plan
            } else {
                ArtifactKind::Doc
            })
        }
        "csv" | "tsv" => Some(ArtifactKind::Data),
        "svg" | "html" => Some(ArtifactKind::Mockup),
        _ => None,
    }
}

fn display_path(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(inside) if inside.as_os_str().is_empty() => "~".to_owned(),
        Ok(inside) => format!("~/{}", inside.display()),
        Err(_) => path.display().to_string(),
    }
}

fn extract_title(path: &Path, kind: ArtifactKind) -> String {
    let fallback = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("artifact")
        .to_owned();
    if !matches!(kind, ArtifactKind::Plan | ArtifactKind::Doc) {
        return fallback;
    }
    let Ok(mut file) = File::open(path) else {
        return fallback;
    };
    let mut buf = [0u8; HEADING_PROBE_BYTES];
    let Ok(read) = file.read(&mut buf) else {
        return fallback;
    };
    let end = if read == HEADING_PROBE_BYTES {
        utf8_boundary_len(&buf[..read])
    } else {
        read
    };
    let head = String::from_utf8_lossy(&buf[..end]);
    for line in head.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed
            .strip_prefix("# ")
            .or_else(|| trimmed.strip_prefix("#+TITLE:"))
            .or_else(|| trimmed.strip_prefix("#+title:"))
        {
            let clean = rest.trim();
            if !clean.is_empty() {
                return clip(clean, 90);
            }
        }
    }
    fallback
}

/// A file a session wrote or keeps that may be an artifact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub path: String,
    pub kind: ArtifactKind,
}

/// What a candidate's file holds, as read when the graph was gathered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactFile {
    /// Unix milliseconds.
    pub modified: u64,
    pub title: String,
}

/// The Antigravity `brain/<id>` directory whose files belong to the
/// session of `transcript`, which lives at `brain/<id>/<dir>/logs/`.
pub fn brain_dir(harness: HarnessKind, transcript: &Path) -> Option<&Path> {
    if harness != HarnessKind::Antigravity
        || transcript
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with(".virtual"))
    {
        return None;
    }

    let logs = transcript.parent()?;

    if logs.file_name().and_then(|n| n.to_str()) != Some("logs") {
        return None;
    }

    logs.parent()?.parent()
}

/// The artifacts among the files a session wrote and those of its brain
/// directory.
pub fn candidates<'a>(files: impl IntoIterator<Item = &'a Path>) -> Vec<Candidate> {
    files
        .into_iter()
        .filter_map(|path| {
            Some(Candidate {
                kind: classify_artifact(path)?,
                path: path.to_str()?.to_owned(),
            })
        })
        .collect()
}

/// Reads what the graph shows of a candidate's file; `None` when it is not
/// a file.
pub fn stat_candidate(candidate: &Candidate) -> Option<ArtifactFile> {
    let path = Path::new(&candidate.path);
    let meta = fs::metadata(path).ok().filter(fs::Metadata::is_file)?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64);

    Some(ArtifactFile {
        modified,
        title: extract_title(path, candidate.kind),
    })
}

/// The artifacts of `views`, keyed by artifact id, from each session's
/// candidates and the files read for them. A candidate whose file was not
/// read is left out.
pub fn artifacts(
    views: &[SessionView],
    candidates: &HashMap<String, Vec<Candidate>>,
    files: &HashMap<String, ArtifactFile>,
    home: &Path,
) -> BTreeMap<String, ArtifactView> {
    let mut by_path: BTreeMap<&str, (ArtifactKind, BTreeSet<String>, Option<String>)> =
        BTreeMap::new();

    for view in views {
        for candidate in candidates.get(&view.id).into_iter().flatten() {
            let entry = by_path
                .entry(candidate.path.as_str())
                .or_insert_with(|| (candidate.kind, BTreeSet::new(), None));
            entry.1.insert(view.id.clone());

            if entry.2.is_none() {
                entry.2.clone_from(&view.workstream_id);
            }
        }
    }

    let mut out = BTreeMap::new();

    for (path, (kind, sessions, workstream_id)) in by_path {
        let Some(file) = files.get(path) else {
            continue;
        };

        let id = artifact_id(path);
        out.insert(
            id.clone(),
            ArtifactView {
                id,
                display_path: display_path(Path::new(path), home),
                title: file.title.clone(),
                kind,
                sessions: sessions.into_iter().collect(),
                workstream_id,
                modified: file.modified,
                path: path.to_owned(),
            },
        );
    }
    out
}

/// Length of `bytes` excluding any trailing incomplete UTF-8 sequence created
/// when slicing raw bytes at a fixed byte limit.
fn utf8_boundary_len(bytes: &[u8]) -> usize {
    if bytes.is_empty() {
        return 0;
    }
    let mut start = bytes.len() - 1;
    while start > 0 && bytes.len() - start < 4 && (bytes[start] & 0b1100_0000) == 0b1000_0000 {
        start -= 1;
    }
    match std::str::from_utf8(&bytes[start..]) {
        Err(err) if err.valid_up_to() == 0 && err.error_len().is_none() => start,
        _ => bytes.len(),
    }
}

pub fn read_artifact_detail(artifact: &ArtifactView) -> Result<ArtifactDetailView, String> {
    let mut file = File::open(&artifact.path)
        .map_err(|err| format!("cannot read {}: {err}", artifact.display_path))?;
    let mut buf = Vec::with_capacity(4096);
    (&mut file)
        .take((MAX_ARTIFACT_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|err| format!("cannot read {}: {err}", artifact.display_path))?;
    let truncated = buf.len() > MAX_ARTIFACT_BYTES;
    if truncated {
        buf.truncate(MAX_ARTIFACT_BYTES);
        buf.truncate(utf8_boundary_len(&buf));
    }
    let content = String::from_utf8_lossy(&buf).into_owned();
    Ok(ArtifactDetailView {
        artifact: artifact.clone(),
        content,
        truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_plans_docs_mockups_and_skips_noise() {
        assert_eq!(
            classify_artifact(Path::new("/work/repo/plans/wal-design.md")),
            Some(ArtifactKind::Plan)
        );
        assert_eq!(
            classify_artifact(Path::new("/work/repo/docs/protocol.md")),
            Some(ArtifactKind::Doc)
        );
        assert_eq!(
            classify_artifact(Path::new("/work/repo/bench/results.csv")),
            Some(ArtifactKind::Data)
        );
        assert_eq!(
            classify_artifact(Path::new("/work/repo/assets/topology.svg")),
            Some(ArtifactKind::Mockup)
        );
        assert_eq!(classify_artifact(Path::new("/work/repo/README.md")), None);
        assert_eq!(classify_artifact(Path::new("/work/repo/AGENTS.md")), None);
        assert_eq!(
            classify_artifact(Path::new("/work/repo/web/index.html")),
            None
        );
        assert_eq!(
            classify_artifact(Path::new(
                "/home/u/.gemini/antigravity-cli/brain/a1/.system_generated/logs/notes.md"
            )),
            None
        );
    }

    #[test]
    fn extracts_markdown_h1_title_and_reads_bounded_detail() {
        let dir = tempfile::tempdir().unwrap();
        let plan = dir.path().join("implementation_plan.md");
        fs::write(
            &plan,
            "\n# Distributed Lease Protocol\n\n## Goals\n- Fast\n",
        )
        .unwrap();
        assert_eq!(
            extract_title(&plan, ArtifactKind::Plan),
            "Distributed Lease Protocol"
        );
        let view = ArtifactView {
            id: artifact_id(plan.to_str().unwrap()),
            path: plan.to_str().unwrap().to_owned(),
            display_path: "~/implementation_plan.md".into(),
            title: "Distributed Lease Protocol".into(),
            kind: ArtifactKind::Plan,
            sessions: vec!["s1".into()],
            workstream_id: None,
            modified: 1,
        };
        let detail = read_artifact_detail(&view).unwrap();
        assert!(!detail.truncated);
        assert!(detail.content.contains("## Goals"));
    }

    #[test]
    fn truncating_large_multibyte_artifact_preserves_utf8_boundary() {
        let dir = tempfile::tempdir().unwrap();
        // Place a 3-byte char ('漢') and a 4-byte char ('🚀') straddling MAX_ARTIFACT_BYTES.
        for (name, prefix_len, ch) in [
            ("split_3byte.md", MAX_ARTIFACT_BYTES - 1, '漢'),
            ("split_3byte_two.md", MAX_ARTIFACT_BYTES - 2, '漢'),
            ("split_4byte.md", MAX_ARTIFACT_BYTES - 3, '🚀'),
            ("exact_4byte.md", MAX_ARTIFACT_BYTES - 4, '🚀'),
        ] {
            let path = dir.path().join(name);
            let mut text = "a".repeat(prefix_len);
            text.push(ch);
            text.push_str("tail");
            fs::write(&path, &text).unwrap();
            let view = ArtifactView {
                id: artifact_id(path.to_str().unwrap()),
                path: path.to_str().unwrap().to_owned(),
                display_path: format!("~/{name}"),
                title: name.into(),
                kind: ArtifactKind::Doc,
                sessions: vec!["s1".into()],
                workstream_id: None,
                modified: 1,
            };
            let detail = read_artifact_detail(&view).unwrap();
            assert!(detail.truncated, "{name} should be truncated");
            assert!(
                !detail.content.contains('\u{FFFD}'),
                "{name} must not end with replacement char"
            );
            assert!(detail.content.len() <= MAX_ARTIFACT_BYTES);
            if prefix_len + ch.len_utf8() == MAX_ARTIFACT_BYTES {
                assert!(detail.content.ends_with(ch));
            } else {
                assert_eq!(detail.content.len(), prefix_len);
            }
        }
    }
}
