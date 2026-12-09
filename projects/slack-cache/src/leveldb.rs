//! Read-only view of a LevelDB directory that another process may hold open.
//!
//! Chromium's IndexedDB uses the custom `idb_cmp1` comparator, so stock
//! LevelDB readers refuse to open it. Key order only matters for lookups and
//! merges; this reader needs neither. It reads every live table and log and
//! keeps the entry with the highest sequence number for each user key, which
//! is the value LevelDB itself would return.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};

use crate::bytes::Bytes;

const LOG_BLOCK_SIZE: usize = 32 * 1024;
const LOG_HEADER_SIZE: usize = 7;
const TABLE_FOOTER_SIZE: usize = 48;
const TABLE_MAGIC: u64 = 0xdb47_7524_8b80_fb57;
const BLOCK_TRAILER_SIZE: usize = 5;

/// The live key-value pairs of a LevelDB directory.
pub struct Snapshot {
    pub entries: BTreeMap<Vec<u8>, Vec<u8>>,
    /// Log bytes that failed their checksum mid-file. LevelDB skips the same
    /// bytes during recovery, so they never were committed data; the count
    /// tells the caller the cache was not cleanly written.
    pub skipped_log_bytes: usize,
}

pub fn read(dir: &Path) -> Result<Snapshot> {
    let manifest = read_manifest(dir)?;
    let mut latest = Latest::default();
    for number in &manifest.tables {
        let path = table_path(dir, *number)?;
        let data = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        apply_table(&data, &mut latest).with_context(|| format!("decoding {}", path.display()))?;
    }
    let mut skipped_log_bytes = 0;
    for number in live_logs(dir, &manifest)? {
        let path = dir.join(format!("{number:06}.log"));
        let data = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        let log = read_log(&data);
        skipped_log_bytes += log.skipped_bytes;
        for batch in &log.records {
            apply_batch(batch, &mut latest)
                .with_context(|| format!("decoding a write batch in {}", path.display()))?;
        }
    }
    let entries = latest
        .0
        .into_iter()
        .filter_map(|(key, entry)| entry.value.map(|value| (key, value)))
        .collect();
    Ok(Snapshot {
        entries,
        skipped_log_bytes,
    })
}

struct Entry {
    sequence: u64,
    /// `None` records a deletion.
    value: Option<Vec<u8>>,
}

#[derive(Default)]
struct Latest(HashMap<Vec<u8>, Entry>);

impl Latest {
    fn apply(&mut self, key: &[u8], sequence: u64, value: Option<&[u8]>) {
        match self.0.get_mut(key) {
            Some(entry) if entry.sequence >= sequence => {}
            Some(entry) => {
                entry.sequence = sequence;
                entry.value = value.map(<[u8]>::to_vec);
            }
            None => {
                let value = value.map(<[u8]>::to_vec);
                self.0.insert(key.to_vec(), Entry { sequence, value });
            }
        }
    }
}

struct Manifest {
    log_number: u64,
    prev_log_number: u64,
    tables: BTreeSet<u64>,
}

fn read_manifest(dir: &Path) -> Result<Manifest> {
    let current = fs::read_to_string(dir.join("CURRENT")).context("reading CURRENT")?;
    let name = current.trim_end_matches('\n');
    ensure!(
        name.starts_with("MANIFEST-") && !name.contains('/'),
        "CURRENT names {name:?}, not a manifest"
    );
    let data = fs::read(dir.join(name)).with_context(|| format!("reading {name}"))?;
    let log = read_log(&data);
    ensure!(log.skipped_bytes == 0, "{name} has corrupt records");
    let mut manifest = Manifest {
        log_number: 0,
        prev_log_number: 0,
        tables: BTreeSet::new(),
    };
    for edit in &log.records {
        apply_version_edit(edit, &mut manifest).with_context(|| format!("decoding {name}"))?;
    }
    Ok(manifest)
}

/// Applies one VersionEdit record (leveldb/db/version_edit.cc).
fn apply_version_edit(edit: &[u8], manifest: &mut Manifest) -> Result<()> {
    let mut r = Bytes::new(edit);
    while !r.is_empty() {
        match r.varint()? {
            1 => {
                let comparator = r.length_prefixed()?;
                ensure!(
                    comparator == b"idb_cmp1",
                    "comparator {:?} is not IndexedDB's",
                    String::from_utf8_lossy(comparator)
                );
            }
            2 => manifest.log_number = r.varint()?,
            3 | 4 => {
                r.varint()?;
            }
            5 => {
                r.varint()?;
                r.length_prefixed()?;
            }
            6 => {
                r.varint()?;
                let number = r.varint()?;
                manifest.tables.remove(&number);
            }
            7 => {
                r.varint()?;
                let number = r.varint()?;
                r.varint()?;
                r.length_prefixed()?;
                r.length_prefixed()?;
                manifest.tables.insert(number);
            }
            9 => manifest.prev_log_number = r.varint()?,
            tag => bail!("unknown version edit tag {tag}"),
        }
    }
    Ok(())
}

