//! Decodes Blink SerializedScriptValues: Blink's envelope around V8's
//! ValueSerializer format (v8/src/objects/value-serializer.cc).

use std::rc::Rc;

use anyhow::{Context, Result, bail, ensure};
use serde::ser::{Serialize, SerializeMap, SerializeSeq, Serializer};

use crate::bytes::Bytes;

const VERSION_TAG: u8 = 0xff;
/// Blink version 21 and later follow the version with this tag, an 8-byte
/// trailer offset, and a 4-byte trailer size.
const TRAILER_OFFSET_TAG: u8 = 0xfe;
/// Bounds recursion so hostile input fails instead of overflowing the stack.
const MAX_DEPTH: usize = 512;

#[derive(Clone)]
pub enum Value {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    /// Decimal digits with an optional leading minus sign.
    BigInt(String),
    String(String),
    /// Milliseconds since the Unix epoch.
    Date(f64),
    /// Holds RegExps as `/source/flags`.
    RegExp(String),
    Object(Rc<Vec<(String, Value)>>),
    Array(Rc<Vec<Value>>),
    Map(Rc<Vec<(Value, Value)>>),
    Set(Rc<Vec<Value>>),
    Bytes(Rc<[u8]>),
}

impl Value {
    /// Looks up a property of an object, or a string key of a Map.
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Object(props) => props.iter().find(|(name, _)| name == key).map(|(_, v)| v),
            Value::Map(entries) => entries
                .iter()
                .find(|(k, _)| matches!(k, Value::String(s) if s == key))
                .map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// Iterates the properties of an object or the string-keyed entries of a Map.
    pub fn entries(&self) -> Box<dyn Iterator<Item = (&str, &Value)> + '_> {
        match self {
            Value::Object(props) => Box::new(props.iter().map(|(k, v)| (k.as_str(), v))),
            Value::Map(entries) => Box::new(
                entries
                    .iter()
                    .filter_map(|(k, v)| k.as_str().map(|k| (k, v))),
            ),
            _ => Box::new(std::iter::empty()),
        }
    }

    pub fn elements(&self) -> &[Value] {
        match self {
            Value::Array(items) | Value::Set(items) => items,
            _ => &[],
        }
    }
}

/// Decodes a Blink SerializedScriptValue.
pub fn decode(data: &[u8]) -> Result<Value> {
    let mut r = Bytes::new(data);
    ensure!(r.u8()? == VERSION_TAG, "value lacks Blink's version tag");
    let blink_version = r.varint()?;
    if r.peek() == Some(TRAILER_OFFSET_TAG) {
        r.take(1 + 8 + 4)?;
    }
    ensure!(
        r.u8()? == VERSION_TAG,
        "Blink version {blink_version} value lacks V8's version tag"
    );
    let v8_version = r.varint()?;
    ensure!(
        (13..=16).contains(&v8_version),
        "V8 serialization version {v8_version} is unsupported"
    );
    let mut decoder = Decoder {
        r,
        objects: Vec::new(),
        depth: 0,
    };
    decoder.value().context("decoding a V8 value")
}

struct Decoder<'a> {
    r: Bytes<'a>,
    /// Values by object id, for back-references. `None` marks an object whose
    /// contents are still being read.
    objects: Vec<Option<Value>>,
    depth: usize,
}

