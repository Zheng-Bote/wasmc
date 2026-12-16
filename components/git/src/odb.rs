//! Bounded, read-only access to loose and packed Git objects.
//!
//! Neither `.idx` nor `.pack` files are read as a whole: the component has little memory and no
//! `mmap`. Every size and offset comes from an untrusted file and is checked before it is used.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, ErrorKind, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use flate2::bufread::ZlibDecoder;
use gix_hash::ObjectId;
use gix_object::Kind;
use wasmcp_sdk::ToolError;

use crate::error::{Result, corrupt, io, unsupported};

/// Largest object or delta that is held in memory.
pub const MAX_OBJECT_BYTES: u64 = 8 * 1024 * 1024;
/// Longest delta chain. The limit also ends cycles of reference deltas.
const MAX_DELTA_LINKS: usize = 4096;
const HASH_LEN: usize = 20;
const IDX_HEADER: u64 = 8;
const IDX_NAMES: u64 = IDX_HEADER + 256 * 4;
/// Part of the sorted name table that is read in one go.
const NAME_BLOCK: u64 = 2048;

pub struct Odb {
    objects: PathBuf,
    packs: Vec<Pack>,
}

struct Pack {
    name: String,
    idx: File,
    data: File,
    data_len: u64,
    fanout: Vec<u32>,
    large_offsets: u64,
}

enum Entry {
    Object(Kind),
    Delta { base: u64 },
}

impl Odb {
    pub fn open(git_dir: &Path) -> Result<Self> {
        let objects = git_dir.join("objects");
        let mut names = Vec::new();
        match fs::read_dir(objects.join("pack")) {
            Ok(entries) => {
                for entry in entries {
                    let entry = entry.map_err(|e| io("pack directory", &e))?;
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if let Some(stem) = name.strip_suffix(".idx") {
                        names.push(stem.to_owned());
                    }
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(io("pack directory", &e)),
        }
        names.sort();
        let mut packs = Vec::with_capacity(names.len());
        for name in names {
            packs.extend(Pack::open(&objects.join("pack"), name)?);
        }
        Ok(Self { objects, packs })
    }

    /// Reads an object of at most `max` bytes and checks its hash.
    pub fn read(&self, oid: &ObjectId, max: u64) -> Result<(Kind, Vec<u8>)> {
        let max = max.min(MAX_OBJECT_BYTES);
        let (kind, body) = match self.read_loose(oid, max)? {
            Some(found) => found,
            None => self.read_packed(oid, max)?,
        };
        let actual = gix_object::compute_hash(gix_hash::Kind::Sha1, kind, &body)
            .map_err(|_| corrupt(format!("object `{oid}` cannot be hashed")))?;
        if actual != *oid {
            return Err(corrupt(format!("object `{oid}` has a wrong hash")));
        }
        Ok((kind, body))
    }

    fn read_loose(&self, oid: &ObjectId, max: u64) -> Result<Option<(Kind, Vec<u8>)>> {
        let hex = oid.to_hex().to_string();
        let file = match File::open(self.objects.join(&hex[..2]).join(&hex[2..])) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io(&format!("object `{oid}`"), &e)),
        };
        let bad = || corrupt(format!("loose object `{oid}`"));
        let mut inflated = BufReader::new(ZlibDecoder::new(BufReader::new(file)));
        let mut header = Vec::new();
        (&mut inflated)
            .take(32)
            .read_until(0, &mut header)
            .map_err(|_| bad())?;
        if header.pop() != Some(0) {
            return Err(bad());
        }
        let header = std::str::from_utf8(&header).map_err(|_| bad())?;
        let (kind, size) = header.split_once(' ').ok_or_else(bad)?;
        let kind = Kind::from_bytes(kind.as_bytes()).map_err(|_| bad())?;
        let size: u64 = size.parse().map_err(|_| bad())?;
        check_size(oid, size, max)?;
        Ok(Some((kind, read_exactly(inflated, size).ok_or_else(bad)?)))
    }

