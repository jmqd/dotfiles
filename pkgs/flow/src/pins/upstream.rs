//! Resolves the newest upstream release of a managed pin.

use super::cache::DmgCache;
use super::fetch::{self, Artifact, HeadMetadata};
use super::registry::{SparkleVersion, Upstream};
use super::{PinFile, System};
use crate::logging::tracing;
use anyhow::{Context as _, bail};
use base64::Engine as _;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::Mutex;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Release {
    pub version: String,
    pub sources: BTreeMap<String, Candidate>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Candidate {
    pub url: String,
    /// Set when upstream metadata or resolution already proved the hash.
    pub hash: Option<String>,
}

impl Candidate {
    fn unhashed(url: String) -> Self {
        Self { url, hash: None }
    }
}

#[derive(Default)]
pub struct LatestOptions<'a> {
    pub pinned: Option<&'a PinFile>,
    pub cache: Option<&'a Mutex<DmgCache>>,
    pub refresh: bool,
}

pub fn latest(
    upstream: &Upstream,
    artifact: Artifact,
    options: &LatestOptions<'_>,
) -> anyhow::Result<Release> {
    let release = match upstream {
        Upstream::NpmPlatforms {
            version_package,
            packages,
        } => npm_platforms(version_package, packages),
        Upstream::GithubRelease {
            repo,
            tag_prefix,
            assets,
        } => github_release(repo, tag_prefix, assets),
        Upstream::Sparkle { feeds, version } => {
            let mut per_system = Vec::with_capacity(feeds.len());
            for (system, feed) in *feeds {
                let xml = fetch::get(feed)?;
                let xml = String::from_utf8(xml).with_context(|| format!("{feed} is not UTF-8"))?;
                let item = newest_sparkle_item(&xml, *version)
                    .with_context(|| format!("reading appcast {feed}"))?;
                per_system.push((*system, item.version, Candidate::unhashed(item.url)));
            }
            same_version(per_system)
        }
        Upstream::WisprReleases { feeds } => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Releases {
                current_release: String,
            }
            let mut per_system = Vec::with_capacity(feeds.len());
            for (system, feed) in *feeds {
                let releases: Releases = fetch::get_json(feed)?;
                validate_version(&releases.current_release)?;
                // The DMG directory sits beside RELEASES.json.
                let base = feed
                    .rsplit_once('/')
                    .map(|(base, _)| base)
                    .with_context(|| format!("{feed} has no directory"))?;
                let url = format!("{base}/dmgs/Flow-v{}.dmg", releases.current_release);
                per_system.push((*system, releases.current_release, Candidate::unhashed(url)));
            }
            same_version(per_system)
        }
        Upstream::TailscaleStable { systems } => {
            #[derive(Deserialize)]
            struct Index {
                #[serde(rename = "MacZipsVersion")]
                version: String,
                #[serde(rename = "MacZips")]
                mac: BTreeMap<String, String>,
            }
            const BASE: &str = "https://pkgs.tailscale.com/stable/";
            let index: Index = fetch::get_json(&format!("{BASE}?mode=json"))?;
            let file = index
                .mac
                .get("universal-package")
                .context("Tailscale index lists no universal macOS package")?;
            validate_package_filename(file)?;
            let url = format!("{BASE}{file}");
            Ok(Release {
                version: index.version,
                sources: systems
                    .iter()
                    .map(|system| ((*system).to_owned(), Candidate::unhashed(url.clone())))
                    .collect(),
            })
        }
        Upstream::UnversionedDmg {
            systems,
            url,
            info_plist,
        } => resolve_unversioned_dmg_with(systems, url, options, fetch::head, |url| {
            let prefetched = fetch::prefetch(url, artifact)?;
            let plist = fetch::extract_from_archive(&prefetched.store_path, info_plist)?;
            let version = bundle_short_version(&plist)
                .with_context(|| format!("reading {info_plist} from {url}"))?;
            Ok((version, prefetched.hash))
        }),
    }?;
    validate_version(&release.version)?;
    Ok(release)
}