fn table_path(dir: &Path, number: u64) -> Result<std::path::PathBuf> {
    let ldb = dir.join(format!("{number:06}.ldb"));
    if ldb.exists() {
        return Ok(ldb);
    }
    let sst = dir.join(format!("{number:06}.sst"));
    if sst.exists() {
        return Ok(sst);
    }
    // NotFound lets the caller retry when a compaction removed the table
    // after we read the manifest.
    Err(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        format!("table {number:06} is in the manifest but not on disk"),
    ))
    .with_context(|| format!("opening table in {}", dir.display()))
}

/// Logs that LevelDB replays on open, in ascending order.
fn live_logs(dir: &Path, manifest: &Manifest) -> Result<BTreeSet<u64>> {
    let mut logs = BTreeSet::new();
    for entry in fs::read_dir(dir).with_context(|| format!("listing {}", dir.display()))? {
        let name = entry?.file_name();
        let Some(number) = name
            .to_str()
            .and_then(|name| name.strip_suffix(".log"))
            .and_then(|stem| stem.parse::<u64>().ok())
        else {
            continue;
        };
        if number >= manifest.log_number || number == manifest.prev_log_number {
            logs.insert(number);
        }
    }
    Ok(logs)
}

struct Log<'a> {
    records: Vec<Cow<'a, [u8]>>,
    skipped_bytes: usize,
}

/// Splits a LevelDB log file (leveldb/db/log_format.h) into records.
///
/// A record cut off at the end of the file is a write in progress and is
/// dropped. A record with a bad checksum or type elsewhere is skipped along
/// with the rest of its block, as LevelDB's reader does.
fn read_log(data: &[u8]) -> Log<'_> {
    const FULL: u8 = 1;
    const FIRST: u8 = 2;
    const MIDDLE: u8 = 3;
    const LAST: u8 = 4;

    let mut records = Vec::new();
    let mut skipped_bytes = 0;
    let mut fragments: Option<Vec<u8>> = None;
    let mut pos = 0;
    while pos < data.len() {
        let block_end = (pos / LOG_BLOCK_SIZE + 1) * LOG_BLOCK_SIZE;
        if block_end - pos < LOG_HEADER_SIZE {
            pos = block_end;
            continue;
        }
        let Some(header) = data.get(pos..pos + LOG_HEADER_SIZE) else {
            break;
        };
        let stored_crc = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
        let len = usize::from(u16::from_le_bytes([header[4], header[5]]));
        let kind = header[6];
        let start = pos + LOG_HEADER_SIZE;
        let end = start + len;
        if end > data.len() {
            break;
        }
        let payload = &data[start..end];
        let valid = end <= block_end
            && (FULL..=LAST).contains(&kind)
            && unmask_crc(stored_crc) == crc32c::crc32c_append(crc32c::crc32c(&[kind]), payload);
        if !valid {
            let skip_to = block_end.min(data.len());
            // An all-zero header is preallocated space, not corruption.
            if header.iter().any(|&byte| byte != 0) {
                skipped_bytes += skip_to - pos;
            }
            fragments = None;
            pos = skip_to;
            continue;
        }
        match kind {
            FULL => {
                fragments = None;
                records.push(Cow::Borrowed(payload));
            }
            FIRST => fragments = Some(payload.to_vec()),
            MIDDLE => {
                if let Some(buffer) = &mut fragments {
                    buffer.extend_from_slice(payload);
                }
            }
            LAST => {
                if let Some(mut buffer) = fragments.take() {
                    buffer.extend_from_slice(payload);
                    records.push(Cow::Owned(buffer));
                }
            }
            _ => unreachable!("kind was checked against FULL..=LAST"),
        }
        pos = end;
    }
    Log {
        records,
        skipped_bytes,
    }
}

fn unmask_crc(masked: u32) -> u32 {
    let rotated = masked.wrapping_sub(0xa282_ead8);
    rotated.rotate_left(15)
}