impl Decoder<'_> {
    /// Reads the next tag, skipping the padding V8 adds to align two-byte strings.
    fn tag(&mut self) -> Result<u8> {
        loop {
            let tag = self.r.u8()?;
            if tag != 0 {
                return Ok(tag);
            }
        }
    }

    fn peek_tag(&mut self) -> Result<u8> {
        while self.r.peek() == Some(0) {
            self.r.u8()?;
        }
        self.r.peek().context("value ends before its closing tag")
    }

    fn value(&mut self) -> Result<Value> {
        self.depth += 1;
        ensure!(
            self.depth <= MAX_DEPTH,
            "value nests deeper than {MAX_DEPTH}"
        );
        let value = self.value_inner();
        self.depth -= 1;
        value
    }

    fn value_inner(&mut self) -> Result<Value> {
        let tag = self.tag()?;
        Ok(match tag {
            b'_' => Value::Undefined,
            b'0' => Value::Null,
            b'T' => Value::Bool(true),
            b'F' => Value::Bool(false),
            b'I' => Value::Number(f64::from(self.zigzag_i32()?)),
            b'U' => Value::Number(f64::from(self.u32()?)),
            b'N' => Value::Number(self.f64()?),
            b'Z' => Value::BigInt(self.bigint()?),
            b'"' | b'c' | b'S' => Value::String(self.string(tag)?),
            b'^' => {
                let id = self.r.varint_usize()?;
                match self.objects.get(id) {
                    Some(Some(value)) => value.clone(),
                    Some(None) => bail!("object {id} refers to itself, which is unsupported"),
                    None => bail!("reference to unknown object {id}"),
                }
            }
            b'?' => {
                self.r.varint()?;
                self.value_inner()?
            }
            b'o' => {
                let id = self.begin();
                let props = self.properties(b'{')?;
                self.r.varint()?;
                self.finish(id, Value::Object(Rc::new(props)))
            }
            b'A' => {
                let len = self.r.varint_usize()?;
                let id = self.begin();
                let mut items = Vec::with_capacity(len.min(self.r.remaining().len()));
                for _ in 0..len {
                    if self.peek_tag()? == b'-' {
                        self.tag()?;
                        items.push(Value::Undefined);
                    } else {
                        items.push(self.value()?);
                    }
                }
                let props = self.properties(b'$')?;
                self.r.varint()?;
                self.r.varint()?;
                let value = if props.is_empty() {
                    Value::Array(Rc::new(items))
                } else {
                    let mut all: Vec<(String, Value)> = items
                        .into_iter()
                        .enumerate()
                        .map(|(i, v)| (i.to_string(), v))
                        .collect();
                    all.extend(props);
                    Value::Object(Rc::new(all))
                };
                self.finish(id, value)
            }
            b'a' => {
                let len = self.r.varint_usize()?;
                let id = self.begin();
                let props = self.properties(b'@')?;
                self.r.varint()?;
                self.r.varint()?;
                self.finish(id, sparse_array(len, props))
            }
            b'D' => {
                let id = self.begin();
                let ms = self.f64()?;
                self.finish(id, Value::Date(ms))
            }
            b'y' | b'x' => {
                let id = self.begin();
                self.finish(id, Value::Bool(tag == b'y'))
            }
            b'n' => {
                let id = self.begin();
                let n = self.f64()?;
                self.finish(id, Value::Number(n))
            }
            b'z' => {
                let id = self.begin();
                let n = self.bigint()?;
                self.finish(id, Value::BigInt(n))
            }
            b's' => {
                let id = self.begin();
                let tag = self.tag()?;
                let s = self.string(tag)?;
                self.finish(id, Value::String(s))
            }
            b'R' => {
                let id = self.begin();
                let tag = self.tag()?;
                let source = self.string(tag)?;
                let flags = self.r.varint()?;
                self.finish(id, Value::RegExp(regexp(&source, flags)))
            }
            b';' => {
                let id = self.begin();
                let mut entries = Vec::new();
                while self.peek_tag()? != b':' {
                    let key = self.value()?;
                    let value = self.value()?;
                    entries.push((key, value));
                }
                self.tag()?;
                self.r.varint()?;
                self.finish(id, Value::Map(Rc::new(entries)))
            }
            b'\'' => {
                let id = self.begin();
                let mut items = Vec::new();
                while self.peek_tag()? != b',' {
                    items.push(self.value()?);
                }
                self.tag()?;
                self.r.varint()?;
                self.finish(id, Value::Set(Rc::new(items)))
            }
            b'B' => {
                let id = self.begin();
                let bytes: Rc<[u8]> = self.r.length_prefixed()?.into();
                let buffer = self.finish(id, Value::Bytes(Rc::clone(&bytes)));
                if self.r.peek() == Some(b'V') {
                    self.tag()?;
                    self.view(&bytes)?
                } else {
                    buffer
                }
            }
            tag => bail!("unsupported V8 tag {:?} ({tag:#04x})", char::from(tag)),
        })
    }

    fn begin(&mut self) -> usize {
        self.objects.push(None);
        self.objects.len() - 1
    }

    fn finish(&mut self, id: usize, value: Value) -> Value {
        self.objects[id] = Some(value.clone());
        value
    }

    /// Reads key-value pairs up to and including `end`.
    fn properties(&mut self, end: u8) -> Result<Vec<(String, Value)>> {
        let mut props = Vec::new();
        while self.peek_tag()? != end {
            let key = match self.value()? {
                Value::String(s) => s,
                Value::Number(n) => format_number(n),
                _ => bail!("object property key is neither a string nor a number"),
            };
            props.push((key, self.value()?));
        }
        self.tag()?;
        Ok(props)
    }

    /// Reads an ArrayBufferView over `buffer` as the bytes it covers.
    fn view(&mut self, buffer: &[u8]) -> Result<Value> {
        let id = self.begin();
        let _subtag = self.r.u8()?;
        let offset = self.r.varint_usize()?;
        let len = self.r.varint_usize()?;
        let _flags = self.r.varint()?;
        let Some(bytes) = offset
            .checked_add(len)
            .and_then(|end| buffer.get(offset..end))
        else {
            bail!("ArrayBufferView covers bytes outside its buffer");
        };
        Ok(self.finish(id, Value::Bytes(bytes.into())))
    }

    fn string(&mut self, tag: u8) -> Result<String> {
        let bytes = self.r.length_prefixed()?;
        Ok(match tag {
            // Latin-1 code points equal their byte values.
            b'"' => bytes.iter().map(|&b| char::from(b)).collect(),
            b'c' => {
                let (units, odd) = bytes.as_chunks::<2>();
                ensure!(odd.is_empty(), "two-byte string has an odd byte count");
                let units = units.iter().map(|&unit| u16::from_le_bytes(unit));
                char::decode_utf16(units)
                    .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
                    .collect()
            }
            b'S' => String::from_utf8_lossy(bytes).into_owned(),
            tag => bail!("tag {:?} is not a string", char::from(tag)),
        })
    }

    fn zigzag_i32(&mut self) -> Result<i32> {
        let raw = u32::try_from(self.r.varint()?)?;
        Ok(((raw >> 1) as i32) ^ -((raw & 1) as i32))
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::try_from(self.r.varint()?)?)
    }

    fn f64(&mut self) -> Result<f64> {
        Ok(f64::from_le_bytes(self.r.array()?))
    }

    /// Reads a BigInt: a bitfield of sign and byte length, then little-endian
    /// 64-bit digits.
    fn bigint(&mut self) -> Result<String> {
        let bitfield = self.r.varint()?;
        let negative = bitfield & 1 == 1;
        let len = usize::try_from(bitfield >> 1)?;
        let bytes = self.r.take(len)?;
        ensure!(len <= 16, "BigInt of {len} bytes is unsupported");
        let mut buffer = [0u8; 16];
        buffer[..len].copy_from_slice(bytes);
        let magnitude = u128::from_le_bytes(buffer);
        Ok(if negative && magnitude != 0 {
            format!("-{magnitude}")
        } else {
            magnitude.to_string()
        })
    }
}

