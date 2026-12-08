//! Chromium's IndexedDB layout on top of LevelDB
//! (content/browser/indexed_db/indexed_db_leveldb_coding.cc) and Blink's
//! value wrapping (third_party/blink/renderer/modules/indexeddb/idb_value_wrapping.cc).

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};

use crate::bytes::Bytes;
use crate::leveldb;

const DATABASE_NAME_TYPE: u8 = 201;
const OBJECT_STORE_META_DATA_TYPE: u8 = 50;
const OBJECT_STORE_NAME_FIELD: u8 = 0;
const OBJECT_STORE_DATA_INDEX: u64 = 1;
const BLOB_ENTRY_INDEX: u64 = 3;

/// Blink marks a value that needs processing before V8 can read it with this
/// pseudo-version after the 0xFF version tag.
const REQUIRES_PROCESSING_VERSION: u8 = 17;
const REPLACE_WITH_BLOB: u8 = 1;
const COMPRESSED_WITH_SNAPPY: u8 = 2;

/// An IndexedDB origin directory: `<origin>.indexeddb.leveldb` and its
/// sibling `<origin>.indexeddb.blob`.
pub struct IndexedDb {
    snapshot: leveldb::Snapshot,
    blob_dir: PathBuf,
}

#[derive(Clone, Copy)]
pub struct ObjectStore {
    database: u64,
    store: u64,
}

/// A record of an object store, with its value unwrapped into the bytes
/// that Blink's SerializedScriptValue reads.
pub struct Record {
    pub key: Key,
    pub value: Vec<u8>,
}

pub enum Key {
    String(String),
    Number(f64),
    Date(f64),
    Binary(Vec<u8>),
    Array(Vec<Key>),
}

impl IndexedDb {
    pub fn open(leveldb_dir: &Path) -> Result<Self> {
        let name = leveldb_dir
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(".leveldb"))
            .with_context(|| format!("{} does not end in .leveldb", leveldb_dir.display()))?;
        let blob_dir = leveldb_dir.with_file_name(format!("{name}.blob"));
        let snapshot = leveldb::read(leveldb_dir)?;
        if snapshot.skipped_log_bytes > 0 {
            eprintln!(
                "warning: skipped {} corrupt log bytes in {}",
                snapshot.skipped_log_bytes,
                leveldb_dir.display()
            );
        }
        Ok(Self { snapshot, blob_dir })
    }

    pub fn object_store(
        &self,
        database_name: &str,
        store_name: &str,
    ) -> Result<Option<ObjectStore>> {
        let Some(database) = self.database_id(database_name)? else {
            return Ok(None);
        };
        let prefix = encode_prefix(database, 0, 0);
        for (key, value) in self.snapshot.entries.range(prefix.clone()..) {
            let Some(rest) = key.strip_prefix(prefix.as_slice()) else {
                break;
            };
            let mut r = Bytes::new(rest);
            if r.u8()? != OBJECT_STORE_META_DATA_TYPE {
                continue;
            }
            let store = r.varint()?;
            if r.u8()? == OBJECT_STORE_NAME_FIELD
                && r.is_empty()
                && decode_utf16_be(value)? == store_name
            {
                return Ok(Some(ObjectStore { database, store }));
            }
        }
        Ok(None)
    }

    fn database_id(&self, name: &str) -> Result<Option<u64>> {
        let prefix = [encode_prefix(0, 0, 0).as_slice(), &[DATABASE_NAME_TYPE]].concat();
        for (key, value) in self.snapshot.entries.range(prefix.clone()..) {
            let Some(rest) = key.strip_prefix(prefix.as_slice()) else {
                break;
            };
            let mut r = Bytes::new(rest);
            let _origin = string_with_length(&mut r)?;
            if string_with_length(&mut r)? == name {
                return Ok(Some(decode_int(value)?));
            }
        }
        Ok(None)
    }

    /// Reads every record of `store`, loading blob-backed values from disk.
    pub fn records(&self, store: ObjectStore) -> Result<Vec<Record>> {
        let prefix = encode_prefix(store.database, store.store, OBJECT_STORE_DATA_INDEX);
        let mut records = Vec::new();
        for (key, value) in self.snapshot.entries.range(prefix.clone()..) {
            let Some(encoded_key) = key.strip_prefix(prefix.as_slice()) else {
                break;
            };
            let mut r = Bytes::new(encoded_key);
            let record_key = decode_key(&mut r)?;
            ensure!(r.is_empty(), "record key has trailing bytes");
            let value = self
                .unwrap_value(store, encoded_key, value)
                .with_context(|| format!("reading the value of record {record_key}"))?;
            records.push(Record {
                key: record_key,
                value,
            });
        }
        Ok(records)
    }

    fn unwrap_value(
        &self,
        store: ObjectStore,
        encoded_key: &[u8],
        stored: &[u8],
    ) -> Result<Vec<u8>> {
        let mut r = Bytes::new(stored);
        let _version = r.varint()?;
        let value = r.remaining();
        let value = match value {
            [
                0xff,
                REQUIRES_PROCESSING_VERSION,
                REPLACE_WITH_BLOB,
                rest @ ..,
            ] => {
                let mut r = Bytes::new(rest);
                let size = r.varint()?;
                let index = r.varint_usize()?;
                let blob = self.read_blob(store, encoded_key, index)?;
                ensure!(
                    blob.len() as u64 == size,
                    "blob holds {} bytes, record expects {size}",
                    blob.len()
                );
                blob
            }
            _ => value.to_vec(),
        };
        match value.as_slice() {
            [
                0xff,
                REQUIRES_PROCESSING_VERSION,
                COMPRESSED_WITH_SNAPPY,
                compressed @ ..,
            ] => snap::raw::Decoder::new()
                .decompress_vec(compressed)
                .context("decompressing a snappy-wrapped value"),
            [0xff, REQUIRES_PROCESSING_VERSION, kind, ..] => bail!("unknown value wrapping {kind}"),
            _ => Ok(value),
        }
    }

    fn read_blob(&self, store: ObjectStore, encoded_key: &[u8], index: usize) -> Result<Vec<u8>> {
        let blob_key = [
            encode_prefix(store.database, store.store, BLOB_ENTRY_INDEX).as_slice(),
            encoded_key,
        ]
        .concat();
        let Some(entries) = self.snapshot.entries.get(&blob_key) else {
            bail!("record refers to a blob but has no blob entry");
        };
        let number = blob_number(entries, index)?;
        let path = self
            .blob_dir
            .join(format!("{:x}", store.database))
            .join(format!("{:02x}", (number >> 8) & 0xff))
            .join(format!("{number:x}"));
        fs::read(&path).with_context(|| format!("reading blob {}", path.display()))
    }
}

