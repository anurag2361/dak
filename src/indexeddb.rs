//! Read-only access to the IndexedDB files that Chromium-based apps keep on disk.
//! Three formats are nested: LevelDB files hold keys and values, IndexedDB numbers them,
//! and V8 encodes each JavaScript value. Damaged entries are skipped, never fatal.
use serde_json::{Map, Number, Value};
use std::collections::HashMap;
use std::path::Path;
use std::{fs, io};

const MAX_DEPTH: usize = 200;

/// Calls `visit` with every stored object whose bytes contain one of the `wanted` words.
pub fn read(dir: &Path, wanted: &[&str], visit: &mut impl FnMut(Value)) -> io::Result<()> {
    let mut entries = Entries { wanted, newest: HashMap::new() };
    for file in fs::read_dir(dir)? {
        let path = file?.path();
        match path.extension().and_then(|e| e.to_str()) {
            // The owner may delete a file while we read, which only means its content moved elsewhere.
            Some("ldb" | "sst") => drop(fs::read(&path).ok().and_then(|data| entries.read_table(&data))),
            Some("log") => fs::read(&path).iter().for_each(|data| entries.read_log(data)),
            _ => {}
        }
    }
    let blobs = dir.with_extension("blob");
    for (key, (_, value)) in &entries.newest {
        let (Some(value), Some((database, OBJECTS, index_at))) = (value, parse_key(key)) else { continue };
        let blob = || {
            let mut blob_key = key.clone();
            blob_key[index_at] = BLOBS;
            let number = blob_number(entries.newest.get(&blob_key)?.1.as_ref()?)?;
            fs::read(blobs.join(format!("{database:x}/{:02x}/{number:x}", number >> 8 & 0xff))).ok()
        };
        if let Some(value) = stored_value(value, blob) {
            visit(value);
        }
    }
    Ok(())
}

/// Walks through bytes; every read returns `None` at the end.
struct Bytes<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Bytes<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0 }
    }
    fn rest(&self) -> &'a [u8] {
        &self.data[self.at..]
    }
    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let taken = self.rest().get(..len)?;
        self.at += len;
        Some(taken)
    }
    fn byte(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    fn varint(&mut self) -> Option<u64> {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            let byte = self.byte()?;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
        None
    }
    fn sized(&mut self) -> Option<&'a [u8]> {
        let len = self.varint()?;
        self.take(len as usize)
    }
    /// Little-endian integer of `len` bytes.
    fn int(&mut self, len: usize) -> Option<u64> {
        Some(self.take(len)?.iter().rev().fold(0, |value, byte| value << 8 | u64::from(*byte)))
    }
}

// ---- LevelDB ----

/// The newest version of each key; `None` marks a deleted one.
struct Entries<'a> {
    wanted: &'a [&'a str],
    newest: HashMap<Vec<u8>, (u64, Option<Vec<u8>>)>,
}

impl Entries<'_> {
    fn add(&mut self, key: &[u8], sequence: u64, value: Option<&[u8]>) {
        let Some((_, kind @ (OBJECTS | BLOBS), _)) = parse_key(key) else { return };
        if self.newest.get(key).is_some_and(|(newest, _)| *newest > sequence) {
            return;
        }
        // Unwanted objects are remembered without their content, to keep memory low.
        let keep = |v: &&[u8]| {
            let found = |word: &&str| memchr::memmem::find(v, word.as_bytes()).is_some();
            kind == BLOBS || wrapping(v).is_some() || self.wanted.iter().any(found)
        };
        let value = value.filter(keep).map(Into::into);
        self.newest.insert(key.into(), (sequence, value));
    }

    /// A table ends with a footer that points to an index block, which points to the data blocks.
    fn read_table(&mut self, data: &[u8]) -> Option<()> {
        let mut footer = Bytes::new(data.get(data.len().checked_sub(48)?..)?);
        for _ in 0..2 {
            footer.varint()?; // the unused meta index
        }
        let index = read_block(data, &mut footer)?;
        for_each_entry(&index, |_, handle| {
            if let Some(block) = read_block(data, &mut Bytes::new(handle)) {
                for_each_entry(&block, |key, value| {
                    let Some((key, tag)) = key.split_last_chunk::<8>() else { return };
                    let tag = u64::from_le_bytes(*tag);
                    self.add(key, tag >> 8, (tag & 0xff == 1).then_some(value));
                });
            }
        })
    }

    /// A log holds batches of writes, cut into records that never cross a 32 KB block.
    fn read_log(&mut self, data: &[u8]) {
        const LAST: [u64; 2] = [1, 4];
        const FIRST: [u64; 2] = [1, 2];
        let mut batch = vec![];
        for block in data.chunks(32 << 10) {
            let mut block = Bytes::new(block);
            while let (Some(_checksum), Some(len), Some(kind)) = (block.int(4), block.int(2), block.int(1)) {
                let Some(part) = block.take(len as usize).filter(|_| kind != 0) else { break };
                if FIRST.contains(&kind) {
                    batch.clear();
                }
                batch.extend_from_slice(part);
                if LAST.contains(&kind) {
                    self.read_batch(&batch);
                }
            }
        }
    }

    fn read_batch(&mut self, batch: &[u8]) -> Option<()> {
        let mut batch = Bytes::new(batch);
        let (sequence, count) = (batch.int(8)?, batch.int(4)?);
        for number in 0..count {
            let has_value = batch.byte()? == 1;
            let key = batch.sized()?;
            let value = if has_value { Some(batch.sized()?) } else { None };
            self.add(key, sequence + number, value);
        }
        Some(())
    }
}