/// Builds an array from a sparse array's indexed properties, with holes as
/// `undefined`. Named properties, or a length too large to fill, keep the
/// object form so nothing is lost.
fn sparse_array(len: usize, props: Vec<(String, Value)>) -> Value {
    const MAX_FILLED_LEN: usize = 1 << 20;
    let index = |key: &str| {
        let canonical =
            key.bytes().all(|b| b.is_ascii_digit()) && (key == "0" || !key.starts_with('0'));
        canonical
            .then(|| key.parse::<usize>().ok())
            .flatten()
            .filter(|&i| i < len)
    };
    let indices = (len <= MAX_FILLED_LEN)
        .then(|| {
            props
                .iter()
                .map(|(key, _)| index(key))
                .collect::<Option<Vec<_>>>()
        })
        .flatten();
    let Some(indices) = indices else {
        return Value::Object(Rc::new(props));
    };
    let mut items = vec![Value::Undefined; len];
    for (i, (_, value)) in indices.into_iter().zip(props) {
        items[i] = value;
    }
    Value::Array(Rc::new(items))
}

fn regexp(source: &str, flags: u64) -> String {
    const FLAGS: [(u64, char); 8] = [
        (1 << 7, 'd'),
        (1, 'g'),
        (1 << 1, 'i'),
        (1 << 2, 'm'),
        (1 << 5, 's'),
        (1 << 4, 'u'),
        (1 << 8, 'v'),
        (1 << 3, 'y'),
    ];
    let mut text = format!("/{source}/");
    text.extend(
        FLAGS
            .iter()
            .filter(|(bit, _)| flags & bit != 0)
            .map(|(_, c)| c),
    );
    text
}

/// Formats a number the way JavaScript converts a property key to a string,
/// for the integer keys that V8 stores as numbers.
fn format_number(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 9.007_199_254_740_992e15 {
        format!("{}", n as i64)
    } else {
        n.to_string()
    }
}

impl Serialize for Value {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Value::Undefined | Value::Null => serializer.serialize_unit(),
            Value::Bool(b) => serializer.serialize_bool(*b),
            Value::Number(n) | Value::Date(n) => {
                if !n.is_finite() {
                    serializer.serialize_unit()
                } else if n.fract() == 0.0 && n.abs() < 9.007_199_254_740_992e15 {
                    serializer.serialize_i64(*n as i64)
                } else {
                    serializer.serialize_f64(*n)
                }
            }
            Value::BigInt(s) | Value::String(s) | Value::RegExp(s) => serializer.serialize_str(s),
            Value::Object(props) => {
                let mut map = serializer.serialize_map(Some(props.len()))?;
                for (key, value) in props.iter() {
                    map.serialize_entry(key, value)?;
                }
                map.end()
            }
            Value::Map(entries) => {
                let mut map = serializer.serialize_map(Some(entries.len()))?;
                for (key, value) in entries.iter() {
                    match key {
                        Value::String(s) => map.serialize_entry(s, value)?,
                        Value::Number(n) => map.serialize_entry(&format_number(*n), value)?,
                        _ => {
                            return Err(serde::ser::Error::custom(
                                "Map key is neither a string nor a number",
                            ));
                        }
                    }
                }
                map.end()
            }
            Value::Array(items) | Value::Set(items) => {
                let mut seq = serializer.serialize_seq(Some(items.len()))?;
                for item in items.iter() {
                    seq.serialize_element(item)?;
                }
                seq.end()
            }
            Value::Bytes(bytes) => serializer.collect_seq(bytes.iter()),
        }
    }
}