    fn read_packed(&self, oid: &ObjectId, max: u64) -> Result<(Kind, Vec<u8>)> {
        for pack in &self.packs {
            if let Some(offset) = pack.find(oid.as_slice())? {
                return pack.read(oid, offset, max);
            }
        }
        let alternates = self.objects.join("info").join("alternates");
        if fs::metadata(alternates).is_ok_and(|m| m.len() > 0) {
            return Err(unsupported(format!(
                "object `{oid}` is missing and the repository borrows objects (alternates)"
            )));
        }
        Err(ToolError::permanent(
            "GIT_OBJECT_NOT_FOUND",
            format!("git object `{oid}` is neither loose nor in a pack"),
        ))
    }
}

impl Pack {
    /// Returns `None` for an index without its pack file, as Git does.
    fn open(dir: &Path, name: String) -> Result<Option<Self>> {
        let data = match File::open(dir.join(format!("{name}.pack"))) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io(&format!("`{name}.pack`"), &e)),
        };
        let idx = File::open(dir.join(format!("{name}.idx")))
            .map_err(|e| io(&format!("`{name}.idx`"), &e))?;
        let len = |file: &File| file.metadata().map(|m| m.len());
        let data_len = len(&data).map_err(|e| io(&format!("`{name}.pack`"), &e))?;
        let idx_len = len(&idx).map_err(|e| io(&format!("`{name}.idx`"), &e))?;

        let bad = || corrupt(format!("pack index `{name}.idx`"));
        let mut head = [0u8; IDX_NAMES as usize];
        read_at(&idx, 0, &mut head).map_err(|_| bad())?;
        if head[..4] != [0xff, b't', b'O', b'c'] {
            return Err(unsupported(format!("pack index version 1 in `{name}.idx`")));
        }
        if be32(&head[4..8]) != 2 {
            return Err(unsupported(format!("pack index version of `{name}.idx`")));
        }
        let mut pack_head = [0u8; 12];
        read_at(&data, 0, &mut pack_head).map_err(|_| corrupt(format!("pack `{name}`")))?;
        let fanout: Vec<u32> = head[8..]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| be32(b))
            .collect();
        if fanout.windows(2).any(|w| w[0] > w[1]) {
            return Err(bad());
        }
        // Version 3 has the same layout as version 2.
        if pack_head[..4] != *b"PACK"
            || !matches!(be32(&pack_head[4..8]), 2 | 3)
            || be32(&pack_head[8..]) != fanout[255]
        {
            return Err(corrupt(format!("header of pack `{name}`")));
        }
        // Names, checksums, offsets and the two trailing hashes.
        let fixed = IDX_NAMES + u64::from(fanout[255]) * 28 + 2 * HASH_LEN as u64;
        let large = idx_len.checked_sub(fixed).ok_or_else(bad)?;
        Ok(Some(Self {
            name,
            idx,
            data,
            data_len,
            fanout,
            large_offsets: large / 8,
        }))
    }

    fn bad(&self) -> ToolError {
        corrupt(format!("pack `{}`", self.name))
    }

    /// Finds the offset of an object in the pack file.
    fn find(&self, oid: &[u8]) -> Result<Option<u64>> {
        let bucket = usize::from(oid[0]);
        let mut low = match bucket {
            0 => 0,
            n => u64::from(self.fanout[n - 1]),
        };
        let mut high = u64::from(self.fanout[bucket]);
        let name_at = |n: u64| IDX_NAMES + n * HASH_LEN as u64;
        while high - low > NAME_BLOCK {
            let middle = low + (high - low) / 2;
            let mut name = [0u8; HASH_LEN];
            read_at(&self.idx, name_at(middle), &mut name).map_err(|_| self.bad())?;
            if name.as_slice() <= oid {
                low = middle;
            } else {
                high = middle;
            }
        }
        let mut names = vec![0u8; (high - low) as usize * HASH_LEN];
        read_at(&self.idx, name_at(low), &mut names).map_err(|_| self.bad())?;
        let Some(found) = names
            .as_chunks::<HASH_LEN>()
            .0
            .iter()
            .position(|n| n == oid)
        else {
            return Ok(None);
        };

        let count = u64::from(self.fanout[255]);
        let offsets = IDX_NAMES + count * 24;
        let mut short = [0u8; 4];
        read_at(&self.idx, offsets + (low + found as u64) * 4, &mut short)
            .map_err(|_| self.bad())?;
        let short = be32(&short);
        if short & 0x8000_0000 == 0 {
            return Ok(Some(u64::from(short)));
        }
        let slot = u64::from(short & 0x7fff_ffff);
        if slot >= self.large_offsets {
            return Err(self.bad());
        }
        let mut long = [0u8; 8];
        read_at(&self.idx, offsets + count * 4 + slot * 8, &mut long).map_err(|_| self.bad())?;
        Ok(Some(u64::from_be_bytes(long)))
    }

    fn read(&self, oid: &ObjectId, offset: u64, max: u64) -> Result<(Kind, Vec<u8>)> {
        // Only the positions of the deltas are kept, so a long chain needs no memory.
        let mut deltas = Vec::new();
        let mut at = offset;
        let (kind, mut body) = loop {
            let (entry, size, mut data) = self.entry(at)?;
            // The base of a delta may be larger than the object itself.
            let limit = if deltas.is_empty() && matches!(entry, Entry::Object(_)) {
                max
            } else {
                MAX_OBJECT_BYTES
            };
            check_size(oid, size, limit)?;
            match entry {
                Entry::Object(kind) => {
                    let body = inflate(&mut data, size).ok_or_else(|| self.bad())?;
                    break (kind, body);
                }
                Entry::Delta { base } => {
                    if deltas.len() == MAX_DELTA_LINKS {
                        return Err(self.bad());
                    }
                    deltas.push(at);
                    at = base;
                }
            }
        };
        for (n, at) in deltas.into_iter().enumerate().rev() {
            let (_, size, mut data) = self.entry(at)?;
            // Checked again, because another process may have replaced the pack.
            check_size(oid, size, MAX_OBJECT_BYTES)?;
            let delta = inflate(&mut data, size).ok_or_else(|| self.bad())?;
            let target = delta_sizes(&delta).ok_or_else(|| self.bad())?.1;
            let limit = if n == 0 { max } else { MAX_OBJECT_BYTES };
            check_size(oid, target, limit)?;
            body = apply_delta(&body, &delta).ok_or_else(|| self.bad())?;
        }
        Ok((kind, body))
    }

    /// Reads the header of an entry; the reader then stands at its compressed data.
    fn entry(&self, offset: u64) -> Result<(Entry, u64, BufReader<&File>)> {
        if offset < 12 || offset >= self.data_len {
            return Err(self.bad());
        }
        let mut file = &self.data;
        file.seek(SeekFrom::Start(offset)).map_err(|_| self.bad())?;
        let mut data = BufReader::with_capacity(8192, file);
        self.entry_header(offset, &mut data)?
            .map(|(entry, size)| (entry, size, data))
            .ok_or_else(|| self.bad())
    }

    fn entry_header(&self, offset: u64, data: &mut impl Read) -> Result<Option<(Entry, u64)>> {
        let Some(first) = next_byte(data) else {
            return Ok(None);
        };
        let mut size = u64::from(first & 0x0f);
        let mut shift = 4;
        let mut byte = first;
        while byte & 0x80 != 0 {
            match next_byte(data) {
                Some(next) if shift <= 53 => byte = next,
                _ => return Ok(None),
            }
            size |= u64::from(byte & 0x7f) << shift;
            shift += 7;
        }
        let entry = match (first >> 4) & 7 {
            1 => Entry::Object(Kind::Commit),
            2 => Entry::Object(Kind::Tree),
            3 => Entry::Object(Kind::Blob),
            4 => Entry::Object(Kind::Tag),
            6 => {
                let base = offset_varint(|| next_byte(data))
                    .filter(|distance| *distance > 0)
                    .and_then(|distance| offset.checked_sub(distance));
                match base {
                    Some(base) => Entry::Delta { base },
                    None => return Ok(None),
                }
            }
            7 => {
                let mut name = [0u8; HASH_LEN];
                if data.read_exact(&mut name).is_err() {
                    return Ok(None);
                }
                // A pack on disk contains every base of its deltas.
                match self.find(&name)? {
                    Some(base) => Entry::Delta { base },
                    None => return Ok(None),
                }
            }
            _ => return Ok(None),
        };
        Ok(Some((entry, size)))
    }
}

