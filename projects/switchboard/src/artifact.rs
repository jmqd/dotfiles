//! First-class artifacts (plans, specs, reviews, CSVs, SVG/HTML mockups)
//! written by sessions or stored in Antigravity brain directories.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

#[cfg(unix)]
use rustix::fs::{Mode, OFlags};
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

pub(crate) fn display_path(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(inside) if inside.as_os_str().is_empty() => "~".to_owned(),
        Ok(inside) => format!("~/{}", inside.display()),
        Err(_) => path.display().to_string(),
    }
}

/// Opens `path` without following a final symlink or blocking on FIFOs, then
/// confirms the opened descriptor refers to a regular file.
pub(crate) fn open_regular_nofollow(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    let file = {
        let fd = rustix::fs::open(
            path,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(io::Error::from)?;

        File::from(fd)
    };
    #[cfg(not(unix))]
    let file = File::open(path)?;

    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }

    Ok(file)
}

/// Returns symlink-free metadata for `candidate` only when it is a non-symlink
/// regular file whose canonical path stays inside at least one canonical root.
fn contained_regular_metadata(candidate: &Path, allowed_roots: &[PathBuf]) -> Option<Metadata> {
    if allowed_roots.is_empty() {
        return None;
    }

    let meta = fs::symlink_metadata(candidate).ok()?;

    if !meta.file_type().is_file() {
        return None;
    }

    let canonical = fs::canonicalize(candidate).ok()?;

    allowed_roots
        .iter()
        .any(|root| canonical.starts_with(root))
        .then_some(meta)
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

    let Ok(mut file) = open_regular_nofollow(path) else {
        return fallback;
    };
    let mut buf = [0u8; HEADING_PROBE_BYTES];
    let mut filled = 0;
    let mut eof = false;

    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => {
                eof = true;
                break;
            }
            Ok(n) => filled += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return fallback,
        }
    }

    let end = if eof {
        filled
    } else {
        utf8_boundary_len(&buf[..filled])
    };
    let head = String::from_utf8_lossy(&buf[..end]);

    for (idx, line) in head.lines().enumerate() {
        let stripped = if idx == 0 {
            line.strip_prefix('\u{FEFF}').unwrap_or(line)
        } else {
            line
        };
        let trimmed = stripped.trim();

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

/// Cached extracted artifact title by `(modified_ms, file_len)`.
pub type TitleCache = HashMap<String, (u64, u64, String)>;

/// Collects artifacts written by `views` (plus Antigravity `brain/<id>/*.md`
/// artifacts), keyed by artifact id, reusing cached titles when files have not
/// changed.
pub fn collect_artifacts(
    views: &[SessionView],
    transcripts: &BTreeMap<String, (HarnessKind, PathBuf)>,
    written: &BTreeMap<String, BTreeSet<String>>,
    home: &Path,
    title_cache: &mut TitleCache,
) -> BTreeMap<String, ArtifactView> {
    let mut by_path: BTreeMap<String, (ArtifactKind, Metadata, BTreeSet<String>, Option<String>)> =
        BTreeMap::new();
    let claude_plans_root = fs::canonicalize(home.join(".claude/plans")).ok();

    for view in views {
        let mut allowed_roots = Vec::new();

        if !view.cwd.is_empty()
            && let Ok(canon_cwd) = fs::canonicalize(&view.cwd)
        {
            allowed_roots.push(canon_cwd);
        }

        if view.harness == HarnessKind::Claude
            && let Some(plans_root) = &claude_plans_root
        {
            allowed_roots.push(plans_root.clone());
        }

        let mut candidates: Vec<PathBuf> = written
            .get(&view.id)
            .into_iter()
            .flatten()
            .map(PathBuf::from)
            .collect();

        if view.harness == HarnessKind::Antigravity
            && let Some((_, transcript)) = transcripts.get(&view.id)
            && !transcript
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".virtual"))
            && transcript
                .parent()
                .and_then(Path::file_name)
                .and_then(|n| n.to_str())
                == Some("logs")
            && let Some(brain_dir) = transcript
                .parent()
                .and_then(Path::parent)
                .and_then(Path::parent)
        {
            if let Ok(canon_brain) = fs::canonicalize(brain_dir) {
                allowed_roots.push(canon_brain);
            }

            if let Ok(entries) = fs::read_dir(brain_dir) {
                for entry in entries.flatten() {
                    let path = entry.path();

                    if classify_artifact(&path).is_some() {
                        candidates.push(path);
                    }
                }
            }
        }

        for candidate in candidates {
            let Some(kind) = classify_artifact(&candidate) else {
                continue;
            };
            let Some(path_str) = candidate.to_str() else {
                continue;
            };

            let Some(meta) = contained_regular_metadata(&candidate, &allowed_roots) else {
                continue;
            };

            let entry = by_path
                .entry(path_str.to_owned())
                .or_insert_with(|| (kind, meta, BTreeSet::new(), view.workstream_id.clone()));
            entry.2.insert(view.id.clone());

            if entry.3.is_none() && view.workstream_id.is_some() {
                entry.3.clone_from(&view.workstream_id);
            }
        }
    }

    let mut out = BTreeMap::new();
    let mut seen_paths = BTreeSet::new();

    for (path_str, (kind, meta, sessions, workstream_id)) in by_path {
        let path = Path::new(&path_str);
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_millis() as u64);
        let len = meta.len();
        seen_paths.insert(path_str.clone());
        let title = match title_cache.get(&path_str) {
            Some((cached_mod, cached_len, cached_title))
                if *cached_mod == modified && *cached_len == len =>
            {
                cached_title.clone()
            }
            _ => {
                let fresh = extract_title(path, kind);
                title_cache.insert(path_str.clone(), (modified, len, fresh.clone()));
                fresh
            }
        };
        let id = artifact_id(&path_str);
        out.insert(
            id.clone(),
            ArtifactView {
                id,
                display_path: display_path(path, home),
                title,
                kind,
                sessions: sessions.into_iter().collect(),
                workstream_id,
                modified,
                path: path_str,
            },
        );
    }

    title_cache.retain(|path, _| seen_paths.contains(path));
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
    let mut file = open_regular_nofollow(Path::new(&artifact.path))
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

    #[cfg(unix)]
    #[test]
    fn collect_and_read_reject_symlinks_and_out_of_cwd_files() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let outside = dir.path().join("outside");
        fs::create_dir_all(repo.join("plans")).unwrap();
        fs::create_dir_all(&outside).unwrap();

        let good = repo.join("plans/ok.md");
        fs::write(&good, "# Valid Plan\n\nBody.\n").unwrap();

        let secret = outside.join("secret.md");
        fs::write(&secret, "# Top Secret\n\nDo not leak.\n").unwrap();

        let file_link = repo.join("plans/link.md");
        symlink(&secret, &file_link).unwrap();

        let dir_link = repo.join("linked-plans");
        symlink(&outside, &dir_link).unwrap();
        let via_dir_link = dir_link.join("secret.md");

        let view = SessionView {
            id: "s1".into(),
            harness: HarnessKind::Omp,
            root: "omp".into(),
            control_mode: crate::harness::ControlMode::ExternalLiveTui,
            resume_command: None,
            cwd: repo.to_str().unwrap().into(),
            folder: "repo".into(),
            repository: None,
            branch: None,
            worktree: None,
            title: "t".into(),
            title_origin: crate::engine::TitleOrigin::Prompt,
            topic: None,
            short_summary: None,
            summary: None,
            project_id: None,
            project: None,
            workstream_id: None,
            unread: false,
            liveness: crate::engine::Liveness::Live,
            activity: crate::engine::Activity::Idle,
            last_stop_reason: None,
            tty: None,
            subagents: 0,
            created: None,
            modified: 0,
            unsupported: false,
            superseded_by: None,
            objects: Vec::new(),
            related: Vec::new(),
        };

        let written = BTreeMap::from([(
            "s1".to_owned(),
            BTreeSet::from([
                good.to_str().unwrap().to_owned(),
                secret.to_str().unwrap().to_owned(),
                file_link.to_str().unwrap().to_owned(),
                via_dir_link.to_str().unwrap().to_owned(),
            ]),
        )]);
        let mut cache = TitleCache::new();
        let collected =
            collect_artifacts(&[view], &BTreeMap::new(), &written, dir.path(), &mut cache);
        assert_eq!(collected.len(), 1, "{collected:?}");
        assert_eq!(collected.values().next().unwrap().title, "Valid Plan");

        let link_view = ArtifactView {
            id: artifact_id(file_link.to_str().unwrap()),
            path: file_link.to_str().unwrap().to_owned(),
            display_path: "~/repo/plans/link.md".into(),
            title: "link.md".into(),
            kind: ArtifactKind::Plan,
            sessions: vec!["s1".into()],
            workstream_id: None,
            modified: 1,
        };
        assert!(read_artifact_detail(&link_view).is_err());
    }
}