fn read_block(data: &[u8], handle: &mut Bytes) -> Option<Vec<u8>> {
    let (start, len) = (handle.varint()? as usize, handle.varint()? as usize);
    let end = start.checked_add(len)?;
    let block = data.get(start..end)?;
    match data.get(end)? {
        0 => Some(block.into()),
        1 => snap::raw::Decoder::new().decompress_vec(block).ok(),
        _ => None,
    }
}

/// Keys in a block only store what differs from the key before them.
fn for_each_entry(block: &[u8], mut visit: impl FnMut(&[u8], &[u8])) -> Option<()> {
    let (_, restarts) = block.split_last_chunk::<4>()?;
    let trailer = 4 + 4 * u32::from_le_bytes(*restarts) as usize;
    let mut entries = Bytes::new(block.get(..block.len().checked_sub(trailer)?)?);
    let mut key = vec![];
    while !entries.rest().is_empty() {
        let (shared, added, len) = (entries.varint()?, entries.varint()?, entries.varint()?);
        key.truncate(shared as usize);
        key.extend_from_slice(entries.take(added as usize)?);
        visit(&key, entries.take(len as usize)?);
    }
    Some(())
}

// ---- IndexedDB ----

const OBJECTS: u8 = 1;
const BLOBS: u8 = 3;

/// Returns the database number, what kind of entry this is, and where the kind is stored in the key.
fn parse_key(key: &[u8]) -> Option<(u64, u8, usize)> {
    let mut key = Bytes::new(key);
    let sizes = usize::from(key.byte()?);
    let (database, _store) = (key.int((sizes >> 5) + 1)?, key.int((sizes >> 2 & 7) + 1)?);
    let index_at = key.at;
    let kind = key.int((sizes & 3) + 1)?;
    (sizes & 3 == 0).then_some((database, kind as u8, index_at))
}

/// Large values are compressed (2) or moved to a separate file (1), marked by these bytes.
fn wrapping(value: &[u8]) -> Option<u8> {
    let mut value = Bytes::new(value);
    value.varint()?;
    value.rest().strip_prefix(&[0xff, 0x11])?.first().copied().filter(|kind| matches!(kind, 1 | 2))
}

fn stored_value(value: &[u8], blob: impl Fn() -> Option<Vec<u8>>) -> Option<Value> {
    let mut bytes = Bytes::new(value);
    bytes.varint()?; // version of the stored object
    let content = match wrapping(value) {
        Some(1) => blob()?,
        _ => bytes.rest().into(),
    };
    match content.strip_prefix(&[0xff, 0x11, 2]) {
        Some(compressed) => decode(&snap::raw::Decoder::new().decompress_vec(compressed).ok()?),
        None => decode(&content),
    }
}

fn blob_number(entry: &[u8]) -> Option<u64> {
    let mut entry = Bytes::new(entry);
    entry.byte()?; // file or plain blob
    entry.varint()
}

// ---- V8 values ----

struct Decoder<'a> {
    bytes: Bytes<'a>,
    /// Where each object starts, so that repeated references can be read again.
    objects: Vec<usize>,
}

fn decode(data: &[u8]) -> Option<Value> {
    let mut bytes = Bytes::new(data);
    while bytes.rest().first() == Some(&0xff) {
        bytes.byte();
        bytes.varint()?;
        // Newer versions add the position of a trailer we do not need.
        if bytes.rest().first() == Some(&0xfe) {
            bytes.take(13)?;
        }
    }
    Decoder { bytes, objects: vec![] }.value(0)
}