/// Rejects upstream version strings that could inject URL path segments or
/// shell syntax when written into a pin file.
pub fn validate_version(version: &str) -> anyhow::Result<()> {
    validate_token(version, 128, "upstream version")
}

/// Rejects filenames from remote indexes that contain path traversal, query
/// parameters, or shell/URL metacharacters.
pub fn validate_package_filename(file: &str) -> anyhow::Result<()> {
    validate_token(file, 256, "upstream package filename")
}

fn validate_token(value: &str, max_len: usize, label: &str) -> anyhow::Result<()> {
    let bytes = value.as_bytes();

    if bytes.is_empty()
        || bytes.len() > max_len
        || !bytes[0].is_ascii_alphanumeric()
        || value.contains("..")
        || !bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-'))
    {
        bail!("invalid {label} {value:?}");
    }

    Ok(())
}

fn resolve_unversioned_dmg_with(
    systems: &[System],
    url: &str,
    options: &LatestOptions<'_>,
    head_fn: impl FnOnce(&str) -> anyhow::Result<HeadMetadata>,
    prefetch_fn: impl FnOnce(&str) -> anyhow::Result<(String, String)>,
) -> anyhow::Result<Release> {
    // Issue HEAD before any prefetch so we can skip downloading ~170 MiB when
    // the remote validator matches our cached version/hash, and so a cache miss
    // records headers captured before the download rather than after.
    let head = match head_fn(url) {
        Ok(meta) => Some(meta),
        Err(error) => {
            tracing::debug!(url, error = %format!("{error:#}"), "HTTP HEAD failed; falling back to prefetch");
            None
        }
    };

    if !options.refresh
        && let (Some(head), Some(cache)) = (head.as_ref(), options.cache)
    {
        let hit = cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .lookup(url, head, options.pinned, systems)
            .cloned();
        if let Some(entry) = hit {
            tracing::debug!(url, version = %entry.version, "unversioned DMG header cache hit");
            return Ok(Release {
                version: entry.version,
                sources: systems
                    .iter()
                    .map(|system| {
                        (
                            (*system).to_owned(),
                            Candidate {
                                url: url.to_owned(),
                                hash: Some(entry.hash.clone()),
                            },
                        )
                    })
                    .collect(),
            });
        }
    }

    let (version, hash) = prefetch_fn(url)?;
    if let Some(cache) = options.cache {
        cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .record(url, head.as_ref(), version.clone(), hash.clone());
    }
    Ok(Release {
        version,
        sources: systems
            .iter()
            .map(|system| {
                (
                    (*system).to_owned(),
                    Candidate {
                        url: url.to_owned(),
                        hash: Some(hash.clone()),
                    },
                )
            })
            .collect(),
    })
}

