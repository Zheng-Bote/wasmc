//! Compares the working tree with `HEAD` without reading unchanged or ignored files.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, Metadata};
use std::io::{ErrorKind, Read};
use std::path::Path;

use gix_hash::ObjectId;
use gix_ignore::glob::pattern::Case;
use gix_ignore::search::Ignore;
use gix_object::{Kind, TreeRef};

use crate::error::{Result, corrupt, io, unsupported};
use crate::index::{Index, IndexEntry};
use crate::odb::{MAX_OBJECT_BYTES, Odb};
use crate::{MAX_PATH_BYTES, MAX_TOTAL_PATH_BYTES, check_relative, read_limited};

const MAX_IGNORE_FILE_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// In the index, but not in `HEAD`.
    Added,
    Modified,
    Deleted,
    Untracked,
}

pub struct Change {
    pub path: String,
    pub status: Status,
    /// The version in `HEAD`, if there is one.
    pub head: Option<ObjectId>,
}

struct TreeFile {
    oid: ObjectId,
    mode: u32,
}

/// Lists all differences, or only those of the file `only`, sorted by path.
pub fn find(
    root: &Path,
    odb: &Odb,
    head_tree: Option<ObjectId>,
    only: Option<&str>,
) -> Result<Vec<Change>> {
    let git_dir = root.join(".git");
    let head = match head_tree {
        Some(tree) => list_tree(odb, tree)?,
        None => BTreeMap::new(),
    };
    let index = match Index::read(&git_dir)? {
        Some(index) => index,
        None => {
            let mut index = Index::empty();
            for (path, file) in &head {
                let entry = IndexEntry::without_stat(file.oid, file.mode);
                index.entries.insert(path.clone(), entry);
            }
            index
        }
    };

    let wanted = |path: &str| only.is_none_or(|only| only == path);
    let mut changes = Vec::new();
    let mut push = |path: &str, status, head: Option<&TreeFile>| {
        changes.push(Change {
            path: path.to_owned(),
            status,
            head: head.map(|f| f.oid),
        });
    };
    for (path, entry) in index.entries.iter().filter(|(path, _)| wanted(path)) {
        if entry.is_submodule() {
            continue;
        }
        let before = head.get(path);
        match (before, state(root, &index, path, entry, before)?) {
            (Some(_), State::Missing) => push(path, Status::Deleted, before),
            (Some(_), State::Different) => push(path, Status::Modified, before),
            (None, State::Same | State::Different) => push(path, Status::Added, None),
            (Some(_), State::Same) | (None, State::Missing) => {}
        }
    }
    for (path, file) in head.iter().filter(|(path, _)| wanted(path)) {
        if !index.entries.contains_key(path) {
            push(path, Status::Deleted, Some(file));
        }
    }
    if only.is_none_or(|path| !index.entries.contains_key(path)) {
        for path in untracked(root, &index)?.iter().filter(|path| wanted(path)) {
            push(path, Status::Untracked, None);
        }
    }
    changes.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(changes)
}

/// Lists the files of a tree without reading them. Submodules are left out.
fn list_tree(odb: &Odb, tree: ObjectId) -> Result<BTreeMap<String, TreeFile>> {
    let mut files = BTreeMap::new();
    let mut total = 0;
    let mut open = vec![(String::new(), tree)];
    while let Some((prefix, oid)) = open.pop() {
        let (kind, body) = odb.read(&oid, MAX_OBJECT_BYTES)?;
        if kind != Kind::Tree {
            return Err(corrupt(format!("`{oid}` is not a tree")));
        }
        let tree = TreeRef::from_bytes(&body, gix_hash::Kind::Sha1)
            .map_err(|_| corrupt(format!("tree `{oid}`")))?;
        for entry in tree.entries {
            let name = std::str::from_utf8(entry.filename)
                .map_err(|_| unsupported("file names that are not UTF-8"))?;
            let path = format!("{prefix}{name}");
            check_relative(&path)?;
            total += path.len();
            if path.len() > MAX_PATH_BYTES || total > MAX_TOTAL_PATH_BYTES {
                return Err(unsupported("so many or such long file names"));
            }
            let oid = entry.oid.to_owned();
            if entry.mode.is_tree() {
                open.push((format!("{path}/"), oid));
            } else if !entry.mode.is_commit() {
                let mode = if entry.mode.is_link() {
                    0o120_000
                } else {
                    0o100_644
                };
                files.insert(path, TreeFile { oid, mode });
            }
        }
    }
    Ok(files)
}

enum State {
    Missing,
    /// Same content as in `HEAD`.
    Same,
    Different,
}