impl Decoder<'_> {
    fn tag(&mut self) -> Option<u8> {
        loop {
            match self.bytes.byte()? {
                0 => {} // padding
                tag => return Some(tag),
            }
        }
    }

    fn value(&mut self, depth: usize) -> Option<Value> {
        if depth > MAX_DEPTH {
            return None;
        }
        let start = self.bytes.at;
        let tag = self.tag()?;
        if matches!(tag, b'D' | b'y' | b'x' | b'n' | b's' | b'R' | b'o' | b'A' | b'a' | b';' | b'\'' | b'B') {
            self.objects.push(start);
        }
        Some(match tag {
            b'_' | b'0' | b'-' => Value::Null,
            b'T' | b'y' => true.into(),
            b'F' | b'x' => false.into(),
            b'I' => {
                let zigzag = self.bytes.varint()?;
                ((zigzag >> 1) as i64 ^ -((zigzag & 1) as i64)).into()
            }
            b'U' => self.bytes.varint()?.into(),
            b'N' | b'n' | b'D' => number(f64::from_bits(self.bytes.int(8)?)),
            b'"' => self.bytes.sized()?.iter().map(|b| char::from(*b)).collect::<String>().into(),
            b'S' => String::from_utf8_lossy(self.bytes.sized()?).into(),
            b'c' => {
                let units: Vec<u16> =
                    self.bytes.sized()?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                String::from_utf16_lossy(&units).into()
            }
            b's' => self.value(depth + 1)?,
            b'R' => {
                let pattern = self.value(depth + 1)?;
                self.bytes.varint()?;
                pattern
            }
            b'^' => {
                let id = self.bytes.varint()? as usize;
                let (at, later) = (*self.objects.get(id)?, self.objects.split_off(id));
                let back = std::mem::replace(&mut self.bytes.at, at);
                let value = self.value(depth + 1);
                (self.bytes.at, self.objects) = (back, [&self.objects[..id], &later].concat());
                value?
            }
            b'o' => self.properties(b'{', depth)?.into(),
            b'A' => {
                let len = self.bytes.varint()?;
                let items = (0..len).map(|_| self.value(depth + 1)).collect::<Option<Vec<_>>>()?;
                self.properties(b'$', depth)?;
                self.bytes.varint()?;
                items.into()
            }
            b'a' => {
                self.bytes.varint()?;
                let items = self.properties(b'@', depth)?;
                self.bytes.varint()?;
                items.into_iter().map(|(_, value)| value).collect()
            }
            b';' => self.properties(b':', depth)?.into(),
            b'\'' => {
                let mut items = vec![];
                while !self.ends_with(b',')? {
                    items.push(self.value(depth + 1)?);
                }
                items.into()
            }
            b'B' => {
                self.bytes.sized()?;
                Value::Null
            }
            _ => return None, // things like files, which only the browser can restore
        })
    }

    /// Consumes `end` and the count behind it when it is next.
    fn ends_with(&mut self, end: u8) -> Option<bool> {
        let start = self.bytes.at;
        if self.tag()? == end {
            self.bytes.varint()?;
            return Some(true);
        }
        self.bytes.at = start;
        Some(false)
    }

    fn properties(&mut self, end: u8, depth: usize) -> Option<Map<String, Value>> {
        let mut map = Map::new();
        while !self.ends_with(end)? {
            let key = crate::model::to_text(&self.value(depth + 1)?);
            let undefined = self.bytes.rest().first() == Some(&b'_');
            let value = self.value(depth + 1)?;
            if !undefined {
                map.insert(key, value);
            }
        }
        Some(map)
    }
}

fn number(value: f64) -> Value {
    const EXACT: f64 = 9_007_199_254_740_992.0;
    if value.fract() == 0.0 && value.abs() < EXACT {
        return (value as i64).into();
    }
    Number::from_f64(value).map_or(Value::Null, Value::Number)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decodes_v8_values() {
        // { a: [1, -2, 1.5, true, null], b: "é", c: undefined, d: { x: "नि" }, e: <same as d> }
        let mut data = b"\xff\x15\xfe\0\0\0\0\0\0\0\0\0\0\0\0\xff\x0fo\"\x01aA\x05I\x02I\x03N".to_vec();
        data.extend(1.5f64.to_le_bytes());
        data.extend(b"T0$\0\x05\"\x01b\"\x01\xe9\"\x01c_\"\x01do\"\x01xc\x04\x28\x09\x3f\x09{\x01\"\x01e^\x02{\x05");
        let want = json!({ "a": [1, -2, 1.5, true, null], "b": "é", "d": { "x": "नि" }, "e": { "x": "नि" } });
        assert_eq!(decode(&data), Some(want));
        for len in 0..data.len() {
            decode(&data[..len]); // must not panic
        }
    }

    #[test]
    fn a_value_that_contains_itself_ends() {
        assert_eq!(decode(b"\xff\x0fo\"\x01a^\0{\x01"), None);
    }

    #[test]
    fn newest_log_entry_wins() {
        let batch = |sequence: u8, body: &[u8]| {
            let data = [&[sequence, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0], body].concat();
            [&[0, 0, 0, 0, data.len() as u8, 0, 1], &data[..]].concat()
        };
        let (old, new) = (b"\x01\x05\0\x01\x01\x01k\x05\x01\xff\x0f\"\0", b"\0\x05\0\x01\x01\x01k");
        let mut entries = Entries { wanted: &[""], newest: HashMap::new() };
        entries.read_log(&batch(1, old));
        assert!(entries.newest.values().all(|(_, value)| value.is_some()) && entries.newest.len() == 1);
        entries.read_log(&batch(2, new));
        assert!(entries.newest.values().all(|(_, value)| value.is_none()));
        entries.read_log(&batch(1, old));
        assert!(entries.newest.values().all(|(_, value)| value.is_none()));
    }
}