/// Applies a WriteBatch (leveldb/db/write_batch.cc).
fn apply_batch(batch: &[u8], latest: &mut Latest) -> Result<()> {
    let mut r = Bytes::new(batch);
    let sequence = u64::from_le_bytes(r.array()?);
    let count = u32::from_le_bytes(r.array()?);
    for offset in 0..u64::from(count) {
        let tag = r.u8()?;
        let key = r.length_prefixed()?;
        match tag {
            0 => latest.apply(key, sequence + offset, None),
            1 => {
                let value = r.length_prefixed()?;
                latest.apply(key, sequence + offset, Some(value));
            }
            tag => bail!("unknown write batch tag {tag}"),
        }
    }
    ensure!(r.is_empty(), "write batch has trailing bytes");
    Ok(())
}

/// Applies every entry of an SSTable (leveldb/table/format.h).
fn apply_table(data: &[u8], latest: &mut Latest) -> Result<()> {
    ensure!(
        data.len() >= TABLE_FOOTER_SIZE,
        "table is shorter than its footer"
    );
    let footer = &data[data.len() - TABLE_FOOTER_SIZE..];
    let mut r = Bytes::new(footer);
    let _metaindex = BlockHandle::read(&mut r)?;
    let index = BlockHandle::read(&mut r)?;
    let magic = u64::from_le_bytes(footer[40..].try_into()?);
    ensure!(magic == TABLE_MAGIC, "bad table magic {magic:#x}");

    let index_block = read_block(data, index)?;
    let mut handles = Vec::new();
    for_each_block_entry(&index_block, |_, value| {
        handles.push(BlockHandle::read(&mut Bytes::new(value))?);
        Ok(())
    })?;
    for handle in handles {
        let block = read_block(data, handle)?;
        for_each_block_entry(&block, |internal_key, value| {
            let Some(split) = internal_key.len().checked_sub(8) else {
                bail!("internal key is shorter than its 8-byte tag");
            };
            let (user_key, tag) = internal_key.split_at(split);
            let tag = u64::from_le_bytes(tag.try_into()?);
            let sequence = tag >> 8;
            match tag & 0xff {
                0 => latest.apply(user_key, sequence, None),
                1 => latest.apply(user_key, sequence, Some(value)),
                kind => bail!("unknown value kind {kind}"),
            }
            Ok(())
        })?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct BlockHandle {
    offset: usize,
    size: usize,
}

impl BlockHandle {
    fn read(r: &mut Bytes) -> Result<Self> {
        Ok(Self {
            offset: r.varint_usize()?,
            size: r.varint_usize()?,
        })
    }
}

fn read_block(data: &[u8], handle: BlockHandle) -> Result<Cow<'_, [u8]>> {
    let end = handle.offset + handle.size;
    let Some(with_trailer) = data.get(handle.offset..end + BLOCK_TRAILER_SIZE) else {
        bail!("block at {} runs past the end of the table", handle.offset);
    };
    let (contents, trailer) = with_trailer.split_at(handle.size);
    let kind = trailer[0];
    let stored_crc = u32::from_le_bytes(trailer[1..5].try_into()?);
    let crc = crc32c::crc32c_append(crc32c::crc32c(contents), &[kind]);
    ensure!(
        unmask_crc(stored_crc) == crc,
        "block at {} fails its checksum",
        handle.offset
    );
    match kind {
        0 => Ok(Cow::Borrowed(contents)),
        1 => Ok(Cow::Owned(
            snap::raw::Decoder::new()
                .decompress_vec(contents)
                .context("decompressing a table block")?,
        )),
        kind => bail!("unknown block compression {kind}"),
    }
}

/// Calls `f` with each key and value of a block, undoing prefix compression.
fn for_each_block_entry(block: &[u8], mut f: impl FnMut(&[u8], &[u8]) -> Result<()>) -> Result<()> {
    let Some(count_at) = block.len().checked_sub(4) else {
        bail!("block is shorter than its restart count");
    };
    let restarts = u32::from_le_bytes(block[count_at..].try_into()?) as usize;
    let Some(entries_end) = restarts
        .checked_mul(4)
        .and_then(|bytes| count_at.checked_sub(bytes))
    else {
        bail!("block restart array is larger than the block");
    };
    let mut r = Bytes::new(&block[..entries_end]);
    let mut key = Vec::new();
    while !r.is_empty() {
        let shared = r.varint_usize()?;
        let unshared = r.varint_usize()?;
        let value_len = r.varint_usize()?;
        ensure!(
            shared <= key.len(),
            "entry shares more bytes than the previous key has"
        );
        key.truncate(shared);
        key.extend_from_slice(r.take(unshared)?);
        f(&key, r.take(value_len)?)?;
    }
    Ok(())
}
