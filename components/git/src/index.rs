//! Reader for `.git/index`, versions 2 to 4.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gix_hash::ObjectId;

use crate::error::{Result, corrupt, io, unsupported};
use crate::odb::offset_varint;
use crate::{Budget, read_limited};

const MAX_INDEX_BYTES: u64 = 16 * 1024 * 1024;
const FIXED: usize = 62;

pub struct Index {
    pub entries: BTreeMap<String, IndexEntry>,
    /// Files changed at or after this time may differ although size and time match.
    written: SystemTime,
}

pub struct IndexEntry {
    pub oid: ObjectId,
    pub mode: u32,
    pub size: u32,
    modified: (u32, u32),
    /// The user told Git not to look at the file (assume-unchanged, skip-worktree).
    pub trusted: bool,
    /// Size and time say nothing, for example during a merge conflict.
    pub no_stat: bool,
}

impl IndexEntry {
    pub fn is_submodule(&self) -> bool {
        self.mode == 0o160_000
    }

    pub fn is_symlink(&self) -> bool {
        self.mode == 0o120_000
    }

    /// Entry for a tracked file without index information.
    pub fn without_stat(oid: ObjectId, mode: u32) -> Self {
        Self {
            oid,
            mode,
            size: 0,
            modified: (0, 0),
            trusted: false,
            no_stat: true,
        }
    }
}

impl Index {
    /// Returns `None` if there is no index file.
    pub fn read(git_dir: &Path, budget: &mut Budget) -> Result<Option<Self>> {
        let path = git_dir.join("index");
        let written = match fs::metadata(&path) {
            Ok(meta) => meta.modified().unwrap_or(UNIX_EPOCH),
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io("index", &e)),
        };
        let data = read_limited(&path, MAX_INDEX_BYTES, "index")?;
        let entries = parse(&data, budget)?;
        Ok(Some(Self { entries, written }))
    }

    pub fn empty() -> Self {
        Self {
            entries: BTreeMap::new(),
            written: UNIX_EPOCH,
        }
    }

    /// Whether the file is certainly the one Git has seen, judged by size and time.
    pub fn is_unchanged(&self, entry: &IndexEntry, meta: &fs::Metadata) -> bool {
        if entry.no_stat || meta.len() as u32 != entry.size {
            return false;
        }
        let Ok(modified) = meta.modified() else {
            return false;
        };
        let (secs, nanos) = entry.modified;
        // Some Git implementations store whole seconds only.
        let precise = if nanos == 0 {
            modified
                .duration_since(UNIX_EPOCH)
                .is_ok_and(|d| d.as_secs() == u64::from(secs))
        } else {
            modified == UNIX_EPOCH + Duration::new(u64::from(secs), nanos.min(999_999_999))
        };
        precise && modified < self.written
    }
}

/// The checksum at the end is not compared. Git itself does that only in `git fsck`.
fn parse(data: &[u8], budget: &mut Budget) -> Result<BTreeMap<String, IndexEntry>> {
    let bad = || corrupt("index file");
    let word = |at: usize| {
        data.get(at..at + 4)
            .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
            .ok_or_else(bad)
    };
    if data.get(..4) != Some(b"DIRC") {
        return Err(bad());
    }
    let version = word(4)?;
    if !(2..=4).contains(&version) {
        return Err(unsupported(format!("index version {version}")));
    }
    let count = word(8)?;
    let end = data.len().checked_sub(20).ok_or_else(bad)?;

    let mut entries = BTreeMap::new();
    let mut at = 12;
    let mut path: Vec<u8> = Vec::new();
    let mut nameless = false;
    for _ in 0..count {
        if at + FIXED > end {
            return Err(bad());
        }
        let flags = u16::from_be_bytes([data[at + 60], data[at + 61]]);
        let mut name_at = at + FIXED;
        let mut extended = 0;
        if flags & 0x4000 != 0 {
            if version < 3 || name_at + 2 > end {
                return Err(bad());
            }
            extended = u16::from_be_bytes([data[name_at], data[name_at + 1]]);
            name_at += 2;
        }
        if version == 4 {
            let mut pos = name_at;
            let strip = offset_varint(|| {
                let byte = data[..end].get(pos).copied();
                pos += 1;
                byte
            })
            .and_then(|n| usize::try_from(n).ok())
            .and_then(|n| path.len().checked_sub(n))
            .ok_or_else(bad)?;
            path.truncate(strip);
            name_at = pos;
        } else {
            path.clear();
        }
        let name = data.get(name_at..end).ok_or_else(bad)?;
        let name = &name[..name.iter().position(|b| *b == 0).ok_or_else(bad)?];
        path.extend_from_slice(name);
        budget.take(path.len())?;
        let mode = word(at + 24)?;
        if mode == 0o040_000 {
            return Err(unsupported("sparse index"));
        }
        let text =
            std::str::from_utf8(&path).map_err(|_| unsupported("file names that are not UTF-8"))?;
        // A split index has entries without a name; its extension follows below.
        nameless |= text.is_empty();
        if !text.is_empty() {
            crate::check_relative(text)?;
        }

        let conflict = (flags >> 12) & 3 != 0;
        let entry = IndexEntry {
            oid: ObjectId::from_bytes_or_panic(&data[at + 40..at + 60]),
            mode,
            size: word(at + 36)?,
            modified: (word(at + 8)?, word(at + 12)?),
            trusted: flags & 0x8000 != 0 || extended & 0x4000 != 0,
            no_stat: conflict,
        };
        entries.insert(text.to_owned(), entry);

        let used = name_at + name.len() - at;
        at += if version == 4 {
            used + 1
        } else {
            (used + 8) & !7
        };
    }

    // Extensions in lower case change the meaning of the entries.
    while at < end {
        let name = data.get(at..at + 4).ok_or_else(bad)?;
        if !name[0].is_ascii_uppercase() {
            return Err(unsupported(match name {
                b"link" => "split index",
                b"sdir" => "sparse index",
                _ => "unknown index extension",
            }));
        }
        at = usize::try_from(word(at + 4)?)
            .ok()
            .and_then(|len| (at + 8).checked_add(len))
            .filter(|next| *next <= end)
            .ok_or_else(bad)?;
    }
    if nameless || at != end {
        return Err(bad());
    }
    Ok(entries)
}