fn check_size(oid: &ObjectId, size: u64, max: u64) -> Result<()> {
    if size > max {
        return Err(ToolError::permanent(
            "GIT_OBJECT_TOO_LARGE",
            format!("git object `{oid}` is larger than {max} bytes"),
        ));
    }
    Ok(())
}

fn be32(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0, |n, b| (n << 8) | u32::from(*b))
}

fn read_at(mut file: &File, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(buf)
}

fn next_byte(data: &mut impl Read) -> Option<u8> {
    let mut byte = [0u8; 1];
    data.read_exact(&mut byte).ok().map(|()| byte[0])
}

/// Number format of offset deltas and of path prefixes in index version 4.
pub fn offset_varint(mut next: impl FnMut() -> Option<u8>) -> Option<u64> {
    let mut byte = next()?;
    let mut value = u64::from(byte & 0x7f);
    while byte & 0x80 != 0 {
        byte = next()?;
        value = value
            .checked_add(1)?
            .checked_mul(128)?
            .checked_add(u64::from(byte & 0x7f))?;
    }
    Some(value)
}

fn inflate(data: &mut impl BufRead, size: u64) -> Option<Vec<u8>> {
    read_exactly(ZlibDecoder::new(data), size)
}

/// Reads to the end and fails unless there are exactly `size` bytes.
fn read_exactly(reader: impl Read, size: u64) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    reader.take(size + 1).read_to_end(&mut out).ok()?;
    (out.len() as u64 == size).then_some(out)
}