/// Finds the blob number of entry `index` in an encoded blob entry list.
fn blob_number(entries: &[u8], index: usize) -> Result<u64> {
    let mut r = Bytes::new(entries);
    for position in 0.. {
        ensure!(!r.is_empty(), "blob entry list has no entry {index}");
        let is_file = r.u8()?;
        let number = r.varint()?;
        let _mime_type = string_with_length(&mut r)?;
        // Files carry a name and modification time. Blink only wraps large
        // values in plain blobs, so a file here means a format this reader
        // does not know.
        ensure!(
            is_file == 0,
            "blob entry {position} is a file, which is unsupported"
        );
        let _size = r.varint()?;
        if position == index {
            return Ok(number);
        }
    }
    unreachable!("the loop above returns or fails")
}

/// Encodes a KeyPrefix: one byte giving the width of each id, then each id in
/// little-endian order using that many bytes.
fn encode_prefix(database: u64, store: u64, index: u64) -> Vec<u8> {
    fn width(id: u64) -> u8 {
        (u64::BITS - id.leading_zeros()).div_ceil(8).max(1) as u8
    }
    let (database_width, store_width, index_width) = (width(database), width(store), width(index));
    assert!(index_width <= 4, "IndexedDB index ids fit in 4 bytes");
    let mut prefix =
        vec![((database_width - 1) << 5) | ((store_width - 1) << 2) | (index_width - 1)];
    prefix.extend_from_slice(&database.to_le_bytes()[..usize::from(database_width)]);
    prefix.extend_from_slice(&store.to_le_bytes()[..usize::from(store_width)]);
    prefix.extend_from_slice(&index.to_le_bytes()[..usize::from(index_width)]);
    prefix
}

/// Decodes EncodeInt's little-endian integer of 1 to 8 bytes.
fn decode_int(bytes: &[u8]) -> Result<u64> {
    ensure!(
        (1..=8).contains(&bytes.len()),
        "integer has {} bytes",
        bytes.len()
    );
    let mut buffer = [0u8; 8];
    buffer[..bytes.len()].copy_from_slice(bytes);
    Ok(u64::from_le_bytes(buffer))
}

fn decode_key(r: &mut Bytes) -> Result<Key> {
    Ok(match r.u8()? {
        1 => Key::String(string_with_length(r)?),
        2 => Key::Date(f64::from_le_bytes(r.array()?)),
        3 => Key::Number(f64::from_le_bytes(r.array()?)),
        4 => {
            let len = r.varint_usize()?;
            let mut keys = Vec::with_capacity(len.min(r.remaining().len()));
            for _ in 0..len {
                keys.push(decode_key(r)?);
            }
            Key::Array(keys)
        }
        6 => Key::Binary(r.length_prefixed()?.to_vec()),
        kind => bail!("unknown key type {kind}"),
    })
}

/// Reads a varint count of UTF-16 code units followed by the units, big-endian.
fn string_with_length(r: &mut Bytes) -> Result<String> {
    let units = r.varint_usize()?;
    let Some(len) = units.checked_mul(2) else {
        bail!("string length overflows");
    };
    decode_utf16_be(r.take(len)?)
}

fn decode_utf16_be(bytes: &[u8]) -> Result<String> {
    let (units, odd) = bytes.as_chunks::<2>();
    ensure!(odd.is_empty(), "UTF-16 string has an odd byte count");
    let units = units.iter().map(|&unit| u16::from_be_bytes(unit));
    Ok(char::decode_utf16(units)
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect())
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Key::String(s) => write!(f, "{s:?}"),
            Key::Number(n) => write!(f, "{n}"),
            Key::Date(ms) => write!(f, "Date({ms})"),
            Key::Binary(bytes) => write!(f, "Binary({bytes:02x?})"),
            Key::Array(keys) => {
                f.write_str("[")?;
                for (i, key) in keys.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{key}")?;
                }
                f.write_str("]")
            }
        }
    }
}