fn npm_platforms(
    version_package: &str,
    packages: &[(&'static str, &'static str)],
) -> anyhow::Result<Release> {
    #[derive(Deserialize)]
    struct Manifest {
        version: String,
        dist: Dist,
    }
    #[derive(Deserialize)]
    struct Dist {
        tarball: String,
        integrity: String,
    }
    const REGISTRY: &str = "https://registry.npmjs.org";

    let latest: Manifest = fetch::get_json(&format!("{REGISTRY}/{version_package}/latest"))?;
    validate_version(&latest.version)?;
    let version = &latest.version;
    let results: Vec<anyhow::Result<(String, Candidate)>> = std::thread::scope(|scope| {
        let handles: Vec<_> = packages
            .iter()
            .map(|(system, package)| {
                let url = format!("{REGISTRY}/{package}/{version}");
                scope.spawn(move || -> anyhow::Result<(String, Candidate)> {
                    let manifest: Manifest = fetch::get_json(&url)?;
                    // npm's integrity is already an SRI string that fetchurl accepts.
                    Ok((
                        (*system).to_owned(),
                        Candidate {
                            url: manifest.dist.tarball,
                            hash: Some(manifest.dist.integrity),
                        },
                    ))
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    });
    let mut sources = BTreeMap::new();
    for result in results {
        let (system, candidate) = result?;
        sources.insert(system, candidate);
    }
    Ok(Release {
        version: latest.version,
        sources,
    })
}

fn github_release(
    repo: &str,
    tag_prefix: &str,
    assets: &[(&'static str, &'static str)],
) -> anyhow::Result<Release> {
    #[derive(Deserialize)]
    struct GithubRelease {
        tag_name: String,
        assets: Vec<Asset>,
    }
    #[derive(Deserialize)]
    struct Asset {
        name: String,
        browser_download_url: String,
        digest: Option<String>,
    }

    let release: GithubRelease = fetch::get_json(&format!(
        "https://api.github.com/repos/{repo}/releases/latest"
    ))?;
    let version = release
        .tag_name
        .strip_prefix(tag_prefix)
        .with_context(|| {
            format!(
                "{repo} tag {} does not start with {tag_prefix:?}",
                release.tag_name
            )
        })?
        .to_owned();
    let mut sources = BTreeMap::new();
    for (system, name) in assets {
        let asset = release
            .assets
            .iter()
            .find(|asset| asset.name == *name)
            .with_context(|| format!("{repo} {} has no asset {name}", release.tag_name))?;
        let hash = asset
            .digest
            .as_deref()
            .map(sri_from_github_digest)
            .transpose()?;
        sources.insert(
            (*system).to_owned(),
            Candidate {
                url: asset.browser_download_url.clone(),
                hash,
            },
        );
    }
    Ok(Release { version, sources })
}

/// Joins per-system results that must describe one release.
fn same_version(per_system: Vec<(&'static str, String, Candidate)>) -> anyhow::Result<Release> {
    let Some((_, version, _)) = per_system.first() else {
        bail!("pin lists no systems");
    };
    let version = version.clone();
    let mut sources = BTreeMap::new();
    for (system, system_version, candidate) in per_system {
        if system_version != version {
            bail!(
                "upstream is mid-rollout: {system} offers {system_version}, another system offers {version}"
            );
        }
        sources.insert(system.to_owned(), candidate);
    }
    Ok(Release { version, sources })
}

#[derive(Debug, Eq, PartialEq)]
struct SparkleItem {
    version: String,
    url: String,
}

const SPARKLE_NS: &str = "http://www.andymatuschak.org/xml-namespaces/sparkle";

/// Picks the item with the highest `sparkle:version` build number; feeds do
/// not promise any item order.
fn newest_sparkle_item(xml: &str, version_from: SparkleVersion) -> anyhow::Result<SparkleItem> {
    let document = roxmltree::Document::parse(xml)?;
    let mut newest: Option<(u64, SparkleItem)> = None;
    for item in document
        .descendants()
        .filter(|node| node.has_tag_name("item"))
    {
        let child_text = |name: &str| {
            item.children()
                .find(|node| node.has_tag_name((SPARKLE_NS, name)))
                .and_then(|node| node.text())
                .map(str::trim)
        };
        let build: u64 = child_text("version")
            .context("appcast item has no sparkle:version")?
            .parse()
            .context("sparkle:version is not a build number")?;
        let url = item
            .children()
            .find(|node| node.has_tag_name("enclosure"))
            .and_then(|node| node.attribute("url"))
            .context("appcast item has no enclosure URL")?
            .to_owned();
        let version = match version_from {
            SparkleVersion::ShortVersionString => child_text("shortVersionString")
                .context("appcast item has no sparkle:shortVersionString")?
                .to_owned(),
            SparkleVersion::EnclosureQuery(key) => query_param(&url, key)
                .with_context(|| format!("enclosure URL {url} has no {key} parameter"))?
                .to_owned(),
        };
        if newest.as_ref().is_none_or(|(best, _)| build > *best) {
            newest = Some((build, SparkleItem { version, url }));
        }
    }
    newest.map(|(_, item)| item).context("appcast has no items")
}

fn query_param<'a>(url: &'a str, key: &str) -> Option<&'a str> {
    let (_, query) = url.split_once('?')?;
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find_map(|(name, value)| (name == key).then_some(value))
}

/// GitHub reports `sha256:<hex>`; Nix wants `sha256-<base64>`.
fn sri_from_github_digest(digest: &str) -> anyhow::Result<String> {
    let hex = digest
        .strip_prefix("sha256:")
        .with_context(|| format!("unsupported GitHub digest {digest}"))?;
    if hex.len() != 64 || !hex.is_ascii() {
        bail!("sha256 digest {digest} is not 64 hex digits");
    }
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
        .collect::<Result<Vec<_>, _>>()
        .with_context(|| format!("sha256 digest {digest} is not hex"))?;
    Ok(format!(
        "sha256-{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

fn bundle_short_version(info_plist: &[u8]) -> anyhow::Result<String> {
    let value = plist::Value::from_reader(std::io::Cursor::new(info_plist))?;
    value
        .as_dictionary()
        .and_then(|dict| dict.get("CFBundleShortVersionString"))
        .and_then(plist::Value::as_string)
        .map(str::to_owned)
        .context("Info.plist has no CFBundleShortVersionString")
}

#[cfg(test)]
mod tests {
    use super::{SparkleItem, SparkleVersion, newest_sparkle_item, sri_from_github_digest};

    const FEED: &str = r#"<?xml version="1.0"?>
<rss xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle" version="2.0">
  <channel>
    <item>
      <sparkle:version>21161</sparkle:version>
      <sparkle:shortVersionString>26.1016.51333</sparkle:shortVersionString>
      <enclosure url="https://example.com/app?version=2.26.1&amp;branch=master" />
    </item>
    <item>
      <sparkle:version>21421</sparkle:version>
      <sparkle:shortVersionString>26.1016.61520</sparkle:shortVersionString>
      <enclosure url="https://example.com/app?version=2.26.2&amp;branch=master" />
    </item>
  </channel>
</rss>"#;

    #[test]
    fn appcast_picks_highest_build_regardless_of_order() {
        assert_eq!(
            newest_sparkle_item(FEED, SparkleVersion::ShortVersionString).expect("parses"),
            SparkleItem {
                version: "26.1016.61520".to_owned(),
                url: "https://example.com/app?version=2.26.2&branch=master".to_owned(),
            }
        );
    }

    #[test]
    fn appcast_version_can_come_from_the_enclosure_query() {
        let item =
            newest_sparkle_item(FEED, SparkleVersion::EnclosureQuery("version")).expect("parses");
        assert_eq!(item.version, "2.26.2");
    }

    #[test]
    fn github_digest_converts_to_nix_sri() {
        // sha256 of the empty string in both encodings.
        assert_eq!(
            sri_from_github_digest(
                "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
            )
            .expect("converts"),
            "sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU="
        );
        assert!(sri_from_github_digest("sha512:00").is_err());
        assert!(sri_from_github_digest("sha256:zz").is_err());
    }

    #[test]
    fn version_and_package_filename_reject_injection_and_traversal() {
        use super::{validate_package_filename, validate_version};

        for ok in ["1.0.1", "26.1215.61830", "1.2.3-rc.1+build_4"] {
            validate_version(ok).expect("valid version");
        }

        for bad in [
            "",
            "-1.0.0",
            ".1.0.0",
            "1.0..2",
            "9.9.9$(id)",
            "1.0.0`id`",
            "1.0.0\" ; id",
            "1.0/../../evil",
            "1.0.0?foo=bar",
            "1.0.0\n2.0.0",
        ] {
            assert!(validate_version(bad).is_err(), "accepted {bad:?}");
        }

        validate_package_filename("Tailscale-1.106.7-macos.pkg").expect("valid filename");

        for bad in [
            "",
            "../evil.pkg",
            "sub/Tailscale.pkg",
            "Tailscale.pkg?x=1",
            "Tailscale.pkg#frag",
            "Tailscale 1.0.pkg",
        ] {
            assert!(validate_package_filename(bad).is_err(), "accepted {bad:?}");
        }
    }

    #[test]
    fn unversioned_dmg_uses_header_cache_and_respects_refresh() {
        use super::{LatestOptions, resolve_unversioned_dmg_with};
        use crate::pins::cache::DmgCache;
        use crate::pins::fetch::HeadMetadata;
        use crate::pins::{PinFile, Source};
        use std::collections::BTreeMap;
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicUsize, Ordering};

        const URL: &str = "https://example.com/App.dmg";
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = Mutex::new(DmgCache::load_from(dir.path().join("pin-headers.json")));
        let pin = PinFile {
            version: "1.0.0".to_owned(),
            sources: BTreeMap::from([(
                "aarch64-darwin".to_owned(),
                Source {
                    url: URL.to_owned(),
                    hash: "sha256-v1".to_owned(),
                },
            )]),
        };
        let head_v1 = HeadMetadata {
            etag: Some("\"v1\"".to_owned()),
            last_modified: None,
            content_length: Some(100),
        };
        let prefetches = AtomicUsize::new(0);

        // Cold cache: prefetches once and records headers.
        let opts = LatestOptions {
            pinned: Some(&pin),
            cache: Some(&cache),
            refresh: false,
        };
        let r1 = resolve_unversioned_dmg_with(
            &["aarch64-darwin"],
            URL,
            &opts,
            |_| Ok(head_v1.clone()),
            |_| {
                prefetches.fetch_add(1, Ordering::SeqCst);
                Ok(("1.0.0".to_owned(), "sha256-v1".to_owned()))
            },
        )
        .expect("cold check");
        assert_eq!(r1.version, "1.0.0");
        assert_eq!(prefetches.load(Ordering::SeqCst), 1);

        // Warm cache with matching ETag and pinned hash: skips prefetch.
        let r2 = resolve_unversioned_dmg_with(
            &["aarch64-darwin"],
            URL,
            &opts,
            |_| Ok(head_v1.clone()),
            |_| {
                prefetches.fetch_add(1, Ordering::SeqCst);
                Ok(("1.0.0".to_owned(), "sha256-v1".to_owned()))
            },
        )
        .expect("warm check");
        assert_eq!(r2.version, "1.0.0");
        assert_eq!(prefetches.load(Ordering::SeqCst), 1);

        // --refresh bypasses the cache.
        let refresh_opts = LatestOptions {
            pinned: Some(&pin),
            cache: Some(&cache),
            refresh: true,
        };
        let _ = resolve_unversioned_dmg_with(
            &["aarch64-darwin"],
            URL,
            &refresh_opts,
            |_| Ok(head_v1.clone()),
            |_| {
                prefetches.fetch_add(1, Ordering::SeqCst);
                Ok(("1.0.0".to_owned(), "sha256-v1".to_owned()))
            },
        )
        .expect("refresh check");
        assert_eq!(prefetches.load(Ordering::SeqCst), 2);

        // Changed ETag invalidates cache and prefetches the new version.
        let head_v2 = HeadMetadata {
            etag: Some("\"v2\"".to_owned()),
            last_modified: None,
            content_length: Some(120),
        };
        let r3 = resolve_unversioned_dmg_with(
            &["aarch64-darwin"],
            URL,
            &opts,
            |_| Ok(head_v2),
            |_| {
                prefetches.fetch_add(1, Ordering::SeqCst);
                Ok(("2.0.0".to_owned(), "sha256-v2".to_owned()))
            },
        )
        .expect("changed etag");
        assert_eq!(r3.version, "2.0.0");
        assert_eq!(prefetches.load(Ordering::SeqCst), 3);
    }
}