/// Returns the sizes of base and result, and the position of the first instruction.
fn delta_sizes(delta: &[u8]) -> Option<(u64, u64, usize)> {
    let mut at = 0;
    let mut size = || {
        let mut value = 0u64;
        let mut shift = 0;
        loop {
            let byte = *delta.get(at)?;
            at += 1;
            if shift > 56 {
                return None;
            }
            value |= u64::from(byte & 0x7f) << shift;
            shift += 7;
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
    };
    let base = size()?;
    let result = size()?;
    Some((base, result, at))
}

fn apply_delta(base: &[u8], delta: &[u8]) -> Option<Vec<u8>> {
    let (base_size, result_size, start) = delta_sizes(delta)?;
    if base_size != base.len() as u64 {
        return None;
    }
    let result_size = usize::try_from(result_size).ok()?;
    let mut out = Vec::with_capacity(result_size);
    let mut rest = delta.get(start..)?.iter();
    while let Some(&op) = rest.next() {
        let chunk = if op & 0x80 != 0 {
            let mut field = |bits: std::ops::Range<u8>| {
                let mut value = 0usize;
                for (n, bit) in bits.enumerate() {
                    if op & (1 << bit) != 0 {
                        value |= usize::from(*rest.next()?) << (8 * n);
                    }
                }
                Some(value)
            };
            let offset = field(0..4)?;
            let size = match field(4..7)? {
                0 => 0x1_0000,
                n => n,
            };
            base.get(offset..offset.checked_add(size)?)?
        } else {
            let size = usize::from(op);
            let (literal, tail) = rest.as_slice().split_at_checked(size)?;
            if literal.is_empty() {
                return None;
            }
            rest = tail.iter();
            literal
        };
        if chunk.len() > result_size - out.len() {
            return None;
        }
        out.extend_from_slice(chunk);
    }
    (out.len() == result_size).then_some(out)
}