fn state(
    root: &Path,
    index: &Index,
    path: &str,
    entry: &IndexEntry,
    head: Option<&TreeFile>,
) -> Result<State> {
    let same_as_head = head.is_some_and(|h| h.oid == entry.oid);
    let by_index = if same_as_head {
        State::Same
    } else {
        State::Different
    };
    if entry.trusted {
        return Ok(by_index);
    }
    let full = root.join(path);
    let meta = match fs::symlink_metadata(&full) {
        Ok(meta) => meta,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(State::Missing);
        }
        Err(e) => return Err(io(&format!("`{path}`"), &e)),
    };
    if meta.is_dir() {
        return Ok(State::Missing);
    }
    let is_link = meta.file_type().is_symlink();
    if is_link == entry.is_symlink() && index.is_unchanged(entry, &meta) {
        return Ok(by_index);
    }
    let Some(head) = head else {
        return Ok(State::Different);
    };
    if is_link != (head.mode == 0o120_000) {
        return Ok(State::Different);
    }
    // Size 0 in the index can also mean "look again".
    if same_as_head && !entry.no_stat && entry.size != 0 && meta.len() as u32 != entry.size {
        return Ok(State::Different);
    }
    let oid = if is_link {
        hash_link(&full)
    } else {
        Some(hash_file(&full, &meta).map_err(|e| io(&format!("`{path}`"), &e))?)
    };
    Ok(if oid == Some(head.oid) {
        State::Same
    } else {
        State::Different
    })
}

/// The sandbox refuses to read some links, such as absolute ones; they count as changed.
fn hash_link(path: &Path) -> Option<ObjectId> {
    let target = fs::read_link(path).ok()?;
    let target = target.to_str()?.as_bytes();
    gix_object::compute_hash(gix_hash::Kind::Sha1, Kind::Blob, target).ok()
}

fn hash_file(path: &Path, meta: &Metadata) -> std::io::Result<ObjectId> {
    let mut hasher = gix_hash::hasher(gix_hash::Kind::Sha1);
    hasher.update(format!("blob {}\0", meta.len()).as_bytes());
    let mut file = File::open(path)?;
    let mut block = vec![0u8; 64 * 1024];
    loop {
        let read = file.read(&mut block)?;
        if read == 0 {
            break;
        }
        hasher.update(&block[..read]);
    }
    hasher
        .try_finalize()
        .map_err(|_| std::io::Error::other("content cannot be hashed"))
}

enum Step {
    Enter(String),
    /// Drop the ignore rules of a directory that is done.
    Leave(usize),
}

/// Lists files that are neither tracked nor ignored. Ignored directories are not entered.
fn untracked(root: &Path, index: &Index) -> Result<BTreeSet<String>> {
    let mut rules = gix_ignore::Search::default();
    add_rules(&mut rules, &root.join(".git/info/exclude"), "")?;
    let mut found = BTreeSet::new();
    let mut steps = vec![Step::Enter(String::new())];
    while let Some(step) = steps.pop() {
        let dir = match step {
            Step::Enter(dir) => dir,
            Step::Leave(count) => {
                rules.patterns.truncate(count);
                continue;
            }
        };
        steps.push(Step::Leave(rules.patterns.len()));
        let full = root.join(&dir);
        add_rules(&mut rules, &full.join(".gitignore"), &dir)?;

        let what = || format!("directory `{dir}`");
        for entry in fs::read_dir(&full).map_err(|e| io(&what(), &e))? {
            let entry = entry.map_err(|e| io(&what(), &e))?;
            let kind = entry.file_type().map_err(|e| io(&what(), &e))?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                return Err(unsupported("file names that are not UTF-8"));
            };
            if name == ".git" {
                continue;
            }
            let path = format!("{dir}{name}");
            if index.entries.contains_key(&path) {
                // Tracked files are checked elsewhere, submodules not at all.
                continue;
            }
            let ignored = rules
                .pattern_matching_relative_path(
                    path.as_str().into(),
                    Some(kind.is_dir()),
                    Case::Sensitive,
                )
                .is_some_and(|m| !m.pattern.is_negative());
            if ignored {
                continue;
            }
            if !kind.is_dir() {
                if kind.is_file() || kind.is_symlink() {
                    found.insert(path);
                }
            } else if fs::symlink_metadata(entry.path().join(".git")).is_ok() {
                // Another repository: named, but not searched, as Git does.
                found.insert(format!("{path}/"));
            } else {
                steps.push(Step::Enter(format!("{path}/")));
            }
        }
    }
    Ok(found)
}

/// `dir` is the directory of the rules, empty or with a trailing slash.
fn add_rules(rules: &mut gix_ignore::Search, file: &Path, dir: &str) -> Result<()> {
    // Git does not follow a symbolic link here either.
    if !fs::symlink_metadata(file).is_ok_and(|m| m.is_file()) {
        return Ok(());
    }
    let what = format!("ignore rules of `{dir}`");
    let bytes = read_limited(file, MAX_IGNORE_FILE_BYTES, &what)?;
    rules
        .add_patterns_buffer(
            &bytes,
            format!("{dir}.gitignore"),
            Some(Path::new("")),
            Ignore::default(),
        )
        .map_err(|e| io(&what, &e))
}
